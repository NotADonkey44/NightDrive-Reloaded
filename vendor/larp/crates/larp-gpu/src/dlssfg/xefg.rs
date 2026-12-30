//! Direct DLSS-G replacement. One startup decision, one load attempt, no
//! unload. The manual presenter owns every feature and its graphics fence.
mod load;
mod params;
mod proof;

use super::{
    ASKED_GENERATOR, Evaluation, Generator, ID3D12GraphicsCommandList, Interface, Made, OnceLock,
    AtomicBool, AtomicU32, Acquire, Release, Relaxed, c_void,
};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicUsize;
use std::thread::{self, ThreadId};

const CHOICE: u32 = 5;
struct Config {
    directory: Option<PathBuf>,
    safe: bool,
    crashed: bool,
    arm: Box<dyn Fn() -> bool + Send + Sync>,
    hash: fn(&std::fs::File) -> Option<(u64, [u8; 32])>,
}

static CONFIG: OnceLock<Config> = OnceLock::new();
static SELECTED: OnceLock<bool> = OnceLock::new();
static PREVIOUS: AtomicU32 = AtomicU32::new(0);
static LEFT: AtomicBool = AtomicBool::new(false);
static RESIDENT: AtomicBool = AtomicBool::new(false);
static API: OnceLock<Result<load::Api, Problem>> = OnceLock::new();
static OWNER: OnceLock<ThreadId> = OnceLock::new();
static PROBLEM: OnceLock<Problem> = OnceLock::new();
static PROVED: AtomicBool = AtomicBool::new(false);
// A swap-chain retirement may run on another thread. Only one feature
// exists and the owner collects this handle before creating another one.
static RETIRED: AtomicUsize = AtomicUsize::new(0);

