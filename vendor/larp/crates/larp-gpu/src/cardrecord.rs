//! Whether this run keeps the card's record (Direct3D's device-removed data:
//! the command each list stopped at and the faulting address).
//!
//! `LARP_D3D12_DRED` decides where it is set. Where it is not, the record is
//! off, as it can cost a lot of frame rate; but the start after a run that lost
//! its card keeps it by itself, so that a second loss says where the card
//! stood without the player knowing a variable. It is one start and not more
//! for the same reason, and a loss that was recorded asks for no other.
//!
//! What passes from one run to the next is a small file ([`keep_after_loss`]):
//! written when a run ends on a lost card, deleted by the start that goes by it.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12DeviceRemovedExtendedData1};
use windows::core::Interface;

const VARIABLE: &str = "LARP_D3D12_DRED";

/// The record in this run, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    /// Off, as nobody asked and the run before did not lose the card.
    Off,
    /// Off by the variable.
    Refused,
    /// On by the variable.
    Asked,
    /// On for this start: the run before lost the card.
    AfterLoss,
}

impl Record {
    fn of(variable: Option<&OsStr>, lost_before: bool) -> Record {
        match variable {
            Some(_) if larp_core::switch::value_on(VARIABLE, variable) => Record::Asked,
            Some(_) => Record::Refused,
            None if lost_before => Record::AfterLoss,
            None => Record::Off,
        }
    }

    pub(crate) fn on(self) -> bool {
        matches!(self, Record::Asked | Record::AfterLoss)
    }
}

static FILE: OnceLock<PathBuf> = OnceLock::new();

/// Lets a run that loses the card tell the next start through `file`. To be
/// called before the host device is made; without it only the variable counts.
pub fn keep_after_loss(file: PathBuf) {
    let _ = FILE.set(file);
}

/// This run's record, decided at the first call: as the host device is made.
pub(crate) fn record() -> Record {
    static RECORD: OnceLock<Record> = OnceLock::new();
    *RECORD.get_or_init(|| {
        // Deleting is reading: a file that cannot be deleted would slow every start.
        let lost_before = FILE.get().is_some_and(|file| std::fs::remove_file(file).is_ok());
        Record::of(std::env::var_os(VARIABLE).as_deref(), lost_before)
    })
}

/// The run ends on the lost `device`: the next start is to keep the record,
/// unless this one did, the player set the variable, or this Direct3D has none
/// to give (vkd3d-proton has only its settings).
pub(crate) fn lost(device: &ID3D12Device) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    let Some(file) = FILE.get() else { return };
    if record() != Record::Off
        || device.cast::<ID3D12DeviceRemovedExtendedData1>().is_err()
        || TOLD.swap(true, Ordering::Relaxed)
    {
        return;
    }
    let text = "The last run lost the graphics card. The next start records where the card stops \
                (LARP_D3D12_DRED) and deletes this file.\r\n";
    match std::fs::write(file, text) {
        Ok(()) => tracing::warn!(
            "card record: the next start records where the card stops, that one start alone; its frame rate can be \
             lower. If the card is lost again, send that run's play.log (LARP_D3D12_DRED=0 leaves the record out)"
        ),
        Err(error) => tracing::warn!(%error, "card record: the next start cannot be told that the card was lost"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::ID3D12Device5;

    #[test]
    fn a_loss_turns_the_record_on_only_where_the_player_said_nothing() {
        let of = |variable: Option<&str>, lost| Record::of(variable.map(OsStr::new), lost);
        assert_eq!(of(None, false), Record::Off);
        assert_eq!(of(None, true), Record::AfterLoss);
        for lost in [false, true] {
            assert_eq!(of(Some("1"), lost), Record::Asked);
            assert_eq!(of(Some("0"), lost), Record::Refused);
            assert_eq!(of(Some(""), lost), Record::Refused, "an empty value is off, as before");
        }
    }

    const CASE: &str = "LARP_TEST_CARD_RECORD_FILE";
    const NO_HOST: i32 = 77;
    /// The child's exit code by its record.
    const RECORDED: i32 = 42;
    const NOT_RECORDED: i32 = 43;

    /// A run that loses its card; does nothing in a normal test run.
    #[test]
    fn losing_child() {
        let Some(file) = std::env::var_os(CASE).map(PathBuf::from) else { return };
        keep_after_loss(file.clone());
        let Some(host) = crate::host::host() else { std::process::exit(NO_HOST) };
        let Ok(device) = host.device.cast::<ID3D12Device5>() else { std::process::exit(NO_HOST) };
        assert!(!file.exists(), "the start that goes by the file deletes it");
        crate::host::on_failure(|text| {
            eprintln!("{text}");
            let recorded = text.contains("; breadcrumbs") || text.contains("DRED reported");
            std::process::exit(if recorded { RECORDED } else { NOT_RECORDED });
        });
        // SAFETY: a live device, of this process alone.
        unsafe { device.RemoveDevice() };
        crate::host::fail(format_args!("the test's removed device"));
    }

    fn run(file: &std::path::Path, variable: Option<&str>, warp: bool) -> i32 {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "cardrecord::tests::losing_child", "--nocapture", "--test-threads=1"])
            .env(CASE, file)
            .env_remove(VARIABLE)
            .env_remove(crate::host::TEST_WARP);
        if let Some(value) = variable {
            command.env(VARIABLE, value);
        }
        if warp {
            command.env(crate::host::TEST_WARP, "1");
        }
        let output = command.output().unwrap();
        let code = output.status.code().unwrap();
        assert!(
            [NO_HOST, RECORDED, NOT_RECORDED].contains(&code),
            "{code}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        code
    }

    #[test]
    fn the_start_after_a_lost_card_records_and_the_one_after_it_does_not() {
        if crate::host::on_wine() {
            return;
        }
        let folder = std::env::temp_dir().join(format!("larp-card-record-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("card-lost.txt");
        let Some(warp) = [true, false].into_iter().find(|&warp| run(&file, Some("0"), warp) != NO_HOST) else {
            eprintln!("no device for a host here; skipped");
            return;
        };
        println!("on {}", if warp { "the software device" } else { "the card" });
        assert!(!file.exists(), "a player who refused the record is not asked by the next start");
        assert_eq!(run(&file, None, warp), NOT_RECORDED);
        assert!(file.exists());
        assert_eq!(run(&file, None, warp), RECORDED);
        assert!(!file.exists(), "this loss was recorded");
        assert_eq!(run(&file, None, warp), NOT_RECORDED);
        assert!(file.exists());
        // The player's own value wins, and settles the matter.
        assert_eq!(run(&file, Some("0"), warp), NOT_RECORDED);
        assert!(!file.exists());
        assert_eq!(run(&file, Some("1"), warp), RECORDED);
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
