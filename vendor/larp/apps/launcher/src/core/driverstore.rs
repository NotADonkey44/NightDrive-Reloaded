// SPDX-License-Identifier: GPL-3.0-or-later
//! The graphics driver's own store of compiled shaders, and the emptying of it.
//!
//! The driver keeps there what it made of the shaders it was given, beside LARP's own
//! cache, and nothing in it says which version of a program an entry is from. AMD's reads
//! all it has for a program when that starts.
//!
//! - NVIDIA: `%LOCALAPPDATA%\NVIDIA\DXCache`, one store for every program, and `nv-dxcache`
//!   in LARP's cache folder where `larp.exe nv-profile --isolate-dxcache` has moved LARP's.
//! - AMD: the files of `%LOCALAPPDATA%\AMD\DxcCache` that are named by `larp.exe`.
//!
//! Only files with the names these drivers give, directly in these folders, count and go.
//! A folder reached through a link is left alone, and so is a link in it. A path can lead
//! somewhere else a moment after it was looked at, so nothing is deleted by its path: Windows
//! says of the opened folder and of each opened file where it really is, and what goes is that
//! opened file ([`opened`]).
//!
//! AMD's files belong to each other. They are only touched if the folder could be read whole,
//! and all are opened and marked before the first is let go of. If one cannot be marked, the
//! marks are taken back. Windows can refuse that: such a file is neither called kept nor
//! deleted ([`Emptied::uncertain`]). NVIDIA's are each for themselves, so those that were seen
//! go also where the folder could not be read whole, and the player is told of that.
//!
//! Before the first file of a driver goes, the game's cache folder gets the word of it
//! (`larp_recommend::driver_store`). Whether the game runs is looked at before each file, and
//! before AMD's as a whole. One that starts after that look is not kept out; a file that it has
//! open by then cannot be opened alone, and stays.

use super::download::CANCELLED;
use super::userenv::UserEnv;
use super::{Os, failpoint};
use larp_recommend::driver_store;
use opened::{Folder, Taken};
use std::fs::{self, DirEntry};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

mod opened;

const PROGRAM: &str = "larp.exe";

/// Whose store a folder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    /// Of every program, or only of LARP where it was moved for it.
    Nvidia { only_ours: bool },
    /// The part of it that is LARP's.
    Amd,
}

impl Driver {
    /// Whether the driver gives such a name to a file that may go.
    fn names(self, file: &str) -> bool {
        let file = file.to_ascii_lowercase();
        match self {
            Driver::Nvidia { .. } => file
                .strip_suffix(".nvph")
                .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())),
            Driver::Amd => driver_store::amd_file_of(&file, PROGRAM),
        }
    }

    /// The driver whose store the game takes this for.
    fn told_as(self) -> driver_store::Driver {
        match self {
            Driver::Nvidia { .. } => driver_store::Driver::Nvidia,
            Driver::Amd => driver_store::Driver::Amd,
        }
    }

    /// Whether its files belong to each other, or are each for themselves.
    fn together(self) -> bool {
        self == Driver::Amd
    }

    /// `files` as they go.
    fn groups(self, files: Vec<Entry>) -> Vec<Vec<Entry>> {
        if self.together() {
            vec![files]
        } else {
            files.into_iter().map(|file| vec![file]).collect()
        }
    }

    pub fn line(self) -> &'static str {
        match self {
            Driver::Nvidia { only_ours: false } => "Kept by the NVIDIA driver for all games",
            Driver::Nvidia { only_ours: true } => "Kept by the NVIDIA driver for LARP",
            Driver::Amd => "Kept by the AMD driver for LARP",
        }
    }
}

/// A file's name and size.
type Entry = (String, u64);

/// A folder a driver may have.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    driver: Driver,
    dir: PathBuf,
}

