// SPDX-License-Identifier: GPL-3.0-or-later
//! LARP's safe mode as the player meets it. When a run did not end cleanly LARP asks at
//! the next start whether to have mods, frame generation and full screen off, for that
//! run only, and says in its log what came of it. The launcher reads it there and tells
//! the player.
//!
//! LARP knows an unclean end by a marker file in its cache folder, written at each
//! start and removed at a clean end. STOP in the launcher ends the game at once, so it
//! leaves the marker too; that was the player's wish and no crash, and the launcher
//! takes the marker of that run away again.

use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

/// `MARKER_FILE` in LARP's `safe_mode.rs`.
const MARKER: &str = "safe-mode.marker";
const MARKER_HEADER: &str = "larp-safe-mode-marker=1";
const MAX_RUN_ID_BYTES: usize = 128;
/// The banner is printed before the game starts, so it is near the top of the log.
const HEAD: u64 = 128 * 1024;

/// How a run in safe mode came to be one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafeMode {
    /// The run before it did not end cleanly.
    AfterCrash,
    /// It was asked for: the setting, or the command line.
    Asked,
}

impl SafeMode {
    pub fn message(self) -> &'static str {
        match self {
            SafeMode::AfterCrash => {
                "LARP started in safe mode, because the run before did not end cleanly: no mods, no frame generation, and in a window. Your settings are unchanged and count again at the next start."
            }
            SafeMode::Asked => {
                "LARP started in safe mode, as asked for: no mods, no frame generation, and in a window. If you did not mean to, set Safe mode back to its default in Settings."
            }
        }
    }
}

/// Whether `path` was last written at or after `since`.
pub(super) fn written_since(path: &Path, since: SystemTime) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| t >= since)
}

/// What the log of the run started at `since` says about safe mode. A log that was not
/// written since then is the one of an earlier run, and says nothing.
pub fn of_run(play_log: &Path, since: SystemTime) -> Option<SafeMode> {
    if !written_since(play_log, since) {
        return None;
    }
    let mut head = Vec::new();
    std::fs::File::open(play_log)
        .ok()?
        .take(HEAD)
        .read_to_end(&mut head)
        .ok()?;
    let text = String::from_utf8_lossy(&head);
    let heading = |line: &str| line.contains("SAFE MODE") && line.contains("crash-recovery overrides");
    let mut lines = text.split_inclusive('\n');
    lines.find(|line| heading(line))?;
    // A benchmark writes stdout and stderr to one file. At info level both
    // carry the heading. Wait for a complete line after the last copy.
    let reason = lines.find(|line| !heading(line)).filter(|l| l.ends_with('\n'))?;
    Some(if reason.contains("(crash marker)") {
        SafeMode::AfterCrash
    } else {
        SafeMode::Asked
    })
}

fn is_valid_run_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_RUN_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// Extracts `run=<id>` from a version-1 `safe-mode.marker`, mirroring LARP's
/// `parse_marker` rules (single valid `run=` field under the v1 header).
pub fn marker_run_id(text: &str) -> Option<&str> {
    let mut lines = text.lines();
    if lines.next()? != MARKER_HEADER {
        return None;
    }
    let mut run_id = None;
    for line in lines.filter(|line| !line.is_empty()) {
        let (key, value) = line.split_once('=')?;
        if key == "run" {
            if run_id.is_some() || !is_valid_run_id(value) {
                return None;
            }
            run_id = Some(value);
        }
    }
    run_id
}

