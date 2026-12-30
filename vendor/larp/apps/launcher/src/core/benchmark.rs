// SPDX-License-Identifier: GPL-3.0-or-later
//! The built-in `downtown` benchmark route (`LARP_BENCH_ROUTE=downtown`) as the
//! launcher tracks it from `play.log`: live warm-up/scoring phase, final outcome
//! (`Completed`, `NoResult`, or `Interrupted`), incremental log tailing, and a
//! plain-text summary card.
//!
//! Only the game's own present intervals reported on
//! `bench route: downtown: result of laps 2 to 3:` are accepted as a score.
//! Five-second `larp_gpu::host:` averages and `frame generation shown:` lines
//! are never used as benchmark FPS.

use super::larp::Ended;
use super::safemode::written_since;
use super::stats::without_colours;
use super::timefmt;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::SystemTime;

pub const ROUTE: &str = "downtown";
pub const EXPECTED_GAME_BUILD: &str = "1.0.2.1";
pub const BENCH_ROUTE_LOG_DIRECTIVE: &str = "larp_hle::benchroute=info";
pub const SAFE_MODE_RUN_ID_ENV: &str = "LARP_SAFE_MODE_RUN_ID";
pub const UNSUPPORTED_RUNNER_MESSAGE: &str = "This LARP runner does not support --bench-route (older build). Update LARP before benchmarking; your save was not opened.";

/// Whether frame generation actually presented generated frames during the
/// scored laps (2 and 3), as recorded by `benchroute` in the result line.
/// Missing or unrecognized fields in older logs map to `Unknown`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FgShown {
    Yes,
    No,
    #[default]
    Unknown,
}

impl FgShown {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("yes") => Self::Yes,
            Some("no") => Self::No,
            _ => Self::Unknown,
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            Self::Yes => "Frame generation (laps 2-3): active (generated frames excluded).",
            Self::No => "Frame generation (laps 2-3): not shown.",
            Self::Unknown => "Frame generation (laps 2-3): unknown.",
        }
    }
}

const DOWNTOWN_PREFIX: &str = "bench route: downtown:";
const ROUTE_PREFIX: &str = "bench route:";
const ROUTE_STOPPED: &str = "bench route: stopped:";
const ROUTE_ENV_ERROR: &str = "LARP_BENCH_ROUTE:";
const FRAME_GEN_SHOWN: &str = "frame generation shown:";
const UNNAMED_GPU: &str = "the adapter of the host device is not named by the system";
const UNSUPPORTED_ARG_NEEDLE: &str = "unexpected argument '--bench-route'";

pub fn is_unsupported_runner(text: &str) -> bool {
    text.to_ascii_lowercase().contains(UNSUPPORTED_ARG_NEEDLE)
}

const READ_CHUNK: usize = 64 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_BYTES_PER_POLL: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Process launched; waiting for route hooks and player in world.
    Starting,
    /// Player is in the world; waiting for settle, terrain, or vehicle spawn.
    Preparing,
    /// Lap 1 of 3 (warm-up, excluded from the score).
    WarmUp,
    /// Scored lap (`2` or `3`).
    Scoring { lap: u32 },
    /// Valid `result of laps 2 to 3:` recorded; locked even if the flight goes on.
    Completed,
    /// Route ended scored laps with `no result:` or an unreadable result line.
    NoResult,
    /// Route stopped, game exited, or user stopped before a scored result existed.
    Interrupted,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Starting => "Starting",
            Phase::Preparing => "Preparing",
            Phase::WarmUp => "Warm-up (Lap 1 of 3, not counted)",
            Phase::Scoring { lap: 2 } => "Scoring (Lap 2 of 3)",
            Phase::Scoring { lap: 3 } => "Scoring (Lap 3 of 3)",
            Phase::Scoring { .. } => "Scoring",
            Phase::Completed => "Completed",
            Phase::NoResult => "No result",
            Phase::Interrupted => "Interrupted",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Phase::Completed | Phase::NoResult | Phase::Interrupted)
    }
}

/// Measured figures from `bench route: downtown: result of laps 2 to 3:`.
/// Generated frames from frame generation are never included in these numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct BenchResult {
    pub route: String,
    pub profile: String,
    /// Build/commit printed by this run's own `larp   build ..., commit ...`
    /// log header (never the launcher's installed `BUILD.txt`).
    pub build: String,
    pub title: String,
    pub gpu: Option<String>,
    pub log_name: String,
    pub save_id: String,
    pub frames: u64,
    pub seconds: f64,
    pub fps: f64,
    pub low1_fps: f64,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub p999_ms: f64,
    pub longest_ms: f64,
    pub change_p95_ms: f64,
    pub over_50ms: u64,
    pub route_update_gap_s: Option<f64>,
    /// Generated-frame presentation state measured during scored laps 2-3 only,
    /// parsed from `fg_shown=yes|no|unknown` and frozen once the score is recorded.
    pub fg_shown: FgShown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Completed(BenchResult),
    NoResult {
        reason: String,
        save_id: Option<String>,
        profile: String,
        build: String,
        log_name: String,
        frame_gen_seen: bool,
    },
    Interrupted {
        reason: String,
        last_phase: Phase,
        save_id: Option<String>,
        profile: String,
        build: String,
        log_name: String,
        frame_gen_seen: bool,
    },
}

/// Tracks one benchmark run as log lines arrive.
#[derive(Clone, Debug)]
pub struct BenchTracker {
    phase: Phase,
    last_active_phase: Phase,
    detail: String,
    save_id: Option<String>,
    profile: String,
    logged_build: Option<String>,
    title: String,
    gpu: Option<String>,
    log_name: String,
    frame_gen_seen: bool,
    unsupported_runner: bool,
    result: Option<BenchResult>,
    reason: Option<String>,
}

