//! What the handbrake key does while a prompt of the title is on the screen:
//! at the wheel it is A, so the prompt that names its on-foot button gets
//! that button too.

use super::{A, Bindings};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// One hold of the handbrake key and the prompt that was up when it began.
pub(super) struct Press {
    held: AtomicBool,
    prompted: AtomicU32,
}

pub(super) static PRESS: Press = Press::new();

impl Press {
    pub(super) const fn new() -> Self {
        Self { held: AtomicBool::new(false), prompted: AtomicU32::new(0) }
    }

    /// The buttons the prompts asked for when the key went down, until it is
    /// let go. `held`: the key itself, wherever the player is; `braking`: it
    /// is held where it brakes. A press that began anywhere else, or before
    /// the prompt came up, answers nothing.
    pub(super) fn prompted_when_pressed(&self, held: bool, braking: bool, prompted: u32) -> u32 {
        let was_held = self.held.swap(held, Ordering::Relaxed);
        if !held {
            return 0;
        }
        if !was_held {
            let prompted = if braking { prompted } else { 0 };
            self.prompted.store(prompted, Ordering::Relaxed);
            if prompted != 0 {
                tracing::debug!("vehicle controls: handbrake key pressed with a prompt on screen (buttons {prompted:#x})");
            }
        }
        if braking { self.prompted.load(Ordering::Relaxed) } else { 0 }
    }
}

/// The pad's buttons while the handbrake key brakes: `others` (what the other
/// keys press), A for the brake, and the key's on-foot button if a prompt
/// asked for it. Where that prompt offers A as well, the brake would choose
/// that one too, so A is left to the other keys.
pub(super) fn brake_and_answer(cfg: &Bindings, prompted: u32, others: u32) -> u32 {
    let on_foot =
        cfg.buttons.iter().filter(|&&(vk, _)| vk == cfg.handbrake_vk).fold(0, |all, &(_, bit)| all | bit);
    let answer = on_foot & prompted;
    if answer != 0 && prompted & A != 0 { others | answer } else { others | answer | A }
}
