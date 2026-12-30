// SPDX-License-Identifier: GPL-3.0-or-later
//! `LARP_*` switches that a player's own files still set from before another version of
//! LARP. An update leaves these files alone, and a switch that helped one version can
//! hurt the next. Home names them once for each version, and can put them aside: the
//! file is kept whole under another name, and only their lines leave it.
//!
//! Folders stay where they are (saves and caches are found by them), and so does what
//! the Settings page shows and sets.

use super::inifile::{Dialect, KeyValueFile, shell_assignments};
use super::own_folder::same_folder as same_target;
use super::settings_schema::{Setting, Target};
use super::{Os, failpoint, larp, releases};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// How many files are remembered.
const REMEMBERED: usize = 20;
/// The log's first line names the version; the rest is not read.
const HEAD: u64 = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    pub file: PathBuf,
    pub key: String,
    pub value: String,
    // Two shell variables can both expand to an empty string in the launcher.
    // Removal also takes earlier assignments hidden by the last one.
    #[serde(default)]
    assignments: String,
}

fn assignments(text: &KeyValueFile, key: &str) -> String {
    let mut hash = Sha256::new();
    for line in text.lines_of(key) {
        hash.update(line.text().as_bytes());
    }
    super::download::hex(&hash.finalize())
}

/// Switches that were put aside.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aside {
    pub file: PathBuf,
    // A link can be redirected to a different profile, even to the copy itself.
    #[serde(default)]
    target: PathBuf,
    /// The whole file as it was.
    pub copy: PathBuf,
    // A copy edited or replaced since the removal is for manual recovery only.
    #[serde(default)]
    original_sha256: String,
    pub keys: Vec<String>,
    /// A successful removal was recorded and no restore has been attempted.
    /// A false note is for manual recovery only.
    #[serde(default)]
    pub applied: bool,
}

fn checksum(bytes: &[u8]) -> String {
    super::download::hex(&Sha256::digest(bytes))
}

impl Aside {
    fn original(&self) -> Result<Option<String>, String> {
        let unverified = || format!(
            "The launcher cannot verify the original in {}. It left {} alone. Review the copy by hand.",
            self.copy.display(),
            self.file.display()
        );
        if self.copy.is_symlink() {
            return Err(unverified());
        }
        let copy = load(&self.copy)?;
        if copy.as_ref().is_some_and(|s| checksum(s.as_bytes()) != self.original_sha256) {
            return Err(unverified());
        }
        Ok(copy)
    }

    fn still_here(&self) -> bool {
        destination(&self.file).is_ok_and(|path| path == self.target)
    }

    /// Two Linux profiles can share launch.ini. Only the current profile
    /// tells us how to read a file and when it is safe to restore a line.
    pub(crate) fn restore_dialect(&self, at: &larp::Places, os: Os) -> Result<Dialect, String> {
        dialect_of(&self.file, at, os).filter(|_| {
            self.still_here() && !live_file(&self.copy, at)
        }).ok_or_else(|| {
            format!(
                "The launcher cannot safely restore {} in this profile. Switch back to the original profile. The copy is in {}.",
                self.file.display(),
                self.copy.display()
            )
        })
    }
}

/// What is known of the player's files that belong to one Larp folder. On Linux all Larp
/// folders share them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    /// The file the launcher writes switches to.
    pub file: PathBuf,
    /// The version of LARP that was in use last.
    pub version: String,
    /// What was set when that version came.
    pub before: Vec<Switch>,
    /// The versions Home need not mention it for any more.
    pub answered: Vec<String>,
    pub aside: Vec<Aside>,
}

impl Seen {
    pub fn new(file: &Path, version: &str) -> Seen {
        Seen {
            file: file.to_owned(),
            version: version.to_owned(),
            ..Seen::default()
        }
    }

    pub fn answer(&mut self) {
        self.before.clear();
        if !self.answered.iter().any(|v| releases::same_release(v, &self.version)) {
            self.answered.push(self.version.clone());
        }
    }
}