/// Register the pre-alias executable location and the executing run's marker.
pub fn configure_xefg(
    exe: Option<&Path>,
    safe: bool,
    crashed: bool,
    arm: impl Fn() -> bool + Send + Sync + 'static,
    hash: fn(&std::fs::File) -> Option<(u64, [u8; 32])>,
) {
    let _ = CONFIG.set(Config {
        directory: load::folder(exe, larp_core::config::env_path("LARP_XEFG_PATH")),
        safe, crashed, arm: Box::new(arm), hash,
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    Bridge, Intel, Safe, Crash, Marker, Conflict, Start, Proof,
}

impl Problem {
    fn key(self) -> &'static str {
        match self {
            Self::Intel => "status.fg_xefg_intel",
            Self::Bridge => "status.fg_xefg_bridge",
            Self::Safe => "status.fg_xefg_safe",
            Self::Crash => "status.fg_xefg_crash",
            Self::Marker => "status.fg_xefg_marker",
            Self::Conflict => "status.fg_xefg_conflict",
            Self::Proof => "status.fg_xefg_proof",
            Self::Start => "status.fg_xefg_failed",
        }
    }

    fn stop(self, detail: std::fmt::Arguments) {
        if PROBLEM.set(self).is_ok() {
            tracing::warn!("XeSS frame generation disabled. {} {detail} (said once)", message(self.key()));
        }
    }
}

fn message(key: &str) -> String {
    if matches!(key, "status.fg_xefg_intel" | "status.fg_xefg_bridge") {
        let directory = CONFIG.get().and_then(|c| c.directory.as_deref())
            .unwrap_or_else(|| Path::new("bin/xefg"));
        return larp_core::i18n::format(key, &[&directory.display()]);
    }
    if matches!(key, "status.fg_xefg_proof" | "status.fg_xefg_failed") {
        return larp_core::i18n::format(key, &[&super::chosen().name()]);
    }
    larp_core::i18n::text(key).to_owned()
}

fn blocked(safe: bool, crashed: bool) -> Option<Problem> {
    if crashed { Some(Problem::Crash) } else if safe { Some(Problem::Safe) } else { None }
}

/// Called once, just after settings load. No inspection of the DLLs unless selected.
pub fn start_xefg() {
    let selected = ASKED_GENERATOR.load(Acquire) == CHOICE;
    if SELECTED.set(selected).is_err() || !selected {
        return;
    }
    let Some(config) = CONFIG.get() else {
        return Problem::Marker.stop(format_args!(""));
    };
    if let Some(problem) = blocked(config.safe, config.crashed).or_else(|| missing(config)) {
        problem.stop(format_args!(""));
    }
}

fn missing(config: &Config) -> Option<Problem> {
    match &config.directory {
        Some(dir) => load::files(dir, Path::is_file).err(),
        None => Some(Problem::Bridge),
    }
}

pub(crate) fn xefg_at_start() -> bool {
    SELECTED.get() == Some(&true) && PROBLEM.get().is_none()
}

pub(super) fn changed(previous: u32, which: u32) {
    if previous == CHOICE && SELECTED.get().is_some() {
        LEFT.store(true, Release);
    }
    if which == CHOICE {
        PREVIOUS.store(previous, Release);
    }
}

fn choice(asked: u32, eligible: bool, previous: u32) -> u32 {
    if asked == CHOICE && !eligible { previous } else { asked }
}

pub(super) fn effective(asked: u32) -> u32 {
    if asked != CHOICE {
        return asked;
    }
    choice(asked, xefg_at_start() && !LEFT.load(Acquire), PREVIOUS.load(Acquire))
}

pub(super) fn status() -> Option<String> {
    let asked = ASKED_GENERATOR.load(Acquire) == CHOICE;
    let key = if !asked {
        if !RESIDENT.load(Acquire) { return None }
        "status.fg_xefg_remove"
    } else if let Some(problem) = PROBLEM.get() {
        problem.key()
    } else if effective(CHOICE) != CHOICE {
        CONFIG.get().and_then(missing).map_or("status.fg_xefg_restart", Problem::key)
    } else if super::running() == Some(Generator::Xess) && !PROVED.load(Acquire) {
        "status.fg_xefg_checking"
    } else {
        return None;
    };
    Some(message(key))
}

pub(super) fn failed(why: std::fmt::Arguments) {
    Problem::Start.stop(why);
}

/// Called only for an actual nonzero manual present, outside the presenter lock.
pub(super) fn begin() -> bool {
    if !xefg_at_start() || LEFT.load(Acquire) {
        return false;
    }
    if crate::slfg::live() || *OWNER.get_or_init(|| thread::current().id()) != thread::current().id() {
        Problem::Conflict.stop(format_args!(""));
        return false;
    }
    if let Err(reason) = API.get_or_init(|| CONFIG.get().ok_or(Problem::Marker).and_then(load::open)) {
        reason.stop(format_args!(""));
        return false;
    }
    true
}

pub(super) struct Context {
    api: &'static load::Api,
    handle: usize,
    probe: proof::Probe,
}

impl Context {
    pub(super) fn make(list: &ID3D12GraphicsCommandList, made: Made) -> Option<Self> {
        collect();
        let api = API.get()?.as_ref().ok()?;
        let device = &crate::host::host()?.device;
        let probe = proof::Probe::new(device, made.picture)?;
        PROVED.store(false, Release);
        let mut handle = null_mut();
        // SAFETY: the DLL stays mapped. Init ignores app information. Create
        // reads only the list's device and returns a unique opaque handle.
        unsafe {
            if (api.init)(0, null(), device.as_raw(), null(), 0) != 1 {
                return None;
            }
            let result = params::with_map(|map| {
                (api.create)(list.as_raw(), super::NGX_FEATURE_FRAME_GENERATION as u32, map.params.cast(), &mut handle)
            });
            if result != 1 || handle.is_null() {
                (api.shutdown)();
                return None;
            }
        }
        Some(Self { api, handle: handle as usize, probe })
    }

    pub(super) fn evaluate(&self, list: &ID3D12GraphicsCommandList, e: &Evaluation, index: u32) -> u32 {
        params::with_map(|map| super::with_parameters(e, index, map, true, || {
            // SAFETY: on the creating thread, one open direct list, with
            // the complete parameter object and matrix storage in scope.
            unsafe { (self.api.evaluate)(list.as_raw(), self.handle as *mut c_void, map.params.cast(), null()) }
        }))
    }

    pub(super) fn sample(&self, list: &ID3D12GraphicsCommandList, e: &Evaluation) {
        if !PROVED.load(Relaxed) {
            self.probe.record(list, e);
        }
    }

    pub(super) fn after_drain(&self) {
        if !PROVED.load(Relaxed) {
            match self.probe.check() {
                Some(true) => {
                    PROVED.store(true, Release);
                    tracing::info!("XeSS frame generation confirmed by completed GPU samples");
                }
                Some(false) => Problem::Proof.stop(format_args!("")),
                None => {}
            }
        }
    }
}

pub(super) fn checking() -> bool {
    !PROVED.load(Acquire)
}

/// Release on the creating thread, including a completed retirement
/// requested by a resize thread. If the thread never returns the handle
/// stays alive until process exit.
pub(super) fn collect() {
    if RETIRED.load(Acquire) == 0 || OWNER.get() != Some(&thread::current().id()) {
        return;
    }
    if let Some(Ok(api)) = API.get() {
        let handle = RETIRED.swap(0, Acquire);
        if handle != 0 {
            // SAFETY: only Drop transfers a handle, after the last queue
            // fence. The provider stays mapped and the handle is taken once.
            unsafe {
                (api.release)(handle as *mut c_void);
                (api.shutdown)();
            }
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        PROVED.store(false, Release);
        RETIRED.store(self.handle, Release);
        collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unavailable_or_late_request_keeps_the_previous_choice() {
        assert_eq!(choice(5, true, 0), 5);
        for other in 0..=4 {
            assert_eq!(choice(5, false, other), other);
            assert_eq!(choice(other, true, 0), other);
        }
        assert_eq!(blocked(false, false), None);
        assert_eq!(blocked(true, false), Some(Problem::Safe));
        assert_eq!(blocked(false, true), Some(Problem::Crash));
        assert_eq!(blocked(true, true), Some(Problem::Crash));
    }
}
