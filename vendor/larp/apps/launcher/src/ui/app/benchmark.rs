// SPDX-License-Identifier: GPL-3.0-or-later
//! State and actions for running the built-in `downtown` benchmark route
//! without automatically modifying player settings, saves, or regular session
//! statistics. Each run reserves its own log file so concurrent launches never
//! truncate `play.log` or mix results.

use super::{Action, App, NoticeKind};
use crate::core::benchmark::{self, BenchTracker, LogTailer, Outcome, Phase};
use crate::core::inifile::{Dialect, KeyValueFile};
use crate::core::larp::{Ended, Running};
use crate::core::{Os, discord, endreason, install, larp, logs, safemode, timefmt};
use std::path::{Path, PathBuf};

const MAX_REASON_CHARS: usize = 240;

struct LiveBench {
    tracker: BenchTracker,
    tailer: LogTailer,
    log_path: PathBuf,
    marker_run_id: String,
    marker_cache_dir: Option<PathBuf>,
    seen_phase: Phase,
    seen_fg: bool,
}

#[derive(Default)]
pub struct BenchmarkState {
    /// True while `App::running` holds a benchmark run instead of a regular session.
    pub active: bool,
    /// Windows only: `user.ps1` exists beside the package root and is not run by direct benchmark launch.
    pub user_ps1_note: bool,
    /// Outcome of the most recent benchmark run in this launcher session.
    pub last: Option<Outcome>,
    last_log_path: Option<PathBuf>,
    live: Option<LiveBench>,
}

impl BenchmarkState {
    pub fn phase(&self) -> Option<Phase> {
        self.live.as_ref().map(|l| l.tracker.phase())
    }

    pub fn detail(&self) -> Option<&str> {
        self.live.as_ref().map(|l| l.tracker.detail())
    }

    pub fn save_id(&self) -> Option<&str> {
        self.live.as_ref().and_then(|l| l.tracker.save_id())
    }

    pub fn log_name(&self) -> Option<&str> {
        self.live.as_ref().map(|l| l.tracker.log_name())
    }

    pub fn live_log_path(&self) -> Option<&Path> {
        self.live.as_ref().map(|l| l.log_path.as_path())
    }

    pub fn current_log_path(&self) -> Option<&Path> {
        self.live_log_path().or(self.last_log_path.as_deref())
    }

    pub fn frame_gen_seen(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.tracker.frame_gen_seen())
    }

    pub fn completed_result(&self) -> Option<&benchmark::BenchResult> {
        self.live.as_ref().and_then(|l| l.tracker.completed_result())
    }

    pub fn dismiss(&mut self) {
        self.last = None;
        self.last_log_path = None;
    }

    #[doc(hidden)]
    pub fn set_live_for_test(&mut self, tracker: BenchTracker) {
        self.active = true;
        self.live = Some(LiveBench {
            seen_phase: tracker.phase(),
            seen_fg: tracker.frame_gen_seen(),
            log_path: PathBuf::from(tracker.log_name()),
            marker_run_id: "bench-test-0".to_owned(),
            marker_cache_dir: None,
            tracker,
            tailer: LogTailer::new(PathBuf::new(), std::time::SystemTime::now()),
        });
    }

    #[doc(hidden)]
    pub fn set_last_log_for_test(&mut self, path: PathBuf) {
        self.last_log_path = Some(path);
    }
}

fn format_reason(text: &str, redactor: &logs::Redactor) -> String {
    let clean = redactor.apply(text);
    let line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_REASON_CHARS) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

