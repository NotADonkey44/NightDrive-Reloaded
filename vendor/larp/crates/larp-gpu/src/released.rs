//! When the title released a texture that view slots still show.
//!
//! The look at the view slots after a frame reset (`crate::host`
//! `StaleSchedule`) needs two things of a texture the title released:
//!
//! - **How long ago.** A list recorded before the release and not submitted
//!   yet may still pick the texture's slot by its index, so the slot keeps
//!   the texture for [`FRAMES`] frames from its own release ([`aged`]), as a
//!   slot the title frees does (`crate::slotfree`), whenever the reset was.
//! - **That there is one.** The title may hold a replaced target for
//!   minutes and release it long after the looks that follow the reset. Once
//!   enough bytes were released while something still held them, another
//!   look is due ([`look`]).
//!
//! The frame of the release is private data of the host copy, so it goes
//! with it.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::GUID;

/// Frames begun since a release before a slot lets go of the texture
/// (`crate::slotfree`'s, whose module comment has the count).
pub(crate) const FRAMES: u64 = 3;

/// The private data of a released texture: the frame of its release.
const RELEASED: GUID = GUID::from_u128(0x5f1c_7a3e_0b64_4d29_9c8e_47d2_60b1_a3f5);
const STAMP: u32 = size_of::<u64>() as u32;

/// A look reads every view slot, so one that no reset brings waits until it
/// can give back this much. Less than this may stay until the next reset.
const ENOUGH: u64 = 32 << 20;
/// The least time between two looks that no reset brings.
const APART_MS: u64 = 5_000;

/// Textures released while something held them, and not looked for since.
struct Owed {
    /// Frame of the release and bytes, oldest first.
    list: VecDeque<(u64, u64)>,
    /// When the last look began.
    looked: Option<u64>,
}

impl Owed {
    const fn new() -> Self {
        Owed { list: VecDeque::new(), looked: None }
    }

    fn released(&mut self, frame: u64, bytes: u64) {
        match self.list.back_mut() {
            Some((last, sum)) if *last == frame => *sum += bytes,
            _ => self.list.push_back((frame, bytes)),
        }
    }

    fn bytes(&self) -> u64 {
        self.list.iter().map(|&(_, bytes)| bytes).sum()
    }

    /// Whether to look at time `now` in `frame`: `reset` says so, or enough
    /// is old enough. The look takes what is.
    fn look(&mut self, reset: bool, now: u64, frame: u64) -> bool {
        let old = self.list.iter().take_while(|&&(released, _)| over(released, frame)).count();
        let bytes: u64 = self.list.iter().take(old).map(|&(_, bytes)| bytes).sum();
        let apart = self.looked.is_none_or(|at| now >= at.saturating_add(APART_MS));
        if !reset && (bytes < ENOUGH || !apart) {
            return false;
        }
        self.list.drain(..old);
        self.looked = Some(now);
        true
    }
}

static OWED: Mutex<Owed> = Mutex::new(Owed::new());
/// The bytes in `OWED`, for the submissions that find too few.
static BYTES: AtomicU64 = AtomicU64::new(0);

/// Whether the lists that could name a texture released in frame `released`
/// are submitted in `frame`.
fn over(released: u64, frame: u64) -> bool {
    frame >= released.saturating_add(FRAMES)
}

/// The title released a texture whose host copy is `texture`, held by the
/// caller. `owed`: its bytes, if nothing but a look at the slots gives them
/// back.
pub(crate) fn released(texture: &ID3D12Resource, owed: Option<u64>) {
    // No slot shows a texture with one reference, and none will: its views
    // have ended.
    if crate::host::references(texture) < 2 {
        return;
    }
    let frame = crate::frame::current();
    // SAFETY: a plain call on a live object, which copies the stamp.
    if unsafe { texture.SetPrivateData(&RELEASED, STAMP, Some((&raw const frame).cast())) }.is_err() {
        return;
    }
    if let Some(bytes) = owed {
        let mut all = OWED.lock().unwrap_or_else(|e| e.into_inner());
        all.released(frame, bytes);
        BYTES.store(all.bytes(), Relaxed);
    }
}

/// Whether the title released `texture` long enough before `frame` for a
/// slot to let go of it.
pub(crate) fn aged(texture: &ID3D12Resource, frame: u64) -> bool {
    let (mut released, mut size) = (0u64, STAMP);
    // SAFETY: a plain query on a live object, into a place of the size given.
    let asked = unsafe { texture.GetPrivateData(&RELEASED, &mut size, Some((&raw mut released).cast())) };
    asked.is_ok() && size == STAMP && over(released, frame)
}

/// Whether a submission at time `now` in `frame` looks at the slots: a reset
/// says so (`reset`), or enough was released since. Called under the
/// submission lock.
pub(crate) fn look(reset: bool, now: u64, frame: u64) -> bool {
    if !reset && BYTES.load(Relaxed) < ENOUGH {
        return false;
    }
    let mut all = OWED.lock().unwrap_or_else(|e| e.into_inner());
    let look = all.look(reset, now, frame);
    BYTES.store(all.bytes(), Relaxed);
    look
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_no_reset_brings_waits_for_enough_bytes_old_enough() {
        let mut s = Owed::new();
        s.released(10, ENOUGH - 1);
        assert!(!s.look(false, 1_000, 100), "too little to read every slot for");
        s.released(100, 1);
        assert!(!s.look(false, 1_000, 100 + FRAMES - 1), "a list from before the release may be unsubmitted");
        assert!(s.look(false, 1_000, 100 + FRAMES));
        assert_eq!(s.bytes(), 0, "the look takes them");
        assert!(!s.look(false, 100_000, 1_000), "nothing was released since");

        s.released(1_000, ENOUGH);
        assert!(!s.look(false, 1_000 + APART_MS - 1, 2_000));
        assert!(s.look(false, 1_000 + APART_MS, 2_000));
    }

    #[test]
    fn a_look_after_a_reset_leaves_what_was_just_released_owed() {
        let mut s = Owed::new();
        s.released(10, 5);
        s.released(20, ENOUGH);
        assert!(s.look(true, 1_000, 20));
        assert_eq!(s.bytes(), ENOUGH);
        assert!(!s.look(false, 1_100, 20 + FRAMES), "too soon after the last");
        assert!(s.look(false, 1_000 + APART_MS, 20 + FRAMES));
        assert!(s.look(true, 1_000 + APART_MS, 20 + FRAMES), "a reset's look waits for nothing");
    }
}
