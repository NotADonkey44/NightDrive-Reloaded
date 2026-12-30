// SPDX-License-Identifier: GPL-3.0-or-later
//! The setup beyond its questions: the step that looks at the PC and offers the
//! recommended settings, and going through the setup again from Settings. Nothing the
//! player has is changed before "Get Started", and nothing they did not agree to.

use super::{App, NoticeKind};
use crate::core::pccheck::{Check, State};
use crate::core::recommend::{self, Review};

/// The step with the PC. Looked at once, when the step is first shown, and again after a
/// game that was open.
#[derive(Default)]
pub struct SetupPc {
    looked: bool,
    /// The recommended settings, with the player's ticks.
    pub review: Option<Review>,
    /// Why there are none.
    pub none: String,
    /// The player chose "Use these settings".
    pub agreed: bool,
}

impl SetupPc {
    /// There is a recommended setting to set.
    pub fn any_ticked(&self) -> bool {
        let mut items = self.review.iter().flat_map(|r| &r.items);
        items.any(|i| i.on && i.left.is_none())
    }
}

impl App {
    /// The setup is on the screen: the first one, or one asked for in Settings.
    pub fn in_setup(&self) -> bool {
        !self.cfg.onboarded || self.setup_again
    }

    pub fn run_setup_again(&mut self) {
        if self.game_runs() {
            self.notify(NoticeKind::Error, "Close the game before going through the setup.");
            return;
        }
        self.setup_again = true;
        self.onboarding_step = 0;
        self.onboarding_error = None;
        self.found_games.clear();
        self.path_input = self.cfg.game_dir.clone();
        self.setup_pc = SetupPc::default();
        self.first_window = Default::default();
        self.see_whether_window_is_asked();
    }

    /// Back to the launcher in the middle of a setup that was asked for in Settings.
    pub fn close_setup(&mut self) {
        self.setup_again = false;
        self.first_window.asked = false;
        self.setup_pc = SetupPc::default();
    }

    pub fn look_for_setup(&mut self) {
        if std::mem::replace(&mut self.setup_pc.looked, true) {
            return;
        }
        self.check_pc_again();
        if self.game.is_none() {
            self.setup_pc.none = "The recommended settings are kept for each game, so they need your game folder. You find them later in Settings.".to_owned();
            return;
        }
        match self.build_review() {
            Err((_, why)) => self.setup_pc.none = why,
            Ok(review) if review.items.is_empty() => {
                self.setup_pc.none = recommend::text("recommend.none").to_owned();
            }
            Ok(review) => self.setup_pc.review = Some(review),
        }
    }

    /// Another step is shown: the one with the PC looks again if a game was open then.
    pub fn left_pc_step(&mut self) {
        if self.setup_pc.none == Self::GAME_OPEN {
            self.setup_pc = SetupPc::default();
        }
    }

    /// What the PC checks found, without what is fine or not known.
    pub fn setup_findings(&self) -> Vec<Check> {
        let mut found = self.pc_checks().unwrap_or_default();
        found.retain(|c| matches!(c.state, State::Danger | State::Look));
        found
    }

    /// The ticked settings, when the player chose to use them.
    pub(super) fn take_agreed(&mut self) -> Option<Review> {
        let step = std::mem::take(&mut self.setup_pc);
        let agreed = step.agreed && step.any_ticked();
        step.review.filter(|_| agreed)
    }

    /// The player took the tick from a console that was recommended.
    pub(super) fn refused_console(&self) -> bool {
        self.setup_pc.review.iter().flat_map(|r| &r.items).any(|i| {
            i.change.line.key == "console" && !i.on && i.left.is_none() && i.note.is_none()
        })
    }
}