impl Place {
    /// The driver's files in it with their sizes, in name order, and whether that is known to
    /// be all of them.
    fn files(&self, folder: &Folder) -> (Vec<Entry>, bool) {
        let mut files = Vec::new();
        let Ok(entries) = failpoint::check("driver list", "folder").and_then(|()| folder.entries()) else {
            return (files, false);
        };
        let mut whole = true;
        for entry in entries {
            let Ok(entry) = entry else {
                // (The next one can be the same error again.)
                whole = false;
                break;
            };
            match self.file(&entry) {
                Ok(file) => files.extend(file),
                Err(_) => whole = false,
            }
        }
        files.sort();
        (files, whole)
    }

    /// `entry`, if it is a file of the driver's.
    fn file(&self, entry: &DirEntry) -> io::Result<Option<Entry>> {
        let name = entry.file_name().into_string().map_err(|_| io::ErrorKind::InvalidData)?;
        if !self.driver.names(&name) {
            return Ok(None);
        }
        // Refill counts any suffix under the program hash. For deletion we
        // only know the numbered parts. Leave the set alone on any other form.
        if self.driver.together() {
            let mut parts = name.split('.');
            if !matches!((parts.next(), parts.next(), parts.next(), parts.next()),
                (Some(_), Some(n), Some(_), None) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        failpoint::check("driver entry", &name)?;
        // The type is that of the entry itself: a link to a file is not one.
        if !entry.file_type()?.is_file() {
            // A link or folder in a member's place makes the AMD set incomplete.
            if self.driver.together() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(None);
        }
        Ok(Some((name, entry.metadata()?.len())))
    }
}

/// Whether nothing is at `path`, as far as Windows says.
fn is_gone(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// Where the drivers of this PC keep their stores.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stores {
    places: Vec<Place>,
    /// LARP's cache folder, where the game looks for the word.
    cache: PathBuf,
}

/// One store that has files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Store {
    pub driver: Driver,
    pub dir: PathBuf,
    pub bytes: u64,
}

/// What became of the drivers' files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Emptied {
    /// The size of those that are gone.
    pub bytes: u64,
    /// Files that are gone.
    pub deleted: usize,
    /// Files that stay: another program has them open, or Windows does not let them go.
    pub kept: usize,
    /// Files that may be there or not: the mark could not be taken back, or something is still
    /// seen in a file's place after it was let go of.
    pub uncertain: usize,
    pub unread: Vec<Unread>,
    /// Why it stopped before the end.
    pub ended: Option<String>,
}

/// A folder that could not be read whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unread {
    pub driver: Driver,
    pub dir: PathBuf,
    /// Files seen in it that stay for that reason.
    pub stay: usize,
}

impl Stores {
    /// `cache`: LARP's cache folder.
    pub fn of(user: &UserEnv, os: Os, cache: &Path) -> Self {
        if os != Os::Windows {
            return Self::default();
        }
        let mut places = Vec::new();
        if let Some(local) = user.get("LOCALAPPDATA").map(PathBuf::from).filter(|local| local.is_absolute()) {
            places.push(Place {
                driver: Driver::Nvidia { only_ours: false },
                dir: local.join("NVIDIA").join("DXCache"),
            });
            places.push(Place { driver: Driver::Amd, dir: local.join("AMD").join("DxcCache") });
        }
        places.push(Place {
            driver: Driver::Nvidia { only_ours: true },
            dir: cache.join("nv-dxcache"),
        });
        Self { places, cache: cache.to_owned() }
    }

    pub fn count(&self) -> Vec<Store> {
        self.places
            .iter()
            .filter_map(|place| {
                let (files, _) = place.files(&Folder::open(&place.dir)?);
                (!files.is_empty()).then(|| Store {
                    driver: place.driver,
                    dir: place.dir.clone(),
                    bytes: files.iter().map(|f| f.1).sum(),
                })
            })
            .collect()
    }

