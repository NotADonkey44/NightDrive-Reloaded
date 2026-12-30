//! Card memory the processor writes in place (`D3D12_HEAP_TYPE_GPU_UPLOAD`)
//! on a Windows before 11 24H2.
//!
//! The Agility SDK's runtime has such heaps, but on an older Windows it says
//! that they are not supported, whatever the card and its driver can do,
//! unless the program asks for the experimental feature
//! `D3D12GPUUploadHeapsOnUnsupportedOS`. That has to be asked before the first
//! device is made, and Windows grants it only in Developer Mode. Refused, it
//! changes nothing: the device says what it said without the request, and
//! [`Host::card_mapping`](crate::host::Host::card_mapping), which goes by that
//! alone, gives what it gave.
//!
//! `LARP_UPLOAD_HEAPS_BEFORE_24H2=0`: not asked.

use std::sync::OnceLock;

use larp_pccheck::CARD_MEMORY_FROM_BUILD;
use windows::Win32::Graphics::Direct3D12::D3D12EnableExperimentalFeatures;
use windows::core::GUID;

const SWITCH: &str = "LARP_UPLOAD_HEAPS_BEFORE_24H2";
const ON_UNSUPPORTED_OS: GUID = GUID::from_u128(0x45dc51f3_767f_4588_b206_0baa2b16fbae);
/// The first version of the runtime that knows the request.
const FROM_RUNTIME: u32 = 615;

/// What became of the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// Not made: Windows gives the memory itself, or it is Wine.
    Needless,
    SwitchedOff,
    AgilityOff,
    /// The runtime in use does not know it.
    OldRuntime(u32),
    Granted,
    /// Windows' answer, and whether Developer Mode was on.
    Refused(i32, Option<bool>),
}

static ASKED: OnceLock<Asked> = OnceLock::new();

/// Asks for the memory where this Windows needs to be asked. `runtime`: the
/// version of the D3D12 runtime that Windows was told to load, or `None` when
/// the user explicitly disabled Agility. Called before the first device.
pub fn ask(runtime: Option<u32>) {
    ASKED.get_or_init(|| {
        decide(
            crate::hwinfo::windows_build(),
            crate::host::on_wine(),
            runtime.is_some() && larp_core::switch::asked(SWITCH) == Some(false),
            runtime,
            || request(&ON_UNSUPPORTED_OS),
            larp_pccheck::developer_mode,
        )
    });
}

fn decide(
    build: Option<u32>,
    wine: bool,
    off: bool,
    runtime: Option<u32>,
    request: impl FnOnce() -> Result<(), i32>,
    developer_mode: impl FnOnce() -> Option<bool>,
) -> Asked {
    if wine || build.is_none_or(|b| b >= CARD_MEMORY_FROM_BUILD) {
        return Asked::Needless;
    }
    let Some(runtime) = runtime else { return Asked::AgilityOff };
    if off {
        return Asked::SwitchedOff;
    }
    if runtime < FROM_RUNTIME {
        return Asked::OldRuntime(runtime);
    }
    match request() {
        Ok(()) => Asked::Granted,
        Err(code) => Asked::Refused(code, developer_mode()),
    }
}

/// Asks the runtime for one experimental feature.
fn request(feature: &GUID) -> Result<(), i32> {
    // SAFETY: one feature's name, which takes no configuration.
    unsafe { D3D12EnableExperimentalFeatures(1, feature, None, None) }.map_err(|e| e.code().0)
}

/// Why the device has the memory (`supported`) or not, for the log's line.
/// `card`: the name of the device's card.
pub(crate) fn why(supported: bool, card: Option<&str>) -> String {
    let resizable_bar = || card_bar(card?, &larp_pccheck::card_windows());
    reason(ASKED.get().copied().unwrap_or(Asked::Needless), supported, resizable_bar)
}

/// Only a unique display name identifies the device's window.
fn card_bar(card: &str, windows: &[(String, Option<u64>)]) -> Option<bool> {
    larp_pccheck::unique_card_window(card, windows).map(larp_pccheck::resizable_bar)
}

