//! A save error has one line in the existing timed overlay. Keep the
//! Windows code visible even if a long system message needs shortening.

use super::*;
use larp_core::i18n;
use std::io;

const COLUMNS: usize = 92;
const GAP: usize = 2;

fn line(folder: &Path, reason: &str) -> (String, String) {
    line_with(folder, reason, |path| i18n::format("menu.saves.check", &[&path]))
}

fn line_with(folder: &Path, reason: &str, check: impl Fn(&str) -> String) -> (String, String) {
    use crate::settings::{fit_control_text, shorten_tail};
    let path = folder.to_string_lossy().replace(['\n', '\r', '\t'], " ");
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    // Keep the profile ID and saves suffix. Give the rest to the reason
    // first so a long translated label cannot cut a quota in half.
    const MIN_PATH: usize = "...00000000\\saves".len();
    const MAX_PATH: usize = 35;
    let available = COLUMNS.saturating_sub(i18n::display_width(&check("")) + GAP);
    let width = available.saturating_sub(i18n::display_width(&reason)).clamp(MIN_PATH, MAX_PATH);
    let label = check(&shorten_tail(&path, width));
    let room = COLUMNS.saturating_sub(i18n::display_width(&label) + GAP);
    (label, fit_control_text(&reason, room))
}

fn show(dir: &Path, reason: &str) {
    // Keep the profile path instead of the generated user and service IDs.
    // Lock order from disk operations: SAVES, then the title snapshot.
    // The snapshot lock is released before entering the overlay.
    let saves = runtime::title().saves();
    let folder = if dir.starts_with(&saves) { &saves } else { dir };
    let (label, value) = line(folder, reason);
    larp_gpu::overlay::note(&label, &value, None);
}

fn explanation(e: &io::Error) -> String {
    if let Some(code) = e.raw_os_error() {
        let full = e.to_string();
        let message = full.strip_suffix(&format!(" (os error {code})")).unwrap_or(&full);
        use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
        if matches!(code as u32, ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) {
            return format!("{code} · {} · {message}", i18n::text("menu.saves.locked"));
        }
        return format!("{code} · {message}");
    }
    let key = match e.kind() {
        io::ErrorKind::StorageFull => "menu.saves.disk",
        io::ErrorKind::InvalidData => "menu.saves.damaged",
        _ => "menu.saves.unavailable",
    };
    i18n::text(key).to_owned()
}

/// Show the folder and the system message for a failed I/O operation.
pub(super) fn error(dir: &Path, e: &io::Error) {
    show(dir, &explanation(e));
}

/// A local reason has no Windows error. Keep the same wording in every
/// caller and log each kind only once, even if the title keeps polling.
pub(super) fn issue(dir: &Path, hr: HRESULT) -> HRESULT {
    use std::sync::Once;
    static QUOTA_FULL: Once = Once::new();
    static DISK: Once = Once::new();
    static SIZE: Once = Once::new();
    static NAME: Once = Once::new();
    static BLOCK: Once = Once::new();
    static OTHER: Once = Once::new();
    let (key, once) = match hr {
        QUOTA_EXCEEDED => ("menu.saves.quota", &QUOTA_FULL),
        OUT_OF_LOCAL_STORAGE => ("menu.saves.disk", &DISK),
        UPDATE_TOO_BIG => ("menu.saves.size", &SIZE),
        INVALID_CONTAINER_NAME => ("menu.saves.name", &NAME),
        E_INVALIDARG => ("menu.saves.block", &BLOCK),
        _ => ("menu.saves.unavailable", &OTHER),
    };
    once.call_once(|| {
        tracing::warn!(dir = %dir.display(), reason = key, hresult = %format_args!("{hr:#010x}"),
            "game save: check the save folder or retry (said once)");
    });
    let reason = match hr {
        UPDATE_TOO_BIG => i18n::format(key, &[&(MAX_UPDATE >> 20)]),
        QUOTA_EXCEEDED => i18n::format(key, &[&(QUOTA >> 20)]),
        _ => i18n::text(key).to_owned(),
    };
    show(dir, &reason);
    hr
}

/// The separate persistent volume cannot grant a space prompt.
pub(super) fn local_space(dir: &Path) {
    show(dir, i18n::text("menu.saves.local"));
}

/// The title or the reader could not obtain its buffer.
pub(super) fn memory(dir: &Path) {
    show(dir, i18n::text("menu.saves.memory"));
}

/// Only a failed registration reaches here as a negative status.
pub(super) fn registered(hr: HRESULT) -> HRESULT {
    if hr < 0 {
        issue(&runtime::title().saves(), hr);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_leave_room_for_localized_limits_and_retry_advice() {
        let folder = Path::new(r"D:\a very long directory under the profile\7952987A\saves");
        for (tag, _) in i18n::languages() {
            let text = |key| i18n::lookup_for(tag, key).expect("save message in the catalog");
            for key in [
                "menu.saves.quota", "menu.saves.size", "menu.saves.memory", "menu.saves.unavailable",
                "menu.saves.block", "menu.saves.damaged", "menu.saves.name", "menu.saves.disk", "menu.saves.local",
            ] {
                let limit = if key == "menu.saves.size" { "16" } else { "256" };
                let reason = text(key).replace("{0}", limit);
                let (label, value) = line_with(folder, &reason, |path| {
                    text("menu.saves.check").replace("{0}", path)
                });
                assert_eq!(value, reason, "{tag} {key}");
                assert!(label.contains(r"7952987A\saves"), "{tag} {key}");
                assert!(i18n::display_width(&label) + GAP + i18n::display_width(&value) <= COLUMNS);
            }
        }
    }

    #[test]
    fn one_line_keeps_the_folder_windows_code_and_system_reason() {
        let folder = Path::new(r"D:\data\7952987A\saves");
        for code in [5, 32, 112, 206] {
            let e = io::Error::from_raw_os_error(code);
            let (label, reason) = line(folder, &explanation(&e));
            assert!(label.contains(r"7952987A\saves"));
            assert!(reason.starts_with(&format!("{code} · ")));
            let text = e.to_string();
            let start: String = text.trim().chars().take(4).collect();
            assert!(reason.contains(start.trim()));
        }
        let long = format!("{}\\saves", "文".repeat(300));
        let (label, reason) = line(Path::new(&long), &format!("32\r\n{}", "文".repeat(300)));
        assert!(label.ends_with("saves"));
        assert!(reason.starts_with("32 "));
        assert!(!reason.contains(['\r', '\n']));
        assert!(i18n::display_width(&label) + GAP + i18n::display_width(&reason) <= COLUMNS);
    }
}