/// The player's files with switches, and how they are read. `user.ps1` is a program, so
/// it is none of them.
fn files(at: &larp::Places, os: Os) -> Vec<(PathBuf, Dialect)> {
    // LARP_LINUX_CONFIG can name launch.ini itself, also through a link.
    // Treating a sourced file as INI would bypass the shell dependency check.
    if let Some(path) = &at.linux_env
        && same_target(path, &at.env_file)
    {
        return Vec::new();
    }
    let shell = at.linux_env.clone().map(|path| (path, Dialect::Shell));
    [(at.env_file.clone(), larp::env_dialect(os))]
        .into_iter()
        .chain(shell)
        .collect()
}

fn dialect_of(file: &Path, at: &larp::Places, os: Os) -> Option<Dialect> {
    let all = files(at, os).into_iter();
    all.filter(|(path, _)| path == file).map(|(_, d)| d).next()
}

/// Whether a line says where something is, and not how the game runs.
fn names_a_place(key: &str, value: &str) -> bool {
    key.starts_with("LARP_LINUX_")
        || (matches!(key, "LARP_SHADER_REPLACE" | "LARP_STREAMLINE_LOG") && value.trim() != "0")
        || (key == "LARP_BINDINGS_INI"
            && !matches!(value.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
        || (key == "LARP_ZONE_TRACE" && !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "" | "1" | "on" | "true" | "yes" | "0" | "off" | "false" | "no"
        ))
        || matches!(
            key,
            "LARP_AFTERMATH" | "LARP_CAPTURE" | "LARP_CENSUS_OUT" | "LARP_CONTROLS_INI"
                | "LARP_DXIL" | "LARP_EMIT_DUMP" | "LARP_INPUT_SCRIPT" | "LARP_KEYMAP_FILE"
                | "LARP_MFG_UNLOCKER_DLL" | "LARP_SHADER_NAMES" | "LARP_SHADER_SAVE" | "LARP_XMA_DUMP"
        )
        || ["_DIR", "_PATH", "_HOME", "_EXE"].iter().any(|end| key.ends_with(end))
        || value.contains(['/', '\\'])
}

/// The switches the player's files set now. A file that cannot be read says nothing.
pub fn read(at: &larp::Places, os: Os) -> Vec<Switch> {
    let mut found = Vec::new();
    for (file, dialect) in files(at, os) {
        let Ok(text) = KeyValueFile::load(&file, dialect) else {
            continue;
        };
        for (key, value) in values(&text, dialect) {
            // Windows folds variable names. Keep the original spelling for the editor.
            let upper = (dialect == Dialect::Env).then(|| key.to_ascii_uppercase());
            let name = upper.as_deref().unwrap_or(&key);
            // The Settings page shows what is in the file it writes, not what linux.env has.
            let shown = dialect != Dialect::Shell
                && Setting::by_key(name).is_some_and(|s| s.target == Target::Env);
            if key.starts_with("LARP_")
                && !matches!(name, "LARP_LANGUAGE" | "LARP_GAME_LANGUAGE")
                && !shown
                && !names_a_place(name, &value)
            {
                let file = file.clone();
                let assignments = assignments(&text, &key);
                found.push(Switch { file, key, value, assignments });
            }
        }
    }
    found
}

fn values(text: &KeyValueFile, dialect: Dialect) -> Vec<(String, String)> {
    if dialect == Dialect::Shell {
        shell_assignments(&text.to_string(), &|_| None).into_iter().collect()
    } else {
        let keys = text.keys();
        // Removing one spelling must not expose an older Windows override.
        keys.iter().filter_map(|key| {
            if dialect == Dialect::Env
                && keys.iter().any(|other| other != key && other.eq_ignore_ascii_case(key))
            {
                return None;
            }
            text.get(key).map(|value| (key.clone(), value))
        }).collect()
    }
}

/// The version of LARP that wrote `play_log`.
fn ran_last(play_log: &Path) -> Option<String> {
    let mut head = Vec::new();
    let log = std::fs::File::open(play_log).ok()?;
    log.take(HEAD).read_to_end(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head);
    let mut words = text.lines().next()?.split_whitespace();
    (words.next()? == "larp" && words.next()? == "build")
        .then(|| words.next().map(str::to_owned))
        .flatten()
}

/// Takes in that `version` is in use now. Returns whether anything was noted.
pub fn note(all: &mut Vec<Seen>, at: &larp::Places, os: Os, version: &str) -> bool {
    let known = all.iter().position(|s| s.file == at.env_file);
    let updated = match known {
        Some(i) if all[i].version == version => return false,
        Some(i) => releases::differ(&all[i].version, version),
        None => ran_last(&at.play_log).is_some_and(|ran| releases::differ(&ran, version)),
    };
    let mut seen = match known {
        Some(i) => all.remove(i),
        None => Seen::new(&at.env_file, version),
    };
    seen.version = version.to_owned();
    if updated {
        seen.before = if seen.answered.iter().any(|v| releases::same_release(v, version)) {
            Vec::new()
        } else {
            read(at, os)
        };
    }
    all.insert(0, seen);
    // A pending undo must survive even a long run of other installations.
    let mut recent = 0;
    all.retain(|seen| {
        recent += 1;
        recent <= REMEMBERED || !seen.aside.is_empty()
    });
    true
}

/// The switches from before that are still set as they were.
pub fn still_set(seen: &Seen, at: &larp::Places, os: Os) -> Vec<Switch> {
    if seen.before.is_empty() {
        return Vec::new();
    }
    let now = read(at, os);
    seen.before.iter().filter(|s| now.contains(s)).cloned().collect()
}

/// Whether the lines of `switches` can leave `file` without changing what else it does.
pub fn can_leave(file: &Path, switches: &[Switch], at: &larp::Places, os: Os) -> bool {
    dialect_of(file, at, os).is_some_and(|dialect| {
        KeyValueFile::load(file, dialect).is_ok_and(|text| text.can_lose(&keys_in(file, switches)))
    })
}

fn keys_in(file: &Path, switches: &[Switch]) -> Vec<String> {
    let here = switches.iter().filter(|s| s.file == file);
    here.map(|s| s.key.clone()).collect()
}

// A player can select a backup as the current shell profile.
fn live_file(path: &Path, at: &larp::Places) -> bool {
    same_target(path, &at.env_file)
        || at.linux_env.as_ref().is_some_and(|shell| same_target(path, shell))
}

/// Keeps every file of `switches` whole under a free name beside it. The files themselves
/// are not changed yet.
pub fn keep_copies(switches: &[Switch], at: &larp::Places, os: Os) -> Result<Vec<Aside>, String> {
    let mut kept: Vec<Aside> = Vec::new();
    for switch in switches {
        if kept.iter().any(|a| a.file == switch.file) {
            continue;
        }
        let Some(dialect) = dialect_of(&switch.file, at, os) else {
            drop_copies(&kept, at);
            return Err(changed(&switch.file));
        };
        match copy_beside(&switch.file, switches, dialect, at) {
            Ok(aside) => kept.push(aside),
            Err(e) => {
                drop_copies(&kept, at);
                return Err(format!("Could not keep a copy of {}: {e}.", switch.file.display()));
            }
        }
    }
    Ok(kept)
}

/// A file the launcher never changed can also have been edited during rollback.
pub(crate) fn matches_copy(aside: &Aside, at: &larp::Places) -> bool {
    if !aside.still_here() || live_file(&aside.copy, at) {
        return false;
    }
    let Ok(Some(copy)) = aside.original() else {
        return false;
    };
    // A player can point the live name at the backup. Deleting it would
    // then leave a dangling link even though the two reads matched.
    fs::read_to_string(&aside.file).is_ok_and(|now| now == copy)
        && !same_target(&aside.file, &aside.copy)
}

/// Takes the copies away, once the files are as they were.
pub fn drop_copies(kept: &[Aside], at: &larp::Places) {
    for aside in kept {
        if matches_copy(aside, at) {
            let _ = fs::remove_file(&aside.copy);
        }
    }
}

// Do not give a private shell file broader permissions through either the
// backup or the replacement. A restored missing file starts out private.
fn create_beside(path: &Path, _source: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mode = match fs::metadata(_source) {
            Ok(meta) => meta.permissions().mode() & 0o777,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0o600,
            Err(e) => return Err(e),
        };
        options.mode(mode);
    }
    options.write(true).create_new(true).open(path)
}

