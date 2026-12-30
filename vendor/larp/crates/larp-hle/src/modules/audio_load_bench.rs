//! How late threads of the sound path run while a load of the title's keeps every processor busy:
//! a measurement of Windows' scheduling, with the priorities our storage workers and the title's
//! threads have. Run alone: `cargo test -p larp-hle --release audio::load_bench -- --ignored --nocapture`.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentProcess, GetCurrentThread, INFINITE,
    SetProcessAffinityMask, SetThreadPriority, SetWaitableTimer, Sleep, TIMER_ALL_ACCESS, WaitForSingleObject,
};

use super::super::dstorage::places::{Places, default_places};

/// Which class a sound thread is in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Class {
    /// Only its base priority.
    Base(i32),
    /// "Pro Audio" as a feeder or pacer of the title joins it, over this base priority.
    Guest(i32),
    /// "Pro Audio" as the XMA decoder joins it.
    Decoder,
}

fn enter(class: Class) -> Option<super::mmcss::Registration> {
    let base = |p: i32| {
        // SAFETY: this thread's own priority.
        assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), p) }, 0);
    };
    match class {
        Class::Base(p) => {
            base(p);
            None
        }
        Class::Guest(p) => {
            base(p);
            assert!(super::mmcss::register_guest(), "Pro Audio refused");
            None
        }
        Class::Decoder => super::mmcss::decoder(super::XmaPriority::ProAudio),
    }
}

/// A fixed amount of work, not of time: a thread that is put aside needs longer for it.
#[inline(never)]
fn work(rounds: u64) -> u64 {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    for i in 0..rounds {
        x = std::hint::black_box(x.rotate_left(7) ^ i).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    }
    x
}

fn rounds_per_ms() -> u64 {
    let mut best = u64::MAX;
    for _ in 0..20 {
        let t = Instant::now();
        std::hint::black_box(work(1_000_000));
        best = best.min(t.elapsed().as_nanos() as u64);
    }
    1_000_000 * 1_000_000 / best
}

/// A thread with a beat: every `period` it has `busy_us` of work to do. How long after the beat
/// each piece was done.
fn beat(class: Class, period: Duration, rounds: u64, stop: &AtomicBool) -> Vec<Duration> {
    let _in_class = enter(class);
    // SAFETY: an unnamed timer, closed below by the thread that made it.
    let timer = unsafe {
        CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS)
    };
    assert!(!timer.is_null());
    let mut done = Vec::with_capacity(8192);
    let mut next = Instant::now() + period;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next > now {
            let due = -((next - now).as_nanos() as i64 / 100).max(1);
            // SAFETY: our timer; the due time lives over the call.
            unsafe {
                SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0);
                WaitForSingleObject(timer, INFINITE);
            }
        }
        std::hint::black_box(work(rounds));
        done.push(Instant::now().saturating_duration_since(next));
        next += period;
        // A mixer that lost a beat goes on with the next one; it does not catch up.
        while next + period < Instant::now() {
            next += period;
        }
    }
    // SAFETY: made above.
    unsafe { CloseHandle(timer) };
    done
}

fn line(name: &str, mut v: Vec<Duration>, late: Duration) {
    v.sort_unstable();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let at = |p: f64| ms(v[((v.len() - 1) as f64 * p) as usize]);
    let over = v.iter().filter(|&&d| d > late).count();
    println!(
        "    {name:<36} n {:>5}  median {:>7.2}  99 % {:>7.2}  99.9 % {:>7.2}  longest {:>8.2} ms  over {:.1} ms: {over} ({:.2} %)",
        v.len(), at(0.5), at(0.99), at(0.999), ms(v[v.len() - 1]), ms(late), 100.0 * over as f64 / v.len() as f64
    );
}

/// How the storage workers' priority is chosen while they unpack.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unpack {
    /// All at one priority.
    At(i32),
    /// At most so many at once, at normal priority.
    Most(usize),
    /// So many at normal, the others at the lowest ([`Places`]).
    Places(usize),
}