    /// Deletes the drivers' files in the stores that were confirmed, and in no other.
    /// Their size may have changed since: other programs write to them. `free` is asked and
    /// `cancel` heard before each file, or before the files that go together: an error from
    /// `free` (the game was started) stops there, and what went before it is still said.
    pub fn empty(
        &self,
        confirmed: &[Store],
        free: &dyn Fn() -> Result<(), String>,
        progress: &dyn Fn(u64, u64),
        cancel: &AtomicBool,
    ) -> Emptied {
        let mut emptied = Emptied::default();
        let mut found: Vec<(Driver, Folder, Vec<Entry>)> = Vec::new();
        for place in &self.places {
            if !confirmed.iter().any(|c| (c.driver, &c.dir) == (place.driver, &place.dir)) {
                continue;
            }
            let folder = Folder::open(&place.dir);
            let (files, whole) = match &folder {
                Some(folder) => place.files(folder),
                None => (Vec::new(), is_gone(&place.dir)),
            };
            let all_stay = !whole && place.driver.together();
            if !whole {
                emptied.unread.push(Unread {
                    driver: place.driver,
                    dir: place.dir.clone(),
                    stay: if all_stay { files.len() } else { 0 },
                });
            }
            if let Some(folder) = folder.filter(|_| !all_stay) {
                found.push((place.driver, folder, files));
            }
        }
        let total: u64 = found.iter().flat_map(|(_, _, files)| files).map(|f| f.1).sum();
        let mut passed = 0;
        let mut told = Vec::new();
        for (driver, folder, files) in found {
            for group in driver.groups(files).into_iter().filter(|group| !group.is_empty()) {
                if cancel.load(Ordering::Relaxed) {
                    emptied.ended = Some(CANCELLED.to_owned());
                    return emptied;
                }
                // An earlier store can have taken a long time. Do not take
                // just the old subset if the AMD group changed meanwhile.
                if driver.together() {
                    let place = Place { driver, dir: folder.path().to_owned() };
                    let (now, whole) = place.files(&folder);
                    if !whole || now != group {
                        emptied.unread.push(Unread { driver, dir: place.dir, stay: now.len() });
                        continue;
                    }
                }
                let taken: Option<Vec<Taken>> = group.iter().map(|(name, _)| folder.take(name).ok()).collect();
                let stopped = || cancel.load(Ordering::Relaxed).then(|| CANCELLED.to_owned());
                emptied.ended = free().err().or_else(stopped);
                if emptied.ended.is_some() {
                    return emptied;
                }
                passed += group.iter().map(|f| f.1).sum::<u64>();
                match taken {
                    Some(taken) => {
                        let files = group.into_iter().zip(taken).collect();
                        self.let_go(driver.told_as(), &folder, files, &mut told, &mut emptied);
                        if emptied.ended.is_some() {
                            return emptied;
                        }
                    }
                    None => emptied.kept += group.len(),
                }
                progress(passed, total);
            }
        }
        emptied
    }

