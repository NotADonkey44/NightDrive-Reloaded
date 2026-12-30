// SPDX-License-Identifier: GPL-3.0-or-later
//! Home's line about the player's own switches that are older than the version in use:
//! play without them, and put them back.

use super::{App, NoticeKind};
use crate::core::Os;
use crate::core::old_switches::{self, Aside, Back, Seen, Switch};
use std::path::{Path, PathBuf};

/// What Home says about them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OldSwitches {
    /// They are set. `stay`: the files whose lines the launcher leaves alone.
    Set {
        version: String,
        switches: Vec<Switch>,
        stay: Vec<PathBuf>,
        /// There is a `user.ps1` too, which the launcher does not look into.
        script: bool,
    },
    /// They were put aside.
    Aside(Vec<Aside>),
}

/// `user.env`, or `launch.ini and linux.env`.
pub fn names<'a>(files: impl Iterator<Item = &'a Path>) -> String {
    let mut names: Vec<String> = Vec::new();
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(" and ")
}

pub fn switches(n: usize) -> String {
    format!("{n} switch{}", if n == 1 { "" } else { "es" })
}

fn kept_notice(aside: &Aside, newer: &[String]) -> String {
    let mut said = format!(
        " You changed {} meanwhile, and your changes stay. The file from before is still there as {}.",
        names([aside.file.as_path()].into_iter()),
        names([aside.copy.as_path()].into_iter())
    );
    if !newer.is_empty() {
        said += &format!(" Set anew, and left so: {}.", newer.join(", "));
    }
    said
}

impl App {
    fn switches_known(&self) -> Option<usize> {
        let file = self.places().env_file;
        self.cfg.old_switches.iter().position(|s| s.file == file)
    }

    /// Looks whether another version came since the last time, and what Home says now.
    pub(super) fn look_at_old_switches(&mut self) {
        let at = self.places();
        let version = self.larp_version().filter(|v| {
            self.larp_installed() && crate::core::releases::is_release(v)
        });
        if let Some(v) = &version
            && old_switches::note(&mut self.cfg.old_switches, &at, self.os, v)
        {
            self.save_cfg();
        }
        self.old_switches = self.switches_known().and_then(|i| {
            let seen = &self.cfg.old_switches[i];
            if !seen.aside.is_empty() {
                return Some(OldSwitches::Aside(seen.aside.clone()));
            }
            // Recovery remains available even when this build has no release name.
            let version = version?;
            let switches = old_switches::still_set(seen, &at, self.os);
            let stay = |file: &PathBuf| !old_switches::can_leave(file, &switches, &at, self.os);
            let mut files: Vec<PathBuf> = switches.iter().map(|s| s.file.clone()).collect();
            files.dedup();
            files.retain(stay);
            (!switches.is_empty()).then(|| OldSwitches::Set {
                version,
                switches,
                stay: files,
                script: self.os == Os::Windows && self.larp_root().join("user.ps1").is_file(),
            })
        });
    }

    /// The player's files came along to another Larp folder from a LARP of `version`.
    pub(super) fn switches_came_along(&mut self, version: Option<String>) {
        let file = self.places().env_file;
        if let Some(version) = version {
            self.cfg.old_switches.retain(|s| s.file != file);
            self.cfg.old_switches.insert(0, Seen::new(&file, &version));
        }
    }

    /// Puts the switches aside and starts the game. The lines are kept and can be put back.
    pub fn play_without_old_switches(&mut self) {
        if let Err(e) = self.can_play() {
            self.notify(NoticeKind::Error, e);
        } else if self.game_open() {
            self.notify(NoticeKind::Error, "Close the game first.");
        } else if self.leave_old_switches_out() {
            self.play();
        }
    }

    fn leave_old_switches_out(&mut self) -> bool {
        // The files may have been edited since Home was drawn.
        self.look_at_old_switches();
        let (Some(OldSwitches::Set { switches, stay, .. }), Some(i)) =
            (self.old_switches.clone(), self.switches_known())
        else {
            return false;
        };
        let go: Vec<Switch> = switches.into_iter().filter(|s| !stay.contains(&s.file)).collect();
        if go.is_empty() {
            return false;
        }
        let done = self.put_switches_aside(i, &go, old_switches::take_out);
        self.reload_files();
        if let Err(e) = &done {
            self.notify(NoticeKind::Error, format!("{e} The game was not started."));
        }
        done.is_ok()
    }

    /// The copies first, then the note of them, and the files last: wherever it stops, the
    /// lines are in the file or in a copy that Home names.
    fn put_switches_aside(
        &mut self,
        i: usize,
        go: &[Switch],
        take_out: impl Fn(&Aside, &crate::core::larp::Places, Os) -> Result<(), String>,
    ) -> Result<(), String> {
        let at = self.places();
        let before = self.cfg.clone();
        let kept = old_switches::keep_copies(go, &at, self.os)?;
        self.cfg.old_switches[i].aside.clone_from(&kept);
        self.cfg.old_switches[i].answer();
        if let Err(e) = self.write_cfg_for_undo("old switches") {
            // The note never reached disk.
            self.cfg = before;
            old_switches::drop_copies(&kept, &at);
            return Err(e);
        }
        // A failed read after a successful write leaves manual notes on disk.
        // Home must still be able to point at the copies they name.
        self.check_saved_undo()?;
        let mut written = 0;
        let mut failed = None;
        for aside in &kept {
            if let Err(e) = take_out(aside, &at, self.os) {
                failed = Some(e);
                break;
            }
            // A backup note is not proof of a replacement. Persist the confirmation
            // only after the swap succeeds; a crash before this note leaves the copy
            // for manual recovery rather than guessing that the file was changed.
            self.cfg.old_switches[i].aside[written].applied = true;
            written += 1;
            if let Err(e) = self.save_cfg_checked("old switches applied") {
                failed = Some(e);
                break;
            }
        }
        let Some(mut e) = failed else {
            return Ok(());
        };
        let mut failure = None;
        let mut whole = Vec::new();
        for (index, mut aside) in kept.into_iter().enumerate() {
            // A failed swap left this file alone. Putting its lines back
            // could undo a deletion the player just made.
            if index >= written {
                if old_switches::matches_copy(&aside, &at) {
                    whole.push(aside);
                } else if aside.copy.is_file() {
                    e += &kept_notice(&aside, &[]);
                }
                continue;
            }
            // The durable note must stop authorizing automatic restore *before*
            // restoring anything. A later crash must not revive the player's edit.
            if let Err(more) = self.disarm_old_switch_restore(i, index) {
                return Err(format!("{e} {more}"));
            }
            aside.applied = true; // this process observed a completed replacement
            match old_switches::put_back(&aside, &at, self.os) {
                Ok(Back::Whole) => whole.push(aside),
                Ok(Back::Among(newer)) => e += &kept_notice(&aside, &newer),
                Err(more) => {
                    e += &kept_notice(&aside, &[]);
                    failure.get_or_insert(more);
                }
            }
        }
        if let Some(more) = failure {
            return Err(format!("{e} {more}"));
        }
        let noted = std::mem::replace(&mut self.cfg, before);
        if let Err(more) = self.save_cfg_checked("old switches back") {
            // The copies are still named there, so they stay, and Home names them.
            self.cfg = noted;
            return Err(format!("{e} {more}"));
        }
        old_switches::drop_copies(&whole, &at);
        Err(e)
    }