/// After STOP on a benchmark run: acquires `safe-mode.marker.lock` without
/// waiting (when present) and deletes `safe-mode.marker` only if its `run=<id>`
/// matches `expected_run_id`. A marker from another run, a locked marker, or an
/// older marker without `run=` is left untouched.
pub fn forget_stopped_run_by_id(cache: &Path, expected_run_id: &str) -> bool {
    if !is_valid_run_id(expected_run_id) {
        return false;
    }
    let lock_path = cache.join(format!("{MARKER}.lock"));
    let _lock = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(false)
        .open(&lock_path)
    {
        Ok(file) => match file.try_lock() {
            Ok(()) => Some(file),
            Err(_) => return false,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return false,
    };
    let marker = cache.join(MARKER);
    let Ok(text) = std::fs::read_to_string(&marker) else {
        return false;
    };
    marker_run_id(&text) == Some(expected_run_id) && std::fs::remove_file(&marker).is_ok()
}

/// After STOP: removes the marker that the stopped run left. One from before `since`
/// is of an earlier run that did end badly, and stays. Returns whether it was removed.
pub fn forget_stopped_run(cache: &Path, since: SystemTime) -> bool {
    let marker = cache.join(MARKER);
    written_since(&marker, since) && std::fs::remove_file(&marker).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ziputil::temp_dir;
    use std::time::{Duration, UNIX_EPOCH};

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn reads_the_banner_of_this_run_only() {
        let dir = temp_dir("safe-mode");
        let log = dir.join("play.log");
        let now = SystemTime::now();
        assert_eq!(of_run(&log, now), None);
        std::fs::write(&log, "larp build v9\nos demo\n").unwrap();
        assert_eq!(of_run(&log, now - 5 * SECOND), None);
        let crash = "larp build v9\r\nSAFE MODE: crash-recovery overrides for this run only\r\n  reason                        the previous run of this executable ended without a clean exit (crash marker)\r\n";
        for cut in [crash.find("  reason").unwrap(), crash.len() - 5] {
            std::fs::write(&log, &crash[..cut]).unwrap();
            assert_eq!(of_run(&log, now - 5 * SECOND), None, "still being written");
        }
        std::fs::write(&log, crash).unwrap();
        assert_eq!(of_run(&log, now - 5 * SECOND), Some(SafeMode::AfterCrash));
        assert_eq!(of_run(&log, now + 60 * SECOND), None, "the log of an earlier run");
        let title = "SAFE MODE: crash-recovery overrides for this run only";
        let both = format!("{title}\r\nINFO larp::safe_mode: {title}\r\n  reason  (crash marker)\r\n");
        for cut in [both.find("  reason").unwrap(), both.len() - 3] {
            std::fs::write(&log, &both[..cut]).unwrap();
            assert_eq!(of_run(&log, now - 5 * SECOND), None, "still being written");
        }
        std::fs::write(&log, both).unwrap();
        assert_eq!(of_run(&log, now - 5 * SECOND), Some(SafeMode::AfterCrash));
        std::fs::write(
            &log,
            "SAFE MODE (strict): crash-recovery overrides for this run only\n  LARP_NO_MODS=1  no mods\n",
        )
        .unwrap();
        assert_eq!(of_run(&log, now - 5 * SECOND), Some(SafeMode::Asked));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_the_marker_of_the_stopped_run_is_removed() {
        let dir = temp_dir("marker");
        let now = SystemTime::now();
        assert!(!forget_stopped_run(&dir, now - 5 * SECOND), "there is none");
        std::fs::write(dir.join(MARKER), "x").unwrap();
        assert!(!forget_stopped_run(&dir, now + 60 * SECOND));
        assert!(dir.join(MARKER).is_file());
        assert!(forget_stopped_run(&dir, now - 5 * SECOND));
        assert!(!dir.join(MARKER).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_of_an_earlier_run_in_the_same_second_is_not_of_this_run() {
        let dir = temp_dir("marker-second");
        let (marker, log) = (dir.join(MARKER), dir.join("play.log"));
        let write = |path: &Path, text: &str, at: SystemTime| {
            std::fs::write(path, text).unwrap();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(at).unwrap();
        };
        let banner = "SAFE MODE: crash-recovery overrides for this run only\n  reason  (crash marker)\n";
        let second = UNIX_EPOCH + 1_700_000_000 * SECOND;
        let began = second + Duration::from_millis(600);
        // The run before crashed in the second in which this one began.
        let before = second + Duration::from_millis(200);
        write(&marker, "x", before);
        write(&log, banner, before);
        assert!(!forget_stopped_run(&dir, began));
        assert!(marker.is_file(), "the sign of the earlier crash stays");
        assert_eq!(of_run(&log, began), None);
        // This run writes them later in that second.
        let after = second + Duration::from_millis(900);
        write(&marker, "x", after);
        write(&log, banner, after);
        assert_eq!(of_run(&log, began), Some(SafeMode::AfterCrash));
        assert!(forget_stopped_run(&dir, began));
        assert!(!marker.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stopped_benchmark_only_removes_its_own_unlocked_run_id_marker() {
        let dir = temp_dir("marker-run-id");
        let marker = dir.join(MARKER);
        let lock_path = dir.join(format!("{MARKER}.lock"));
        let text = |run_id: &str| {
            format!("larp-safe-mode-marker=1\npath=C:\\Game\\title.exe\nsize=1\nmodified=none\nrun={run_id}\n")
        };

        // Run B replaced A's marker with a newer run id before A cleaned up.
        std::fs::write(&marker, text("bench-b")).unwrap();
        assert!(!forget_stopped_run_by_id(&dir, "bench-a"));
        assert!(marker.is_file(), "another run's marker must stay");

        // Older format without run= and duplicate/malformed run= are left untouched.
        for raw in [
            "larp-safe-mode-marker=1\npath=C:\\Game\\title.exe\nsize=1\nmodified=none\n".to_owned(),
            format!("{}run=bench-a\n", text("bench-a")),
            "x".to_owned(),
        ] {
            std::fs::write(&marker, raw).unwrap();
            assert!(!forget_stopped_run_by_id(&dir, "bench-a"));
            assert!(marker.is_file());
        }

        // A live lock blocks deletion even when run= matches.
        std::fs::write(&marker, text("bench-a")).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        lock.try_lock().unwrap();
        assert!(!forget_stopped_run_by_id(&dir, "bench-a"));
        assert!(marker.is_file(), "locked marker must stay");
        drop(lock);

        // Once unlocked and matching, A's marker is removed.
        assert!(forget_stopped_run_by_id(&dir, "bench-a"));
        assert!(!marker.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
