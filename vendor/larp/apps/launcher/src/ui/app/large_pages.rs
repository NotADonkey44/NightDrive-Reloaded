// SPDX-License-Identifier: GPL-3.0-or-later
//! Large memory pages, as Settings shows them and the start of the game uses them.

use super::{App, Msg, NoticeKind};
use crate::core::Os;
use crate::core::large_pages::{self, Change, Choice, ENV_MIMALLOC_LARGE_PAGES, LargePageStatus, Outcome};

/// What is known of the account's right to large pages.
pub struct LargePages {
    pub status: LargePageStatus,
    /// Windows is being asked to change it.
    pub pending: bool,
    /// What was changed since the launcher started. Its own programs, the game too, see it
    /// only after the next sign-in.
    pub changed: Option<Change>,
}

impl LargePages {
    /// Of a made-up player nothing is known: the account is that of the person at the keyboard.
    pub(super) fn new(real: bool) -> Self {
        let status = if real { large_pages::detect_status() } else { LargePageStatus::Unknown };
        Self { status, pending: false, changed: None }
    }
}

impl App {
    /// What there is to choose, on Windows, the only place with this setting.
    pub fn large_pages_choice(&self) -> Option<Choice> {
        let by_hand = || {
            self.env.get(ENV_MIMALLOC_LARGE_PAGES).or_else(|| self.user.get(ENV_MIMALLOC_LARGE_PAGES))
        };
        (self.os == Os::Windows)
            .then(|| large_pages::choice(self.large_pages.status, self.sys.ram_mb, by_hand()))
    }

    /// The game is told only when the player turned them on and it can have them.
    pub fn uses_large_pages(&self) -> bool {
        self.cfg.large_pages && self.large_pages_choice() == Some(Choice::Ready)
    }

    /// Asks Windows to change the account's right, in the background: the prompt can stay open.
    pub fn change_large_pages(&mut self, change: Change) {
        if self.large_pages.pending || !self.user.is_real() || self.os != Os::Windows {
            return;
        }
        self.large_pages.pending = true;
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let result = large_pages::change_for_current_user(change).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::LargePages(result));
            wake();
        });
    }

    /// Windows has answered.
    pub fn large_pages_changed(&mut self, result: Result<Outcome, String>) {
        self.large_pages.pending = false;
        let (kind, text) = match result {
            Ok(Outcome::Granted) => {
                self.large_pages.changed = Some(Change::Grant);
                self.cfg.large_pages = true;
                self.save_cfg();
                (NoticeKind::Success, "This account has the right now. Sign out of Windows and in again, then the game uses large memory pages.".to_owned())
            }
            Ok(Outcome::AlreadyAvailable) => (NoticeKind::Info, "This account has the right already.".into()),
            Ok(Outcome::Removed) => {
                self.large_pages.changed = Some(Change::Remove);
                self.cfg.large_pages = false;
                self.save_cfg();
                (NoticeKind::Success, "The right is taken from this account. Its programs lose it when you sign out of Windows.".into())
            }
            Ok(Outcome::FromAGroup) => (NoticeKind::Info, "This account has the right from a group it belongs to, so nothing was changed.".into()),
            Ok(Outcome::Canceled) => (NoticeKind::Info, "Nothing was changed.".into()),
            Err(why) => (NoticeKind::Error, format!("Windows did not change the right: {why}")),
        };
        self.notify(kind, text);
    }
}
