//! Manual release-mode contention benchmark for `XTaskQueue`'s shared `POOL`.
//!
//! Run one cell in its own process (without modifying or splitting `POOL`):
//! `LARP_XTASKQUEUE_BENCH_CASE=4x16 cargo test --release --locked -p larp-hle --lib xtaskqueue_pool_contention_bench -- --ignored --nocapture --test-threads=1`
//! PowerShell:
//! `$env:LARP_XTASKQUEUE_BENCH_CASE='4x16'; cargo test --release --locked -p larp-hle --lib xtaskqueue_pool_contention_bench -- --ignored --nocapture --test-threads=1`
//! Omitting `LARP_XTASKQUEUE_BENCH_CASE` runs all 12 cells in one process, where workers spawned by earlier cells persist into later ones.
//!
//! Environment overrides:
//! - `LARP_XTASKQUEUE_BENCH_TASKS`: tasks per sample (default `16000`).
//! - `LARP_XTASKQUEUE_BENCH_SAMPLES`: measured samples per cell after 1 warmup (default `5`).
//! - `LARP_XTASKQUEUE_BENCH_WORK_US`: callback busy-wait duration in microseconds (default `0`).
//! - `LARP_XTASKQUEUE_BENCH_PACE_US`: per-submitter fixed pacing interval in microseconds (default `0`).
//! - `LARP_XTASKQUEUE_BENCH_CASE`: single cell filter formatted as `<s>x<q>`, e.g. `4x16`.
//! - `LARP_XTASKQUEUE_BENCH_TRACE`: set to `1` to enable `#[cfg(test)]` thread-local lock/spawn probes.
//!
//! Note: `spawn_push_ns` and `spawn_pop_ns` are measured inside the `POOL.state`
//! mutex and are therefore ALREADY included in `pool_push.hold_ns` /
//! `pool_pop.hold_ns`. Do not add them together.

use super::*;
use std::hint::black_box;
use std::sync::Weak;
use std::time::{Duration, Instant};

const SUBMITTERS: [usize; 4] = [1, 2, 4, 8];
const QUEUES: [usize; 3] = [1, 4, 16];
const DEFAULT_TASKS: usize = 16_000;
const DEFAULT_SAMPLES: usize = 5;
const WARMUP_PASSES: usize = 1;
const THREAD_POOL_MODE: u32 = 1;
const DONE_SHARDS: usize = 32;

#[repr(align(64))]
struct DoneShard(AtomicUsize);

struct Done {
    shards: [DoneShard; DONE_SHARDS],
    open_shards: AtomicUsize,
    finished: Mutex<bool>,
    cv: Condvar,
}

