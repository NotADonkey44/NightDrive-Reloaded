// SPDX-License-Identifier: GPL-3.0-or-later
//! A driver's folder and the files in it, by what was opened and not by what a path says.

#[cfg(windows)]
pub use on_windows::{Folder, Taken};

#[cfg(not(windows))]
pub use elsewhere::{Folder, Taken};

#[cfg(windows)]
mod on_windows {
    use std::fs::{self, File, OpenOptions, ReadDir};
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileDispositionInfo, GetFinalPathNameByHandleW, GetLongPathNameW, SetFileInformationByHandle,
    };

    /// A folder that is where its path says, with no link on the way. As long as it is open,
    /// neither it nor a folder above it can be renamed or deleted.
    pub struct Folder {
        dir: PathBuf,
        /// Where it is by its handle.
        real: String,
        _open: File,
    }

    impl Folder {
        /// `None` if it is not there, or not known to be there itself.
        pub fn open(dir: &Path) -> Option<Self> {
            let open = OpenOptions::new()
                .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(dir)
                .ok()?;
            let kind = open.metadata().ok()?.file_attributes() & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT);
            let real = real(&open).ok()?;
            let itself = kind == FILE_ATTRIBUTE_DIRECTORY && same(&real, &long(&std::path::absolute(dir).ok()?).ok()?);
            itself.then(|| Self { dir: dir.to_owned(), real, _open: open })
        }

        pub fn path(&self) -> &Path {
            &self.dir
        }

        pub fn entries(&self) -> io::Result<ReadDir> {
            fs::read_dir(&self.dir)
        }

        /// Opens the file `name` directly in it, so that it can be deleted and no other program
        /// can open it meanwhile. An error while one has it open, and for anything that is not
        /// a file in this folder.
        pub fn take(&self, name: &str) -> io::Result<Taken> {
            let file = OpenOptions::new()
                .access_mode(DELETE | FILE_READ_ATTRIBUTES)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.dir.join(name))?;
            let metadata = file.metadata()?;
            let kind = metadata.file_attributes() & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT);
            if metadata.permissions().readonly() || kind != 0 || !same(&real(&file)?, &format!(r"{}\{name}", self.real)) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Ok(Taken(file))
        }
    }

    /// An opened file of the driver's that no other program has open.
    pub struct Taken(File);

    impl Taken {
        /// Whether the file is deleted once this is dropped. Until then it can be taken back; an
        /// error of that leaves open which it will be.
        pub fn goes(&self, goes: bool) -> io::Result<()> {
            let info = FILE_DISPOSITION_INFO { DeleteFile: goes.into() };
            // SAFETY: the handle is open as long as `self`, and `info` is of the kind and size said.
            let done = unsafe {
                SetFileInformationByHandle(
                    self.0.as_raw_handle(),
                    FileDispositionInfo,
                    (&raw const info).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            };
            if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
        }
    }

    /// Paths of Windows do not tell capitals apart.
    fn same(a: &str, b: &str) -> bool {
        a.to_lowercase() == b.to_lowercase()
    }

    /// The path of what is open, links resolved and in long names.
    fn real(open: &File) -> io::Result<String> {
        // SAFETY: the handle is open for the call, and the buffer is as long as said.
        text(|buffer| unsafe {
            GetFinalPathNameByHandleW(open.as_raw_handle(), buffer.as_mut_ptr(), buffer.len() as u32, 0)
        })
    }

    /// `path` in long names (`RUNNER~1` can be in `%TEMP%`), links as they are.
    fn long(path: &Path) -> io::Result<String> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `wide` ends in a zero, and the buffer is as long as said.
        text(|buffer| unsafe { GetLongPathNameW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) })
    }

    /// What `fill` writes, without the prefix of a long path. It returns the length, or the size
    /// that it needs, or 0 for an error.
    fn text(fill: impl Fn(&mut [u16]) -> u32) -> io::Result<String> {
        let mut buffer = vec![0u16; 512];
        loop {
            let length = fill(&mut buffer) as usize;
            if length == 0 {
                return Err(io::Error::last_os_error());
            }
            if length < buffer.len() {
                let text = String::from_utf16(&buffer[..length]).map_err(|_| io::ErrorKind::InvalidData)?;
                return Ok(text.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(text));
            }
            buffer.resize(length + 1, 0);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::core::disk::tests::link;
        use crate::core::ziputil::temp_dir;

        const NAME: &str = "0002a9db001caae5.nvph";

        #[test]
        fn a_folder_in_use_cannot_be_swapped_for_another() {
            let home = temp_dir("opened-folder");
            let dir = home.join("NVIDIA").join("DXCache");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(NAME), "x").unwrap();
            let folder = Folder::open(&dir).unwrap();
            for swapped in [&dir, &home.join("NVIDIA")] {
                assert!(fs::rename(swapped, home.join("aside")).is_err(), "{}", swapped.display());
            }
            drop(folder);
            fs::rename(&dir, home.join("aside")).unwrap();
            assert!(Folder::open(&dir).is_none(), "it is gone");
            fs::remove_dir_all(home).unwrap();
        }

        /// What the path of the folder leads to when its files are opened is another folder than
        /// the one that was opened, with a file of the same name in it.
        #[test]
        fn a_file_somewhere_else_is_not_taken() {
            let home = temp_dir("opened-elsewhere");
            let [ours, away] = ["ours", "away"].map(|name| home.join(name));
            for dir in [&ours, &away] {
                fs::create_dir(dir).unwrap();
                fs::write(dir.join(NAME), "x").unwrap();
            }
            let at = home.join("link");
            if !link(&away, &at) {
                return;
            }
            let mut folder = Folder::open(&ours).unwrap();
            assert!(folder.take(NAME).is_ok());
            folder.dir = at.clone();
            assert_eq!(folder.take(NAME).err().map(|e| e.kind()), Some(io::ErrorKind::InvalidInput));
            assert!(away.join(NAME).is_file() && ours.join(NAME).is_file());
            drop(folder);
            assert!(Folder::open(&at).is_none(), "the folder itself is a link");
            fs::remove_dir(at).unwrap();
            fs::remove_dir_all(home).unwrap();
        }

        #[test]
        fn a_file_goes_when_it_is_let_go_of_unless_that_was_taken_back() {
            let home = temp_dir("opened-file");
            fs::write(home.join(NAME), "x").unwrap();
            let folder = Folder::open(&home).unwrap();
            let file = folder.take(NAME).unwrap();
            assert!(folder.take(NAME).is_err(), "nobody else opens it meanwhile");
            file.goes(true).unwrap();
            file.goes(false).unwrap();
            drop(file);
            assert!(home.join(NAME).is_file());
            let file = folder.take(NAME).unwrap();
            file.goes(true).unwrap();
            drop(file);
            assert!(!home.join(NAME).exists());
            drop(folder);
            fs::remove_dir_all(home).unwrap();
        }
    }
}

/// These drivers have no such stores there: the folders can be looked at, nothing is deleted.
#[cfg(not(windows))]
mod elsewhere {
    use std::fs::{self, ReadDir};
    use std::io;
    use std::path::{Path, PathBuf};

    pub struct Folder(PathBuf);

    impl Folder {
        pub fn open(dir: &Path) -> Option<Self> {
            let itself = dir.is_dir() && fs::canonicalize(dir).is_ok_and(|real| real == dir);
            itself.then(|| Self(dir.to_owned()))
        }

        pub fn path(&self) -> &Path {
            &self.0
        }

        pub fn entries(&self) -> io::Result<ReadDir> {
            fs::read_dir(&self.0)
        }

        pub fn take(&self, _name: &str) -> io::Result<Taken> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    pub enum Taken {}

    impl Taken {
        pub fn goes(&self, _goes: bool) -> io::Result<()> {
            match *self {}
        }
    }
}