    /// Persist manual-only recovery before an attempted restore. In-memory confirmation
    /// is retained only if this fails, because no restore has been attempted then.
    fn disarm_old_switch_restore(&mut self, i: usize, n: usize) -> Result<(), String> {
        let was_applied = self.cfg.old_switches[i].aside[n].applied;
        self.cfg.old_switches[i].aside[n].applied = false;
        if let Err(e) = self.save_cfg_checked("old switches restoring") {
            self.cfg.old_switches[i].aside[n].applied = was_applied;
            return Err(format!(
                "{e} {} is kept.",
                self.cfg.old_switches[i].aside[n].copy.display()
            ));
        }
        Ok(())
    }

    pub fn put_old_switches_back(&mut self) {
        if self.game_open() {
            self.notify(NoticeKind::Error, "Close the game first.");
            return;
        }
        let at = self.places();
        let Some(i) = self.switches_known() else {
            return;
        };
        let (mut said, mut failed) = (String::new(), Vec::new());
        // Each file by itself: disarm automatic restore, restore the lines, then note
        // completion. The copy goes last. A file that fails to restore does not hold
        // up the next, but a failed config save stops all further writes.
        let mut n = 0;
        while let Some(aside) = self.cfg.old_switches[i].aside.get(n).cloned() {
            if aside.applied {
                // Keep the confirmation until the player opens the original profile.
                if let Err(e) = aside.restore_dialect(&at, self.os) {
                    failed.push(e);
                    n += 1;
                    continue;
                }
                if let Err(e) = self.disarm_old_switch_restore(i, n) {
                    failed.push(e);
                    break;
                }
            }
            let back = match old_switches::put_back(&aside, &at, self.os) {
                Ok(back) => back,
                Err(e) => {
                    failed.push(e);
                    n += 1;
                    continue;
                }
            };
            self.cfg.old_switches[i].aside.remove(n);
            if let Err(e) = self.save_cfg_checked("old switches") {
                failed.push(format!(
                    "{e} The switches are back in {}, and {} is kept.",
                    names([aside.file.as_path()].into_iter()),
                    names([aside.copy.as_path()].into_iter())
                ));
                let mut aside = aside;
                aside.applied = false; // the restore may already have written the file
                self.cfg.old_switches[i].aside.insert(n, aside);
                break;
            }
            match back {
                Back::Whole => old_switches::drop_copies(&[aside], &at),
                Back::Among(newer) => said += &kept_notice(&aside, &newer),
            }
        }
        self.reload_files();
        if !failed.is_empty() {
            self.notify(NoticeKind::Error, failed.join(" ") + &said);
            return;
        }
        self.notify(
            NoticeKind::Success,
            format!("Your switches are back and count at the next start.{said}"),
        );
    }