fn reason(asked: Asked, supported: bool, resizable_bar: impl FnOnce() -> Option<bool>) -> String {
    match (supported, asked) {
        (true, Asked::Granted) => {
            "Windows is older than 11 24H2 and gave it when asked (LARP_UPLOAD_HEAPS_BEFORE_24H2=0: not asked)".into()
        }
        (true, _) => "Windows and the driver give it".into(),
        (false, Asked::AgilityOff) => {
            "LARP_AGILITY=0 selected the system runtime, so the experimental upload heaps were not requested".into()
        }
        (false, _) if resizable_bar() == Some(false) => {
            "Resizable BAR is off: switch it on in the PC's BIOS, if the PC and the card have it".into()
        }
        (false, Asked::SwitchedOff) => "Windows is older than 11 24H2 and LARP_UPLOAD_HEAPS_BEFORE_24H2=0".into(),
        (false, Asked::OldRuntime(version)) => {
            format!("Windows is older than 11 24H2 and the D3D12 runtime in use ({version}) cannot be asked for it")
        }
        (false, Asked::Refused(_, Some(false))) => {
            "Windows is older than 11 24H2 and its Developer Mode is off: switch it on in Windows' settings".into()
        }
        (false, Asked::Refused(code, _)) => {
            format!("Windows is older than 11 24H2 and refused it ({code:#010x})")
        }
        (false, Asked::Needless | Asked::Granted) => "the driver does not give it".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::ID3D12Device;

    const E_NOINTERFACE: i32 = 0x8000_4002_u32 as i32;

    #[test]
    fn only_an_older_windows_with_the_new_runtime_is_asked() {
        let of = |build, wine, off, runtime| {
            let mut asked = 0;
            let found = decide(build, wine, off, Some(runtime), || { asked += 1; Ok(()) }, || panic!("not refused"));
            (found, asked)
        };
        for build in [19_045, 22_631, CARD_MEMORY_FROM_BUILD - 1] {
            assert_eq!(of(Some(build), false, false, 620), (Asked::Granted, 1), "{build}");
        }
        for build in [None, Some(CARD_MEMORY_FROM_BUILD), Some(26_300)] {
            assert_eq!(of(build, false, false, 620), (Asked::Needless, 0), "{build:?}");
        }
        assert_eq!(of(Some(19_045), true, false, 620), (Asked::Needless, 0));
        assert_eq!(of(Some(19_045), false, true, 620), (Asked::SwitchedOff, 0));
        // Automatic fallback to an old system runtime.
        assert_eq!(of(Some(19_045), false, false, 10), (Asked::OldRuntime(10), 0));
        let refused = decide(Some(19_045), false, false, Some(620), || Err(E_NOINTERFACE), || Some(false));
        assert_eq!(refused, Asked::Refused(E_NOINTERFACE, Some(false)));
    }

    #[test]
    fn agility_off_explains_the_skipped_request_without_blaming_the_driver() {
        let skipped = |build, wine| decide(
            Some(build), wine, false, None,
            || panic!("Agility was disabled"),
            || panic!("no request to diagnose"),
        );
        let off = skipped(22_631, false);
        let line = reason(off, false, || Some(true));
        assert!(line.contains("LARP_AGILITY=0") && !line.contains("driver"), "{line}");
        assert_eq!(skipped(CARD_MEMORY_FROM_BUILD, false), Asked::Needless);
        assert_eq!(skipped(22_631, true), Asked::Needless);
        assert_eq!(reason(off, true, || None), reason(Asked::Needless, true, || None));
    }

    #[test]
    fn a_shared_card_name_gives_no_bios_advice_even_when_the_windows_agree() {
        let (off, on) = (Some(256_u64 << 20), Some(8_u64 << 30));
        let line = |bar| reason(Asked::Needless, false, || bar);
        let unique = [("other".into(), on), ("card".into(), off)];
        assert!(line(card_bar("card", &unique)).contains("BIOS"));
        assert_eq!(card_bar("other", &unique), Some(true));
        assert_eq!(card_bar("missing", &unique), None);
        for (first, second) in [(off, off), (off, on), (on, off), (on, on), (off, None), (None, off)] {
            let bar = card_bar("card", &[("card".into(), first), ("card".into(), second)]);
            assert_eq!(bar, None, "{first:?}, {second:?}");
            assert!(!line(bar).contains("BIOS"));
        }
    }

    #[test]
    fn the_line_says_what_to_switch_on() {
        let no = |asked, bar| reason(asked, false, || bar);
        let refused = |mode| Asked::Refused(E_NOINTERFACE, mode);
        assert!(no(refused(Some(false)), Some(true)).contains("Developer Mode is off"));
        assert!(no(refused(Some(false)), None).contains("Developer Mode is off"));
        assert!(no(refused(Some(true)), Some(true)).contains("refused it (0x80004002)"));
        assert!(no(refused(Some(false)), Some(false)).contains("Resizable BAR is off"), "that comes first");
        assert!(no(Asked::Granted, Some(false)).contains("Resizable BAR is off"));
        assert!(no(Asked::Needless, Some(false)).contains("Resizable BAR is off"));
        assert!(no(Asked::Needless, Some(true)).contains("the driver"));
        let yes = reason(Asked::Granted, true, || panic!("not asked for"));
        assert!(yes.contains("when asked"), "{yes}");
    }

    /// Whether `device` gives memory the processor writes in place.
    fn gives(device: &ID3D12Device) -> bool {
        use windows::Win32::Graphics::Direct3D12::{D3D12_FEATURE_D3D12_OPTIONS16, D3D12_FEATURE_DATA_D3D12_OPTIONS16};
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        // SAFETY: a plain query into a struct of its size.
        let asked = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS16,
                (&raw mut options).cast(),
                size_of_val(&options) as u32,
            )
        };
        asked.is_ok() && options.GPUUploadHeapSupported.as_bool()
    }

    /// In a process of its own: the request is of the whole process, and one
    /// that is granted ends the devices made before it.
    #[test]
    fn a_refused_request_leaves_every_device_as_it_was() {
        if crate::host::on_wine() {
            return;
        }
        crate::host::alone_in_process::alone(
            module_path!(),
            "a_refused_request_leaves_every_device_as_it_was",
            &[],
            || {
                use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
                use windows::Win32::Graphics::Direct3D12::D3D12CreateDevice;
                let make = || {
                    let mut device: Option<ID3D12Device> = None;
                    // SAFETY: plain creation into an out pointer of ours.
                    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device) }.ok()?;
                    device
                };
                let Some(before) = make() else {
                    eprintln!("skipped: no D3D12 device");
                    return;
                };
                let gave = gives(&before);
                // A feature no runtime has: refused whether or not Developer Mode is on.
                let unknown = GUID::from_u128(0x0b0c_71d2_5d3c_4b52_9f0e_6f2a_9d10_c3e7);
                let answer = decide(Some(19_045), false, false, Some(620), || request(&unknown), || None);
                assert!(matches!(answer, Asked::Refused(..)), "{answer:?}");
                // SAFETY: a live device.
                unsafe { before.GetDeviceRemovedReason() }.expect("the device made before goes on");
                let after = make().expect("a device after the refusal");
                assert_eq!(gives(&after), gave);
            },
        );
    }
}
