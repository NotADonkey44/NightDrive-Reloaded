// SPDX-License-Identifier: GPL-3.0-or-later
//! The PC checks as the screens show them: read in the background, and asked again for
//! real dangers when the player presses PLAY.

use super::{App, Msg, Page};
use crate::core::pccheck::{self, Check, Facts, Help, Reading, Role, State};
use crate::core::timefmt;
use std::path::PathBuf;

#[derive(Default)]
pub struct PcChecks {
    /// What was read last.
    reading: Option<Reading>,
    /// Counts the askings; an answer to an earlier one is dropped.
    request: u64,
    pending: bool,
    /// What PLAY asks about before the game starts.
    pub question: Option<Vec<Check>>,
    /// The question came from Benchmark: "Play anyway" starts that and not the game.
    pub(super) for_benchmark: bool,
    /// What the player started the game with all the same, until the launcher is closed.
    accepted: Vec<String>,
    /// The PC of a made-up player (tests, `--demo`): the real one is never read for them.
    pub made_up: Option<Reading>,
}

impl App {
    fn folders_to_check(&self) -> Vec<(Role, PathBuf)> {
        let at = self.places();
        self.game
            .as_ref()
            .map(|g| (Role::Game, g.dir.clone()))
            .into_iter()
            .chain([
                (Role::Larp, self.larp_root()),
                (Role::Cache, at.cache),
                (Role::Saves, at.data),
            ])
            .collect()
    }

    /// Reads the PC once for Home and the page. Opening the page reads it anew.
    pub(super) fn look_at_pc(&mut self) {
        if self.cfg.onboarded
            && matches!(self.page, Page::Home | Page::PcChecks)
            && !self.pc.pending
            && self.pc.reading.is_none()
        {
            self.check_pc_again();
        }
    }

    pub fn check_pc_again(&mut self) {
        self.pc.request = self.pc.request.wrapping_add(1);
        if !self.user.is_real() {
            self.pc.reading = self.pc.made_up.clone();
            return;
        }
        self.pc.pending = true;
        let (request, folders) = (self.pc.request, self.folders_to_check());
        let card = self.gpu.primary().map_or(String::new(), |c| c.name.clone());
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::PcRead(request, pccheck::read(&card, &folders)));
            wake();
        });
    }

    pub(super) fn pc_read(&mut self, request: u64, reading: Reading) {
        if request == self.pc.request {
            self.pc.pending = false;
            self.pc.reading = Some(reading);
        }
    }

    pub fn pc_pending(&self) -> bool {
        self.pc.pending
    }

    /// What was found, the worst first; `None` before the first answer.
    pub fn pc_checks(&self) -> Option<Vec<Check>> {
        let reading = self.pc.reading.as_ref()?;
        Some(pccheck::checks(&Facts {
            os: self.os,
            reading,
            sys: &self.sys,
            gpu: &self.gpu,
            console: self.console_profile(),
            small_card_on: self.small_card_on(),
            heap: self.shader_heap_state(),
            shader_cache: self.shader_cache_limit(),
            now: timefmt::now_unix(),
        }))
    }

    /// What Home mentions: a danger always, the rest until the player has seen it, and
    /// nothing that Home says by itself.
    pub fn pc_findings(&self) -> Vec<Check> {
        let mut found = self.pc_checks().unwrap_or_default();
        found.retain(|c| match c.state {
            State::Danger => true,
            State::Look => !c.on_home && !self.cfg.pc_checks_seen.contains(&c.id),
            State::Unknown | State::Fine => false,
        });
        found
    }

    /// Home does not mention these again; the page still shows them.
    pub fn pc_findings_seen(&mut self) {
        let seen = self.pc_findings().into_iter().map(|c| c.id);
        self.cfg.pc_checks_seen.extend(seen);
        self.save_cfg();
    }

    /// PLAY and Benchmark: whether something found just now can end the game. Asked once per finding
    /// until the launcher is closed.
    pub(super) fn asks_about_pc(&mut self) -> bool {
        let fresh = if self.user.is_real() {
            pccheck::read_dangers(&self.data_dir())
        } else {
            self.pc.made_up.clone().unwrap_or_default()
        };
        let mut found = pccheck::dangers(&fresh);
        found.retain(|c| !self.pc.accepted.contains(&c.id));
        self.pc.for_benchmark = false;
        self.pc.question = (!found.is_empty()).then_some(found);
        self.pc.question.is_some()
    }

    pub fn play_on_this_pc(&mut self) {
        if let Some(asked) = self.pc.question.take() {
            self.pc.accepted.extend(asked.into_iter().map(|c| c.id));
            if self.pc.for_benchmark {
                self.benchmark();
            } else {
                self.play();
            }
        }
    }

    pub fn help_with_pc(&mut self, help: Help) {
        match help {
            Help::Windows(page) => self.open_windows_page(page),
            Help::Driver(url) => self.open_url(url),
            Help::ShaderHeap => self.go_to_section(super::FOLDERS_SECTION),
            Help::Recommended => self.run_action(super::Action::Recommended),
        }
    }
}