impl BenchTracker {
    pub fn new(
        profile: impl Into<String>,
        _installed_build: impl Into<String>,
        title: impl Into<String>,
        log_name: impl Into<String>,
    ) -> Self {
        Self {
            phase: Phase::Starting,
            last_active_phase: Phase::Starting,
            detail: "Waiting for the game to load and enter the world.".to_owned(),
            save_id: None,
            profile: profile.into(),
            logged_build: None,
            title: title.into(),
            gpu: None,
            log_name: log_name.into(),
            frame_gen_seen: false,
            unsupported_runner: false,
            result: None,
            reason: None,
        }
    }

    pub fn completed_result(&self) -> Option<&BenchResult> {
        self.result.as_ref()
    }

    pub fn log_name(&self) -> &str {
        &self.log_name
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }

    pub fn save_id(&self) -> Option<&str> {
        self.save_id.as_deref()
    }

    pub fn frame_gen_seen(&self) -> bool {
        self.frame_gen_seen
    }

    pub fn feed_line(&mut self, raw: &str) {
        let clean = without_colours(raw);
        let line = clean.trim();
        if line.is_empty() {
            return;
        }
        if !self.phase.is_terminal()
            && self.logged_build.is_none()
            && let Some(build) = parse_larp_header_build(line)
        {
            self.logged_build = Some(build);
            return;
        }
        if !self.phase.is_terminal()
            && self.gpu.is_none()
            && let Some(rest) = line.strip_prefix("gpu")
            && rest.starts_with(char::is_whitespace)
        {
            let gpu = rest.trim();
            if !gpu.is_empty() && !gpu.starts_with(UNNAMED_GPU) {
                self.gpu = Some(gpu.to_owned());
            }
            return;
        }
        if is_unsupported_runner(line) {
            self.unsupported_runner = true;
            self.reason = Some(UNSUPPORTED_RUNNER_MESSAGE.to_owned());
            self.detail = UNSUPPORTED_RUNNER_MESSAGE.to_owned();
            return;
        }
        if line.contains(FRAME_GEN_SHOWN) {
            // Live hint only; completed score cards use `fg_shown=` from the
            // result line and freeze as soon as laps 2-3 finish.
            if !self.phase.is_terminal() {
                self.frame_gen_seen = true;
            }
            return;
        }
        if let Some((_, rest)) = line.split_once(DOWNTOWN_PREFIX) {
            self.handle_downtown(rest.trim());
            return;
        }
        if self.phase.is_terminal() {
            return;
        }
        if let Some((_, rest)) = line.split_once(ROUTE_STOPPED) {
            let reason = rest.trim();
            let text = if reason.is_empty() {
                "The benchmark route stopped before laps 2-3 finished.".to_owned()
            } else {
                reason.to_owned()
            };
            self.last_active_phase = self.phase;
            self.phase = Phase::Interrupted;
            self.reason = Some(text.clone());
            self.detail = text;
            return;
        }
        if let Some((_, rest)) = line.split_once(ROUTE_ENV_ERROR) {
            let msg = rest.trim();
            if !msg.is_empty() {
                self.reason = Some(msg.to_owned());
                self.detail = msg.to_owned();
            }
            return;
        }
        if let Some((_, rest)) = line.split_once(ROUTE_PREFIX) {
            let msg = rest.trim();
            if is_non_fatal_route_info(msg) {
                return;
            }
            if !msg.is_empty() {
                self.reason = Some(msg.to_owned());
                self.detail = msg.to_owned();
            }
        }
    }

    fn handle_downtown(&mut self, rest: &str) {
        if rest.starts_with("natives checked;") {
            if self.phase == Phase::Starting {
                self.detail = "Route hooks ready; load your save in the game menu.".to_owned();
            }
            return;
        }
        if rest.starts_with("the player is in the world;") {
            self.advance(Phase::Preparing, "Player in world; route setup starts in 15 s.");
            return;
        }
        if rest.starts_with("waiting for the ground") {
            self.advance(Phase::Preparing, "Waiting for terrain to load.");
            return;
        }
        if rest.starts_with("the ground loaded") {
            self.advance(Phase::Preparing, "Terrain loaded; spawning vehicle.");
            return;
        }
        if let Some(body) = rest.strip_prefix("start (") {
            if let Some(id) = parse_start_save_id(body) {
                self.save_id = Some(id);
            }
            self.advance(Phase::WarmUp, "Flying lap 1 of 3 (warm-up, does not count).");
            return;
        }
        if self.phase == Phase::Completed {
            // The flight keeps looping after lap 3; ignore later lap lines and keep the score.
            return;
        }
        if let Some(body) = rest.strip_prefix("crossed lap boundaries ") {
            if !self.phase.is_terminal() {
                self.detail = format!("Crossed lap boundaries ({body}); waiting for summary.");
            }
            return;
        }
        if let Some(body) = rest.strip_prefix("lap ")
            && let Some((num_str, _)) = body.split_once(':')
            && let Ok(lap) = num_str.trim().parse::<u32>()
        {
            match lap {
                1 => self.advance(
                    Phase::Scoring { lap: 2 },
                    "Warm-up finished; scoring lap 2 of 3.",
                ),
                2 => self.advance(
                    Phase::Scoring { lap: 3 },
                    "Lap 2 finished; scoring lap 3 of 3.",
                ),
                _ => {}
            }
            return;
        }
        if let Some(body) = rest.strip_prefix("result of laps 2 to 3:") {
            if self.phase.is_terminal() {
                return;
            }
            let logged_build = self
                .logged_build
                .as_deref()
                .unwrap_or("unknown (not logged)");
            match parse_result(
                body.trim(),
                &self.profile,
                logged_build,
                &self.title,
                self.gpu.clone(),
                &self.log_name,
            ) {
                Ok(res) => {
                    if !res.save_id.is_empty() {
                        self.save_id = Some(res.save_id.clone());
                    }
                    self.phase = Phase::Completed;
                    self.detail = format!(
                        "Completed: {:.2} FPS (1% low {:.2}, p99 {:.2} ms).",
                        res.fps, res.low1_fps, res.p99_ms
                    );
                    self.result = Some(res);
                }
                Err(why) => {
                    self.phase = Phase::NoResult;
                    self.reason = Some(why.clone());
                    self.detail = why;
                }
            }
            return;
        }
        if let Some(body) = rest.strip_prefix("no result:") {
            if self.phase.is_terminal() {
                return;
            }
            let reason = clean_no_result_reason(body);
            self.phase = Phase::NoResult;
            self.reason = Some(reason.clone());
            self.detail = reason;
        }
    }

