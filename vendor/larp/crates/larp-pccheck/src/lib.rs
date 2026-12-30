//! What Windows says about the PC that decides whether a run fits on it: the
//! memory it can still commit and the page files that raise it, the memory's
//! speed, the drives, and whether the processor reaches the card's memory.
//!
//! `larp.exe` warns from it at the start and weighs its caches with it, and the
//! launcher's PC checks page shows it, so that both name the same figures and
//! draw the same lines. Everything here only reads, needs no administrator
//! rights, and gives `None` for what the system does not say.

mod card;
mod commit;
mod drive;
mod page_files;
mod ram;
pub mod wine;

pub use card::{CARD_MEMORY_FROM_BUILD, card_windows, developer_mode, resizable_bar, unique_card_window};
pub use commit::{
    PAGE_FILE_DRIVE_RESERVE, PageFile, SystemCommit, drive_free, drive_of, page_files,
    system_commit, usable_growth,
};
#[cfg(windows)]
pub use commit::{read_page_files, system_page_size};
pub use drive::{Drive, DriveKind, drive_of_path};
pub use page_files::{
    CommitTight, DISK_RESERVE_MIB, LowDisk, PageFileAdvice, RUN_COMMIT_LEAST_MIB, RUN_COMMIT_MIB,
    commit_room_mib, page_file_advice,
};
pub use ram::{RamSpeed, ram_speed};