impl Done {
    fn new(tasks: usize) -> Self {
        let base = tasks / DONE_SHARDS;
        let rem = tasks % DONE_SHARDS;
        let mut open = 0usize;
        let shards = std::array::from_fn(|i| {
            let count = base + usize::from(i < rem);
            if count > 0 {
                open += 1;
            }
            DoneShard(AtomicUsize::new(count))
        });
        Self {
            shards,
            open_shards: AtomicUsize::new(open),
            finished: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    fn complete_one(&self, slot_index: usize) {
        let shard = slot_index % DONE_SHARDS;
        if self.shards[shard].0.fetch_sub(1, Ordering::AcqRel) == 1
            && self.open_shards.fetch_sub(1, Ordering::AcqRel) == 1
        {
            let mut finished = lock(&self.finished);
            *finished = true;
            self.cv.notify_one();
        }
    }

    fn wait(&self) {
        let finished = lock(&self.finished);
        drop(
            self.cv
                .wait_while(finished, |done| !*done)
                .unwrap_or_else(|e| e.into_inner()),
        );
    }
}

struct CallbackHook {
    on_enter: Box<dyn Fn(usize, bool) + Send + Sync>,
    on_finish: Box<dyn Fn(usize, bool) + Send + Sync>,
}

// Cache-line aligned so concurrent workers recording `wait_ns` do not false-share.
#[repr(align(64))]
struct Slot {
    index: usize,
    submit_ns: AtomicU64,
    wait_ns: AtomicU64,
    run_state: *const RunState,
}

// SAFETY: Every `Slot` lives inside `Arc<RunState>`, which is kept alive by
// `QueueGuard::keepalive` until `XTaskQueueTerminate(wait=true)` has drained
// and closed every queue.
unsafe impl Send for Slot {}
// SAFETY: same lifetime invariant as `Send` above; all mutated fields are atomic.
unsafe impl Sync for Slot {}

struct RunState {
    epoch: Instant,
    work_ns: u64,
    canceled: AtomicBool,
    done: Done,
    hook: Option<CallbackHook>,
    on_drop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    slots: Vec<Slot>,
}

impl Drop for RunState {
    fn drop(&mut self) {
        if let Some(on_drop) = lock(&self.on_drop).take() {
            on_drop();
        }
    }
}

struct GateState {
    ready: usize,
    target: usize,
    go: bool,
    canceled: bool,
}

/// Cancellable two-phase start gate so partial submitter spawn failure or a
/// panic before all threads arrive never deadlocks `std::thread::scope`.
struct StartGate {
    state: Mutex<GateState>,
    cv: Condvar,
}

impl StartGate {
    fn new(target: usize) -> Self {
        Self {
            state: Mutex::new(GateState {
                ready: 0,
                target,
                go: false,
                canceled: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn wait_ready(&self) -> bool {
        let mut st = lock(&self.state);
        st.ready += 1;
        // Wake coordinator waiting for all submitters or tests waiting for a subset.
        self.cv.notify_all();
        let st = self
            .cv
            .wait_while(st, |s| !s.go && !s.canceled)
            .unwrap_or_else(|e| e.into_inner());
        st.go && !st.canceled
    }

    fn wait_all_ready(&self) -> bool {
        let st = lock(&self.state);
        let st = self
            .cv
            .wait_while(st, |s| s.ready < s.target && !s.canceled)
            .unwrap_or_else(|e| e.into_inner());
        !st.canceled
    }

    #[cfg(test)]
    fn wait_ready_count(&self, count: usize) -> bool {
        let st = lock(&self.state);
        let st = self
            .cv
            .wait_while(st, |s| s.ready < count && !s.canceled)
            .unwrap_or_else(|e| e.into_inner());
        !st.canceled
    }

    fn release(&self) {
        let mut st = lock(&self.state);
        if !st.canceled {
            st.go = true;
            self.cv.notify_all();
        }
    }

    fn cancel(&self) {
        let mut st = lock(&self.state);
        st.canceled = true;
        self.cv.notify_all();
    }
}

struct CancelGateOnDrop<'a> {
    gate: &'a StartGate,
    armed: bool,
}

impl Drop for CancelGateOnDrop<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.gate.cancel();
        }
    }
}

struct QueueGuard {
    queues: Vec<usize>,
    on_drop_begin: Option<Box<dyn FnOnce(&[usize]) + Send>>,
    on_drop_end: Option<Box<dyn FnOnce() + Send>>,
    keepalive: Option<Arc<RunState>>,
}

impl Drop for QueueGuard {
    fn drop(&mut self) {
        if let Some(on_drop_begin) = self.on_drop_begin.take() {
            on_drop_begin(&self.queues);
        }
        for addr in self.queues.drain(..) {
            let q = addr as *const Queue;
            let _ = XTaskQueueTerminate(q, true, std::ptr::null_mut(), None);
            XTaskQueueCloseHandle(q);
        }
        if let Some(on_drop_end) = self.on_drop_end.take() {
            on_drop_end();
        }
        drop(self.keepalive.take());
    }
}

struct TraceGuard;

impl Drop for TraceGuard {
    fn drop(&mut self) {
        pool_bench_probe::set_enabled(false);
    }
}

extern "system" fn callback(ctx: *mut c_void, canceled: bool) {
    // SAFETY: `ctx` points into `RunState::slots`, which is held alive by
    // `QueueGuard::keepalive` until `XTaskQueueTerminate(q, true, ...)` finishes.
    let slot = unsafe { &*ctx.cast::<Slot>() };
    // SAFETY: same lifetime invariant as `slot` above.
    let state = unsafe { &*slot.run_state };
    let now_ns = elapsed_ns(state.epoch);
    let submit_ns = slot.submit_ns.load(Ordering::Relaxed);
    slot.wait_ns
        .store(now_ns.saturating_sub(submit_ns), Ordering::Relaxed);
    if let Some(hook) = &state.hook {
        (hook.on_enter)(slot.index, canceled);
    }
    if canceled {
        state.canceled.store(true, Ordering::Relaxed);
    } else if state.work_ns > 0 {
        let until = now_ns.saturating_add(state.work_ns);
        while elapsed_ns(state.epoch) < until {
            std::hint::spin_loop();
        }
    }
    black_box(slot as *const Slot);
    if let Some(hook) = &state.hook {
        (hook.on_finish)(slot.index, canceled);
    }
    state.done.complete_one(slot.index);
}

fn elapsed_ns(epoch: Instant) -> u64 {
    epoch.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
}

fn pool_workers() -> usize {
    lock(&POOL.state).workers
}

fn read_env_usize(name: &str, default: usize, allow_zero: bool) -> usize {
    let Some(raw) = std::env::var(name).ok().filter(|v| !v.trim().is_empty()) else {
        return default;
    };
    let parsed = raw
        .trim()
        .parse::<usize>()
        .unwrap_or_else(|e| panic!("invalid {name}={raw:?}: {e}"));
    if !allow_zero && parsed == 0 {
        panic!("{name} must be > 0, got 0");
    }
    parsed
}

fn read_env_bool(name: &str) -> bool {
    matches!(
        std::env::var(name).ok().as_deref().map(str::trim),
        Some("1" | "true" | "TRUE" | "on" | "ON")
    )
}

fn read_case_filter() -> Option<(usize, usize)> {
    let raw = std::env::var("LARP_XTASKQUEUE_BENCH_CASE")
        .ok()
        .filter(|v| !v.trim().is_empty())?;
    let trimmed = raw.trim();
    let (s, q) = trimmed
        .split_once('x')
        .unwrap_or_else(|| panic!("invalid LARP_XTASKQUEUE_BENCH_CASE={trimmed:?}; expected <s>x<q>"));
    let submitters = s
        .parse::<usize>()
        .unwrap_or_else(|e| panic!("invalid submitters in LARP_XTASKQUEUE_BENCH_CASE={trimmed:?}: {e}"));
    let queues = q
        .parse::<usize>()
        .unwrap_or_else(|e| panic!("invalid queues in LARP_XTASKQUEUE_BENCH_CASE={trimmed:?}: {e}"));
    assert!(submitters > 0 && queues > 0, "case dimensions must be > 0");
    Some((submitters, queues))
}

fn percentiles(values: &mut [u64]) -> (u64, u64, u64) {
    assert!(!values.is_empty(), "cannot compute percentiles of empty sample");
    values.sort_unstable();
    let at = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
    (at(50), at(95), at(99))
}

fn median_f64(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn median_u64(mut values: Vec<u64>) -> u64 {
    values.sort_unstable();
    values[values.len() / 2]
}

fn range_u64(values: &[u64]) -> (u64, u64) {
    let min = values.iter().copied().min().unwrap_or(0);
    let max = values.iter().copied().max().unwrap_or(0);
    (min, max)
}

#[derive(Default)]
struct SampleHooks {
    callback: Option<CallbackHook>,
    on_state_drop: Option<Box<dyn FnOnce() + Send>>,
    on_guard_drop_begin: Option<Box<dyn FnOnce(Weak<RunState>, &[usize]) + Send>>,
    on_guard_drop_end: Option<Box<dyn FnOnce() + Send>>,
    fail_spawn_at: Option<usize>,
}

struct Sample {
    tasks: usize,
    elapsed: Duration,
    throughput_tps: f64,
    wait_p50_ns: u64,
    wait_p95_ns: u64,
    wait_p99_ns: u64,
    submit_p50_ns: u64,
    submit_p95_ns: u64,
    submit_p99_ns: u64,
    workers_before: usize,
    workers_after: usize,
    probe: pool_bench_probe::RoundTotals,
}

fn real_submit(_index: usize, q: *const Queue, ctx: *mut c_void) -> HRESULT {
    XTaskQueueSubmitDelayedCallback(q, WORK, 0, ctx, Some(callback))
}

#[allow(clippy::too_many_arguments)]
fn run_sample_with<F>(
    submitters: usize,
    queue_count: usize,
    target_tasks: usize,
    work_ns: u64,
    pace_ns: u64,
    trace: bool,
    hooks: SampleHooks,
    submit_fn: F,
) -> Result<Sample, HRESULT>
where
    F: Fn(usize, *const Queue, *mut c_void) -> HRESULT + Sync,
{
    let per_thread = (target_tasks / submitters).max(1);
    let total_tasks = per_thread * submitters;

    let mut queue_addrs = Vec::with_capacity(queue_count);
    for _ in 0..queue_count {
        let mut q = std::ptr::null();
        let hr = XTaskQueueCreate(THREAD_POOL_MODE, THREAD_POOL_MODE, &mut q);
        if hr != S_OK {
            for addr in queue_addrs {
                let old = addr as *const Queue;
                let _ = XTaskQueueTerminate(old, true, std::ptr::null_mut(), None);
                XTaskQueueCloseHandle(old);
            }
            return Err(hr);
        }
        queue_addrs.push(q as usize);
    }

    let run_state = Arc::new_cyclic(|weak| {
        let ptr = weak.as_ptr();
        let slots = (0..total_tasks)
            .map(|index| Slot {
                index,
                submit_ns: AtomicU64::new(0),
                wait_ns: AtomicU64::new(0),
                run_state: ptr,
            })
            .collect();
        RunState {
            epoch: Instant::now(),
            work_ns,
            canceled: AtomicBool::new(false),
            done: Done::new(total_tasks),
            hook: hooks.callback,
            on_drop: Mutex::new(hooks.on_state_drop),
            slots,
        }
    });
    let weak_for_begin = Arc::downgrade(&run_state);
    let on_drop_begin = hooks
        .on_guard_drop_begin
        .map(|f| -> Box<dyn FnOnce(&[usize]) + Send> { Box::new(move |queues| f(weak_for_begin, queues)) });

    // `guard` holds a strong `Arc<RunState>` and terminates/closes every queue
    // with `wait=true` before releasing it, even on error or panic unwind.
    let guard = QueueGuard {
        queues: queue_addrs.clone(),
        on_drop_begin,
        on_drop_end: hooks.on_guard_drop_end,
        keepalive: Some(Arc::clone(&run_state)),
    };

    let _trace_guard = if trace {
        pool_bench_probe::wait_pool_idle(&POOL);
        pool_bench_probe::begin_round(&POOL);
        pool_bench_probe::set_enabled(true);
        Some(TraceGuard)
    } else {
        None
    };
    let workers_before = pool_workers();
    let gate = StartGate::new(submitters);

    let outcome = std::thread::scope(|scope| {
        let mut gate_guard = CancelGateOnDrop {
            gate: &gate,
            armed: true,
        };
        let mut handles = Vec::with_capacity(submitters);
        let mut spawn_err = None;
        for thread_idx in 0..submitters {
            if hooks.fail_spawn_at == Some(thread_idx) {
                let _ = gate.wait_ready_count(thread_idx);
                spawn_err = Some(E_OUTOFMEMORY);
                gate.cancel();
                break;
            }
            let chunk_start = thread_idx * per_thread;
            let chunk = &run_state.slots[chunk_start..chunk_start + per_thread];
            let queue_addrs = &queue_addrs;
            let state_ref = &run_state;
            let submit_fn = &submit_fn;
            let gate = &gate;
            match std::thread::Builder::new().spawn_scoped(scope, move || -> Result<Vec<u64>, HRESULT> {
                let mut ready_guard = CancelGateOnDrop { gate, armed: true };
                let mut durs = Vec::with_capacity(per_thread);
                if !gate.wait_ready() {
                    ready_guard.armed = false;
                    return Ok(durs);
                }
                ready_guard.armed = false;
                let mut next_due = elapsed_ns(state_ref.epoch);
                for (i, slot) in chunk.iter().enumerate() {
                    if pace_ns > 0 {
                        while elapsed_ns(state_ref.epoch) < next_due {
                            std::hint::spin_loop();
                        }
                        next_due = next_due.saturating_add(pace_ns);
                    }
                    let q = queue_addrs[(thread_idx + i) % queue_addrs.len()] as *const Queue;
                    let before = elapsed_ns(state_ref.epoch);
                    slot.submit_ns.store(before, Ordering::Relaxed);
                    let hr = submit_fn(slot.index, q, (slot as *const Slot).cast_mut().cast());
                    let after = elapsed_ns(state_ref.epoch);
                    if hr != S_OK {
                        return Err(hr);
                    }
                    durs.push(after.saturating_sub(before));
                }
                Ok(durs)
            }) {
                Ok(handle) => handles.push(handle),
                Err(_) => {
                    spawn_err = Some(E_OUTOFMEMORY);
                    gate.cancel();
                    break;
                }
            }
        }

        let started = if spawn_err.is_none() && gate.wait_all_ready() {
            let started = Instant::now();
            gate.release();
            gate_guard.armed = false;
            Some(started)
        } else {
            gate.cancel();
            None
        };
        let mut submit_durs = Vec::with_capacity(total_tasks);
        let mut first_err = spawn_err;
        for handle in handles {
            match handle.join().expect("submitter thread panicked") {
                Ok(durs) => submit_durs.extend(durs),
                Err(hr) => {
                    first_err.get_or_insert(hr);
                }
            }
        }
        if let Some(hr) = first_err {
            return Err(hr);
        }
        let started = started.expect("start gate released without error");
        run_state.done.wait();
        Ok((started.elapsed(), submit_durs))
    });

    let workers_after = pool_workers();
    let (elapsed, mut submits) = outcome?;
    drop(guard);
    let probe = if trace {
        pool_bench_probe::wait_pool_idle(&POOL);
        pool_bench_probe::set_enabled(false);
        pool_bench_probe::take_totals(&POOL)
    } else {
        pool_bench_probe::RoundTotals::default()
    };

    assert!(
        !run_state.canceled.load(Ordering::Relaxed),
        "benchmark callback observed unexpected cancellation"
    );

    let mut waits: Vec<u64> = run_state
        .slots
        .iter()
        .map(|s| s.wait_ns.load(Ordering::Relaxed))
        .collect();
    let (wait_p50_ns, wait_p95_ns, wait_p99_ns) = percentiles(&mut waits);
    let (submit_p50_ns, submit_p95_ns, submit_p99_ns) = percentiles(&mut submits);
    let throughput_tps = total_tasks as f64 / elapsed.as_secs_f64().max(1e-9);

    Ok(Sample {
        tasks: total_tasks,
        elapsed,
        throughput_tps,
        wait_p50_ns,
        wait_p95_ns,
        wait_p99_ns,
        submit_p50_ns,
        submit_p95_ns,
        submit_p99_ns,
        workers_before,
        workers_after,
        probe,
    })
}

fn fmt_count_per_round(total: u64, rounds: usize) -> String {
    if total % rounds as u64 == 0 {
        format!("{}", total / rounds as u64)
    } else {
        format!("{:.1}", total as f64 / rounds as f64)
    }
}

fn fmt_avg_ns(total_ns: u64, count: u64) -> String {
    if count == 0 {
        "n/a".to_string()
    } else {
        format!("{:.0}", total_ns as f64 / count as f64)
    }
}

fn fmt_lock(name: &str, totals: pool_bench_probe::LockTotals, rounds: usize) -> String {
    let n = rounds as f64;
    let wait_n = fmt_count_per_round(totals.wait_count, rounds);
    let hold_n = fmt_count_per_round(totals.hold_count, rounds);
    let wait_avg = fmt_avg_ns(totals.wait_ns, totals.wait_count);
    let hold_avg = fmt_avg_ns(totals.hold_ns, totals.hold_count);
    format!(
        "{name}(wait_n={wait_n} wait_avg_ns={wait_avg} wait_ms={:.3} hold_n={hold_n} hold_avg_ns={hold_avg} hold_ms={:.3})",
        totals.wait_ns as f64 / 1e6 / n,
        totals.hold_ns as f64 / 1e6 / n,
    )
}

#[test]
fn partial_spawn_failure_cancels_gate_and_drains() {
    let submit_calls = Arc::new(AtomicUsize::new(0));
    let guard_drop_end = Arc::new(AtomicBool::new(false));
    let state_dropped = Arc::new(AtomicBool::new(false));
    let weak_holder: Arc<Mutex<Option<Weak<RunState>>>> = Arc::new(Mutex::new(None));

    let hooks = SampleHooks {
        on_state_drop: {
            let state_dropped = Arc::clone(&state_dropped);
            Some(Box::new(move || {
                state_dropped.store(true, Ordering::Release);
            }))
        },
        on_guard_drop_begin: {
            let weak_holder = Arc::clone(&weak_holder);
            Some(Box::new(move |weak, queues| {
                assert_eq!(queues.len(), 1);
                assert!(weak.upgrade().is_some());
                *lock(&weak_holder) = Some(weak);
            }))
        },
        on_guard_drop_end: {
            let guard_drop_end = Arc::clone(&guard_drop_end);
            Some(Box::new(move || {
                guard_drop_end.store(true, Ordering::Release);
            }))
        },
        fail_spawn_at: Some(2),
        ..SampleHooks::default()
    };

    let submit_calls_ref = Arc::clone(&submit_calls);
    let res = run_sample_with(4, 1, 4, 0, 0, false, hooks, move |idx, q, ctx| {
        submit_calls_ref.fetch_add(1, Ordering::AcqRel);
        real_submit(idx, q, ctx)
    });

    assert_eq!(res.err(), Some(E_OUTOFMEMORY));
    assert_eq!(submit_calls.load(Ordering::Acquire), 0);
    assert!(guard_drop_end.load(Ordering::Acquire));
    assert!(state_dropped.load(Ordering::Acquire));
    let weak = lock(&weak_holder).take().expect("weak recorded");
    assert!(weak.upgrade().is_none());
}

#[test]
fn first_enqueued_second_fails_drains_safely() {
    for inject_panic in [false, true] {
        let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(Some(release_rx)));
        let (drop_begin_tx, drop_begin_rx) = std::sync::mpsc::channel();
        let (drop_end_tx, drop_end_rx) = std::sync::mpsc::channel();
        let task0_runs = Arc::new(AtomicUsize::new(0));
        let task0_finished = Arc::new(AtomicUsize::new(0));
        let saw_inflight_at_drop_begin = Arc::new(AtomicBool::new(false));
        let saw_alive_at_drop_begin = Arc::new(AtomicBool::new(false));
        let saw_finished_at_drop_end = Arc::new(AtomicBool::new(false));

        let cb_hook = CallbackHook {
            on_enter: {
                let events = Arc::clone(&events);
                let entered_tx = Mutex::new(Some(entered_tx));
                let release_rx = Arc::clone(&release_rx);
                let task0_runs = Arc::clone(&task0_runs);
                Box::new(move |idx, _canceled| {
                    assert_eq!(idx, 0);
                    task0_runs.fetch_add(1, Ordering::AcqRel);
                    lock(&events).push("task0_entered");
                    if let Some(tx) = lock(&entered_tx).take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = lock(&release_rx).take() {
                        let _ = rx.recv();
                    }
                })
            },
            on_finish: {
                let events = Arc::clone(&events);
                let task0_finished = Arc::clone(&task0_finished);
                Box::new(move |idx, _canceled| {
                    assert_eq!(idx, 0);
                    task0_finished.fetch_add(1, Ordering::AcqRel);
                    lock(&events).push("task0_finished");
                })
            },
        };

        let hooks = SampleHooks {
            callback: Some(cb_hook),
            on_state_drop: {
                let events = Arc::clone(&events);
                Some(Box::new(move || {
                    lock(&events).push("run_state_dropped");
                }))
            },
            on_guard_drop_begin: {
                let events = Arc::clone(&events);
                let task0_runs = Arc::clone(&task0_runs);
                let task0_finished = Arc::clone(&task0_finished);
                let saw_inflight = Arc::clone(&saw_inflight_at_drop_begin);
                let saw_alive = Arc::clone(&saw_alive_at_drop_begin);
                Some(Box::new(move |weak, queues| {
                    lock(&events).push("guard_drop_begin");
                    let inflight = task0_runs.load(Ordering::Acquire) == 1
                        && task0_finished.load(Ordering::Acquire) == 0;
                    saw_inflight.store(inflight, Ordering::Relaxed);
                    saw_alive.store(weak.upgrade().is_some(), Ordering::Relaxed);
                    let accounting = queues
                        .first()
                        .and_then(|&addr| queue(addr as *const Queue))
                        .map(|q| Arc::clone(&q.accounting))
                        .expect("queue accounting must exist at guard_drop_begin");
                    let _ = drop_begin_tx.send((weak, accounting));
                }))
            },
            on_guard_drop_end: {
                let events = Arc::clone(&events);
                let task0_finished = Arc::clone(&task0_finished);
                let saw_finished = Arc::clone(&saw_finished_at_drop_end);
                Some(Box::new(move || {
                    saw_finished.store(
                        task0_finished.load(Ordering::Acquire) == 1,
                        Ordering::Relaxed,
                    );
                    lock(&events).push("guard_drop_end");
                    let _ = drop_end_tx.send(());
                }))
            },
            ..SampleHooks::default()
        };

        let events_for_submit = Arc::clone(&events);
        let entered_rx = Mutex::new(Some(entered_rx));
        let runner = std::thread::spawn(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_sample_with(1, 1, 2, 0, 0, false, hooks, move |idx, q, ctx| {
                    if idx == 0 {
                        return real_submit(idx, q, ctx);
                    }
                    if let Some(rx) = lock(&entered_rx).take() {
                        rx.recv_timeout(Duration::from_secs(60))
                            .expect("task0 must enter before task1 fails");
                    }
                    lock(&events_for_submit).push("task1_failed");
                    if inject_panic {
                        panic!("injected submit failure");
                    }
                    E_FAIL
                })
            }))
        });

        let (weak, accounting) = drop_begin_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("guard_drop_begin must fire");
        let limit = Instant::now() + Duration::from_secs(60);
        while !accounting.is_terminated() {
            if drop_end_rx.try_recv().is_ok() {
                let _ = release_tx.send(());
                panic!("QueueGuard finished before calling XTaskQueueTerminate");
            }
            assert!(Instant::now() < limit, "queue never entered terminating state");
            std::thread::yield_now();
        }
        // Negative assertion matching xasync::terminate_wait_true_* tests:
        // keep task0 blocked until terminate has actually been observed waiting.
        assert!(
            drop_end_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "QueueGuard must block in XTaskQueueTerminate(wait=true) while task0 is in flight (inject_panic={inject_panic})"
        );
        assert_eq!(task0_runs.load(Ordering::Acquire), 1, "inject_panic={inject_panic}");
        assert_eq!(task0_finished.load(Ordering::Acquire), 0, "inject_panic={inject_panic}");
        assert!(weak.upgrade().is_some(), "RunState must stay alive while terminate waits");
        lock(&events).push("terminate_blocked_on_task0");

        release_tx.send(()).expect("release task0");
        drop_end_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("guard_drop_end must fire after task0 finishes");
        let res = runner.join().expect("runner thread panicked unexpectedly");

        if inject_panic {
            assert!(res.is_err(), "panic path must unwind out of run_sample_with");
        } else {
            assert_eq!(res.unwrap().err(), Some(E_FAIL));
        }

        assert_eq!(task0_runs.load(Ordering::Acquire), 1, "inject_panic={inject_panic}");
        assert_eq!(task0_finished.load(Ordering::Acquire), 1, "inject_panic={inject_panic}");
        assert!(saw_inflight_at_drop_begin.load(Ordering::Relaxed), "inject_panic={inject_panic}");
        assert!(saw_alive_at_drop_begin.load(Ordering::Relaxed), "inject_panic={inject_panic}");
        assert!(saw_finished_at_drop_end.load(Ordering::Relaxed), "inject_panic={inject_panic}");
        assert!(weak.upgrade().is_none(), "RunState must drop after guard drains");
        assert_eq!(
            *lock(&events),
            vec![
                "task0_entered",
                "task1_failed",
                "guard_drop_begin",
                "terminate_blocked_on_task0",
                "task0_finished",
                "guard_drop_end",
                "run_state_dropped",
            ],
            "inject_panic={inject_panic}"
        );
    }
}