    fn advance(&mut self, next: Phase, detail: &str) {
        if self.phase.is_terminal() {
            return;
        }
        self.phase = next;
        self.last_active_phase = next;
        self.detail = detail.to_owned();
    }

    /// Resolves the final run outcome when the game process exits.
    /// `redact` is applied to log-derived reason strings so local paths are masked.
    pub fn finish(
        self,
        ended: Ended,
        fallback_reason: Option<String>,
        redact: impl Fn(&str) -> String,
    ) -> Outcome {
        if let Some(res) = self.result {
            return Outcome::Completed(res);
        }
        match self.phase {
            Phase::NoResult => Outcome::NoResult {
                reason: redact(
                    self.reason
                        .as_deref()
                        .unwrap_or("The route finished without a valid score."),
                ),
                save_id: self.save_id,
                profile: self.profile,
                build: self
                    .logged_build
                    .unwrap_or_else(|| "unknown (not logged)".to_owned()),
                log_name: self.log_name,
                frame_gen_seen: self.frame_gen_seen,
            },
            _ => {
                let reason = if self.unsupported_runner {
                    UNSUPPORTED_RUNNER_MESSAGE.to_owned()
                } else {
                    self.reason
                        .as_deref()
                        .map(&redact)
                        .or(fallback_reason)
                        .unwrap_or_else(|| {
                            if ended.stopped {
                                "Stopped before laps 2-3 finished.".to_owned()
                            } else if let Some(signal) = ended.signal {
                                format!("Game ended by signal {signal} before laps 2-3 finished.")
                            } else if ended.code != 0 {
                                format!(
                                    "Game exited with code {} before laps 2-3 finished.",
                                    ended.code
                                )
                            } else {
                                "Game closed before laps 2-3 finished.".to_owned()
                            }
                        })
                };
                let last_phase = if self.phase == Phase::Interrupted {
                    self.last_active_phase
                } else {
                    self.phase
                };
                Outcome::Interrupted {
                    reason,
                    last_phase,
                    save_id: self.save_id,
                    profile: self.profile,
                    build: self
                        .logged_build
                        .unwrap_or_else(|| "unknown (not logged)".to_owned()),
                    log_name: self.log_name,
                    frame_gen_seen: self.frame_gen_seen,
                }
            }
        }
    }
}

fn parse_larp_header_build(line: &str) -> Option<String> {
    let rest = line.strip_prefix("larp")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start().strip_prefix("build")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let body = rest.trim_start();
    let end = body.find([' ', '\t', '(']).unwrap_or(body.len());
    let build = body[..end].trim();
    if build.is_empty() {
        return None;
    }
    let commit = body
        .split_once(", commit ")
        .map(|(_, c)| c.trim())
        .filter(|c| !c.is_empty() && *c != "unknown");
    Some(match commit {
        Some(c) => format!("{build} / {c}"),
        None => build.to_owned(),
    })
}

fn is_non_fatal_route_info(msg: &str) -> bool {
    msg.starts_with("time 12:00")
        || msg.starts_with("the title's TLS block found")
        || msg.starts_with("the script thread stopped; electing another")
        || msg.starts_with("runs in this script thread")
}

fn parse_start_save_id(body: &str) -> Option<String> {
    let (_, after) = body.split_once(", save ")?;
    let id = after.strip_suffix(')').unwrap_or(after).trim();
    (!id.is_empty()).then(|| id.to_owned())
}

fn clean_no_result_reason(body: &str) -> String {
    let trimmed = body.trim();
    let stripped = trimmed
        .strip_suffix(" Start the game again")
        .or_else(|| trimmed.strip_suffix(" Start the game again."))
        .unwrap_or(trimmed)
        .trim();
    if stripped.is_empty() {
        "The route finished without a valid score.".to_owned()
    } else {
        stripped.to_owned()
    }
}