fn copy_beside(
    file: &Path,
    switches: &[Switch],
    dialect: Dialect,
    at: &larp::Places,
) -> std::io::Result<Aside> {
    let target = fs::canonicalize(file)?;
    let original = fs::read_to_string(&target)?;
    // Home may have seen an older value or a simpler shell file. Check the
    // very text that goes into the copy.
    let text = KeyValueFile::parse(&original, dialect);
    let now = values(&text, dialect);
    let mut selected = switches.iter().filter(|s| s.file == file);
    let keys = keys_in(file, switches);
    if !text.can_lose(&keys)
        || !selected.all(|s| {
            now.iter().any(|(k, v)| k == &s.key && v == &s.value)
                && assignments(&text, &s.key) == s.assignments
        })
    {
        return Err(std::io::Error::other("the file changed meanwhile"));
    }
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    for n in 1..100 {
        let end = if n == 1 { String::new() } else { format!(".{n}") };
        let copy = file.with_file_name(format!("{name}.old{end}"));
        if live_file(&copy, at) {
            continue;
        }
        let mut out = match create_beside(&copy, &target) {
            Ok(out) => out,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        return failpoint::check("keep", &name)
            .and_then(|_| out.write_all(original.as_bytes()))
            .and_then(|_| out.sync_all())
            .inspect_err(|_| {
                let _ = fs::remove_file(&copy);
            })
            .map(|_| Aside {
                file: file.to_owned(),
                target,
                copy,
                original_sha256: checksum(original.as_bytes()),
                keys,
                applied: false,
            });
    }
    Err(std::io::Error::other("too many copies are there already"))
}

fn load(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Could not read {}: {e}.", path.display())),
    }
}