#[test]
fn counter_pair_take_waits_for_in_flight_update() {
    let pair = Arc::new(pool_bench_probe::CounterPair::default());
    let (mid_tx, mid_rx) = std::sync::mpsc::channel();
    let (cont_tx, cont_rx) = std::sync::mpsc::channel();
    let (taken_tx, taken_rx) = std::sync::mpsc::channel();

    let writer_pair = Arc::clone(&pair);
    let writer = std::thread::spawn(move || {
        writer_pair.add_with_pause(1234, || {
            mid_tx.send(()).expect("signal mid-update");
            let _ = cont_rx.recv();
        });
    });

    mid_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("writer must pause between count and ns");

    let reader_pair = Arc::clone(&pair);
    let reader = std::thread::spawn(move || {
        let taken = reader_pair.take();
        let _ = taken_tx.send(taken);
    });

    assert!(
        taken_rx.recv_timeout(Duration::from_millis(50)).is_err(),
        "take() must not observe a torn (count=1, ns=0) pair mid-update"
    );
    cont_tx.send(()).expect("resume writer");
    assert_eq!(
        taken_rx.recv_timeout(Duration::from_secs(60)).expect("reader result"),
        (1, 1234)
    );
    writer.join().expect("writer thread");
    reader.join().expect("reader thread");
    assert_eq!(pair.take(), (0, 0));
}