fn parse_result(
    body: &str,
    profile: &str,
    build: &str,
    title: &str,
    gpu: Option<String>,
    log_name: &str,
) -> Result<BenchResult, String> {
    let mut map: HashMap<&str, &str> = HashMap::new();
    for token in body.split_whitespace() {
        if let Some((k, v)) = token.split_once('=') {
            map.insert(k, v);
        }
    }
    let req_u64 = |k: &str| -> Result<u64, String> {
        let raw = map
            .get(k)
            .ok_or_else(|| format!("Benchmark result line is missing '{k}'."))?;
        raw.parse::<u64>()
            .map_err(|_| format!("Benchmark result field '{k}' is invalid ({raw})."))
    };
    let req_f64 = |k: &str| -> Result<f64, String> {
        let raw = map
            .get(k)
            .ok_or_else(|| format!("Benchmark result line is missing '{k}'."))?;
        let val = raw
            .parse::<f64>()
            .map_err(|_| format!("Benchmark result field '{k}' is invalid ({raw})."))?;
        if !val.is_finite() || val < 0.0 {
            return Err(format!("Benchmark result field '{k}' is invalid ({raw})."));
        }
        Ok(val)
    };
    let frames = req_u64("frames")?;
    if frames == 0 {
        return Err("Benchmark result line reported 0 frames.".to_owned());
    }
    let seconds = req_f64("seconds")?;
    if seconds <= 0.0 {
        return Err("Benchmark result line reported 0 seconds.".to_owned());
    }
    let save_id = map
        .get("save")
        .copied()
        .ok_or_else(|| "Benchmark result line is missing 'save'.".to_owned())?
        .to_owned();
    let route_update_gap_s = match map.get("route_update_gap_s") {
        Some(raw) => {
            let val = raw
                .parse::<f64>()
                .map_err(|_| format!("Benchmark result field 'route_update_gap_s' is invalid ({raw})."))?;
            if !val.is_finite() || val < 0.0 {
                return Err(format!(
                    "Benchmark result field 'route_update_gap_s' is invalid ({raw})."
                ));
            }
            Some(val)
        }
        None => None,
    };
    Ok(BenchResult {
        route: ROUTE.to_owned(),
        profile: profile.to_owned(),
        build: build.to_owned(),
        title: title.to_owned(),
        gpu,
        log_name: log_name.to_owned(),
        save_id,
        frames,
        seconds,
        fps: req_f64("fps")?,
        low1_fps: req_f64("low1_fps")?,
        median_ms: req_f64("median_ms")?,
        p95_ms: req_f64("p95_ms")?,
        p99_ms: req_f64("p99_ms")?,
        p999_ms: req_f64("p999_ms")?,
        longest_ms: req_f64("longest_ms")?,
        change_p95_ms: req_f64("change_p95_ms")?,
        over_50ms: req_u64("over_50ms")?,
        route_update_gap_s,
        fg_shown: FgShown::parse(map.get("fg_shown").copied()),
    })
}

/// Incremental reader for `play.log` that ignores files older than `began`,
/// resets cleanly on truncation, caps buffered non-terminated lines, and flushes
/// a trailing line without newline on `finish()`.
#[derive(Debug)]
pub struct LogTailer {
    path: PathBuf,
    began: SystemTime,
    offset: u64,
    pending: Vec<u8>,
    discarding_long_line: bool,
}

impl LogTailer {
    pub fn new(path: PathBuf, began: SystemTime) -> Self {
        Self {
            path,
            began,
            offset: 0,
            pending: Vec::new(),
            discarding_long_line: false,
        }
    }

    pub fn poll(&mut self, tracker: &mut BenchTracker) {
        self.drain(tracker, Some(MAX_BYTES_PER_POLL), false);
    }

    pub fn finish(&mut self, tracker: &mut BenchTracker) {
        self.drain(tracker, None, true);
    }

    fn drain(&mut self, tracker: &mut BenchTracker, limit: Option<usize>, flush_tail: bool) {
        if !written_since(&self.path, self.began) {
            return;
        }
        let Ok(mut file) = File::open(&self.path) else {
            return;
        };
        let Ok(meta) = file.metadata() else {
            return;
        };
        if meta.len() < self.offset {
            self.offset = 0;
            self.pending.clear();
            self.discarding_long_line = false;
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut buf = [0u8; READ_CHUNK];
        let mut total_read = 0usize;
        loop {
            let max_this = match limit {
                Some(cap) => {
                    let left = cap.saturating_sub(total_read);
                    if left == 0 {
                        break;
                    }
                    left.min(buf.len())
                }
                None => buf.len(),
            };
            let n = match file.read(&mut buf[..max_this]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) => break,
            };
            self.offset += n as u64;
            total_read += n;
            self.feed_bytes(&buf[..n], tracker);
        }
        if flush_tail && !self.discarding_long_line && !self.pending.is_empty() {
            let bytes = std::mem::take(&mut self.pending);
            let line = String::from_utf8_lossy(&bytes);
            tracker.feed_line(line.trim_end_matches('\r'));
        }
    }

    fn feed_bytes(&mut self, bytes: &[u8], tracker: &mut BenchTracker) {
        let mut start = 0usize;
        while start < bytes.len() {
            if let Some(rel) = bytes[start..].iter().position(|&b| b == b'\n') {
                let piece = &bytes[start..start + rel];
                if !self.discarding_long_line {
                    if self.pending.len() + piece.len() <= MAX_LINE_BYTES {
                        self.pending.extend_from_slice(piece);
                        let line = String::from_utf8_lossy(&self.pending);
                        tracker.feed_line(line.trim_end_matches('\r'));
                    }
                    self.pending.clear();
                } else {
                    self.discarding_long_line = false;
                }
                start += rel + 1;
            } else {
                let piece = &bytes[start..];
                if !self.discarding_long_line {
                    if self.pending.len() + piece.len() <= MAX_LINE_BYTES {
                        self.pending.extend_from_slice(piece);
                    } else {
                        self.pending.clear();
                        self.discarding_long_line = true;
                    }
                }
                break;
            }
        }
    }
}

/// Explains the 1% low on Home and in the copy of the score.
pub fn low_note(res: &BenchResult) -> String {
    // laps::figures rounds the count up once for both scored laps together.
    let slowest = match res.frames.div_ceil(100) {
        1 => "single slowest game frame".to_owned(),
        n => format!("{n} slowest game frames"),
    };
    format!("The 1% low is the rate for the {slowest}. A big drop from average can mean stutter.")
}