#[derive(Default)]
struct Seen {
    threads: Vec<(&'static str, Duration, Vec<Duration>)>,
    /// From the moment a request is there until it is unpacked.
    requests: Vec<Duration>,
}

impl Seen {
    fn add(&mut self, name: &'static str, late: Duration, mut v: Vec<Duration>) {
        match self.threads.iter_mut().find(|t| t.0 == name) {
            Some(t) => t.2.append(&mut v),
            None => self.threads.push((name, late, v)),
        }
    }
}

struct Pc {
    cpus: usize,
    per_ms: u64,
    secs: u64,
}

/// The requests: with `gap`, one each so often, or else always more than the workers can take.
fn run(pc: &Pc, unpack: Unpack, title: &[(usize, i32)], gap: Option<Duration>, seen: &mut Seen) {
    let period = Duration::from_micros(5333);
    let stop = AtomicBool::new(false);
    let part = |ms: f64| (pc.per_ms as f64 * ms) as u64;
    let (most, priority) = match unpack {
        Unpack::At(p) => (usize::MAX, p),
        Unpack::Most(n) => (n, 0),
        Unpack::Places(..) => (usize::MAX, 0),
    };
    let limit = (Mutex::new(most), Condvar::new());
    let places = match unpack {
        Unpack::Places(n) => Places::new(n),
        _ => Places::new(usize::MAX),
    };
    let queue: (Mutex<VecDeque<Instant>>, Condvar) = Default::default();
    std::thread::scope(|s| {
        let (stop, limit, places, queue) = (&stop, &limit, &places, &queue);
        let workers: Vec<_> = (0..pc.cpus)
            .map(|_| {
                s.spawn(move || {
                    enter(Class::Base(priority));
                    let mut took = Vec::new();
                    while !stop.load(Ordering::Relaxed) {
                        let since = if gap.is_some() {
                            let q = queue.0.lock().unwrap();
                            let (mut q, _) = queue.1.wait_timeout_while(q, Duration::from_millis(50), |q| q.is_empty()).unwrap();
                            match q.pop_front() {
                                Some(since) => since,
                                None => continue,
                            }
                        } else {
                            Instant::now()
                        };
                        if most != usize::MAX {
                            *limit.1.wait_while(limit.0.lock().unwrap(), |n| *n == 0).unwrap() -= 1;
                        }
                        std::hint::black_box(places.run(|| work(part(2.0))));
                        if most != usize::MAX {
                            *limit.0.lock().unwrap() += 1;
                            limit.1.notify_one();
                        }
                        took.push(since.elapsed());
                    }
                    took
                })
            })
            .collect();
        for &(count, priority) in title {
            for _ in 0..count {
                s.spawn(move || {
                    enter(Class::Base(priority));
                    while !stop.load(Ordering::Relaxed) {
                        std::hint::black_box(work(part(3.0)));
                        // SAFETY: plain wait.
                        unsafe { Sleep(1) };
                    }
                });
            }
        }
        let beats = [
            ("sound class, base 15, 1.5 of 5.3 ms", Class::Guest(15), 1.5),
            ("sound decoder, 1 of 5.3 ms", Class::Decoder, 1.0),
            ("title at 2, 0.5 of 5.3 ms", Class::Base(2), 0.5),
            ("title at 1, 0.5 of 5.3 ms", Class::Base(1), 0.5),
            ("title at 0, 0.5 of 5.3 ms", Class::Base(0), 0.5),
            ("title at -1, 0.2 of 5.3 ms", Class::Base(-1), 0.2),
        ]
        .map(|(n, class, ms)| (n, s.spawn(move || beat(class, period, part(ms), stop))));
        let until = Instant::now() + Duration::from_secs(pc.secs);
        while Instant::now() < until {
            std::thread::sleep(gap.unwrap_or(Duration::from_millis(100)));
            if gap.is_some() {
                queue.0.lock().unwrap().push_back(Instant::now());
                queue.1.notify_one();
            }
        }
        stop.store(true, Ordering::Relaxed);
        for (n, t) in beats {
            seen.add(n, period, t.join().unwrap());
        }
        for w in workers {
            seen.requests.append(&mut w.join().unwrap());
        }
    });
}

#[test]
#[ignore = "a measurement that keeps every processor busy for minutes"]
fn sound_threads_while_the_title_loads() {
    crate::runtime::use_console_timers();
    let number = |name: &str| std::env::var(name).ok().and_then(|s| s.parse::<u64>().ok());
    let mut cpus = std::thread::available_parallelism().unwrap().get();
    // `LARP_BENCH_CPUS=6`: as on a processor of so few threads.
    if let Some(n) = number("LARP_BENCH_CPUS") {
        cpus = n as usize;
        // SAFETY: this process's own affinity.
        assert_ne!(unsafe { SetProcessAffinityMask(GetCurrentProcess(), (1usize << n) - 1) }, 0);
    }
    let pc = Pc { cpus, per_ms: rounds_per_ms(), secs: number("LARP_BENCH_SECS").unwrap_or(5) };
    println!("{cpus} processors and storage workers, {} rounds a ms", pc.per_ms);
    let few = default_places(cpus);
    let ways = [
        Unpack::At(-1), Unpack::At(0), Unpack::Most(few), Unpack::Places(few), Unpack::Places((few / 2).max(1)),
    ];
    let playing: &[(usize, i32)] = &[(cpus / 3, 0), (1, 2), (1, 1)];
    let full: &[(usize, i32)] = &[(cpus + 2, 0), (1, 2)];
    for (what, title, gap) in [
        ("much to unpack, the title busy as in play", playing, None),
        ("much to unpack, the title idle", &[], None),
        ("a request each 5 ms, every processor busy at normal", full, Some(Duration::from_millis(5))),
    ] {
        println!("  {what}");
        let mut seen = ways.map(|_| Seen::default());
        for _ in 0..number("LARP_BENCH_ROUNDS").unwrap_or(3) {
            for (way, seen) in ways.into_iter().zip(&mut seen) {
                run(&pc, way, title, gap, seen);
            }
        }
        for (way, seen) in ways.into_iter().zip(seen) {
            println!("   unpacking {way:?}");
            for (name, late, v) in seen.threads {
                line(name, v, late);
            }
            line("a request, until it is unpacked", seen.requests, Duration::from_millis(50));
        }
    }
}