fn changed(file: &Path) -> String {
    format!("{} changed meanwhile, so the launcher left it alone.", file.display())
}

// A missing regular file can come back at the original location. Never
// replace a dangling link or follow a parent directory to a new profile.
fn destination(file: &Path) -> std::io::Result<PathBuf> {
    match fs::canonicalize(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !file.is_symlink() => {
            let Some(name) = file.file_name() else { return Err(e) };
            let parent = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            Ok(fs::canonicalize(parent)?.join(name))
        }
        result => result,
    }
}

/// Write beside the link's target so that the link itself stays in place.
fn save(aside: &Aside, before: Option<&str>, kept: &str, text: &KeyValueFile) -> Result<(), String> {
    save_with(aside, before, kept, |out| out.write_all(text.to_string().as_bytes()))
}

fn save_with(
    aside: &Aside,
    before: Option<&str>,
    kept: &str,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> Result<(), String> {
    let file = &aside.file;
    let error = |e| format!("Could not write {}: {e}.", file.display());
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    failpoint::check("write", &name).map_err(error)?;
    if !aside.still_here() || same_target(file, &aside.copy) {
        return Err(changed(file));
    }
    let path = &aside.target;
    let tmp = path.with_extension(format!("launcher-switches-{}.tmp", std::process::id()));
    let mut out = create_beside(&tmp, path).map_err(error)?;
    let result = write(&mut out).and_then(|_| out.sync_all());
    drop(out);
    let swap = || {
        // Both stripping and undo must leave a later edit alone. Compare
        // again after the replacement is complete, just before the rename.
        if load(&aside.copy)?.as_deref() != Some(kept)
            || !aside.still_here()
            || load(file)?.as_deref() != before
        {
            return Err(changed(file));
        }
        fs::rename(&tmp, path).map_err(error)
    };
    result.map_err(error).and_then(|_| swap()).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Takes the lines out only if the whole file is still the one that was kept.
pub fn take_out(aside: &Aside, at: &larp::Places, os: Os) -> Result<(), String> {
    let dialect = dialect_of(&aside.file, at, os).ok_or_else(|| changed(&aside.file))?;
    let kept = aside.original()?.ok_or_else(|| format!("{} is not there any more.", aside.copy.display()))?;
    if load(&aside.file)?.as_deref() != Some(kept.as_str()) {
        return Err(changed(&aside.file));
    }
    let mut text = KeyValueFile::parse(&kept, dialect);
    for key in &aside.keys {
        text.remove(key);
    }
    save(aside, Some(&kept), &kept, &text)
}

/// How the lines came back.
#[derive(Debug, PartialEq, Eq)]
pub enum Back {
    /// The file is byte for byte what it was. The copy can go ([`drop_copies`]), but only
    /// once nothing says any more that the lines are in it.
    Whole,
    /// The player has changed the file since: that stays, and so does the copy, and these
    /// switches were set anew.
    Among(Vec<String>),
}

/// Puts the lines back, using confirmation from before the caller disarmed automatic restore.
pub fn put_back(aside: &Aside, at: &larp::Places, os: Os) -> Result<Back, String> {
    if !aside.applied {
        return Err(format!(
            "The launcher cannot confirm that {} still needs restoration; it leaves this file alone. Review the kept copy {} by hand.",
            aside.file.display(),
            aside.copy.display()
        ));
    }
    let dialect = aside.restore_dialect(at, os)?;
    let before = load(&aside.file)?;
    let mut now = KeyValueFile::parse(before.as_deref().unwrap_or_default(), dialect);
    let current = |text: &KeyValueFile, key: &str| match dialect {
        Dialect::Env => text.get_ignore_case(key),
        _ => text.get(key),
    };
    let Some(copy) = aside.original()? else {
        if aside.keys.iter().all(|key| current(&now, key).is_some()) {
            return Ok(Back::Whole);
        }
        return Err(format!("{} is not there any more.", aside.copy.display()));
    };
    let kept = KeyValueFile::parse(&copy, dialect);
    let mut without = kept.clone();
    for key in &aside.keys {
        without.remove(key);
    }
    if now == kept && same_target(&aside.file, &aside.copy) {
        return Ok(Back::Among(Vec::new()));
    }
    if now == without || now == kept {
        if now != kept {
            save(aside, before.as_deref(), &copy, &kept)?;
        }
        return Ok(Back::Whole);
    }
    // Putting an assignment back can change a new line that reads it.
    let missing: Vec<_> = aside.keys.iter().filter(|key| current(&now, key).is_none()).cloned().collect();
    if !now.can_lose(&missing) || !kept.can_reinsert(&missing) {
        return Err(format!(
            "{} was changed since, so the launcher leaves it alone. The lines are in {}.",
            aside.file.display(),
            aside.copy.display()
        ));
    }
    let mut newer = Vec::new();
    for key in &aside.keys {
        match current(&now, key) {
            None => now.put_lines(key, &kept.lines_of(key)),
            Some(value) if kept.get(key).as_ref() != Some(&value) => newer.push(key.clone()),
            Some(_) => {}
        }
    }
    if !missing.is_empty() {
        save(aside, before.as_deref(), &copy, &now)?;
    }
    Ok(Back::Among(newer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ziputil::temp_dir;

    #[test]
    fn a_note_without_confirmation_is_not_proof_of_a_write() {
        let data = r#"{"file":"user.env","copy":"user.env.old","keys":["LARP_UMA"]}"#;
        let aside: Aside = serde_json::from_str(data).unwrap();
        assert!(!aside.applied);
    }

    #[test]
    fn an_edit_while_writing_the_replacement_stops_the_swap() {
        let dir = temp_dir("old-sw-swap");
        let kept = "LARP_UMA=1\r\n# mine\r\n";
        let aside = Aside {
            file: dir.join("user.env"),
            target: destination(&dir.join("user.env")).unwrap(),
            copy: dir.join("user.env.old"),
            original_sha256: checksum(kept.as_bytes()),
            keys: vec!["LARP_UMA".into()],
            applied: false,
        };
        let without = "# mine\r\n";
        let edited = "LARP_UMA=0\r\n# mine\r\n";
        fs::write(&aside.copy, kept).unwrap();
        for (before, after) in [(kept, without), (without, kept)] {
            fs::write(&aside.file, before).unwrap();
            let result = save_with(&aside, Some(before), kept, |out| {
                out.write_all(after.as_bytes())?;
                fs::write(&aside.file, edited)
            });
            assert!(result.unwrap_err().contains("changed meanwhile"));
            assert_eq!(fs::read_to_string(&aside.file).unwrap(), edited);
            assert_eq!(fs::read_to_string(&aside.copy).unwrap(), kept);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 2, "no temporary file left");

            // The same write with no edit must reach the rename.
            fs::write(&aside.file, before).unwrap();
            save(&aside, Some(before), kept, &KeyValueFile::parse(after, Dialect::Env)).unwrap();
            assert_eq!(fs::read_to_string(&aside.file).unwrap(), after);
        }
    }
}
