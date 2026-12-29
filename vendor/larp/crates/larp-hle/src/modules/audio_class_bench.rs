//! How late the threads of the sound path run by who else is in Windows' sound class with them,
//! while a load of the title's keeps every processor busy: a measurement of Windows' scheduling.
//! Run alone: `cargo test -p larp-hle --release audio::class_bench -- --ignored --nocapture`.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, Sleep};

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
    let best = (0..20)
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(work(1_000_000));
            t.elapsed().as_nanos() as u64
        })
        .min();
    1_000_000 * 1_000_000 / best.expect("twenty tries").max(1)
}

/// The busy shares, in percent, of the title's threads that sleep 1 and 2 ms over and over, in the
/// order they asked in a run: its sound's clocks, then its job workers.
const PACERS: [u64; 13] = [0, 8, 1, 0, 0, 23, 22, 24, 24, 24, 19, 21, 19];

/// Which pacers are in the class.
#[derive(Clone, Copy, Debug)]
enum Rule {
    None,
    /// The first so many that work under 30 %.
    First(usize),
    /// Three of those, then three that work under 5 %.
    TwoSteps,
}

impl Rule {
    fn members(self) -> [bool; 13] {
        let mut taken = 0;
        PACERS.map(|busy| {
            let admits = match self {
                Rule::None => false,
                Rule::First(n) => taken < n,
                Rule::TwoSteps => taken < 6 && (taken < 3 || busy < 5),
            };
            taken += usize::from(admits);
            admits
        })
    }
}

fn base(priority: i32) {
    // SAFETY: this thread's own priority.
    assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), priority) }, 0);
}

/// Every `period` a piece of work: how long after its time each was done.
fn beat(period: Duration, rounds: u64, stop: &AtomicBool) -> Vec<Duration> {
    let mut done = Vec::with_capacity(8192);
    let mut next = Instant::now() + period;
    while !stop.load(Ordering::Relaxed) {
        while Instant::now() < next {
            // SAFETY: plain wait.
            unsafe { Sleep(1) };
        }
        std::hint::black_box(work(rounds));
        done.push(next.elapsed());
        next += period;
        // A mixer that lost a beat goes on with the next one; it does not catch up.
        while next + period < Instant::now() {
            next += period;
        }
    }
    done
}

/// A pacer's sleeps of 1 ms: how much longer than that each took, work left out.
fn pace(rounds: u64, stop: &AtomicBool) -> Vec<Duration> {
    let mut late = Vec::with_capacity(16384);
    while !stop.load(Ordering::Relaxed) {
        std::hint::black_box(work(rounds));
        let t = Instant::now();
        // SAFETY: plain wait.
        unsafe { Sleep(1) };
        late.push(t.elapsed().saturating_sub(Duration::from_millis(1)));
    }
    late
}

fn line(name: &str, mut v: Vec<Duration>, bad: Duration) {
    v.sort_unstable();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let at = |p: f64| ms(v[((v.len() - 1) as f64 * p) as usize]);
    let over = v.iter().filter(|&&d| d > bad).count();
    println!(
        "    {name:<28} n {:>6}  median {:>7.2}  99 % {:>7.2}  99.9 % {:>7.2}  longest {:>8.2} ms  over {:.1} ms: {:.2} %",
        v.len(), at(0.5), at(0.99), at(0.999), at(1.0), ms(bad), 100.0 * over as f64 / v.len() as f64
    );
}

#[derive(Default)]
struct Seen {
    mixer: Vec<Duration>,
    decoder: Vec<Duration>,
    clocks: Vec<Duration>,
    workers: Vec<Duration>,
}

/// One run: `load` threads at normal priority that never rest.
fn run(rule: Rule, decoder: super::XmaPriority, load: usize, per_ms: u64, secs: u64, seen: &mut Seen) {
    let period = Duration::from_micros(5333);
    let part = |ms: f64| (per_ms as f64 * ms) as u64;
    let stop = &AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..load {
            s.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::black_box(work(part(1.0)));
                }
            });
        }
        let mixer = s.spawn(move || {
            base(15);
            assert!(super::mmcss::register_guest(), "Pro Audio refused");
            beat(period, part(1.5), stop)
        });
        let decoder = s.spawn(move || {
            let _in_class = super::mmcss::decoder(decoder);
            beat(period, part(1.0), stop)
        });
        let pacers = std::array::from_fn::<_, 13, _>(|i| {
            let (busy, member) = (PACERS[i], rule.members()[i]);
            s.spawn(move || {
                assert!(!member || super::mmcss::register_guest(), "Pro Audio refused");
                // Of a little over 1 ms asleep.
                pace(part(1.1 * busy as f64 / (100 - busy) as f64), stop)
            })
        });
        std::thread::sleep(Duration::from_secs(secs));
        stop.store(true, Ordering::Relaxed);
        seen.mixer.append(&mut mixer.join().expect("the mixer"));
        seen.decoder.append(&mut decoder.join().expect("the decoder"));
        for (busy, pacer) in PACERS.into_iter().zip(pacers) {
            let to = if busy < 10 { &mut seen.clocks } else { &mut seen.workers };
            to.append(&mut pacer.join().expect("a pacer"));
        }
    });
}

#[test]
#[ignore = "a measurement that keeps every processor busy for minutes"]
fn who_is_in_the_sound_class() {
    use super::XmaPriority::{Offset, ProAudio};
    crate::runtime::use_console_timers();
    let number = |name: &str| std::env::var(name).ok().and_then(|s| s.parse::<u64>().ok());
    let cpus = std::thread::available_parallelism().expect("a count").get();
    let (per_ms, secs) = (rounds_per_ms(), number("LARP_BENCH_SECS").unwrap_or(5));
    println!("{cpus} processors, {per_ms} rounds a ms");
    let rules = [Rule::None, Rule::First(3), Rule::First(6), Rule::First(13), Rule::TwoSteps];
    let ways: Vec<_> = rules.into_iter().flat_map(|r| [ProAudio, Offset(2), Offset(1)].map(|d| (r, d))).collect();
    for load in [cpus, 2 * cpus] {
        println!("  {load} threads that never rest");
        let mut seen: Vec<Seen> = ways.iter().map(|_| Seen::default()).collect();
        // The ways in turn, so that whatever else the PC does meets all of them.
        for _ in 0..number("LARP_BENCH_ROUNDS").unwrap_or(3) {
            for (&(rule, decoder), seen) in ways.iter().zip(&mut seen) {
                run(rule, decoder, load, per_ms, secs, seen);
            }
        }
        for ((rule, decoder), seen) in ways.iter().zip(seen) {
            println!("   pacers in the class {rule:?}, decoder {decoder:?}");
            line("mixer, 1.5 of 5.3 ms", seen.mixer, Duration::from_micros(5333));
            line("decoder, 1 of 5.3 ms", seen.decoder, Duration::from_micros(5333));
            line("sound clocks", seen.clocks, Duration::from_millis(5));
            line("job workers", seen.workers, Duration::from_millis(5));
        }
    }
}