/// Plain-text summary for sharing or comparing benchmark runs.
/// Uses the title frozen at launch and the GPU logged by this run (never the
/// launcher's live recommendation summary).
pub fn result_card(res: &BenchResult) -> String {
    let build = if res.build.is_empty() {
        "unknown"
    } else {
        &res.build
    };
    let save = if res.save_id.is_empty() {
        "unknown"
    } else {
        &res.save_id
    };
    let title = if res.title.is_empty() {
        "unknown"
    } else {
        &res.title
    };
    let gpu = res
        .gpu
        .as_deref()
        .filter(|g| !g.is_empty())
        .unwrap_or("unknown (not logged)");
    let mut card = format!(
        "LARP benchmark result\r\n\
Route: {} (laps 2-3; lap 1 warm-up excluded)\r\n\
Frames: game presents only (generated frames excluded)\r\n\
Build: {build}\r\n\
Profile: {}\r\n\
Graphics card: {gpu}\r\n\
Title: {title}\r\n\
Save: {save}\r\n\
Log: {}\r\n\
Duration: {} ({:.1} s, {} frames)\r\n\
Average FPS: {:.2}\r\n\
1% low FPS: {:.2}\r\n\
Median / p95 / p99 / p99.9 / Longest (ms): {:.2} / {:.2} / {:.2} / {:.2} / {:.1}\r\n\
Frame change p95 (ms): {:.2}\r\n\
Frames over 50 ms: {}\r\n",
        res.route,
        res.profile,
        res.log_name,
        timefmt::duration(res.seconds.round() as u64),
        res.seconds,
        res.frames,
        res.fps,
        res.low1_fps,
        res.median_ms,
        res.p95_ms,
        res.p99_ms,
        res.p999_ms,
        res.longest_ms,
        res.change_p95_ms,
        res.over_50ms,
    );
    if let Some(gap) = res.route_update_gap_s {
        card.push_str(&format!("Route update gap (s): {gap:.1}\r\n"));
    }
    card.push_str(&low_note(res));
    card.push_str("\r\n");
    card.push_str(res.fg_shown.note());
    card.push_str("\r\n");
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ziputil::temp_dir;
    use std::time::{Duration, UNIX_EPOCH};

    const SECOND: Duration = Duration::from_secs(1);

    const COMPLETE_LOG: &str = "\
2026-12-26T10:00:00.000000Z  INFO larp_hle::benchroute: bench route: downtown: natives checked; the route runs from the script tick (PLAYER_PED_ID), on a copy of the save
2026-12-26T10:00:10.000000Z  INFO larp_hle::benchroute: bench route: downtown: the player is in the world; setup starts in 15 s
2026-12-26T10:00:25.000000Z  INFO larp_hle::benchroute: bench route: time 12:00 (clock paused), weather clear (held), no wanted level
2026-12-26T10:00:25.500000Z  INFO larp_hle::benchroute: bench route: downtown: waiting for the ground at (-2600, -1000) to load
2026-12-26T10:00:40.000000Z  INFO larp_hle::benchroute: bench route: downtown: the ground loaded in 15 s; the car is being made
2026-12-26T10:00:42.000000Z  INFO larp_hle::benchroute: bench route: downtown: start (corner -2600 -1000, 2400 m square, 40 m up, 30 m/s, a lap about 320 s, save 1a2b3c4d5e6f)
2026-12-26T10:06:02.000000Z  INFO larp_gpu::host: 118.0 fps, 8.5 ms/frame, 2400 draws/frame
2026-12-26T10:06:02.000000Z  INFO larp_gpu::dlssfg: frame generation shown: 118.4 pictures/s (19000 generated, 19000 the title's, 0 late and left out); between shown pictures median 8.4 ms
2026-12-26T10:06:02.100000Z  INFO larp_hle::benchroute: bench route: downtown: lap 1: frames=19000 seconds=320.0 fps=59.38 low1_fps=41.00 median_ms=16.80 p95_ms=19.00 p99_ms=24.00 p999_ms=38.00 longest_ms=61.2 change_p95_ms=2.30 over_50ms=4 save=1a2b3c4d5e6f (warm-up, does not count)
2026-12-26T10:11:22.100000Z  INFO larp_hle::benchroute: bench route: downtown: lap 2: frames=19200 seconds=320.0 fps=60.00 low1_fps=45.00 median_ms=16.60 p95_ms=18.20 p99_ms=22.10 p999_ms=31.00 longest_ms=48.5 change_p95_ms=2.10 over_50ms=0 save=1a2b3c4d5e6f
2026-12-26T10:16:42.100000Z  INFO larp_hle::benchroute: bench route: downtown: lap 3: frames=18800 seconds=320.0 fps=58.75 low1_fps=43.50 median_ms=16.95 p95_ms=18.80 p99_ms=23.40 p999_ms=34.00 longest_ms=54.2 change_p95_ms=2.40 over_50ms=3 save=1a2b3c4d5e6f route_update_gap_s=3.5
2026-12-26T10:16:42.101000Z  INFO larp_hle::benchroute: bench route: downtown: result of laps 2 to 3: frames=38000 seconds=640.0 fps=59.38 low1_fps=44.20 median_ms=16.75 p95_ms=18.50 p99_ms=22.90 p999_ms=33.00 longest_ms=54.2 change_p95_ms=2.25 over_50ms=3 fg_shown=yes save=1a2b3c4d5e6f route_update_gap_s=3.5
";

    fn normal_exit() -> Ended {
        Ended {
            code: 0,
            signal: None,
            stopped: false,
        }
    }

    fn stopped_exit() -> Ended {
        Ended {
            code: 1,
            signal: None,
            stopped: true,
        }
    }

    #[test]
    fn complete_run_transitions_and_excludes_generated_fps() {
        let mut t = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-a.log");
        t.feed_line("larp           build dev (a development build, not a release), commit 0123456");
        t.feed_line("gpu            Example Discrete GPU (vendor 0x10de, device 0x1234), driver 591.44");
        let lines: Vec<&str> = COMPLETE_LOG.lines().collect();
        t.feed_line(lines[0]);
        assert_eq!(t.phase(), Phase::Starting);
        t.feed_line(lines[1]);
        assert_eq!(t.phase(), Phase::Preparing);
        t.feed_line(lines[2]);
        assert_eq!(t.phase(), Phase::Preparing);
        t.feed_line(lines[3]);
        assert_eq!(t.phase(), Phase::Preparing);
        t.feed_line(lines[4]);
        assert_eq!(t.phase(), Phase::Preparing);
        t.feed_line(lines[5]);
        assert_eq!(t.phase(), Phase::WarmUp);
        assert_eq!(t.save_id(), Some("1a2b3c4d5e6f"));
        t.feed_line(lines[6]);
        t.feed_line(lines[7]);
        assert!(t.frame_gen_seen());
        assert_eq!(t.phase(), Phase::WarmUp);
        t.feed_line(lines[8]);
        assert_eq!(t.phase(), Phase::Scoring { lap: 2 });
        t.feed_line(lines[9]);
        assert_eq!(t.phase(), Phase::Scoring { lap: 3 });
        t.feed_line(lines[10]);
        assert_eq!(t.phase(), Phase::Scoring { lap: 3 });
        t.feed_line(lines[11]);
        assert_eq!(t.phase(), Phase::Completed);
        assert!(t.completed_result().is_some(), "result must be available before process exit");

        // Post-result laps, route stop, or user Stop must never discard a completed score.
        t.feed_line("larp           build wrong-late, commit fffffff");
        t.feed_line("2026-12-26T10:22:02Z  INFO larp_hle::benchroute: bench route: downtown: lap 4: frames=100 seconds=1.0 fps=100.00 low1_fps=90.00 median_ms=10.00 p95_ms=11.00 p99_ms=12.00 p999_ms=13.00 longest_ms=14.0 change_p95_ms=1.00 over_50ms=0 save=other");
        t.feed_line("2026-12-26T10:23:00Z  WARN larp_hle::benchroute: bench route: stopped: script ended");
        let outcome = t.finish(stopped_exit(), None, str::to_owned);
        let Outcome::Completed(res) = outcome else {
            panic!("expected completed, got {outcome:?}");
        };
        assert_eq!(res.fps, 59.38);
        assert_eq!(res.low1_fps, 44.20);
        assert_eq!(res.median_ms, 16.75);
        assert_eq!(res.p95_ms, 18.50);
        assert_eq!(res.p99_ms, 22.90);
        assert_eq!(res.p999_ms, 33.00);
        assert_eq!(res.longest_ms, 54.2);
        assert_eq!(res.change_p95_ms, 2.25);
        assert_eq!(res.over_50ms, 3);
        assert_eq!(res.frames, 38_000);
        assert_eq!(res.seconds, 640.0);
        assert_eq!(res.save_id, "1a2b3c4d5e6f");
        assert_eq!(res.route_update_gap_s, Some(3.5));
        assert_eq!(res.fg_shown, FgShown::Yes);
        assert_eq!(res.build, "dev / 0123456");

        let card = result_card(&res);
        assert!(card.contains("Build: dev / 0123456"), "{card}");
        assert!(!card.contains("v1.4-rc.2"), "must prefer log header over BUILD.txt: {card}");
        assert!(card.contains("Average FPS: 59.38"), "{card}");
        assert!(card.contains("Title: Sample Title"), "{card}");
        assert!(card.contains("Graphics card: Example Discrete GPU"), "{card}");
        assert!(card.contains("Log: bench-a.log"), "{card}");
        assert!(card.contains("generated frames excluded"), "{card}");
        assert!(card.contains("Frame generation (laps 2-3): active"), "{card}");
        assert!(!card.contains("118.4"), "must never emit interpolated FPS: {card}");
        assert!(!card.contains("118.0"), "must never emit 5s host FPS: {card}");
    }

    #[test]
    fn copied_low_uses_the_scored_frame_count_rounded_up() {
        let mut tracker = BenchTracker::new("Series X", "", "Sample Title", "bench.log");
        for line in COMPLETE_LOG.lines() {
            tracker.feed_line(line);
        }
        let mut result = tracker.completed_result().expect("scored laps").clone();
        for (frames, expected) in [
            (100, "the single slowest game frame."),
            (101, "the 2 slowest game frames."),
            (38_000, "the 380 slowest game frames."),
        ] {
            result.frames = frames;
            let card = result_card(&result);
            assert!(card.contains("1% low FPS: 44.20"), "{card}");
            assert!(card.contains(expected), "{card}");
        }
    }

    #[test]
    fn fg_shown_uses_result_line_and_freezes_on_completion() {
        let base_tail = "frames=200 seconds=4.0 fps=50.00 low1_fps=40.00 median_ms=20.00 p95_ms=22.00 p99_ms=24.00 p999_ms=25.00 longest_ms=26.0 change_p95_ms=1.00 over_50ms=0";

        // Warm-up FG log line + result fg_shown=no + post-result FG log line -> stays No.
        let mut t = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-no.log");
        t.feed_line("bench route: downtown: start (corner -2600 -1000, 2400 m square, 40 m up, 30 m/s, a lap about 320 s, save abc)");
        t.feed_line("frame generation shown: 100.0 pictures/s (100 generated, 100 the title's, 0 late and left out)");
        assert!(t.frame_gen_seen(), "live banner may note FG during warm-up");
        t.feed_line(&format!("bench route: downtown: result of laps 2 to 3: {base_tail} fg_shown=no save=abc"));
        t.feed_line("frame generation shown: 120.0 pictures/s (200 generated, 200 the title's, 0 late and left out)");
        t.feed_line("gpu            Late GPU Should Not Replace Unknown");
        let Outcome::Completed(res) = t.finish(normal_exit(), None, str::to_owned) else {
            panic!("expected completed");
        };
        assert_eq!(res.fg_shown, FgShown::No);
        assert_eq!(res.gpu, None);
        assert_eq!(res.build, "unknown (not logged)");
        assert!(result_card(&res).contains("Build: unknown (not logged)"));
        assert!(result_card(&res).contains("Frame generation (laps 2-3): not shown."));

        // Missing or unrecognized fg_shown maps to Unknown (never No).
        for suffix in ["", "fg_shown=maybe ", "fg_shown=unknown "] {
            let mut u = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-unk.log");
            u.feed_line(&format!("bench route: downtown: result of laps 2 to 3: {base_tail} {suffix}save=abc"));
            let Outcome::Completed(res) = u.finish(normal_exit(), None, str::to_owned) else {
                panic!("expected completed");
            };
            assert_eq!(res.fg_shown, FgShown::Unknown, "suffix={suffix:?}");
            assert!(result_card(&res).contains("Frame generation (laps 2-3): unknown."));
        }
    }

    #[test]
    fn frame_generation_only_log_never_produces_a_score() {
        let mut t = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-fg.log");
        t.feed_line("2026-12-26T10:00:00Z  INFO larp_gpu::host: 120.0 fps, 8.3 ms/frame, 2000 draws/frame");
        t.feed_line("2026-12-26T10:00:05Z  INFO larp_gpu::dlssfg: frame generation shown: 240.0 pictures/s (1200 generated, 1200 the title's, 0 late and left out)");
        let out = t.finish(normal_exit(), None, str::to_owned);
        match out {
            Outcome::Interrupted { frame_gen_seen, last_phase, .. } => {
                assert!(frame_gen_seen);
                assert_eq!(last_phase, Phase::Starting);
            }
            other => panic!("expected interrupted, got {other:?}"),
        }
    }

    #[test]
    fn no_result_and_malformed_result_lines_are_rejected() {
        let mut t = BenchTracker::new("Series S", "v1.4-rc.2", "Sample Title", "bench-nr.log");
        t.feed_line("bench route: downtown: start (corner -2600 -1000, 2400 m square, 40 m up, 30 m/s, a lap about 320 s, save abcdef)");
        t.feed_line("bench route: downtown: lap 1: frames=100 seconds=10.0 fps=10.00 low1_fps=9.00 median_ms=100.00 p95_ms=100.00 p99_ms=100.00 p999_ms=100.00 longest_ms=100.0 change_p95_ms=0.00 over_50ms=100 save=abcdef (warm-up, does not count)");
        t.feed_line("bench route: downtown: crossed lap boundaries 1 to 3: no frames save=abcdef (not a single lap)");
        t.feed_line("bench route: downtown: no result: a lap boundary was skipped. Start the game again");
        assert_eq!(t.phase(), Phase::NoResult);
        let out = t.finish(normal_exit(), None, str::to_owned);
        match out {
            Outcome::NoResult { reason, save_id, .. } => {
                assert_eq!(reason, "a lap boundary was skipped.");
                assert_eq!(save_id.as_deref(), Some("abcdef"));
            }
            other => panic!("expected no result, got {other:?}"),
        }

        for bad in [
            "bench route: downtown: result of laps 2 to 3: frames=0 seconds=10.0 fps=0.00 low1_fps=0.00 median_ms=0.00 p95_ms=0.00 p99_ms=0.00 p999_ms=0.00 longest_ms=0.0 change_p95_ms=0.00 over_50ms=0 save=abc",
            "bench route: downtown: result of laps 2 to 3: frames=100 seconds=10.0 fps=NaN low1_fps=9.00 median_ms=10.00 p95_ms=10.00 p99_ms=10.00 p999_ms=10.00 longest_ms=10.0 change_p95_ms=0.00 over_50ms=0 save=abc",
            "bench route: downtown: result of laps 2 to 3: frames=100 fps=60.00 save=abc",
            "bench route: downtown: result of laps 2 to 3: frames=100 seconds=10.0 fps=10.00 low1_fps=10.00 median_ms=10.00 p95_ms=10.00 p99_ms=10.00 p999_ms=10.00 longest_ms=10.0 change_p95_ms=0.00 over_50ms=0 save=abc route_update_gap_s=-1.0",
        ] {
            let mut t = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-bad.log");
            t.feed_line(bad);
            assert_eq!(t.phase(), Phase::NoResult, "{bad}");
        }
    }

    #[test]
    fn interrupted_covers_route_stop_preflight_refusal_old_runner_and_user_stop() {
        let mut stopped = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-1.log");
        stopped.feed_line("bench route: downtown: start (corner -2600 -1000, 2400 m square, 40 m up, 30 m/s, a lap about 320 s, save abc)");
        stopped.feed_line("bench route: downtown: lap 1: frames=100 save=abc (warm-up, does not count)");
        stopped.feed_line("bench route: stopped: the script thread ended after setup began");
        match stopped.finish(normal_exit(), None, str::to_owned) {
            Outcome::Interrupted { reason, last_phase, .. } => {
                assert_eq!(last_phase, Phase::Scoring { lap: 2 });
                assert!(reason.contains("script thread ended"), "{reason}");
            }
            other => panic!("expected interrupted, got {other:?}"),
        }

        let mut old_runner = BenchTracker::new("Series X", "v1.4-rc.3", "Sample Title", "bench-old.log");
        old_runner.feed_line("error: unexpected argument '--bench-route' found");
        match old_runner.finish(
            Ended {
                code: 2,
                signal: None,
                stopped: false,
            },
            None,
            str::to_owned,
        ) {
            Outcome::Interrupted { reason, .. } => {
                assert_eq!(reason, UNSUPPORTED_RUNNER_MESSAGE);
            }
            other => panic!("expected interrupted, got {other:?}"),
        }

        let mut refused = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-2.log");
        refused.feed_line("Error: LARP_BENCH_ROUTE: the route knows game build 1.0.2.1 only");
        match refused.finish(
            Ended {
                code: 1,
                signal: None,
                stopped: false,
            },
            None,
            str::to_owned,
        ) {
            Outcome::Interrupted { reason, .. } => {
                assert_eq!(reason, "the route knows game build 1.0.2.1 only");
            }
            other => panic!("expected interrupted, got {other:?}"),
        }

        let mut save_refused = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-3.log");
        save_refused.feed_line("Error: bench route: no save to start from (C:\\Users\\Alice\\saves is missing).");
        match save_refused.finish(
            Ended {
                code: 1,
                signal: None,
                stopped: false,
            },
            None,
            |s| s.replace("C:\\Users\\Alice", "<home>"),
        ) {
            Outcome::Interrupted { reason, .. } => {
                assert!(reason.contains("<home>"), "{reason}");
            }
            other => panic!("expected interrupted, got {other:?}"),
        }

        let mut user_stop = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-4.log");
        user_stop.feed_line("bench route: downtown: start (corner -2600 -1000, 2400 m square, 40 m up, 30 m/s, a lap about 320 s, save abc)");
        match user_stop.finish(stopped_exit(), None, str::to_owned) {
            Outcome::Interrupted { reason, last_phase, .. } => {
                assert_eq!(last_phase, Phase::WarmUp);
                assert_eq!(reason, "Stopped before laps 2-3 finished.");
            }
            other => panic!("expected interrupted, got {other:?}"),
        }
    }

    #[test]
    fn result_card_does_not_invent_unlogged_gpu() {
        let mut t = BenchTracker::new("Series X", "v1.4-rc.2", "Frozen Title", "bench-nogpu.log");
        t.feed_line("gpu            the adapter of the host device is not named by the system");
        t.feed_line("bench route: downtown: result of laps 2 to 3: frames=200 seconds=4.0 fps=50.00 low1_fps=40.00 median_ms=20.00 p95_ms=22.00 p99_ms=24.00 p999_ms=25.00 longest_ms=26.0 change_p95_ms=1.00 over_50ms=0 save=abc");
        let Outcome::Completed(res) = t.finish(normal_exit(), None, str::to_owned) else {
            panic!("expected completed");
        };
        let card = result_card(&res);
        assert!(card.contains("Title: Frozen Title"), "{card}");
        assert!(card.contains("Graphics card: unknown (not logged)"), "{card}");
    }

    #[test]
    fn ansi_codes_and_incremental_tailer_handle_splits_truncation_and_stale_logs() {
        let dir = temp_dir("bench-tail");
        let log = dir.join("play.log");
        let second = UNIX_EPOCH + 1_700_000_000 * SECOND;
        let began = second + Duration::from_millis(600);
        let write_at = |text: &str, at: SystemTime| {
            std::fs::write(&log, text).unwrap();
            let f = std::fs::File::options().write(true).open(&log).unwrap();
            f.set_modified(at).unwrap();
        };

        // Same-second stale log from an earlier run must be ignored.
        write_at(COMPLETE_LOG, second + Duration::from_millis(200));
        let mut tracker = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-a.log");
        let mut tailer = LogTailer::new(log.clone(), began);
        tailer.poll(&mut tracker);
        assert_eq!(tracker.phase(), Phase::Starting);

        // Partial line with ANSI colour codes followed by completion without trailing newline.
        let part1 = "\u{1b}[2m2026-12-26T10:00:00Z\u{1b}[0m \u{1b}[32mINFO\u{1b}[0m: bench route: downtown: start (corner -2600 -1000, ";
        write_at(part1, second + Duration::from_millis(900));
        tailer.poll(&mut tracker);
        assert_eq!(tracker.phase(), Phase::Starting);

        let full = format!(
            "{part1}2400 m square, 40 m up, 30 m/s, a lap about 320 s, save feedface)\n\
             bench route: downtown: result of laps 2 to 3: frames=200 seconds=4.0 fps=50.00 low1_fps=40.00 median_ms=20.00 p95_ms=22.00 p99_ms=24.00 p999_ms=25.00 longest_ms=26.0 change_p95_ms=1.00 over_50ms=0 save=feedface"
        );
        write_at(&full, second + Duration::from_millis(950));
        tailer.finish(&mut tracker);
        assert_eq!(tracker.phase(), Phase::Completed);
        assert_eq!(tracker.save_id(), Some("feedface"));

        // Truncation resets offset and reads the new run from byte 0.
        let mut tracker2 = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-a.log");
        let mut tailer2 = LogTailer::new(log.clone(), began);
        tailer2.poll(&mut tracker2);
        assert_eq!(tracker2.phase(), Phase::WarmUp, "unterminated result line waits for newline or finish");
        tailer2.finish(&mut tracker2);
        assert_eq!(tracker2.phase(), Phase::Completed);
        let shorter = "bench route: stopped: restarted";
        write_at(shorter, second + Duration::from_millis(980));
        let mut tracker3 = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-a.log");
        tailer2.finish(&mut tracker3);
        assert_eq!(tracker3.phase(), Phase::Interrupted);

        // Overlong line (>64 KiB) is dropped safely without stalling later lines.
        let mut overlong = "x".repeat(MAX_LINE_BYTES + 1024);
        overlong.push('\n');
        overlong.push_str("bench route: downtown: start (corner -2600 -1000, 2400 m square, 40 m up, 30 m/s, a lap about 320 s, save 123456)\n");
        write_at(&overlong, second + Duration::from_millis(990));
        let mut tracker4 = BenchTracker::new("Series X", "v1.4-rc.2", "Sample Title", "bench-a.log");
        let mut tailer4 = LogTailer::new(log, began);
        tailer4.poll(&mut tracker4);
        assert_eq!(tracker4.phase(), Phase::WarmUp);
        assert_eq!(tracker4.save_id(), Some("123456"));

        std::fs::remove_dir_all(dir).unwrap();
    }
}