impl App {
    /// Starts the `downtown` benchmark route with an explicit `--bench-route downtown`
    /// flag and its own reserved log file, without running save sync, automatic save
    /// backups, or modifying `game-dir.txt`, settings, or `stats.json`.
    pub fn benchmark(&mut self) {
        if self.can_play().is_ok() && self.asks_about_pc() {
            self.pc.for_benchmark = true;
            return;
        }
        let result = (|| {
            self.can_play()?;
            if !self.sync.let_go() {
                return Err("The saves are being put in place. Try again in a moment.".into());
            }
            let game = self.game.clone().ok_or("No game folder.")?;
            let root = self.larp_root();
            if install::interrupted(&root) {
                return Err(
                    "An earlier install or Go back was cut short. Start PLAY or open Versions to settle it before benchmarking."
                        .into(),
                );
            }
            let at = self.places();
            let env_file = KeyValueFile::load(&at.env_file, larp::env_dialect(self.os))
                .map_err(|e| {
                    format!(
                        "{} could not be read ({e}), so the benchmark was not started.",
                        at.env_file.display()
                    )
                })?;
            let options_path = root.join("options.ini");
            let options_file = KeyValueFile::load(&options_path, Dialect::Ini).map_err(|e| {
                format!(
                    "{} could not be read ({e}), so the benchmark was not started.",
                    options_path.display()
                )
            })?;
            let now_unix = timefmt::now_unix();
            let log_path = larp::reserve_benchmark_log(&at.logs_dir(), now_unix)?;
            let marker_run_id = larp::next_benchmark_marker_run_id(now_unix);
            let log_name = log_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| log_path.to_string_lossy().into_owned());
            let profile = self.console_profile();
            let mut plan = match larp::benchmark_launch_plan(
                &root,
                self.os,
                profile,
                self.cfg.keep_intro,
                &game.exe,
                &env_file,
                &options_file,
                log_path.clone(),
                &marker_run_id,
            ) {
                Ok(plan) => plan,
                Err(e) => {
                    let _ = std::fs::remove_file(&log_path);
                    return Err(e);
                }
            };
            plan.large_pages = self.uses_large_pages();
            let build = self.larp_version().unwrap_or_default();
            let user_ps1_note = self.os == Os::Windows && root.join("user.ps1").is_file();
            let win_log_override_note = self.os == Os::Windows
                && env_file
                    .get("LARP_LOG")
                    .is_some_and(|v| !v.trim().is_empty());
            self.console.push(format!(
                "[launcher] starting {} benchmark as {} (log: {log_name}; generated frames excluded)",
                benchmark::ROUTE,
                profile.label()
            ));
            if win_log_override_note {
                self.console.push(format!(
                    "[launcher] Note: keeping {} for this benchmark run.",
                    benchmark::BENCH_ROUTE_LOG_DIRECTIVE
                ));
            } else if self.os == Os::Linux {
                self.console.push(format!(
                    "[launcher] Note: leaving LARP_LOG precedence to linux/run.sh; the runner keeps {}.",
                    benchmark::BENCH_ROUTE_LOG_DIRECTIVE
                ));
            }
            if user_ps1_note {
                self.console.push(
                    "[launcher] Note: user.ps1 is not executed during benchmark launches."
                        .to_owned(),
                );
            }
            let marker_cache_dir = if self.os == Os::Linux {
                Some(at.cache.clone())
            } else {
                larp::cache_dir_from_plan(&plan).or_else(|| larp::query_cache_dir_for_plan(&plan))
            };
            let run = match Running::start(&plan, &self.console, self.wake.clone()) {
                Ok(run) => run,
                Err(e) => {
                    let _ = std::fs::remove_file(&log_path);
                    return Err(e);
                }
            };
            Ok((
                run,
                log_path,
                log_name,
                marker_run_id,
                marker_cache_dir,
                game.title,
                profile.label().to_owned(),
                build,
                user_ps1_note,
            ))
        })();
        if let Some((
            run,
            log_path,
            log_name,
            marker_run_id,
            marker_cache_dir,
            title,
            profile,
            build,
            user_ps1_note,
        )) = self.report(result, |_| String::new())
        {
            self.safe_mode = None;
            let tracker = BenchTracker::new(profile, build, title, log_name);
            let tailer = LogTailer::new(log_path.clone(), run.began);
            self.benchmark.active = true;
            self.benchmark.user_ps1_note = user_ps1_note;
            self.benchmark.last = None;
            self.benchmark.last_log_path = Some(log_path.clone());
            self.benchmark.live = Some(LiveBench {
                seen_phase: tracker.phase(),
                seen_fg: false,
                log_path,
                marker_run_id,
                marker_cache_dir,
                tracker,
                tailer,
            });
            if self.cfg.discord_presence {
                let title = if self.cfg.discord_show_title {
                    self.game
                        .as_ref()
                        .map_or(String::new(), |g| g.title.clone())
                } else {
                    "Benchmarking with LARP".to_owned()
                };
                self.presence = discord::Presence::connect(&self.cfg.discord_client_id).ok();
                let console = self.console_profile().label();
                if let Some(p) = &mut self.presence {
                    let _ = p.set(&title, console, run.started_unix);
                }
            }
            self.running = Some(run);
            if self.cfg.while_playing == crate::core::config::WhilePlaying::Minimise {
                self.window = super::window::WindowForGame::Minimise;
            }
        }
    }

    pub(super) fn poll_benchmark(&mut self) {
        let Some(live) = &mut self.benchmark.live else {
            return;
        };
        live.tailer.poll(&mut live.tracker);
        let phase = live.tracker.phase();
        if phase != live.seen_phase {
            live.seen_phase = phase;
            self.console.push(format!(
                "[launcher] benchmark: {} — {}",
                phase.label(),
                live.tracker.detail()
            ));
        }
        let fg = live.tracker.frame_gen_seen();
        if fg && !live.seen_fg && !phase.is_terminal() {
            live.seen_fg = true;
            self.console.push(
                "[launcher] benchmark: frame generation detected; generated frames are excluded from the score."
                    .to_owned(),
            );
        }
    }

    pub(super) fn benchmark_ended(&mut self, run: Running, ended: Ended) {
        self.look_for_safe_mode(run.began);
        let Some(mut live) = self.benchmark.live.take() else {
            self.benchmark.active = false;
            return;
        };
        live.tailer.finish(&mut live.tracker);
        self.benchmark.active = false;
        self.benchmark.last_log_path = Some(live.log_path.clone());
        // STOP leaves a crash marker behind; remove it only in the cache directory
        // this launch actually passed to the child, when unlocked and `run=<id>` matches.
        if ended.stopped
            && let Some(cache_dir) = live.marker_cache_dir.as_deref()
        {
            let _ = safemode::forget_stopped_run_by_id(cache_dir, &live.marker_run_id);
        }
        if let Some(mut p) = self.presence.take() {
            let _ = p.clear();
        }
        self.disk.forget();

        let redactor = logs::Redactor::for_this_pc(&self.cfg.game_dir);
        let fallback_reason = if !ended.stopped && ended.signal.is_none() && ended.code != 0 {
            endreason::of_run(&live.log_path, run.began, &self.build_line(), &redactor)
        } else {
            None
        };
        let outcome = live
            .tracker
            .finish(ended, fallback_reason, |s| format_reason(s, &redactor));
        match &outcome {
            Outcome::Completed(res) => {
                self.notify(
                    NoticeKind::Success,
                    format!(
                        "Benchmark complete: {:.2} FPS (1% low {:.2}, p99 {:.2} ms; generated frames excluded).",
                        res.fps, res.low1_fps, res.p99_ms
                    ),
                );
            }
            Outcome::NoResult { reason, .. } => {
                self.notify_with(
                    NoticeKind::Error,
                    "Benchmark finished with no result.".to_owned(),
                    Some(reason.clone()),
                    Some(("Collect logs", Action::CollectLogs)),
                );
            }
            Outcome::Interrupted { reason, .. } => {
                if ended.stopped {
                    self.notify_with(
                        NoticeKind::Info,
                        "Benchmark interrupted.".to_owned(),
                        Some(reason.clone()),
                        None,
                    );
                } else {
                    self.notify_with(
                        NoticeKind::Error,
                        "Benchmark interrupted.".to_owned(),
                        Some(reason.clone()),
                        Some(("Collect logs", Action::CollectLogs)),
                    );
                }
            }
        }
        self.benchmark.last = Some(outcome);
    }
}
