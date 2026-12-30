//! How many reads a USB volume gets at once.
//!
//! A drive without a seek penalty is read by every worker at once, which is
//! right for one inside the PC. A USB bridge works few commands at a time, one
//! where it speaks the old protocol, and the rest stand in its line in the
//! order they came: a small read that is wanted at once then waits for every
//! large one before it. The workers therefore wait here, where a read of a
//! more urgent queue passes the others. Files share turns by volume GUID.
//! Two partitions on one drive have separate limits and waiting lines.
//! With UASP each can issue four reads at once by default, and an urgent
//! read can pass others only on its own volume.
//!
//! After aetos (e04d557828, GPL-3.0-or-later) by M70000.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

/// Reads at once per volume on a bridge of the old protocol, which takes no line of
/// commands: one is read while the next is asked for.
const OLD_PROTOCOL: usize = 2;
/// On one that does (UASP).
const WITH_A_LINE: usize = 4;
/// How many reads that came before it one passes for each class its queue is
/// above theirs. Not all of them, so that none waits for ever.
const PASSES: i64 = 8;

thread_local! {
    /// The class of the queue whose read this worker runs.
    static CLASS: Cell<usize> = const { Cell::new(0) };
}

/// The next reads of this thread are of a queue of `class`.
pub(super) fn reads_for(class: usize) {
    CLASS.set(class);
}

#[cfg(test)]
pub(super) fn class() -> usize {
    CLASS.get()
}

/// What Windows says of the drive a volume is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bus {
    pub usb: bool,
    /// It takes a line of commands.
    pub queues: bool,
}

/// The reads at once for a volume on `bus`; `None`: as many as there are.
/// `asked`: `LARP_DSTORAGE_USB_READS`.
fn most(bus: Bus, asked: Option<usize>) -> Option<usize> {
    let most = asked.unwrap_or(if bus.queues { WITH_A_LINE } else { OLD_PROTOCOL });
    (bus.usb && most != 0).then_some(most)
}

/// The turns of volume `name`, asked of `bus` for its first
/// file. `None`: its reads need none.
pub(super) fn of_volume(name: &[u16], bus: impl FnOnce() -> Option<Bus>) -> Option<Arc<Turns>> {
    static VOLUMES: Mutex<Vec<(Box<[u16]>, Option<Arc<Turns>>)>> = Mutex::new(Vec::new());
    let mut volumes = VOLUMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, turns)) = volumes.iter().find(|(known, _)| **known == *name) {
        return turns.clone();
    }
    let turns = bus().and_then(|bus| {
        static ASKED: OnceLock<Option<usize>> = OnceLock::new();
        let asked = *ASKED.get_or_init(|| larp_core::switch::number("LARP_DSTORAGE_USB_READS"));
        let most = most(bus, asked)?;
        tracing::info!(
            reads = most,
            uasp = bus.queues,
            "dstorage: up to {most} reads at once per USB volume, urgent reads first within that volume (LARP_DSTORAGE_USB_READS)"
        );
        Some(Arc::new(Turns::new(most)))
    });
    volumes.push((name.into(), turns.clone()));
    turns
}

/// The turns of one volume.
pub(super) struct Turns {
    line: Mutex<Line>,
    moved: Condvar,
}

struct Line {
    free: usize,
    came: i64,
    /// Those waiting, the next first: the number each came with, less what its
    /// class is worth, then that number.
    waiting: BTreeSet<(i64, i64)>,
}

/// A read's turn, to its end.
pub(super) struct Turn<'a>(&'a Turns);

impl Turns {
    pub(super) fn new(most: usize) -> Turns {
        Turns { line: Mutex::new(Line { free: most, came: 0, waiting: BTreeSet::new() }), moved: Condvar::new() }
    }

    fn line(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub(super) fn waiting(&self) -> usize {
        self.line().waiting.len()
    }

    /// Waits for the turn of a read of this thread ([`reads_for`]).
    pub(super) fn wait(&self) -> Turn<'_> {
        self.wait_for(CLASS.get())
    }

