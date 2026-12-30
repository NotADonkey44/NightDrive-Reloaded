//! Photo mode's pictures as files on the PC: which folder, which name, and
//! the note that says so. `larp_gpu::photo` takes and writes the picture;
//! the title's side of the call is `super::display`.

use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};

use larp_core::i18n::text;
use larp_gpu::photo::{Shot, Why};

use super::xgameruntime::{HRESULT, NOT_SUPPORTED};

/// The folder in the player's Pictures.
const FOLDER: &str = "LarpCity";
/// What a disk must have free for a photo: more than any of ours takes.
const ROOM: u64 = 64 << 20;
/// What a photo's file has behind its name until the picture is in it.
const UNFINISHED: &str = ".part";
/// Photos of one second that get a name of their own.
const MOST_NAMES: u32 = 99;

/// Why the title is told that no photo is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// `LARP_PHOTO_SAVE` is off.
    Off,
    /// Earlier photos are not done yet.
    TooSoon,
    DiskFull,
    /// No folder takes a new file.
    NoFile,
}

impl Refusal {
    /// The capture area's own codes, as the console answers.
    pub(super) fn hresult(self) -> HRESULT {
        (match self {
            Self::Off => return NOT_SUPPORTED,
            Self::TooSoon => 0x8232_3025_u32,
            Self::DiskFull => 0x8232_3002,
            Self::NoFile => 0x8232_300a,
        }) as i32
    }
}

/// A folder photos may go to, and the message that tells the player where it is.
struct Place {
    folder: PathBuf,
    said: &'static str,
}

/// Has the next picture shown saved as a photo: the name it gets, without
/// its ending. Does not wait for the picture.
pub(super) fn take() -> Result<String, Refusal> {
    if !switched_on(std::env::var_os("LARP_PHOTO_SAVE").as_deref()) {
        return Err(Refusal::Off);
    }
    if larp_gpu::photo::busy() {
        return Err(Refusal::TooSoon);
    }
    take_in(&places(), &stem(), ROOM, larp_gpu::photo::ask, larp_gpu::overlay::note)
}

/// `LARP_PHOTO_SAVE`, on unless it is an off word.
fn switched_on(value: Option<&OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_PHOTO_SAVE", value).unwrap_or(true)
}

/// [`take`] with a file named after `stem` in the first of `places` that
/// takes one and has `room` free, given to `ask`; `note` shows the player
/// what became of it.
fn take_in(
    places: &[Place],
    stem: &str,
    room: u64,
    ask: impl FnOnce(Shot) -> Result<(), Shot>,
    note: fn(&str, &str, Option<&str>),
) -> Result<String, Refusal> {
    let mut why = Refusal::NoFile;
    for place in places {
        let New { file, part, path } = match new_file(&place.folder, stem, room) {
            Ok(made) => made,
            Err(e) => {
                // The system's words for the error name no folder.
                tracing::warn!(place = place.said, error = %e, "photo: no file can be made here");
                if Why::of(&e) == Why::DiskFull {
                    why = Refusal::DiskFull;
                }
                continue;
            }
        };
        let name = |of: Option<&OsStr>| of.unwrap_or_default().to_string_lossy().into_owned();
        let (id, shown) = (name(path.file_stem()), name(path.file_name()));
        let said = place.said;
        let shot = Shot::new(file, part, path, move |how| match how {
            Ok(()) => {
                tracing::info!(file = shown, "photo: saved");
                saved(note, text(said), &shown);
            }
            Err(why) => {
                tracing::warn!(file = shown, ?why, "photo: not saved");
                note(text("overlay.photo.failed"), text(reason(why == Why::DiskFull)), None);
            }
        });
        return match ask(shot) {
            Ok(()) => Ok(id),
            Err(shot) => {
                shot.withdraw();
                Err(Refusal::TooSoon)
            }
        };
    }
    note(text("overlay.photo.failed"), text(reason(why == Refusal::DiskFull)), None);
    Err(why)
}

// Show the folder and name together. A help string adds a second row.
fn saved(note: impl FnOnce(&str, &str, Option<&str>), folder: &str, file: &str) {
    note(text("overlay.photo.saved"), &format!("{folder}/{file}"), None);
}

fn reason(disk_full: bool) -> &'static str {
    if disk_full { "overlay.photo.disk_full" } else { "overlay.photo.see_log" }
}

