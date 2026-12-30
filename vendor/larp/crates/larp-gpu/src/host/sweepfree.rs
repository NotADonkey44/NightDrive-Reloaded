//! Experimental batching of ordinary retirements unlinked during host sweep.
//! All captured owners go back through the normal retirement gate in one batch;
//! no guessed fence lag, no secondary retirement queue, no extra retention.
//!
//! The initial capture idea was adapted from vodka-continued
//! (`host/sweepfree.rs`); the batch's lifetime uses LARP's existing
//! registration tokens and submission fences instead of a fixed lag.

use std::cell::RefCell;
use std::sync::OnceLock;

use super::Retired;

fn enabled_value(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_SWEEP", value).unwrap_or(false)
}

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| enabled_value(std::env::var_os("LARP_SWEEP").as_deref()))
}

thread_local! {
    static SWEEP_RETIRED: RefCell<Option<Vec<Retired>>> = const { RefCell::new(None) };
}

/// Only this sweep's thread captures. Other callers take the normal path.
pub(super) fn capture<T: 'static>(object: T) -> Option<T> {
    let mut object = Some(object);
    let _ = SWEEP_RETIRED.try_with(|retired| {
        if let Some(retired) = retired.borrow_mut().as_mut() {
            retired.push(Retired(Box::new(
                object.take().expect("the object being retired"),
            )));
        }
    });
    object
}

pub(super) fn sweep() {
    batch(super::sweep);
}

fn batch(run: impl FnOnce()) {
    let outer = SWEEP_RETIRED.with(|retired| {
        let mut slot = retired.borrow_mut();
        if slot.is_some() {
            return false;
        }
        *slot = Some(Vec::new());
        true
    });
    // The host's sweep guard prevents recursive sweeps; if one nevertheless
    // nests on this thread, leave its objects in the outer capture.
    if !outer {
        run();
        return;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    let objects = SWEEP_RETIRED.with(|retired| retired.borrow_mut().take().unwrap_or_default());
    if !objects.is_empty() {
        // Capture is disabled before retiring the batch. The real retire
        // samples the registration token under SUBMIT_WINDOW, or enters
        // the idle gate. It cannot release an uncounted submitter's owner
        // based only on the current STARTED/FINISHED values.
        //
        // catch_unwind has already stopped unwinding: a destructor panic
        // on the idle path cannot double-panic against the sweep panic.
        // On the active path the batch owns every object until its real
        // token/fence, using the ordinary retirement protocol. Individual
        // entries remain visible to the existing accounting.
        super::retire_batch(objects);
    }
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{bury, enter_submit_guard, retire, retired_waiting, FINISHED, SUBMIT_WINDOW};
    use super::super::execute_own_retirement_tests::{FlagOnDrop, StateGuard};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    #[test]
    fn sweep_batch_requires_an_explicit_opt_in() {
        for value in [None, Some(""), Some("bad"), Some("0"), Some("Off"), Some("\"0\"")] {
            assert!(!enabled_value(value.map(std::ffi::OsStr::new)));
        }
        for value in ["1", "on", "TRUE", "yes", " \"1\" "] {
            assert!(enabled_value(Some(std::ffi::OsStr::new(value))));
        }
    }

    #[test]
    fn uncaptured_retire_passes_through() {
        let obj = Arc::new(7u32);
        let returned = capture(obj).expect("not inside sweep capture");
        assert_eq!(*returned, 7);
    }

    #[test]
    fn captured_retirement_uses_idle_gate_and_actual_active_token() {
        crate::host::alone_in_process::module_alone!();
        let _state = StateGuard::enter(10, 10);
        let idle = Arc::new(AtomicBool::new(false));
        batch(|| {
            retire(FlagOnDrop(idle.clone()));
            assert!(!idle.load(SeqCst));
        });
        assert!(idle.load(SeqCst), "idle sweep must not retain owners past return");

        let first = Arc::new(AtomicBool::new(false));
        let second = Arc::new(AtomicBool::new(false));
        let active = enter_submit_guard();
        batch(|| {
            retire(FlagOnDrop(first.clone()));
            batch(|| retire(FlagOnDrop(second.clone())));
            assert!(!first.load(SeqCst) && !second.load(SeqCst));
        });
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().pending_retired.len(), 2);
        assert_eq!(retired_waiting(), 2);
        // Keep the earlier uncounted token active while more than the old
        // arbitrary 64-submission lag has been completed.
        for n in 11..=80 {
            let later = enter_submit_guard();
            assert_eq!(later.advance_started(), n);
            FINISHED.store(n, SeqCst);
            bury(n);
            assert!(!first.load(SeqCst) && !second.load(SeqCst));
        }
        let stamp = active.advance_started();
        assert_eq!(stamp, 81);
        assert_eq!(retired_waiting(), 2);
        bury(80);
        assert!(!first.load(SeqCst) && !second.load(SeqCst));
        FINISHED.store(stamp, SeqCst);
        bury(stamp);
        assert!(first.load(SeqCst) && second.load(SeqCst));
        assert_eq!(retired_waiting(), 0);
    }

    #[test]
    fn unwinding_sweep_publishes_batch_and_restores_capture() {
        crate::host::alone_in_process::module_alone!();
        let _state = StateGuard::enter(10, 10);
        let active = enter_submit_guard();
        let held = Arc::new(AtomicBool::new(false));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            batch(|| {
                retire(FlagOnDrop(held.clone()));
                panic!("synthetic sweep failure");
            });
        }));
        assert!(result.is_err());
        assert!(!held.load(SeqCst));
        assert_eq!(SUBMIT_WINDOW.lock().unwrap().pending_retired.len(), 1);
        // Abort the pre-started token; normal retirement may now release.
        drop(active);
        assert!(held.load(SeqCst));
        let outside = Arc::new(AtomicBool::new(false));
        retire(FlagOnDrop(outside.clone()));
        assert!(outside.load(SeqCst), "capture did not leak out of sweep");
    }
}