    /// "Do not mention it again", and "Leave them out" once they are aside: the copy stays.
    pub fn old_switches_answered(&mut self) {
        if let Some(i) = self.switches_known() {
            self.cfg.old_switches[i].answer();
            self.cfg.old_switches[i].aside.clear();
            self.save_cfg();
        }
        self.old_switches = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::failpoint;
    use crate::core::gpu::GpuInfo;
    use crate::core::net::Net;
    use crate::core::ziputil::temp_dir;
    use crate::demo;
    use std::fs;

    const MINE: &str = "# mine\r\nLARP_REFLEX=boost\r\nLARP_ALLOCATOR_PER_LIST=0\r\nLARP_DATA_DIR=my\\saves\r\nLARP_PIPELINE_WAIT_MS=90\r\nLARP_CACHE_DIR=my\\cache\r\n";
    const REST: &str = "# mine\r\nLARP_REFLEX=boost\r\nLARP_DATA_DIR=my\\saves\r\nLARP_CACHE_DIR=my\\cache\r\n";
    const SHELL: &str = "export LARP_HOME=\"$HOME/larp\"\nLARP_GUARD_HOT=0 # tried\nPROTONPATH=/opt/proton\n";
    const SHELL_REST: &str = "export LARP_HOME=\"$HOME/larp\"\nPROTONPATH=/opt/proton\n";

    /// A player who used v1.4.0 last and has `files` in place of their own.
    fn played(tag: &str, os: Os, files: &[(&str, &str)]) -> App {
        let demo = demo::build(&temp_dir(tag));
        let mut app = App::new(demo.dirs.clone(), Net::new(true), GpuInfo::default());
        app.dry_open = true;
        app.os = os;
        let at = app.places();
        let _ = fs::remove_file(&at.env_file);
        fs::create_dir_all(at.env_file.parent().unwrap()).unwrap();
        for (name, text) in files {
            fs::write(at.env_file.with_file_name(name), text).unwrap();
        }
        ran(&app, "v1.4.0");
        app.cfg.old_switches.clear();
        version(&mut app, "v1.4.0");
        app
    }

    /// The log of a run of `version`.
    fn ran(app: &App, version: &str) {
        let log = app.places().play_log;
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        let line = format!("larp           build {version} (release line), commit 0\n");
        fs::write(log, line).unwrap();
    }

    fn version(app: &mut App, version: &str) {
        let line = format!("LarpCity {version} - Windows NVIDIA (UPDATE)\r\n");
        fs::write(app.larp_root().join("BUILD.txt"), line).unwrap();
        app.reload_files();
    }

    fn text(app: &App, name: &str) -> String {
        fs::read_to_string(app.places().env_file.with_file_name(name)).unwrap()
    }

    fn is_there(app: &App, name: &str) -> bool {
        app.places().env_file.with_file_name(name).exists()
    }

    /// The switches Home names, and whether it can play without them.
    fn named(app: &App) -> Vec<String> {
        match &app.old_switches {
            Some(OldSwitches::Set { switches, .. }) => {
                switches.iter().map(|s| format!("{}={}", s.key, s.value)).collect()
            }
            _ => Vec::new(),
        }
    }

    #[test]
    fn switches_are_named_after_another_version_came_and_not_before() {
        let mut app = played("old-sw-version", Os::Windows, &[("user.env", MINE)]);
        assert_eq!(app.old_switches, None, "the same version as last time");
        version(&mut app, "v1.4.1");
        let both = ["LARP_ALLOCATOR_PER_LIST=0", "LARP_PIPELINE_WAIT_MS=90"];
        assert_eq!(named(&app), both);
        // It stays until it is answered, and a line changed since is the player's choice now.
        let mut app = App::new(app.dirs.clone(), Net::new(true), GpuInfo::default());
        app.os = Os::Windows;
        let changed = MINE.replace("WAIT_MS=90", "WAIT_MS=30") + "LARP_NEW=1\r\n";
        fs::write(app.places().env_file, changed).unwrap();
        app.reload_files();
        assert_eq!(named(&app), both[..1]);
    }

    #[test]
    fn nothing_is_said_without_switches() {
        let paths = "LARP_DATA_DIR=saves\r\nLARP_SHADER_REPLACE=mine\r\nLARP_HDR=1\r\nLARP_LANGUAGE=de\r\nOTHER=1\r\n";
        for files in [&[][..], &[("user.env", paths)], &[("user.ps1", "$env:LARP_X = 1")]] {
            let mut app = played("old-sw-none", Os::Windows, files);
            version(&mut app, "v1.4.1");
            assert_eq!(app.old_switches, None, "{files:?}");
        }
    }

    #[test]
    fn the_log_names_the_version_before_the_first_look() {
        for (last, told) in [("v1.4.0", true), ("v1.4.1", false), ("v1.4.1-amd", false), ("dev", false)] {
            let mut app = played("old-sw-log", Os::Windows, &[("user.env", MINE)]);
            ran(&app, last);
            app.cfg.old_switches.clear();
            version(&mut app, "v1.4.1");
            assert_eq!(app.old_switches.is_some(), told, "{last}");
        }
    }

    #[test]
    fn an_answer_holds_for_its_version() {
        let mut app = played("old-sw-answer", Os::Windows, &[("user.env", MINE)]);
        version(&mut app, "v1.4.1");
        app.old_switches_answered();
        assert_eq!(app.old_switches, None);
        for (next, told) in [("v1.4.1", false), ("v1.4.0", true), ("v1.4.1", false), ("v1.5.0", true)] {
            version(&mut app, next);
            assert_eq!(app.old_switches.is_some(), told, "{next}");
        }
        assert_eq!(text(&app, "user.env"), MINE);
    }

    #[test]
    fn an_unknown_build_offers_only_recovery_and_answers_follow_the_release() {
        let mut app = played("old-sw-unknown", Os::Windows, &[("user.env", MINE)]);
        version(&mut app, "v1.4.1");
        assert_eq!(named(&app).len(), 2);
        for unknown in ["dev", "v1.4.1-local"] {
            version(&mut app, unknown);
            assert_eq!(app.old_switches, None);
            assert!(!app.leave_old_switches_out());
        }
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        version(&mut app, "dev");
        assert_eq!(aside(&app), ["user.env"]);
        app.put_old_switches_back();
        assert_eq!(text(&app, "user.env"), MINE);
        version(&mut app, "v1.4.0");
        assert_eq!(named(&app).len(), 2);
        version(&mut app, "v1.4.1-arc");
        assert_eq!(app.old_switches, None);
    }

    #[test]
    fn they_are_left_out_and_come_back_byte_for_byte() {
        let mut app = played("old-sw-undo", Os::Windows, &[("user.env", MINE), ("user.env.old", "older")]);
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        assert_eq!(text(&app, "user.env"), REST);
        assert_eq!(text(&app, "user.env.old"), "older", "a name that is taken is left alone");
        assert_eq!(text(&app, "user.env.old.2"), MINE);
        // The launcher is opened again before they are put back.
        let mut app = App::new(app.dirs.clone(), Net::new(true), GpuInfo::default());
        app.os = Os::Windows;
        app.reload_files();
        assert!(matches!(&app.old_switches, Some(OldSwitches::Aside(a)) if a[0].keys.len() == 2));
        app.put_old_switches_back();
        assert_eq!(text(&app, "user.env"), MINE);
        assert!(!is_there(&app, "user.env.old.2"));
        assert_eq!(app.old_switches, None, "answered for this version");
    }

    /// Saves and caches are found by these lines.
    #[test]
    fn folders_stay_in_the_file_and_in_use() {
        let mut app = played("old-sw-folders", Os::Windows, &[("user.env", MINE)]);
        version(&mut app, "v1.4.1");
        let (data, cache) = (app.places().data, app.places().cache);
        assert_eq!((&data, &cache), (&app.larp_root().join("my\\saves"), &app.larp_root().join("my\\cache")));
        assert!(app.leave_old_switches_out());
        let now = text(&app, "user.env");
        let folders: Vec<&str> = now.lines().filter(|l| l.contains("_DIR")).collect();
        assert_eq!(folders, ["LARP_DATA_DIR=my\\saves", "LARP_CACHE_DIR=my\\cache"]);
        assert_eq!((app.places().data, app.places().cache), (data, cache));
    }

    #[test]
    fn both_languages_and_bare_file_and_folder_names_stay() {
        let keep = concat!(
            "LARP_LANGUAGE=de\nLARP_GAME_LANGUAGE=es-MX\nLARP_KEYMAP_FILE=mine.xml\n",
            "LARP_BINDINGS_INI=mine.ini\nLARP_INPUT_SCRIPT=pad.txt\nLARP_STREAMLINE_LOG=sl\n",
            "LARP_SHADER_SAVE=shaders\nLARP_XMA_DUMP=sound\nLARP_AFTERMATH=dumps\n",
            "LARP_SHADER_NAMES=names.tsv\nLARP_ZONE_TRACE=zones.jsonl\n",
        );
        let all = format!("{keep}LARP_GUARD_HOT=0\n");
        for (os, name) in [(Os::Windows, "user.env"), (Os::Linux, "linux.env")] {
            let mut app = played("old-sw-places", os, &[(name, &all)]);
            version(&mut app, "v1.4.1");
            assert_eq!(named(&app), ["LARP_GUARD_HOT=0"]);
            assert!(app.leave_old_switches_out());
            assert_eq!(text(&app, name), keep);
            app.put_old_switches_back();
            assert_eq!(text(&app, name), all);
        }
    }

    #[test]
    fn a_line_added_meanwhile_stays_and_the_others_return_to_their_places() {
        let mut app = played("old-sw-edited", Os::Windows, &[("user.env", MINE)]);
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        fs::write(app.places().env_file, format!("{REST}LARP_MINE=1\r\n")).unwrap();
        app.put_old_switches_back();
        assert_eq!(text(&app, "user.env"), format!("{MINE}LARP_MINE=1\r\n"));
        assert_eq!(text(&app, "user.env.old"), MINE);
        let said = &app.notices.last().unwrap().text;
        assert!(said.contains("your changes stay") && said.contains("user.env.old"), "{said}");
    }

    #[test]
    fn windows_keeps_mixed_case_paths_and_respects_a_new_spelling_on_undo() {
        let keep = "LARP_Data_Dir=saves\nLARP_Language=tr\nLARP_Reflex=on\nLARP_UMA=0\nlarp_uma=1\n";
        let original = format!("{keep}LARP_GUARD_HOT=1\n");
        let mut app = played("old-sw-case", Os::Windows, &[("user.env", &original)]);
        version(&mut app, "v1.4.1");
        assert_eq!(named(&app), ["LARP_GUARD_HOT=1"]);
        assert!(app.leave_old_switches_out());
        assert_eq!(text(&app, "user.env"), keep);
        let edited = format!("larp_guard_hot=0\n{keep}");
        fs::write(app.places().env_file, &edited).unwrap();
        app.put_old_switches_back();
        assert_eq!(text(&app, "user.env"), edited);
        assert_eq!(text(&app, "user.env.old"), original);
    }

    #[test]
    fn what_was_changed_meanwhile_stays() {
        let mut app = played("old-sw-newer", Os::Windows, &[("user.env", MINE)]);
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        fs::write(app.places().env_file, format!("{REST}LARP_PIPELINE_WAIT_MS=5\r\n")).unwrap();
        app.put_old_switches_back();
        let now = text(&app, "user.env");
        assert!(now.contains("LARP_PIPELINE_WAIT_MS=5\r\n") && !now.contains("=90"), "{now}");
        assert!(now.contains("LARP_ALLOCATOR_PER_LIST=0\r\n"), "{now}");
        assert_eq!(text(&app, "user.env.old"), MINE, "the copy is not deleted then");
        assert!(app.notices.last().unwrap().text.contains("LARP_PIPELINE_WAIT_MS"));
    }

    #[cfg(unix)]
    #[test]
    fn a_private_linux_file_stays_private_including_its_copy() {
        use std::os::unix::fs::PermissionsExt;
        let mut app = played("old-sw-private", Os::Linux, &[("linux.env", SHELL)]);
        let file = app.places().linux_env.unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        assert_eq!(mode(&file), 0o700);
        assert_eq!(mode(&file.with_file_name("linux.env.old")), 0o700);
        app.put_old_switches_back();
        assert_eq!(mode(&file), 0o700);
        assert_eq!(text(&app, "linux.env"), SHELL);
    }

    #[test]
    fn on_linux_only_the_switches_leave_and_the_file_stays() {
        let files = [("launch.ini", "LARP_UMA = 1\nLARP_REFLEX = on\n"), ("linux.env", SHELL)];
        let mut app = played("old-sw-linux", Os::Linux, &files);
        version(&mut app, "v1.4.1");
        assert_eq!(named(&app), ["LARP_UMA=1", "LARP_GUARD_HOT=0"]);
        assert!(app.leave_old_switches_out());
        assert_eq!(text(&app, "launch.ini"), "LARP_REFLEX = on\n");
        assert_eq!(text(&app, "linux.env"), SHELL_REST);
        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini"), files[0].1);
        assert_eq!(text(&app, "linux.env"), SHELL);
    }

    #[test]
    fn shell_arithmetic_keeps_the_save_folder_unchanged_on_removal_and_undo() {
        let original = "LARP_UMA=1\n";
        let folder = "LARP_HOME=$HOME/data/$[LARP_UMA+1]\n";
        let both = format!("{original}{folder}");
        let mut app = played("old-sw-arithmetic", Os::Linux, &[("linux.env", &both)]);
        version(&mut app, "v1.4.1");
        assert_eq!(named(&app), ["LARP_UMA=1"]);
        assert!(!app.leave_old_switches_out());
        assert_eq!(text(&app, "linux.env"), both);
        assert!(!is_there(&app, "linux.env.old"));

        let file = app.places().linux_env.unwrap();
        fs::write(&file, original).unwrap();
        assert!(app.leave_old_switches_out());
        fs::write(&file, folder).unwrap();
        app.put_old_switches_back();
        assert_eq!(text(&app, "linux.env"), folder);
        assert_eq!(text(&app, "linux.env.old"), original);
        assert_eq!(aside(&app), ["linux.env"]);
    }

    #[test]
    fn a_shell_file_that_does_more_is_only_listed() {
        for more in [
            "if [ -d /x ]; then\nLARP_GUARD_HOT=0\nfi\n",
            "LARP_GUARD_HOT=0\nPROTON_LOG=$LARP_GUARD_HOT\n",
            "LARP_GUARD_HOT=0 LARP_UMA=1\n",
            "LARP_GUARD_HOT=0\nWINEPREFIX=$(ls -d /x)\n",
        ] {
            let mut app = played("old-sw-shell", Os::Linux, &[("linux.env", more)]);
            version(&mut app, "v1.4.1");
            assert!(
                matches!(&app.old_switches, Some(OldSwitches::Set { stay, .. }) if stay.len() == 1),
                "{more}: {:?}",
                app.old_switches
            );
            assert!(!app.leave_old_switches_out());
            assert_eq!(text(&app, "linux.env"), more);
            assert!(!is_there(&app, "linux.env.old"));
        }
    }

    #[test]
    fn a_failure_leaves_everything_as_it_was() {
        for place in ["keep linux.env", "save old switches", "write linux.env"] {
            let files = [("launch.ini", "LARP_UMA = 1\n"), ("linux.env", SHELL)];
            let mut app = played("old-sw-fail", Os::Linux, &files);
            version(&mut app, "v1.4.1");
            let before = app.old_switches.clone();
            failpoint::arm(&[place]);
            let done = app.leave_old_switches_out();
            failpoint::disarm();
            assert!(!done, "{place}");
            assert_eq!((text(&app, "launch.ini"), text(&app, "linux.env")), (files[0].1.into(), SHELL.into()), "{place}");
            assert!(!is_there(&app, "launch.ini.old") && !is_there(&app, "linux.env.old"), "{place}");
            assert_eq!(app.old_switches, before, "{place}: it can be tried again");
        }
    }

    const TWO: [(&str, &str); 2] = [("launch.ini", "LARP_UMA = 1\n"), ("linux.env", SHELL)];

    /// The switches of both Linux files are put aside.
    fn both_aside(tag: &str) -> App {
        let mut app = played(tag, Os::Linux, &TWO);
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        assert_eq!(aside(&app), ["launch.ini", "linux.env"]);
        app
    }

    /// The files whose switches Home says are left out.
    fn aside(app: &App) -> Vec<String> {
        match &app.old_switches {
            Some(OldSwitches::Aside(all)) => all.iter().map(|a| names([a.file.as_path()].into_iter())).collect(),
            _ => Vec::new(),
        }
    }

    /// The launcher opened again.
    fn again(app: &App) -> App {
        let mut next = App::new(app.dirs.clone(), Net::new(true), GpuInfo::default());
        (next.os, next.dry_open) = (app.os, true);
        next.reload_files();
        next
    }

    fn both_are_back(app: &App) {
        for (name, own) in TWO {
            assert_eq!(text(app, name), own);
            assert!(!is_there(app, &format!("{name}.old")), "{name}");
        }
        assert!(aside(app).is_empty() && aside(&again(app)).is_empty());
        let last = app.notices.last().unwrap();
        assert!(last.kind == NoticeKind::Success, "{}", last.text);
    }

    #[test]
    fn an_edit_after_backup_is_left_alone_even_on_rollback() {
        for edited in ["LARP_UMA = 0\n", "; removed by hand\n", "LARP_UMA = 1\r\n"] {
            let mut app = played("old-sw-after-copy", Os::Linux, &TWO);
            version(&mut app, "v1.4.1");
            let i = app.switches_known().unwrap();
            let go = old_switches::still_set(&app.cfg.old_switches[i], &app.places(), app.os);
            // A difference must stop the operation even before staging the write.
            failpoint::arm(&["write launch.ini"]);
            let result = app.put_switches_aside(i, &go, |copy, at, os| {
                assert_eq!(copy.file, at.env_file);
                assert_eq!(fs::read_to_string(&copy.copy).unwrap(), TWO[0].1);
                fs::write(&copy.file, edited).unwrap();
                old_switches::take_out(copy, at, os)
            });
            failpoint::disarm();
            let error = result.unwrap_err();
            assert!(error.contains("changed meanwhile") && error.contains("launch.ini.old"), "{error}");
            assert_eq!(text(&app, "launch.ini"), edited);
            assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
            assert_eq!(text(&app, "linux.env"), SHELL);
            assert!(!is_there(&app, "linux.env.old"));
            assert!(aside(&again(&app)).is_empty());
        }
    }

    #[test]
    fn a_changed_second_file_stays_edited_and_the_first_is_restored() {
        let mut app = played("old-sw-second-edit", Os::Linux, &TWO);
        version(&mut app, "v1.4.1");
        let i = app.switches_known().unwrap();
        let go = old_switches::still_set(&app.cfg.old_switches[i], &app.places(), app.os);
        let result = app.put_switches_aside(i, &go, |copy, at, os| {
            if Some(&copy.file) == at.linux_env.as_ref() {
                assert_eq!(fs::read_to_string(&at.env_file).unwrap(), "");
                fs::write(&copy.file, SHELL_REST).unwrap();
            }
            old_switches::take_out(copy, at, os)
        });
        let error = result.unwrap_err();
        assert!(error.contains("changed meanwhile") && error.contains("linux.env.old"), "{error}");
        assert_eq!(text(&app, "launch.ini"), TWO[0].1);
        assert!(!is_there(&app, "launch.ini.old"));
        assert_eq!(text(&app, "linux.env"), SHELL_REST);
        assert_eq!(text(&app, "linux.env.old"), SHELL);
        assert!(aside(&again(&app)).is_empty());
    }

    #[test]
    fn a_reopened_failed_rollback_never_restores_an_unwritten_file() {
        for failure in ["write launch.ini", "save old switches back"] {
            let mut app = played("old-sw-rollback-pending", Os::Linux, &TWO);
            version(&mut app, "v1.4.1");
            let i = app.switches_known().unwrap();
            let go = old_switches::still_set(&app.cfg.old_switches[i], &app.places(), app.os);
            let result = app.put_switches_aside(i, &go, |copy, at, os| {
                if Some(&copy.file) == at.linux_env.as_ref() {
                    assert_eq!(fs::read_to_string(&at.env_file).unwrap(), "");
                    fs::write(&copy.file, SHELL_REST).unwrap();
                    failpoint::arm(&[failure]);
                }
                old_switches::take_out(copy, at, os)
            });
            failpoint::disarm();
            assert!(result.unwrap_err().contains(failure));
            let mut app = again(&app);
            let copies = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
            assert!(copies.iter().all(|a| !a.applied));
            let first = if failure == "write launch.ini" { "" } else { TWO[0].1 };
            assert_eq!(text(&app, "launch.ini"), first);
            // After a successful rollback the player can remove the line again.
            fs::write(app.places().env_file, "").unwrap();
            app.put_old_switches_back();
            assert_eq!(text(&app, "launch.ini"), "");
            assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
            assert_eq!(text(&app, "linux.env"), SHELL_REST);
            assert_eq!(text(&app, "linux.env.old"), SHELL);
            assert_eq!(aside(&again(&app)), ["launch.ini", "linux.env"]);
            let last = app.notices.last().unwrap();
            assert!(last.kind == NoticeKind::Error && last.text.contains("cannot confirm"), "{}", last.text);
        }
    }

    #[test]
    fn an_unreadable_first_note_keeps_the_copies_it_may_name() {
        let mut app = played("old-sw-readback", Os::Linux, &TWO);
        version(&mut app, "v1.4.1");
        failpoint::arm(&["read config.json"]);
        let done = app.leave_old_switches_out();
        failpoint::disarm();
        assert!(!done);
        assert!(app.notices.last().unwrap().text.contains("config.json"));
        assert_eq!(aside(&app), ["launch.ini", "linux.env"]);
        let app = again(&app);
        assert_eq!(aside(&app), ["launch.ini", "linux.env"]);
        let copies = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
        assert!(copies.iter().all(|a| !a.applied));
        for (name, original) in TWO {
            assert_eq!(text(&app, name), original);
            assert_eq!(text(&app, &format!("{name}.old")), original);
        }
    }

    #[test]
    fn a_failed_confirmation_keeps_the_copy_for_manual_recovery() {
        let mut app = played("old-sw-confirmation-gap", Os::Linux, &TWO);
        version(&mut app, "v1.4.1");
        let i = app.switches_known().unwrap();
        let go = old_switches::still_set(&app.cfg.old_switches[i], &app.places(), app.os);
        let result = app.put_switches_aside(i, &go, |copy, at, os| {
            old_switches::take_out(copy, at, os)?;
            failpoint::arm(&["save old switches applied", "write launch.ini"]);
            Ok(())
        });
        failpoint::disarm();
        assert!(result.unwrap_err().contains("save old switches applied"));
        let mut app = again(&app);
        let copies = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
        assert!(copies.iter().all(|a| !a.applied));
        assert_eq!(text(&app, "launch.ini"), "");
        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini"), "");
        assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
        assert_eq!(text(&app, "linux.env"), SHELL);
        assert_eq!(text(&app, "linux.env.old"), SHELL);
    }

    #[test]
    fn a_changed_assignment_is_safe_even_if_the_last_value_looks_the_same() {
        for (original, edited) in [
            ("LARP_UMA=$FIRST\n", "LARP_UMA=$SECOND\n"),
            ("LARP_UMA=0\nLARP_UMA=1\n", "LARP_UMA=2\nLARP_UMA=1\n"),
        ] {
            let mut app = played("old-sw-source", Os::Linux, &[("linux.env", original)]);
            version(&mut app, "v1.4.1");
            let at = app.places();
            let i = app.switches_known().unwrap();
            let go = old_switches::still_set(&app.cfg.old_switches[i], &at, app.os);
            assert_eq!(go.len(), 1);
            fs::write(at.linux_env.as_ref().unwrap(), edited).unwrap();
            let result = app.put_switches_aside(i, &go, old_switches::take_out);
            assert!(result.unwrap_err().contains("changed meanwhile"));
            assert!(!app.leave_old_switches_out());
            assert_eq!(text(&app, "linux.env"), edited);
            assert!(!is_there(&app, "linux.env.old"));
        }
    }

    #[test]
    fn switches_changed_before_the_copy_are_not_taken_out() {
        let mut app = played("old-sw-before-copy", Os::Linux, &TWO);
        version(&mut app, "v1.4.1");
        let i = app.switches_known().unwrap();
        let go = old_switches::still_set(&app.cfg.old_switches[i], &app.places(), app.os);
        fs::write(app.places().env_file, "LARP_UMA = 0\n").unwrap();
        let result = app.put_switches_aside(i, &go, old_switches::take_out);
        assert!(result.unwrap_err().contains("changed meanwhile"));
        assert_eq!(text(&app, "launch.ini"), "LARP_UMA = 0\n");
        assert!(!is_there(&app, "launch.ini.old"));
        assert!(aside(&again(&app)).is_empty());
    }

    #[test]
    fn failed_second_write_names_the_first_copy_and_keeps_the_new_value() {
        let mut app = played("old-sw-rollback-write", Os::Linux, &TWO);
        version(&mut app, "v1.4.1");
        let i = app.switches_known().unwrap();
        let go = old_switches::still_set(&app.cfg.old_switches[i], &app.places(), app.os);
        failpoint::arm(&["write linux.env"]);
        let result = app.put_switches_aside(i, &go, |aside, at, os| {
            old_switches::take_out(aside, at, os)?;
            assert_eq!(aside.file, at.env_file);
            fs::write(&aside.file, "LARP_UMA = 0\n").unwrap();
            Ok(())
        });
        failpoint::disarm();
        let error = result.unwrap_err();
        assert!(error.contains("injected failure at write linux.env"), "{error}");
        assert!(error.contains("launch.ini.old") && error.contains("LARP_UMA"), "{error}");
        assert_eq!(text(&app, "launch.ini"), "LARP_UMA = 0\n");
        assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
        assert_eq!(text(&app, "linux.env"), SHELL);
        assert!(!is_there(&app, "linux.env.old"));
        assert!(aside(&again(&app)).is_empty());
    }

    #[test]
    fn edited_files_keep_their_only_original_even_on_rollback() {
        let app = both_aside("old-sw-edited-rollback");
        let at = app.places();
        let copies = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
        fs::write(&at.env_file, "LARP_UMA = 0\n").unwrap();
        for copy in copies {
            old_switches::put_back(copy, &at, app.os).unwrap();
        }
        old_switches::drop_copies(copies, &at);
        assert_eq!(text(&app, "launch.ini"), "LARP_UMA = 0\n");
        assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
        assert!(!is_there(&app, "linux.env.old"));
    }

    #[test]
    fn restoring_a_switch_never_moves_it_above_a_variable_it_reads() {
        let original = "MY_LIMIT=4\nLARP_DSTORAGE_WORKERS=$MY_LIMIT\n";
        let edited = "# edited\nMY_LIMIT=4\n";
        let mut app = played("old-sw-expansion", Os::Linux, &[("linux.env", original)]);
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        assert_eq!(text(&app, "linux.env"), "MY_LIMIT=4\n");
        fs::write(app.places().linux_env.unwrap(), edited).unwrap();
        app.put_old_switches_back();
        assert_eq!(text(&app, "linux.env"), edited);
        assert_eq!(text(&app, "linux.env.old"), original);
        assert_eq!(aside(&again(&app)), ["linux.env"]);

        let mut app = played("old-sw-literal", Os::Linux, &[("linux.env", "MY_LIMIT=4\nLARP_DSTORAGE_WORKERS=4\n")]);
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        fs::write(app.places().linux_env.unwrap(), edited).unwrap();
        app.put_old_switches_back();
        assert_eq!(text(&app, "linux.env"), "# edited\nLARP_DSTORAGE_WORKERS=4\nMY_LIMIT=4\n");
    }

    #[test]
    fn a_sourced_launch_ini_cannot_bypass_shell_checks() {
        let original = "LARP_UMA=1\n";
        let mut app = played("old-sw-same", Os::Linux, &[("launch.ini", original)]);
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        let shared = app.places().env_file;
        let edited = "LARP_HOME=/data/${LARP_UMA:-safe}\n";
        fs::write(&shared, edited).unwrap();
        app.user = app.user.clone().with("LARP_LINUX_CONFIG", &shared.to_string_lossy());
        app.reload_files();
        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini"), edited);
        assert_eq!(text(&app, "launch.ini.old"), original);
        assert!(app.cfg.old_switches[app.switches_known().unwrap()].aside[0].applied);
        assert!(app.notices.last().unwrap().text.contains("launch.ini.old"));

        app.old_switches_answered();
        let both = format!("{original}{edited}");
        fs::write(&shared, &both).unwrap();
        version(&mut app, "v1.4.2");
        assert!(!app.leave_old_switches_out());
        assert_eq!(text(&app, "launch.ini"), both);
    }

    #[test]
    fn another_linux_profile_cannot_restore_a_switch_that_moves_saves() {
        let original = "LARP_UMA=1\n";
        let edited = "LARP_HOME=/data/${LARP_UMA:-safe}\n";
        let other = "LARP_UMA=0\n";
        let mut app = played("old-sw-profiles", Os::Linux, &[
            ("one.env", original), ("two.env", other), TWO[0],
        ]);
        let shared = app.places().env_file;
        let one = shared.with_file_name("one.env");
        let two = shared.with_file_name("two.env");
        app.user = app.user.clone().with("LARP_LINUX_CONFIG", &one.to_string_lossy());
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        assert_eq!(text(&app, "one.env"), "");
        fs::write(&one, edited).unwrap();

        let mut app = again(&app);
        app.user = app.user.clone().with("LARP_LINUX_CONFIG", &two.to_string_lossy());
        app.reload_files();
        let at = app.places();
        assert_eq!(at.env_file, shared);
        assert_eq!(aside(&app), ["launch.ini", "one.env"]);
        let saved = &app.cfg.old_switches[app.switches_known().unwrap()].aside[1];
        let error = old_switches::put_back(saved, &at, app.os).unwrap_err();
        assert!(error.contains("one.env.old"), "{error}");

        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini"), TWO[0].1);
        assert_eq!(text(&app, "one.env"), edited);
        assert_eq!(text(&app, "two.env"), other);
        assert_eq!(text(&app, "one.env.old"), original);
        let last = app.notices.last().unwrap();
        assert!(last.kind == NoticeKind::Error && last.text.contains("one.env.old"), "{}", last.text);

        let mut app = again(&app);
        assert_eq!(aside(&app), ["one.env"]);
        assert!(app.cfg.old_switches[app.switches_known().unwrap()].aside[0].applied);
        fs::write(&one, "").unwrap();
        app.user = app.user.clone().with("LARP_LINUX_CONFIG", &one.to_string_lossy());
        app.reload_files();
        app.put_old_switches_back();
        assert_eq!(text(&app, "one.env"), original);
        assert!(!is_there(&app, "one.env.old"));
    }

    #[test]
    fn restoring_a_shell_assignment_cannot_change_a_new_folder() {
        let mut app = both_aside("old-sw-dependent");
        let edited = format!("{SHELL_REST}LARP_HOME=/data/$LARP_GUARD_HOT\n");
        fs::write(app.places().linux_env.unwrap(), &edited).unwrap();
        app.put_old_switches_back();
        assert_eq!(text(&app, "linux.env"), edited);
        assert_eq!(text(&app, "linux.env.old"), SHELL);
        assert_eq!(aside(&again(&app)), ["linux.env"]);
        assert_eq!(text(&app, "launch.ini"), TWO[0].1);
    }

    #[test]
    fn other_installations_do_not_evict_a_pending_undo() {
        let mut app = both_aside("old-sw-many");
        for i in 0..25 {
            let mut at = app.places();
            at.env_file = at.env_file.with_file_name(format!("other-{i}"));
            assert!(old_switches::note(&mut app.cfg.old_switches, &at, app.os, "v1.4.1"));
        }
        app.save_cfg_checked("old switches").unwrap();
        let mut app = again(&app);
        assert_eq!(aside(&app), ["launch.ini", "linux.env"]);
        app.put_old_switches_back();
        both_are_back(&app);
    }

    #[test]
    fn a_stop_between_two_files_leaves_the_attempted_second_copy_for_manual_recovery() {
        let mut app = both_aside("old-sw-stop");
        failpoint::arm(&["kill write linux.env"]);
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| app.put_old_switches_back()));
        failpoint::disarm();
        assert!(stopped.is_err());
        let mut app = again(&app);
        assert_eq!((text(&app, "launch.ini"), text(&app, "linux.env")), (TWO[0].1.into(), SHELL_REST.into()));
        assert_eq!(aside(&app), ["linux.env"], "the first is noted as back");
        let copies = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
        assert!(!copies[0].applied, "the attempted second restore was disarmed before the stop");
        app.put_old_switches_back();
        assert_eq!(text(&app, "linux.env"), SHELL_REST);
        assert_eq!(text(&app, "linux.env.old"), SHELL);
        assert_eq!(aside(&again(&app)), ["linux.env"]);
    }

    #[test]
    fn a_note_that_cannot_be_saved_is_an_error_and_the_copies_stay() {
        for frozen in [false, true] {
            let mut app = both_aside("old-sw-unsaved");
            app.settings_frozen = frozen;
            if !frozen {
                failpoint::arm(&["save old switches restoring"]);
            }
            app.put_old_switches_back();
            failpoint::disarm();
            let last = app.notices.last().unwrap();
            assert!(last.kind == NoticeKind::Error && last.text.contains("launch.ini.old is kept"), "{}", last.text);
            assert!(!app.notices.iter().any(|n| n.text.contains("Your switches are back")));
            assert!(is_there(&app, "launch.ini.old") && is_there(&app, "linux.env.old"), "frozen: {frozen}");
            assert_eq!(aside(&app), ["launch.ini", "linux.env"]);
            assert_eq!(aside(&again(&app)), ["launch.ini", "linux.env"]);
            assert_eq!(text(&app, "launch.ini"), "");
            assert_eq!(text(&app, "linux.env"), SHELL_REST);
            assert!(app.cfg.old_switches[app.switches_known().unwrap()].aside.iter().all(|a| a.applied));
            app.settings_frozen = false;
            app.put_old_switches_back();
            both_are_back(&app);
        }
    }

    #[test]
    fn a_restored_file_with_an_unsaved_note_never_reinserts_a_later_deletion() {
        let mut app = both_aside("old-sw-restore-gap");
        failpoint::arm(&["save old switches"]);
        app.put_old_switches_back();
        failpoint::disarm();
        assert_eq!(text(&app, "launch.ini"), TWO[0].1);
        assert_eq!(text(&app, "linux.env"), SHELL_REST);
        assert!(is_there(&app, "launch.ini.old"));
        let mut app = again(&app);
        let copies = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
        assert_eq!(copies.iter().map(|a| a.applied).collect::<Vec<_>>(), [false, true]);
        fs::write(app.places().env_file, "").unwrap();
        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini"), "");
        assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
        assert_eq!(text(&app, "linux.env"), SHELL);
        assert!(!is_there(&app, "linux.env.old"));
        assert_eq!(aside(&again(&app)), ["launch.ini"]);
        assert!(app.notices.last().unwrap().kind == NoticeKind::Error);
    }

    #[test]
    fn rollback_cannot_restore_when_its_disarm_note_fails() {
        let mut app = played("old-sw-rollback-disarm", Os::Linux, &TWO);
        version(&mut app, "v1.4.1");
        failpoint::arm(&["write linux.env", "save old switches restoring"]);
        assert!(!app.leave_old_switches_out());
        failpoint::disarm();
        let mut app = again(&app);
        assert_eq!(text(&app, "launch.ini"), "");
        assert_eq!(text(&app, "linux.env"), SHELL);
        let copies = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
        assert_eq!(copies.iter().map(|a| a.applied).collect::<Vec<_>>(), [true, false]);
        assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
        assert_eq!(text(&app, "linux.env.old"), SHELL);
        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini"), TWO[0].1);
        assert!(!is_there(&app, "launch.ini.old"));
        assert_eq!(aside(&again(&app)), ["linux.env"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_swapped_after_backup_cannot_strip_the_only_original() {
        let mut app = played("old-sw-link-swap", Os::Linux, &[TWO[0]]);
        version(&mut app, "v1.4.1");
        let i = app.switches_known().unwrap();
        let go = old_switches::still_set(&app.cfg.old_switches[i], &app.places(), app.os);
        let result = app.put_switches_aside(i, &go, |aside, at, os| {
            fs::remove_file(&aside.file).unwrap();
            std::os::unix::fs::symlink(&aside.copy, &aside.file).unwrap();
            old_switches::take_out(aside, at, os)
        });
        assert!(result.unwrap_err().contains("changed meanwhile"));
        assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
        assert_eq!(text(&app, "launch.ini"), TWO[0].1);
    }

    #[cfg(unix)]
    #[test]
    fn undo_waits_for_the_original_link_target() {
        let mut app = played("old-sw-target", Os::Linux, &[("one.env", SHELL), ("two.env", SHELL_REST)]);
        let link = app.places().env_file.with_file_name("chosen.env");
        let point = |name: &str| std::os::unix::fs::symlink(name, &link).unwrap();
        point("one.env");
        app.user = app.user.clone().with("LARP_LINUX_CONFIG", &link.to_string_lossy());
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        fs::remove_file(&link).unwrap();
        point("two.env");
        app.put_old_switches_back();
        assert_eq!(text(&app, "two.env"), SHELL_REST);
        assert_eq!(text(&app, "chosen.env.old"), SHELL);
        assert_eq!(aside(&app), ["chosen.env"]);
        fs::remove_file(&link).unwrap();
        point("one.env");
        app.put_old_switches_back();
        assert_eq!(text(&app, "one.env"), SHELL);
        assert!(!is_there(&app, "chosen.env.old"));
    }

    #[test]
    fn a_backup_used_as_the_shell_profile_is_kept() {
        let mut app = played("old-sw-active-copy", Os::Linux, &[("launch.ini", "LARP_UMA=1\n")]);
        version(&mut app, "v1.4.1");
        assert!(app.leave_old_switches_out());
        let copy = app.places().env_file.with_file_name("launch.ini.old");
        let user = app.user.clone();
        app.user = user.clone().with("LARP_LINUX_CONFIG", &copy.to_string_lossy());
        app.reload_files();
        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini.old"), "LARP_UMA=1\n");
        assert_eq!(aside(&app), ["launch.ini"]);
        app.user = user;
        app.reload_files();
        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini"), "LARP_UMA=1\n");
        assert!(!copy.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_the_kept_copy_does_not_lose_its_target() {
        let mut app = both_aside("old-sw-link");
        let file = app.places().env_file;
        let copy = file.with_file_name("launch.ini.old");
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&copy, &file).unwrap();
        app.put_old_switches_back();
        assert!(file.is_symlink());
        assert_eq!(text(&app, "launch.ini"), TWO[0].1);
        assert_eq!(text(&app, "launch.ini.old"), TWO[0].1);
        assert!(app.notices.last().unwrap().text.contains("launch.ini.old"));
        assert_eq!(text(&app, "linux.env"), SHELL);
        assert!(!is_there(&app, "linux.env.old"));
    }

    #[test]
    fn an_edited_copy_cannot_supply_new_lines_or_be_deleted_as_original() {
        for edited in ["LARP_UMA = 0\n", ""] {
            let app = both_aside("old-sw-edited-copy");
            let at = app.places();
            let copy = at.env_file.with_file_name("launch.ini.old");
            fs::write(&copy, edited).unwrap();
            let mut app = again(&app);
            app.put_old_switches_back();
            assert_eq!(text(&app, "launch.ini"), "");
            assert_eq!(text(&app, "launch.ini.old"), edited);
            assert_eq!(text(&app, "linux.env"), SHELL);
            let last = app.notices.last().unwrap();
            assert!(last.kind == NoticeKind::Error && last.text.contains("launch.ini.old"));
            let app = again(&app);
            let pending = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
            assert_eq!(pending.len(), 1);
            assert!(!pending[0].applied);
            // Even two matching files cannot authorize cleanup of a changed copy.
            fs::write(&at.env_file, edited).unwrap();
            old_switches::drop_copies(pending, &at);
            assert_eq!(text(&app, "launch.ini.old"), edited);
        }
    }

    #[test]
    fn a_copy_that_is_gone_does_not_hold_up_the_other_file() {
        // The first file is back already.
        let mut app = both_aside("old-sw-gone");
        let at = |app: &App, name: &str| app.places().env_file.with_file_name(name);
        fs::rename(at(&app, "launch.ini.old"), at(&app, "launch.ini")).unwrap();
        app.put_old_switches_back();
        both_are_back(&app);
        // It is not, and its lines are nowhere: that is said, and the second comes back.
        let mut app = both_aside("old-sw-lost");
        fs::remove_file(at(&app, "launch.ini.old")).unwrap();
        app.put_old_switches_back();
        assert_eq!(text(&app, "linux.env"), SHELL);
        assert_eq!((aside(&app), aside(&again(&app))), (vec!["launch.ini".into()], vec!["launch.ini".into()]));
        let last = app.notices.last().unwrap();
        assert!(last.kind == NoticeKind::Error && last.text.contains("launch.ini.old is not there"), "{}", last.text);
    }

    #[test]
    fn a_way_back_that_cannot_be_noted_keeps_the_copies() {
        let mut app = played("old-sw-way-back", Os::Linux, &TWO);
        version(&mut app, "v1.4.1");
        failpoint::arm(&["write linux.env", "save old switches back"]);
        let done = app.leave_old_switches_out();
        failpoint::disarm();
        assert!(!done);
        assert_eq!((text(&app, "launch.ini"), text(&app, "linux.env")), (TWO[0].1.into(), SHELL.into()));
        assert!(is_there(&app, "launch.ini.old") && is_there(&app, "linux.env.old"));
        assert_eq!((aside(&app), aside(&again(&app))), (vec!["launch.ini".into(), "linux.env".into()], vec!["launch.ini".into(), "linux.env".into()]));
        let copies = &app.cfg.old_switches[app.switches_known().unwrap()].aside;
        assert!(copies.iter().all(|a| !a.applied));
        app.put_old_switches_back();
        assert_eq!(text(&app, "launch.ini"), TWO[0].1);
        assert_eq!(text(&app, "linux.env"), SHELL);
        assert!(is_there(&app, "launch.ini.old") && is_there(&app, "linux.env.old"));
    }

    #[test]
    fn switches_that_came_along_to_a_new_folder_are_from_the_version_before() {
        let mut app = played("old-sw-along", Os::Windows, &[("user.env", MINE)]);
        let (old, new) = (app.larp_root(), app.dirs.root.join("New"));
        fs::create_dir_all(new.join("bin")).unwrap();
        fs::write(new.join("bin/larp.exe"), "x").unwrap();
        fs::write(new.join("BUILD.txt"), "LarpCity v1.4.1 - Windows NVIDIA (FULL)\r\n").unwrap();
        let brought = app.use_larp_root_path(&new, Some((old.as_path(), None))).unwrap();
        assert!(brought.iter().any(|n| n == "user.env"), "{brought:?}");
        assert_eq!(named(&app).len(), 2);
    }
}