const TRACE_TEST_CHILD_ENV: &str = "LARP_XTASKQUEUE_TRACE_TEST_CHILD";
const TRACE_TEST_NAME: &str =
    "modules::xasync::pool_contention_bench::trace_snapshot_waits_for_worker_pool_release";

#[test]
fn trace_snapshot_waits_for_worker_pool_release() {
    // Run alone in a subprocess so global TRACE_ON and POOL cannot mix with
    // parallel unit tests or cause spurious waits on wait_pool_idle(&POOL).
    if std::env::var_os(TRACE_TEST_CHILD_ENV).is_none() {
        let exe = std::env::current_exe().expect("current test binary path");
        let output = std::process::Command::new(exe)
            .args(["--exact", TRACE_TEST_NAME, "--nocapture", "--test-threads=1"])
            .env(TRACE_TEST_CHILD_ENV, "1")
            .output()
            .expect("spawn isolated trace regression subprocess");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed; 0 failed"),
            "isolated trace regression failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status,
        );
        return;
    }

    let (before_rel_tx, before_rel_rx) = std::sync::mpsc::channel();
    let (allow_rel_tx, allow_rel_rx) = std::sync::mpsc::channel();
    let (drop_end_tx, drop_end_rx) = std::sync::mpsc::channel();
    let (sample_tx, sample_rx) = std::sync::mpsc::channel();
    let before_rel_tx = Arc::new(Mutex::new(Some(before_rel_tx)));
    let allow_rel_rx = Arc::new(Mutex::new(Some(allow_rel_rx)));

    let hooks = SampleHooks {
        callback: Some(CallbackHook {
            on_enter: Box::new(|idx, canceled| {
                assert_eq!(idx, 0);
                assert!(!canceled);
            }),
            on_finish: {
                let before_rel_tx = Arc::clone(&before_rel_tx);
                let allow_rel_rx = Arc::clone(&allow_rel_rx);
                Box::new(move |idx, canceled| {
                    assert_eq!(idx, 0);
                    assert!(!canceled);
                    let tx = lock(&before_rel_tx).take();
                    let rx = lock(&allow_rel_rx).take();
                    pool_bench_probe::set_thread_before_release_hook(Box::new(move || {
                        if let Some(tx) = tx {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = rx {
                            let _ = rx.recv();
                        }
                    }));
                })
            },
        }),
        on_guard_drop_end: Some(Box::new(move || {
            let _ = drop_end_tx.send(());
        })),
        ..SampleHooks::default()
    };

    let runner = std::thread::spawn(move || {
        let res = run_sample_with(1, 1, 1, 0, 0, true, hooks, real_submit);
        let _ = sample_tx.send(res);
    });

    before_rel_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("worker must pause before PoolRelease");
    drop_end_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("queue termination must return while worker is paused before PoolRelease");
    assert!(
        sample_rx.recv_timeout(Duration::from_millis(50)).is_err(),
        "run_sample_with(trace=true) must wait for worker PoolRelease before taking snapshot"
    );

    allow_rel_tx.send(()).expect("allow worker PoolRelease");
    let sample = sample_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("sample result")
        .expect("sample must succeed");
    runner.join().expect("runner thread");

    assert_eq!(
        (sample.probe.pool_release.wait_count, sample.probe.pool_release.hold_count),
        (1, 1),
        "isolated snapshot must contain exactly this task's PoolRelease pair"
    );
    assert_eq!(
        (sample.probe.pool_push.wait_count, sample.probe.pool_push.hold_count),
        (1, 1),
        "isolated snapshot must contain exactly this task's PoolPush pair"
    );
}