    fn wait_for(&self, class: usize) -> Turn<'_> {
        let mut line = self.line();
        line.came += 1;
        let place = (line.came - class as i64 * PASSES, line.came);
        line.waiting.insert(place);
        while line.free == 0 || line.waiting.first() != Some(&place) {
            line = self.moved.wait(line).unwrap_or_else(|e| e.into_inner());
        }
        line.waiting.remove(&place);
        line.free -= 1;
        // Turns given back together wake everyone once: the next in line can
        // have looked before this one left it.
        if line.free > 0 && !line.waiting.is_empty() {
            self.moved.notify_all();
        }
        Turn(self)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut line = self.0.line();
        line.free += 1;
        if !line.waiting.is_empty() {
            self.0.moved.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    const INSIDE: Bus = Bus { usb: false, queues: true };
    const OLD: Bus = Bus { usb: true, queues: false };
    const UASP: Bus = Bus { usb: true, queues: true };

    #[test]
    fn only_a_usb_drive_has_turns() {
        assert_eq!([INSIDE, OLD, UASP].map(|bus| most(bus, None)), [None, Some(2), Some(4)]);
        assert_eq!([INSIDE, OLD, UASP].map(|bus| most(bus, Some(3))), [None, Some(3), Some(3)]);
        assert_eq!([INSIDE, OLD, UASP].map(|bus| most(bus, Some(0))), [None; 3]);
        assert_eq!(most(Bus { usb: false, queues: false }, None), None, "a drive inside without a line");
    }

    #[test]
    fn the_files_of_a_volume_share_its_turns_and_it_is_asked_once() {
        let name = |tail: &str| format!("a volume of this test {tail}").encode_utf16().collect::<Vec<u16>>();
        let one = of_volume(&name("1"), || Some(OLD)).expect("turns");
        let again = of_volume(&name("1"), || panic!("asked again")).expect("turns");
        assert!(Arc::ptr_eq(&one, &again));
        let other = of_volume(&name("2"), || Some(UASP)).expect("turns");
        assert!(!Arc::ptr_eq(&one, &other));
        assert!(of_volume(&name("3"), || Some(INSIDE)).is_none());
        // Not known: as before.
        assert!(of_volume(&name("4"), || None).is_none());
        assert!(of_volume(&name("4"), || panic!("asked again")).is_none());
    }

    /// The order in which reads of `classes`, come one after the other while
    /// the only turn is taken, get it.
    fn order(classes: &[usize]) -> Vec<usize> {
        let turns = Turns::new(1);
        let got = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            let taken = turns.wait_for(0);
            for (i, &class) in classes.iter().enumerate() {
                let (turns, got) = (&turns, &got);
                s.spawn(move || {
                    let _turn = turns.wait_for(class);
                    got.lock().unwrap().push(i);
                });
                // Each is in line before the next comes.
                while turns.line().waiting.len() <= i {
                    std::thread::yield_now();
                }
            }
            drop(taken);
        });
        got.into_inner().unwrap()
    }

    #[test]
    fn an_urgent_read_passes_the_others_but_not_for_ever() {
        assert_eq!(order(&[1, 1, 1]), [0, 1, 2], "in the order they came");
        assert_eq!(order(&[0, 1, 3, 2]), [2, 3, 1, 0]);
        // Nine urgent reads after one of the class below: it goes before the last of them.
        assert_eq!(order(&[0, 1, 1, 1, 1, 1, 1, 1, 1, 1]), [1, 2, 3, 4, 5, 6, 7, 0, 8, 9]);
    }

    #[test]
    fn no_more_reads_at_once_than_turns_and_a_panic_gives_its_turn_back() {
        let turns = Turns::new(2);
        let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for class in 0..8 {
                let (turns, now, peak) = (&turns, &now, &peak);
                s.spawn(move || {
                    for i in 0..50 {
                        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let _turn = turns.wait_for(class % 4);
                            peak.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                            std::thread::yield_now();
                            now.fetch_sub(1, SeqCst);
                            if i == 25 {
                                std::panic::resume_unwind(Box::new(()));
                            }
                        }));
                        assert_eq!(done.is_err(), i == 25);
                    }
                });
            }
        });
        // yield_now does not guarantee that another worker runs.
        assert!((1..=2).contains(&peak.load(SeqCst)));
        assert_eq!(turns.line().free, 2);
        let first = turns.wait_for(0);
        assert_eq!(turns.line().free, 1);
        let second = turns.wait_for(0);
        assert_eq!(turns.line().free, 0);
        drop((first, second));
        let line = turns.line();
        assert_eq!((line.free, line.waiting.len()), (2, 0));
    }
}
