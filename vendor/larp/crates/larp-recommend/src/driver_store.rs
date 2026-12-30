//! The graphics driver's own store of compiled shaders, as far as the game and the launcher have
//! to agree on it: whose files are larp's, and the word the launcher leaves when it has emptied a
//! store ([`tell_emptied`]).
//!
//! The game gives a driver its pipelines back when they are gone, and stops with one that does not
//! keep them (`larp_gpu`'s `pipeline::refill`). From the store alone it cannot always tell whether
//! somebody emptied it. So the launcher says it, in a small file in larp's cache folder: one for
//! each driver, with a number that is another one each time. A record of the game's holds the last
//! number it knew. Nobody deletes the file or counts it as used up, and so each of several larp
//! folders with one cache finds the word once.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::Vendor;

/// A driver whose store is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    /// One store for every program, unless it was moved for one.
    Nvidia,
    /// Files of its own for each program.
    Amd,
}

impl Driver {
    pub const fn of(vendor: Vendor) -> Option<Self> {
        match vendor {
            Vendor::Nvidia => Some(Self::Nvidia),
            Vendor::Amd => Some(Self::Amd),
            Vendor::Intel | Vendor::Other => None,
        }
    }

    fn word_file(self, cache: &Path) -> PathBuf {
        cache.join(match self {
            Self::Nvidia => "driver-store-emptied-nvidia.txt",
            Self::Amd => "driver-store-emptied-amd.txt",
        })
    }
}

/// What AMD's driver calls a program: the 32-bit FNV-1a hash of its name in UTF-16.
fn amd_name(program: &str) -> String {
    let hash = program
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    format!("{hash:08x}")
}

/// Whether AMD's driver gives the name `file` to a file it keeps for `program`.
pub fn amd_file_of(file: &str, program: &str) -> bool {
    let file = file.to_ascii_lowercase();
    file.ends_with(".parc") && file.strip_prefix(&amd_name(program)).is_some_and(|rest| rest.starts_with('.'))
}

/// Leaves the word that the store of `driver` is being emptied, in larp's folder `cache`. Without
/// that folder there is no record either, and nobody to tell.
pub fn tell_emptied(cache: &Path, driver: Driver) -> io::Result<()> {
    if !cache.try_exists()? {
        return Ok(());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |since| since.as_nanos() as u64);
    // (A clock set back gives another number too.)
    let number = if last_emptied(cache, driver).is_ok_and(|last| last == now) { now + 1 } else { now };
    let file = driver.word_file(cache);
    let new = file.with_extension("new");
    // Never write into a file that is there: it can be a link to another one. What a stopped run
    // left goes first, by its name alone.
    use std::io::Write;
    let mut file_new = match std::fs::File::create_new(&new) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(&new)?;
            std::fs::File::create_new(&new)?
        }
        made => made?,
    };
    file_new.write_all(number.to_string().as_bytes())?;
    drop(file_new);
    std::fs::rename(&new, &file)
}

/// The number of the last word for `driver` in larp's folder `cache`, 0 if there was none. An error
/// if there may be one that cannot be read.
pub fn last_emptied(cache: &Path, driver: Driver) -> io::Result<u64> {
    match std::fs::read_to_string(driver.word_file(cache)) {
        Ok(word) => word.trim().parse().map_err(|_| io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amd_names_its_files_by_the_program() {
        // Worked out apart from this code.
        assert_eq!(amd_name("larp.exe"), "66eda424");
        for ours in ["66eda424.0.parc", "66EDA424.1.PARC"] {
            assert!(amd_file_of(ours, "larp.exe"), "{ours}");
            assert!(!amd_file_of(ours, "other.exe"), "{ours}");
        }
        for other in ["66eda4240.0.parc", "66eda424parc", "66eda424.0.bin", "12345678.0.parc", ".parc"] {
            assert!(!amd_file_of(other, "larp.exe"), "{other}");
        }
    }

    #[test]
    fn each_word_is_a_new_one_and_only_for_its_driver() {
        let cache = std::env::temp_dir().join(format!("larp-driver-store-{}", std::process::id()));
        tell_emptied(&cache, Driver::Amd).unwrap();
        assert!(!cache.exists(), "no folder is made for it");
        std::fs::create_dir_all(&cache).unwrap();
        let read = || [Driver::Nvidia, Driver::Amd].map(|driver| last_emptied(&cache, driver).unwrap());
        assert_eq!(read(), [0, 0]);
        let mut last = 0;
        for _ in 0..3 {
            tell_emptied(&cache, Driver::Nvidia).unwrap();
            let [now, amd] = read();
            assert!(now != last && amd == 0, "{now} after {last}, {amd}");
            last = now;
        }
        std::fs::write(Driver::Nvidia.word_file(&cache), "soon").unwrap();
        assert_eq!(last_emptied(&cache, Driver::Nvidia).unwrap_err().kind(), io::ErrorKind::InvalidData);
        // One that cannot be read does not stop the next.
        tell_emptied(&cache, Driver::Nvidia).unwrap();
        assert_ne!(read()[0], 0);
        std::fs::remove_dir_all(&cache).unwrap();
    }
}