#[test]
#[ignore = "manual release-mode XTaskQueue shared-pool contention benchmark"]
fn xtaskqueue_pool_contention_bench() {
    let target_tasks = read_env_usize("LARP_XTASKQUEUE_BENCH_TASKS", DEFAULT_TASKS, false);
    let samples_per_cell = read_env_usize("LARP_XTASKQUEUE_BENCH_SAMPLES", DEFAULT_SAMPLES, false);
    let work_us = read_env_usize("LARP_XTASKQUEUE_BENCH_WORK_US", 0, true);
    let pace_us = read_env_usize("LARP_XTASKQUEUE_BENCH_PACE_US", 0, true);
    let trace = read_env_bool("LARP_XTASKQUEUE_BENCH_TRACE");
    let work_ns = (work_us as u64).saturating_mul(1_000);
    let pace_ns = (pace_us as u64).saturating_mul(1_000);
    let case_filter = read_case_filter();
    let cpus = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(0);

    // Ensure trace stays off during warmup; each measured round toggles it
    // around wait_pool_idle() boundaries inside run_sample_with().
    pool_bench_probe::set_enabled(false);
    let _trace_guard = TraceGuard;

    println!(
        "xtaskqueue_pool_contention_bench cpus={cpus} soft_worker_threshold={MAX_WORKERS} target_tasks={target_tasks} warmup={WARMUP_PASSES} samples={samples_per_cell} work_us={work_us} pace_us={pace_us} trace={trace} done_shards={DONE_SHARDS} filter={case_filter:?}"
    );
    if trace {
        println!(
            "trace_note: spawn_push_ns and spawn_pop_ns are INCLUDED inside pool_push.hold_ms and pool_pop.hold_ms (do not add twice); pool_pop wait_n/wait_ms reflect initial worker entry only while hold_n/hold_ms count every hold interval after entry, wakeup, or release; peak_busy counts executing callbacks only (not newly spawned unstarted threads)."
        );
    }

    let cases: Vec<(usize, usize)> = match case_filter {
        Some(only) => vec![only],
        None => SUBMITTERS
            .iter()
            .flat_map(|&s| QUEUES.iter().map(move |&q| (s, q)))
            .collect(),
    };

    for (submitters, queue_count) in cases {
        for _ in 0..WARMUP_PASSES {
            let _ = run_sample_with(
                submitters,
                queue_count,
                target_tasks,
                work_ns,
                pace_ns,
                false,
                SampleHooks::default(),
                real_submit,
            )
            .expect("warmup sample failed");
        }

        let mut samples = Vec::with_capacity(samples_per_cell);
        for _ in 0..samples_per_cell {
            samples.push(
                run_sample_with(
                    submitters,
                    queue_count,
                    target_tasks,
                    work_ns,
                    pace_ns,
                    trace,
                    SampleHooks::default(),
                    real_submit,
                )
                .expect("measured sample failed"),
            );
        }

        let tps_vals: Vec<f64> = samples.iter().map(|s| s.throughput_tps).collect();
        let tp_min = tps_vals.iter().copied().fold(f64::INFINITY, f64::min);
        let tp_max = tps_vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let tp_med = median_f64(tps_vals);
        let wp50 = median_u64(samples.iter().map(|s| s.wait_p50_ns).collect());
        let wp95 = median_u64(samples.iter().map(|s| s.wait_p95_ns).collect());
        let wp99_vals: Vec<u64> = samples.iter().map(|s| s.wait_p99_ns).collect();
        let (wp99_min, wp99_max) = range_u64(&wp99_vals);
        let wp99 = median_u64(wp99_vals);
        let sp50 = median_u64(samples.iter().map(|s| s.submit_p50_ns).collect());
        let sp95 = median_u64(samples.iter().map(|s| s.submit_p95_ns).collect());
        let sp99 = median_u64(samples.iter().map(|s| s.submit_p99_ns).collect());
        let w_before = samples.first().map_or(0, |s| s.workers_before);
        let w_after = samples.last().map_or(0, |s| s.workers_after);
        let tasks = samples[0].tasks;
        let ms_med = median_f64(samples.iter().map(|s| s.elapsed.as_secs_f64() * 1e3).collect());

        println!(
            "case={submitters}x{queue_count:<2} trace={trace} pace_us={pace_us} tasks={tasks} ms_med={ms_med:.2} workers_end={w_before}->{w_after} throughput_tps={tp_med:.0} (min={tp_min:.0} max={tp_max:.0}) wait_us=p50:{:.2}/p95:{:.2}/p99:{:.2} (p99_range={:.2}..{:.2}) submit_ns=p50:{sp50}/p95:{sp95}/p99:{sp99}",
            wp50 as f64 / 1e3,
            wp95 as f64 / 1e3,
            wp99 as f64 / 1e3,
            wp99_min as f64 / 1e3,
            wp99_max as f64 / 1e3,
        );

        if trace {
            let mut sum = pool_bench_probe::RoundTotals::default();
            let mut max_peak_workers = 0usize;
            let mut max_peak_busy = 0usize;
            for s in &samples {
                let p = &s.probe;
                sum.pool_push.wait_count += p.pool_push.wait_count;
                sum.pool_push.wait_ns += p.pool_push.wait_ns;
                sum.pool_push.hold_count += p.pool_push.hold_count;
                sum.pool_push.hold_ns += p.pool_push.hold_ns;
                sum.pool_pop.wait_count += p.pool_pop.wait_count;
                sum.pool_pop.wait_ns += p.pool_pop.wait_ns;
                sum.pool_pop.hold_count += p.pool_pop.hold_count;
                sum.pool_pop.hold_ns += p.pool_pop.hold_ns;
                sum.pool_release.wait_count += p.pool_release.wait_count;
                sum.pool_release.wait_ns += p.pool_release.wait_ns;
                sum.pool_release.hold_count += p.pool_release.hold_count;
                sum.pool_release.hold_ns += p.pool_release.hold_ns;
                sum.queue_acquire.wait_count += p.queue_acquire.wait_count;
                sum.queue_acquire.wait_ns += p.queue_acquire.wait_ns;
                sum.queue_acquire.hold_count += p.queue_acquire.hold_count;
                sum.queue_acquire.hold_ns += p.queue_acquire.hold_ns;
                sum.queue_drop.wait_count += p.queue_drop.wait_count;
                sum.queue_drop.wait_ns += p.queue_drop.wait_ns;
                sum.queue_drop.hold_count += p.queue_drop.hold_count;
                sum.queue_drop.hold_ns += p.queue_drop.hold_ns;
                sum.spawn_push_count += p.spawn_push_count;
                sum.spawn_push_ns += p.spawn_push_ns;
                sum.spawn_pop_count += p.spawn_pop_count;
                sum.spawn_pop_ns += p.spawn_pop_ns;
                sum.spawn_other_count += p.spawn_other_count;
                sum.spawn_other_ns += p.spawn_other_ns;
                max_peak_workers = max_peak_workers.max(p.peak_workers);
                max_peak_busy = max_peak_busy.max(p.peak_busy);
            }
            let rounds = samples.len();
            let n = rounds as f64;
            println!(
                "  trace_per_round: peak_workers_max={max_peak_workers} peak_busy_max={max_peak_busy} {} {} {} {} {} spawn_push(total_n={} ms_per_round={:.3}) spawn_pop(total_n={} ms_per_round={:.3}) spawn_other(total_n={} ms_per_round={:.3})",
                fmt_lock("pool_push", sum.pool_push, rounds),
                fmt_lock("pool_pop", sum.pool_pop, rounds),
                fmt_lock("pool_rel", sum.pool_release, rounds),
                fmt_lock("q_acq", sum.queue_acquire, rounds),
                fmt_lock("q_drop", sum.queue_drop, rounds),
                sum.spawn_push_count,
                sum.spawn_push_ns as f64 / 1e6 / n,
                sum.spawn_pop_count,
                sum.spawn_pop_ns as f64 / 1e6 / n,
                sum.spawn_other_count,
                sum.spawn_other_ns as f64 / 1e6 / n,
            );
        }
    }
}
