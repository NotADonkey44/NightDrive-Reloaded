//! The drive a folder is on: its letter, its free space, and whether it is a
//! hard disk. Read without administrator rights and without writing to it.

use std::path::Path;

/// How a drive stores its data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    /// No moving parts.
    Ssd,
    /// Turning disks: Windows says that reaching for data takes time.
    HardDisk,
}

/// The drive that holds a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    /// Windows' own name of the volume, to tell two folders on one drive from
    /// two drives. Never a folder's path.
    pub id: String,
    /// Its letter, upper-case ASCII; `None` for a volume that has none.
    pub letter: Option<u8>,
    /// Free space for this user, in bytes.
    pub free: Option<u64>,
    /// `None` when Windows does not say (a network drive, some USB cases).
    pub kind: Option<DriveKind>,
}

/// The drive that holds `path`, links followed; for a folder that is not
/// there yet, the one its nearest parent is on. `None` when no part of it can
/// be found.
#[cfg(windows)]
pub fn drive_of_path(path: &Path) -> Option<Drive> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    };
    let there = path.ancestors().find_map(|p| std::fs::canonicalize(p).ok())?;
    let wide = wide(&there)?;
    // A volume's root is never longer than the path on it.
    let mut root = vec![0u16; wide.len() + 1];
    // SAFETY: `wide` is NUL-terminated and `root` writable for the length given.
    if unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return None;
    }
    let root_text = text(&root);
    let mut free = 0u64;
    // SAFETY: `root` was NUL-terminated by the call above and `free` is a
    // writable u64; the other outputs are optional and null.
    let known = unsafe {
        GetDiskFreeSpaceExW(root.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    } != 0;
    // `\\?\Volume{...}\` is at most 50 characters with its end.
    let mut volume = [0u16; 64];
    // SAFETY: `root` is NUL-terminated and ends in a backslash, as
    // `GetVolumePathNameW` gives it; `volume` is writable for its length.
    let named = unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), volume.as_mut_ptr(), volume.len() as u32)
    } != 0;
    let volume = named.then(|| text(&volume));
    Some(Drive {
        kind: volume.as_deref().and_then(kind_of_volume),
        letter: letter_of_root(&root_text),
        free: known.then_some(free),
        id: volume.unwrap_or(root_text),
    })
}

/// The drive that holds a folder: not read outside Windows.
#[cfg(not(windows))]
pub fn drive_of_path(_path: &Path) -> Option<Drive> {
    None
}

/// The letter of a volume's root (`D:\` or `\\?\D:\`); a volume mounted in a
/// folder (`D:\disks\two\`) has none of its own.
#[cfg(any(windows, test))]
fn letter_of_root(root: &str) -> Option<u8> {
    let root = root.strip_prefix(r"\\?\").unwrap_or(root);
    match root.as_bytes() {
        [letter, b':'] | [letter, b':', b'\\'] if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

#[cfg(windows)]
fn wide(path: &Path) -> Option<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return None;
    }
    wide.push(0);
    Some(wide)
}

/// The text before the first NUL.
#[cfg(windows)]
fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

/// Whether the volume named `\\?\Volume{...}\` is on a hard disk: Windows'
/// "seek penalty", asked with a handle that can neither read nor write, so no
/// administrator rights are needed.
#[cfg(windows)]
fn kind_of_volume(volume: &str) -> Option<DriveKind> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
        STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
    };
    // Without the backslash at the end: the volume itself, not its root folder.
    let name = wide(Path::new(volume.trim_end_matches('\\')))?;
    // SAFETY: `name` is NUL-terminated; no security attributes, no template.
    let device = unsafe {
        CreateFileW(
            name.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if device == INVALID_HANDLE_VALUE {
        return None;
    }
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    // SAFETY: plain data where all-zero is valid.
    let mut answer: DEVICE_SEEK_PENALTY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let mut returned = 0u32;
    // SAFETY: `device` is the open handle; `query` and `answer` are of the
    // sizes given and outlive the call, which is not overlapped.
    let ok = unsafe {
        DeviceIoControl(
            device,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast(),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            (&raw mut answer).cast(),
            size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: opened above and closed once.
    unsafe { CloseHandle(device) };
    if ok == 0 || (returned as usize) < size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() {
        return None;
    }
    Some(if answer.IncursSeekPenalty { DriveKind::HardDisk } else { DriveKind::Ssd })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_is_only_given_to_a_drive_root() {
        assert_eq!(letter_of_root(r"d:\"), Some(b'D'));
        assert_eq!(letter_of_root(r"\\?\C:\"), Some(b'C'));
        assert_eq!(letter_of_root("E:"), Some(b'E'));
        for other in [r"D:\disks\two\", r"\\?\UNC\server\share\", r"\\server\share\", "", "1:\\"] {
            assert_eq!(letter_of_root(other), None, "{other}");
        }
    }

    /// Whatever drives this machine has, two folders on one of them are on one
    /// drive, and a folder that is not there yet is on its parent's.
    #[test]
    fn folders_on_one_drive_are_told_to_be_on_one() {
        let here = std::env::temp_dir();
        let Some(drive) = drive_of_path(&here) else {
            assert!(cfg!(not(windows)), "the temp folder's drive is found on Windows");
            return;
        };
        let missing = here.join("larp-pccheck-not-there").join("deeper");
        assert_eq!(drive_of_path(&missing).map(|d| d.id), Some(drive.id.clone()));
        assert!(!drive.id.is_empty() && drive.free.is_some(), "{drive:?}");
    }
}
