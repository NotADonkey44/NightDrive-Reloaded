//! Shared plumbing for every larp crate and tool.
//!
//! * [`agility`]: Direct3D 12 runtimes, the Agility SDK's and Windows' own,
//!   and the one a test program that makes devices runs on.
//! * [`commit`]: Windows' commit limit: refusals recorded for the crash
//!   report, and the messages that say them.
//! * [`i18n`]: the texts of `locales/` in the player's language.
//! * [`config`]: where the user's files live (never inside the repository).
//! * [`policy`]: the runtime half of rule #1, refusing to write
//!   game-derived data into the source tree.
//! * [`logging`]: one tracing setup for all binaries.
//! * [`out`]: console lines that do not panic when they cannot be written.
//! * [`runinfo`]: facts about the run that the log's summaries repeat.
//! * [`upscale`]: the render size while an upscaler answers, on the title's grid.
//! * [`wine`]: whether the process runs under Wine.

pub mod agility;
pub mod commit;
pub mod config;
#[cfg(target_arch = "x86_64")]
pub mod foreign;
pub mod logging;
pub mod out;
pub mod pad;
pub mod policy;
pub mod processors;
pub mod runinfo;
pub mod switch;
pub mod upscale;
pub mod xess_files;
/// Whether this process runs under Wine: kept in `larp-pccheck`, which asks it too.
pub use larp_pccheck::wine;

pub use config::Config;
pub use larp_i18n as i18n;
pub use policy::{PolicyError, ensure_outside_repo};

/// Native output of another shape than 16:9 (ultrawide or 16:10), selected and
/// verified by the runner before GPU startup.
pub static NATIVE_OUTPUT: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();

/// Whether a picture of this size is taller than 16:9 (16:10, 4:3).
pub const fn taller_than_16_by_9((width, height): (u32, u32)) -> bool {
    width as u64 * 9 < height as u64 * 16
}