/// The player's Pictures, wherever Windows keeps them, then the layer's data
/// folder for the title.
fn places() -> Vec<Place> {
    let pictures = pictures().map(|p| Place { folder: p.join(FOLDER), said: "overlay.photo.in_pictures" });
    let data = Place {
        folder: crate::runtime::title().storage.with_file_name("photos"),
        said: "overlay.photo.in_data",
    };
    pictures.into_iter().chain([data]).collect()
}

fn pictures() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Pictures, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};
    // SAFETY: a plain query; the text it returns ends in a NUL and is ours to free.
    unsafe {
        // Not verified: a folder that is gone is made again with ours in it.
        let path = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DONT_VERIFY, None).ok()?;
        let folder = std::ffi::OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        (!folder.is_empty()).then(|| folder.into())
    }
}

/// A photo's name now: `LarpCity <date> <time>`, local time.
fn stem() -> String {
    let mut now = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: a plain query into a structure of ours.
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut now) };
    stem_at([now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond])
}

fn stem_at([year, month, day, hour, minute, second]: [u16; 6]) -> String {
    format!("{FOLDER} {year:04}-{month:02}-{day:02} {hour:02}-{minute:02}-{second:02}")
}

/// A photo's new, empty file.
struct New {
    file: File,
    /// Where it is now, and the name it gets with the picture in it.
    part: PathBuf,
    path: PathBuf,
}