    /// Deletes `files` of `folder` if each of them can be marked for it, and says in `emptied`
    /// what became of them. The word of it is left before the first store of a driver loses
    /// anything (`told`: those it was left for).
    fn let_go(
        &self,
        driver: driver_store::Driver,
        folder: &Folder,
        files: Vec<(Entry, Taken)>,
        told: &mut Vec<driver_store::Driver>,
        emptied: &mut Emptied,
    ) {
        // Even a failed mark can cost a file if Windows refuses the rollback.
        // Publish before marking, with the cache itself held just like a store.
        if !told.contains(&driver) {
            let notify = || -> io::Result<()> {
                if is_gone(&self.cache) {
                    return Ok(()); // No refill record exists yet.
                }
                let _cache = Folder::open(&self.cache).ok_or(io::ErrorKind::InvalidInput)?;
                driver_store::tell_emptied(&self.cache, driver)
            };
            if let Err(e) = notify() {
                emptied.ended = Some(format!(
                    "Stopped, because the game could not be told of it in {}: {e}.",
                    self.cache.display()
                ));
                emptied.kept += files.len();
                return;
            }
            told.push(driver);
        }
        let marked = files.iter().take_while(|((name, _), file)| {
            failpoint::check("driver mark", name).and_then(|()| file.goes(true)).is_ok()
        }).count();
        if marked != files.len() {
            let stays = |((name, _), file): &&(Entry, Taken)| {
                failpoint::check("driver keep", name).and_then(|()| file.goes(false)).is_ok()
            };
            let back = files[..marked].iter().filter(stays).count();
            emptied.uncertain += marked - back;
            emptied.kept += files.len() - marked + back;
            return;
        }
        for ((name, bytes), file) in files {
            drop(file);
            if failpoint::check("driver gone", &name).is_ok() && is_gone(&folder.path().join(&name)) {
                emptied.deleted += 1;
                emptied.bytes += bytes;
            } else {
                emptied.uncertain += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::disk::tests::link;
    use super::super::ziputil::temp_dir;
    use super::*;

    const ONE: &str = "0002a9db001caae5.nvph";
    const TWO: &str = "0002A9DB001CAAE6.NVPH";

    fn put(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7u8; bytes]).unwrap();
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    struct Pc {
        home: PathBuf,
        cache: PathBuf,
        nvidia: PathBuf,
        amd: PathBuf,
        moved: PathBuf,
        stores: Stores,
    }

    fn pc(name: &str) -> Pc {
        let home = temp_dir(name);
        let local = home.join("AppData").join("Local");
        let cache = home.join("Larp").join("cache");
        let stores = Stores::of(&UserEnv::sandbox(&home), Os::Windows, &cache);
        Pc {
            nvidia: local.join("NVIDIA").join("DXCache"),
            amd: local.join("AMD").join("DxcCache"),
            moved: cache.join("nv-dxcache"),
            cache,
            home,
            stores,
        }
    }

    /// So many bytes in so many files are gone, and so many files stay.
    fn went(bytes: u64, deleted: usize, kept: usize) -> Emptied {
        Emptied { bytes, deleted, kept, ..Default::default() }
    }

    fn empty(stores: &Stores, confirmed: &[Store]) -> Emptied {
        stores.empty(confirmed, &|| Ok(()), &|_, _| {}, &AtomicBool::new(false))
    }

    #[test]
    fn amd_names_its_files_by_the_program() {
        // Worked out apart from this code.
        assert!(Driver::Amd.names("66eda424.0.parc") && Driver::Amd.names(&"66eda424.1.parc".to_uppercase()));
        for other in ["66eda4240.0.parc", "66eda424parc", "66eda424.0.bin", "12345678.0.parc", ".parc"] {
            assert!(!Driver::Amd.names(other), "{other}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn only_the_drivers_own_files_are_counted_and_go() {
        let pc = pc("driver-store");
        put(&pc.nvidia.join(ONE), 100);
        put(&pc.nvidia.join(TWO), 20);
        put(&pc.amd.join("66eda424.0.parc"), 3);
        put(&pc.moved.join(ONE), 7);
        let stay = [
            pc.nvidia.join("notes.txt"),
            pc.nvidia.join("mine.nvph"),
            pc.nvidia.join("0002a9db.nvph"),
            pc.nvidia.join("my-own-shaders-1.nvph"),
            pc.nvidia.join("deeper").join(ONE),
            pc.nvidia.with_file_name("GLCache").join(ONE),
            pc.amd.join("12345678.0.parc"),
            pc.amd.join(ONE),
            pc.moved.with_file_name("pipelines").join(ONE),
            pc.moved.with_file_name(ONE),
        ];
        for file in &stay {
            put(file, 1000);
        }
        let found = pc.stores.count();
        let of: Vec<(Driver, u64)> = found.iter().map(|s| (s.driver, s.bytes)).collect();
        assert_eq!(
            of,
            [
                (Driver::Nvidia { only_ours: false }, 120),
                (Driver::Amd, 3),
                (Driver::Nvidia { only_ours: true }, 7)
            ]
        );
        assert_eq!(empty(&pc.stores, &found), went(130, 4, 0));
        assert_eq!(pc.stores.count(), []);
        for file in &stay {
            assert!(file.is_file(), "{}", file.display());
        }
        fs::remove_dir_all(pc.home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_store_that_was_not_confirmed_stays() {
        let pc = pc("driver-store-new");
        put(&pc.nvidia.join(ONE), 100);
        let found = pc.stores.count();
        put(&pc.amd.join("66eda424.0.parc"), 3);
        assert_eq!(empty(&pc.stores, &found), went(100, 1, 0));
        assert!(pc.amd.join("66eda424.0.parc").is_file());
        assert_eq!(empty(&pc.stores, &[]), Emptied::default());
        assert!(pc.amd.join("66eda424.0.parc").is_file());
        fs::remove_dir_all(pc.home).unwrap();
    }

    #[test]
    fn nothing_goes_while_the_game_runs_or_after_it_was_stopped() {
        let pc = pc("driver-store-running");
        put(&pc.nvidia.join(ONE), 100);
        let found = pc.stores.count();
        let runs = || Err("The game is open.".to_owned());
        let ended = |why: &str| Emptied { ended: Some(why.to_owned()), ..Default::default() };
        let refused = pc.stores.empty(&found, &runs, &|_, _| {}, &AtomicBool::new(false));
        assert_eq!(refused, ended("The game is open."));
        let stopped = pc.stores.empty(&found, &|| Ok(()), &|_, _| {}, &AtomicBool::new(true));
        assert_eq!(stopped, ended(CANCELLED));
        assert_eq!(pc.stores.count(), found);
        fs::remove_dir_all(pc.home).unwrap();
    }

    #[test]
    fn other_systems_and_a_player_without_the_folder_have_no_store() {
        let pc = pc("driver-store-none");
        put(&pc.nvidia.join(ONE), 100);
        let cache = pc.home.join("Larp").join("cache");
        assert_eq!(Stores::of(&UserEnv::sandbox(&pc.home), Os::Linux, &cache), Stores::default());
        for local in ["", "Local"] {
            let user = UserEnv::sandbox(&pc.home).with("LOCALAPPDATA", local);
            assert_eq!(Stores::of(&user, Os::Windows, &cache).count(), [], "{local:?}");
        }
        fs::remove_dir_all(pc.home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn open_files_stay_and_amds_go_together_or_not_at_all() {
        use std::os::windows::fs::OpenOptionsExt;
        let pc = pc("driver-store-open");
        let amd = [pc.amd.join("66eda424.0.parc"), pc.amd.join("66eda424.1.parc")];
        for file in [&pc.nvidia.join(ONE), &pc.nvidia.join(TWO), &amd[0], &amd[1]] {
            put(file, 10);
        }
        let open = |file: &Path| fs::OpenOptions::new().read(true).share_mode(3).open(file).unwrap();
        let held = [open(&pc.nvidia.join(ONE)), open(&amd[1])];
        assert_eq!(empty(&pc.stores, &pc.stores.count()), went(10, 1, 3));
        assert!(pc.nvidia.join(ONE).is_file() && !pc.nvidia.join(TWO).exists());
        assert!(amd.iter().all(|file| file.is_file()));
        drop(held);
        assert_eq!(empty(&pc.stores, &pc.stores.count()), went(30, 3, 0));
        fs::remove_dir_all(pc.home).unwrap();
    }

    /// An error on the folder or on one entry. AMD's files then all stay, also those that were
    /// seen; of NVIDIA's go those that were.
    #[cfg(windows)]
    #[test]
    fn a_folder_that_was_not_read_whole_keeps_amds_files_and_is_named() {
        let nvidia = Driver::Nvidia { only_ours: false };
        for (fails, unread, deleted) in [
            ("driver entry 66eda424.1.parc", vec![(Driver::Amd, 1)], [true, true, false, false]),
            (&*format!("driver entry {ONE}"), vec![(nvidia, 0)], [false, true, true, true]),
            ("driver list folder", vec![(nvidia, 0), (Driver::Amd, 0)], [false; 4]),
        ] {
            let pc = pc("driver-store-unread");
            let files = [
                pc.nvidia.join(ONE),
                pc.nvidia.join(TWO),
                pc.amd.join("66eda424.0.parc"),
                pc.amd.join("66eda424.1.parc"),
            ];
            for file in &files {
                put(file, 10);
            }
            let found = pc.stores.count();
            failpoint::arm(&[fails]);
            let done = empty(&pc.stores, &found);
            failpoint::disarm();
            assert_eq!(done.unread.iter().map(|u| (u.driver, u.stay)).collect::<Vec<_>>(), unread, "{fails}");
            assert_eq!([0, 1, 2, 3].map(|i| !files[i].exists()), deleted, "{fails}");
            let gone = deleted.iter().filter(|gone| **gone).count();
            assert_eq!(Emptied { unread: vec![], ..done }, went(10 * gone as u64, gone, 0), "{fails}");
            fs::remove_dir_all(pc.home).unwrap();
        }
    }

    /// The mark stays on a file that is then closed: it does go, and must not be called kept.
    #[cfg(windows)]
    #[test]
    fn a_mark_that_cannot_be_taken_back_is_not_called_kept() {
        let pc = pc("driver-store-uncertain");
        let amd = ["66eda424.0.parc", "66eda424.1.parc", "66eda424.2.parc"].map(|name| pc.amd.join(name));
        for file in &amd {
            put(file, 10);
        }
        fs::create_dir_all(&pc.cache).unwrap();
        let found = pc.stores.count();
        failpoint::arm(&["driver mark 66eda424.2.parc", "driver keep 66eda424.0.parc"]);
        let done = empty(&pc.stores, &found);
        failpoint::disarm();
        assert_eq!(done, Emptied { kept: 2, uncertain: 1, ..Default::default() });
        assert_eq!([0, 1, 2].map(|i| amd[i].exists()), [false, true, true]);
        assert_ne!(word(&pc, driver_store::Driver::Amd), 0, "rollback lost a file");
        // Something is still seen in the place of one that was let go of.
        failpoint::arm(&["driver gone 66eda424.1.parc"]);
        let done = empty(&pc.stores, &pc.stores.count());
        failpoint::disarm();
        assert_eq!(done, Emptied { uncertain: 1, ..went(10, 1, 0) });
        fs::remove_dir_all(pc.home).unwrap();
    }

    /// What the game would read of `driver` in its cache folder; 0 before the first word.
    #[cfg(windows)]
    fn word(pc: &Pc, driver: driver_store::Driver) -> u64 {
        driver_store::last_emptied(&pc.cache, driver).unwrap()
    }

    /// The read-only second file is refused before any mark.
    #[cfg(windows)]
    #[test]
    fn amds_all_stay_if_one_cannot_be_deleted() {
        let pc = pc("driver-store-half");
        fs::create_dir_all(&pc.cache).unwrap();
        let amd = ["66eda424.0.parc", "66eda424.1.parc", "66eda424.2.parc"].map(|name| pc.amd.join(name));
        for file in &amd {
            put(file, 10);
        }
        let read_only = |on| {
            let mut may = fs::metadata(&amd[1]).unwrap().permissions();
            may.set_readonly(on);
            fs::set_permissions(&amd[1], may).unwrap();
        };
        read_only(true);
        assert_eq!(empty(&pc.stores, &pc.stores.count()), went(0, 0, 3));
        assert!(amd.iter().all(|file| file.is_file()));
        assert_eq!(word(&pc, driver_store::Driver::Amd), 0, "the game is not told of what did not happen");
        read_only(false);
        // Exercise a real first mark and its rollback as well as preflight.
        failpoint::arm(&["driver mark 66eda424.1.parc"]);
        let rolled_back = empty(&pc.stores, &pc.stores.count());
        failpoint::disarm();
        assert_eq!(rolled_back, went(0, 0, 3));
        assert!(amd.iter().all(|file| file.is_file()));
        assert_eq!(empty(&pc.stores, &pc.stores.count()), went(30, 3, 0));
        assert_ne!(word(&pc, driver_store::Driver::Amd), 0);
        fs::remove_dir_all(pc.home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_game_is_told_before_anything_goes_and_of_that_driver_only() {
        let pc = pc("driver-store-word");
        let [nvidia, amd] = [pc.nvidia.join(ONE), pc.amd.join("66eda424.0.parc")];
        put(&nvidia, 10);
        put(&amd, 10);
        // A folder where the word is written first.
        let blocked = pc.cache.join("driver-store-emptied-nvidia.new");
        fs::create_dir_all(&blocked).unwrap();
        let untold = empty(&pc.stores, &pc.stores.count());
        let why = untold.ended.as_deref().unwrap();
        assert!(why.starts_with("Stopped, because the game could not be told of it in "), "{why}");
        assert_eq!(Emptied { ended: None, ..untold }, went(0, 0, 1));
        assert!(nvidia.is_file() && amd.is_file());
        fs::remove_dir(&blocked).unwrap();
        // What a stopped run left there does not stop the next one, and nothing is written through a link.
        let keep = pc.home.join("keep");
        fs::write(&keep, "mine").unwrap();
        fs::hard_link(&keep, &blocked).unwrap();
        let only_nvidias = &pc.stores.count()[..1];
        let both = pc.stores.count();
        assert_eq!(empty(&pc.stores, only_nvidias), went(10, 1, 0));
        assert_eq!(fs::read_to_string(&keep).unwrap(), "mine");
        assert!(!blocked.exists());
        assert_ne!(word(&pc, driver_store::Driver::Nvidia), 0);
        // AMD's went in some other way after it was confirmed: nothing to tell.
        fs::remove_file(&amd).unwrap();
        assert_eq!(empty(&pc.stores, &both), Emptied::default());
        assert_eq!(word(&pc, driver_store::Driver::Amd), 0);
        fs::remove_dir_all(pc.home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_directory_in_an_amd_members_place_keeps_the_set() {
        let pc = pc("driver-store-incomplete");
        let member = pc.amd.join("66eda424.0.parc");
        put(&member, 10);
        let confirmed = pc.stores.count();
        fs::create_dir(pc.amd.join("66eda424.1.parc")).unwrap();
        let result = empty(&pc.stores, &confirmed);
        assert_eq!(result.unread.len(), 1);
        assert!(member.is_file());
        fs::remove_dir_all(pc.home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_changed_or_unrecognised_amd_set_is_left_alone() {
        let pc = pc("driver-store-changed");
        put(&pc.nvidia.join(ONE), 10);
        let first = pc.amd.join("66eda424.0.parc");
        let late = pc.amd.join("66eda424.1.parc");
        put(&first, 10);
        let confirmed = pc.stores.count();
        let progress = |_, _| put(&late, 20);
        let result = pc.stores.empty(&confirmed, &|| Ok(()), &progress, &AtomicBool::new(false));
        assert_eq!((result.deleted, result.unread.len()), (1, 1));
        let other = pc.amd.join("66eda424.notes.parc");
        put(&other, 10);
        assert_eq!(empty(&pc.stores, &confirmed).unread.len(), 1);
        assert!(first.is_file() && late.is_file() && other.is_file());
        fs::remove_dir_all(pc.home).unwrap();
    }

    /// Two files of NVIDIA's and one of AMD's: three times it is asked, and each no counts.
    #[cfg(windows)]
    #[test]
    fn a_stop_and_a_started_game_are_heard_before_each_file_and_before_amds() {
        for (stops_after, left) in [(0, 3), (1, 2), (2, 1), (3, 0)] {
            for game in [false, true] {
                let pc = pc("driver-store-stop");
                let files = [pc.nvidia.join(ONE), pc.nvidia.join(TWO), pc.amd.join("66eda424.0.parc")];
                for file in &files {
                    put(file, 10);
                }
                let there = || files.iter().filter(|file| file.is_file()).count();
                let cancel = AtomicBool::new(false);
                let free = || {
                    let now = 3 - there() == stops_after;
                    cancel.store(now && !game, Ordering::Relaxed);
                    if now && game { Err("The game is open.".to_owned()) } else { Ok(()) }
                };
                let result = pc.stores.empty(&pc.stores.count(), &free, &|_, _| {}, &cancel);
                assert_eq!(there(), left, "after {stops_after}, game: {game}");
                assert_eq!((result.deleted, result.uncertain), (3 - left, 0), "what went is said");
                assert_eq!(result.ended.is_none(), left == 0, "after {stops_after}, game: {game}");
                fs::remove_dir_all(pc.home).unwrap();
            }
        }
    }

    /// A file turns into a link after the files were listed.
    #[cfg(windows)]
    #[test]
    fn a_link_put_in_a_files_place_meanwhile_leads_nowhere() {
        let pc = pc("driver-store-swapped");
        let away = pc.home.join("away");
        put(&away.join("photo"), 5);
        put(&pc.nvidia.join(ONE), 10);
        put(&pc.nvidia.join(TWO), 10);
        let linked = std::cell::Cell::new(true);
        // (Told of after the first one went.)
        let last = pc.nvidia.join(ONE);
        let swap = |_: u64, _: u64| {
            if last.is_file() {
                fs::remove_file(&last).unwrap();
                linked.set(link(&away, &last));
            }
        };
        let result = pc.stores.empty(&pc.stores.count(), &|| Ok(()), &swap, &AtomicBool::new(false));
        if !linked.get() {
            return;
        }
        assert_eq!(result, went(10, 1, 1));
        assert!(away.join("photo").is_file());
        unlink(&last);
        fs::remove_dir_all(pc.home).unwrap();
    }

    #[test]
    fn nothing_behind_a_link_is_counted_or_goes() {
        let pc = pc("driver-store-links");
        let away = pc.home.join("away");
        put(&away.join("DXCache").join(ONE), 100);
        put(&away.join(ONE), 5);
        // The store itself, and the driver's folder above it.
        fs::create_dir_all(pc.nvidia.parent().unwrap()).unwrap();
        if !link(&away.join("DXCache"), &pc.nvidia) {
            return;
        }
        assert_eq!(pc.stores.count(), []);
        unlink(&pc.nvidia);
        fs::remove_dir(pc.nvidia.parent().unwrap()).unwrap();
        assert!(link(&away, pc.nvidia.parent().unwrap()));
        assert_eq!(pc.stores.count(), []);
        let confirmed = Store { driver: Driver::Nvidia { only_ours: false }, dir: pc.nvidia.clone(), bytes: 100 };
        let unread = vec![Unread { driver: confirmed.driver, dir: confirmed.dir.clone(), stay: 0 }];
        assert_eq!(empty(&pc.stores, &[confirmed]), Emptied { unread, ..Default::default() });
        unlink(pc.nvidia.parent().unwrap());
        // In the store, a link named like a file of the driver.
        put(&pc.nvidia.join(TWO), 1);
        assert!(link(&away, &pc.nvidia.join(ONE)));
        assert_eq!(pc.stores.count().iter().map(|s| s.bytes).collect::<Vec<_>>(), [1]);
        #[cfg(windows)]
        assert_eq!(empty(&pc.stores, &pc.stores.count()), went(1, 1, 0));
        assert!(away.join("DXCache").join(ONE).is_file() && away.join(ONE).is_file());
        unlink(&pc.nvidia.join(ONE));
        fs::remove_dir_all(pc.home).unwrap();
    }

    /// Removes a folder link: before the folder it is in, which then has none to deal with.
    fn unlink(at: &Path) {
        fs::remove_dir(at).or_else(|_| fs::remove_file(at)).unwrap();
    }
}