/// Makes the file for `<stem>.png` in `folder`, or for `<stem> (2).png` and so
/// on where that is taken, with [`UNFINISHED`] behind its name: a file that is
/// there is never opened.
fn new_file(folder: &Path, stem: &str, room: u64) -> std::io::Result<New> {
    use std::io::ErrorKind;
    std::fs::create_dir_all(folder)?;
    if super::storage::disk_free(folder).is_some_and(|free| free < room) {
        return Err(ErrorKind::StorageFull.into());
    }
    for n in 1..=MOST_NAMES {
        let name = if n == 1 { format!("{stem}.png") } else { format!("{stem} ({n}).png") };
        let (part, path) = (folder.join(format!("{name}{UNFINISHED}")), folder.join(name));
        if path.exists() {
            continue;
        }
        match File::options().write(true).create_new(true).open(&part) {
            // Another photo of this name may have been finished in between.
            Ok(file) if path.exists() => {
                drop(file);
                std::fs::remove_file(&part)?;
            }
            Ok(file) => return Ok(New { file, part, path }),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A folder of this test's own, empty.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("larp-photos-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn place(&self, sub: &str) -> Place {
            Place { folder: self.0.join(sub), said: "overlay.photo.in_pictures" }
        }

        fn names(&self, sub: &str) -> Vec<String> {
            let mut names: Vec<_> = std::fs::read_dir(self.0.join(sub))
                .map(|dir| dir.map(|e| e.unwrap().file_name().into_string().unwrap()).collect())
                .unwrap_or_default();
            names.sort();
            names
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn silent(_: &str, _: &str, _: Option<&str>) {}

    #[test]
    fn a_photo_is_named_after_the_time_and_never_takes_a_file_that_is_there() {
        let stem = stem_at([2026, 2, 3, 4, 5, 6]);
        assert_eq!(stem, "LarpCity 2026-02-03 04-05-06");
        let dir = Dir::new("names");
        // The folder is not there yet.
        let New { file, part, path: first } = new_file(&dir.0.join("new"), &stem, 0).unwrap();
        assert_eq!(dir.names("new"), ["LarpCity 2026-02-03 04-05-06.png.part"]);
        drop(file);
        std::fs::rename(part, &first).unwrap();
        std::fs::write(&first, b"the first").unwrap();
        for _ in 0..2 {
            new_file(&dir.0.join("new"), &stem, 0).unwrap();
        }
        assert_eq!(
            dir.names("new"),
            [
                "LarpCity 2026-02-03 04-05-06 (2).png.part",
                "LarpCity 2026-02-03 04-05-06 (3).png.part",
                "LarpCity 2026-02-03 04-05-06.png"
            ]
        );
        assert_eq!(std::fs::read(&first).unwrap(), b"the first");
        for _ in 3..MOST_NAMES {
            new_file(&dir.0.join("new"), &stem, 0).unwrap();
        }
        assert!(new_file(&dir.0.join("new"), &stem, 0).is_err(), "no name is left");
    }

    #[test]
    fn the_first_folder_that_takes_a_file_gets_it() {
        let dir = Dir::new("places");
        // A file stands where the first folder should be.
        std::fs::write(dir.0.join("blocked"), b"").unwrap();
        let places = [dir.place("blocked"), dir.place("data")];
        let kept = Mutex::new(None);
        let id = take_in(
            &places,
            "a",
            0,
            |shot| {
                *kept.lock().unwrap() = Some(shot);
                Ok(())
            },
            silent,
        );
        assert_eq!(id, Ok("a".to_owned()));
        assert_eq!(dir.names("data"), ["a.png.part"], "no picture yet");
        // The title is told the name the file really has.
        let second = take_in(
            &places,
            "a",
            0,
            |shot| {
                std::mem::forget(shot);
                Ok(())
            },
            silent,
        );
        assert_eq!(second, Ok("a (2)".to_owned()));
    }

    #[test]
    fn each_refusal_leaves_no_file_and_has_its_own_code() {
        let dir = Dir::new("refusals");
        std::fs::write(dir.0.join("blocked"), b"").unwrap();
        let never = |_: Shot| -> Result<(), Shot> { panic!("a photo was asked for") };
        assert_eq!(take_in(&[dir.place("blocked")], "a", 0, never, silent), Err(Refusal::NoFile));
        assert_eq!(take_in(&[], "a", 0, never, silent), Err(Refusal::NoFile));
        // No disk has this much free.
        assert_eq!(take_in(&[dir.place("full")], "a", u64::MAX, never, silent), Err(Refusal::DiskFull));
        // A full disk is said also where the other folder fails otherwise.
        let both = [dir.place("full"), dir.place("blocked")];
        assert_eq!(take_in(&both, "a", u64::MAX, never, silent), Err(Refusal::DiskFull));
        assert_eq!(take_in(&[dir.place("busy")], "a", 0, Err, silent), Err(Refusal::TooSoon));
        assert_eq!((dir.names("full"), dir.names("busy")), (vec![], vec![]));

        let all = [Refusal::Off, Refusal::TooSoon, Refusal::DiskFull, Refusal::NoFile];
        let codes: std::collections::BTreeSet<_> = all.iter().map(|r| r.hresult()).collect();
        assert_eq!(codes.len(), all.len());
        assert!(codes.iter().all(|&hr| hr < 0), "a failure each: {codes:x?}");
    }

    #[test]
    fn a_saved_photo_names_its_folder_and_file_on_one_line() {
        let mut shown = false;
        saved(
            |what, value, help| {
                shown = true;
                assert_eq!(what, text("overlay.photo.saved"));
                assert_eq!(value, "Pictures/LarpCity/a (2).png");
                assert!(help.is_none());
            },
            "Pictures/LarpCity",
            "a (2).png",
        );
        assert!(shown);
    }

    #[test]
    fn the_player_is_told_the_name_or_the_reason() {
        static NOTES: Mutex<Vec<[String; 2]>> = Mutex::new(Vec::new());
        fn note(what: &str, value: &str, _: Option<&str>) {
            NOTES.lock().unwrap().push([what.to_owned(), value.to_owned()]);
        }
        let dir = Dir::new("notes");
        // The shot is dropped without a picture.
        let lost = |shot: Shot| {
            drop(shot);
            Ok(())
        };
        assert!(take_in(&[dir.place("lost")], "a", 0, lost, note).is_ok());
        assert_eq!(dir.names("lost"), Vec::<String>::new(), "an empty file is not left behind");
        assert!(take_in(&[dir.place("full")], "a", u64::MAX, Err, note).is_err());
        let failed = text("overlay.photo.failed");
        let want = [[failed, text("overlay.photo.see_log")], [failed, text("overlay.photo.disk_full")]];
        assert_eq!(*NOTES.lock().unwrap(), want.map(|n| n.map(str::to_owned)));
        for key in ["saved", "failed", "in_pictures", "in_data", "disk_full", "see_log"] {
            let key = format!("overlay.photo.{key}");
            assert_ne!(text(&key), key, "no message");
        }
    }

    #[test]
    fn photos_are_saved_unless_the_switch_is_an_off_word() {
        for on in [None, Some(""), Some("1"), Some("on")] {
            assert!(switched_on(on.map(OsStr::new)), "{on:?}");
        }
        for off in ["0", " 0 ", "off", "false", "no"] {
            assert!(!switched_on(Some(OsStr::new(off))), "{off:?}");
        }
        assert_eq!(Refusal::Off.hresult(), NOT_SUPPORTED);
    }
}
