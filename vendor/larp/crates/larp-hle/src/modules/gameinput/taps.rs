//! Keep every sampled digital KB/M press ([`Taps`]) and every pad press
//! ([`PadTaps`]) for the title, however its reads fall: the poll samples
//! every 8 ms, the title reads a pad's current reading once a frame, and a
//! busy scene stalls it for hundreds of ms.
//! A press and release between two reads still reaches one read with the
//! button down; two presses reach three reads as down, up, down. A press
//! waits [`KEEP`] for a read. Never replay taps on a later device, after
//! a long stall, or when another device's hold of the button ends; analog
//! stick motion follows its own rules.
use super::PadState;

/// How long an unread press waits for the title: longer than the hitches
/// of a busy scene (a frame of 150-800 ms), not a load's.
const KEEP: u64 = 1_000_000;
/// The most unread presses kept per button (a quick wheel spin, mashing).
const MOST: u8 = 8;

#[derive(Default)]
pub(super) struct Taps {
    /// Held at the last poll.
    previous: u16,
    /// Down in the reading the title read last.
    shown: u16,
    /// Lifted at the last poll, for an unread press.
    lifted: u16,
    /// Presses per button the title has not read yet.
    unread: [u8; 16],
    /// When they go stale: [`KEEP`] after the newest.
    expires: [u64; 16],
}

fn bits(p: PadState) -> u16 {
    (p.buttons & 0x3fff) as u16
        | (u16::from(p.left_trigger > 0.5) << 14)
        | (u16::from(p.right_trigger > 0.5) << 15)
}

impl Taps {
    pub(super) fn poll(&mut self, mut keys: PadState, active: bool, now: u64) -> PadState {
        if !active {
            *self = Taps::default();
            return keys;
        }
        let (press, lift) = self.edges(bits(keys), MOST, now);
        keys.buttons = (keys.buttons | u32::from(press & 0x3fff)) & !u32::from(lift & 0x3fff);
        if press & (1 << 14) != 0 {
            keys.left_trigger = 1.0;
        }
        if press & (1 << 15) != 0 {
            keys.right_trigger = 1.0;
        }
        if lift & (1 << 14) != 0 {
            keys.left_trigger = 0.0;
        }
        if lift & (1 << 15) != 0 {
            keys.right_trigger = 0.0;
        }
        keys
    }

    /// One poll that finds `down` held: the bits to show down for a press the
    /// title has not read, and those to show up first, as it last saw them
    /// down. At most `most` presses wait per bit.
    fn edges(&mut self, down: u16, most: u8, now: u64) -> (u16, u16) {
        let rising = down & !std::mem::replace(&mut self.previous, down);
        let (mut press, mut lift) = (0u16, 0u16);
        for (i, (unread, expires)) in self.unread.iter_mut().zip(&mut self.expires).enumerate() {
            let bit = 1u16 << i;
            if rising & bit != 0 {
                *unread = (*unread + 1).min(most);
                *expires = now.saturating_add(KEEP);
            } else if *unread != 0 && now >= *expires {
                *unread = 0;
            }
            if *unread != 0 {
                // The title last saw it down: the next press needs an up first.
                if self.shown & bit != 0 {
                    lift |= bit
                } else {
                    press |= bit
                }
            }
        }
        self.lifted = lift;
        (press, lift)
    }

    pub(super) fn preserve_analog_triggers(&mut self, source: PadState, output: &mut PadState) {
        for (index, value) in [(14, source.left_trigger), (15, source.right_trigger)] {
            if value > 0.0 && value < 1.0 {
                self.unread[index] = 0;
                self.lifted &= !(1 << index);
                if index == 14 { output.left_trigger = value; } else { output.right_trigger = value; }
            }
        }
    }

    /// The title read `pad`: a button it now sees down, and did not before,
    /// was a press read. One seen down while the keys lifted it for a press
    /// is held by another device (a physical pad): the press went into that
    /// hold, and kept it would come after the hold ends, as a press of its own.
    pub(super) fn read(&mut self, pad: PadState) {
        self.saw(bits(pad));
    }

    fn saw(&mut self, seen: u16) {
        let mut held = seen & self.lifted;
        while held != 0 {
            self.unread[held.trailing_zeros() as usize] = 0;
            held &= held - 1;
        }
        let mut read = seen & !self.shown;
        while read != 0 {
            let i = read.trailing_zeros() as usize;
            read &= read - 1;
            self.unread[i] = self.unread[i].saturating_sub(1);
        }
        self.shown = seen;
    }
}

/// A pad's trigger from here on is pulled. Low: a level the title acts on
/// must not count as let go.
const PULLED: f32 = 0.25;
/// Under this a pulled trigger is let go. A finger that rests around
/// [`PULLED`] is one press.
const LET_GO: f32 = 0.12;
/// The most unread presses kept per pad button: the one the next read takes
/// and one more. With more, a mashed button would go on after the finger.
const MOST_PAD: u8 = 2;

/// `LARP_PAD_TAPS`: on unless an off word. Read once.
pub(super) fn pads_kept() -> bool {
    static KEPT: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| larp_core::switch::asked("LARP_PAD_TAPS").unwrap_or(true));
    *KEPT
}

/// [`Taps`] for the pad behind one device of the title's. What is held shows
/// as it is; only a press the title has not read, or the release between two
/// presses, shows in its place. A trigger shows at a level it had: the
/// furthest of the press, or the least since it was let go.
#[derive(Default)]
pub(super) struct PadTaps {
    taps: Taps,
    /// The host slot whose pad this is.
    source: Option<usize>,
    /// The triggers pulled at the last poll ([`PULLED`], [`LET_GO`]).
    pulled: [bool; 2],
    furthest: [f32; 2],
    least: [f32; 2],
}

fn trigger_bit(trigger: usize) -> u16 {
    1 << (14 + trigger)
}

impl PadTaps {
    /// Make the next poll handle a new pad in the same slot like a change
    /// of source. The title still remembers the last state it read.
    pub(super) fn reset_replaced(&mut self, replaced: &[bool; super::PADS]) {
        if self.source.is_some_and(|slot| replaced[slot]) {
            self.source = None;
        }
    }

    /// The state to show for `pad`, the pad in host slot `source`. While not
    /// `active` it shows as it is and what waited is dropped, as it is when
    /// another pad takes the device over.
    pub(super) fn poll(&mut self, mut pad: PadState, source: Option<usize>, active: bool, now: u64) -> PadState {
        if !active || self.source != source {
            // What the title saw last stays true.
            let shown = self.taps.shown;
            *self = Self { source, ..Self::default() };
            self.taps.shown = shown;
        }
        if !active {
            return pad;
        }
        let mut down = (pad.buttons & 0x3fff) as u16;
        for (i, level) in [pad.left_trigger, pad.right_trigger].into_iter().enumerate() {
            let was = self.pulled[i];
            let is = level >= if was { LET_GO } else { PULLED };
            self.pulled[i] = is;
            if is {
                self.furthest[i] = if was { self.furthest[i].max(level) } else { level };
                down |= trigger_bit(i);
            } else {
                self.least[i] = if was { level } else { self.least[i].min(level) };
            }
        }
        let (press, lift) = self.taps.edges(down, MOST_PAD, now);
        pad.buttons = (pad.buttons | u32::from(press & 0x3fff)) & !u32::from(lift & 0x3fff);
        for (i, level) in [&mut pad.left_trigger, &mut pad.right_trigger].into_iter().enumerate() {
            if press & trigger_bit(i) != 0 && *level < PULLED {
                *level = self.furthest[i];
            } else if lift & trigger_bit(i) != 0 {
                *level = level.min(self.least[i]);
            }
        }
        pad
    }

    /// The title read `pad` ([`Taps::read`]).
    pub(super) fn read(&mut self, pad: PadState) {
        let mut seen = (pad.buttons & 0x3fff) as u16;
        for (i, level) in [pad.left_trigger, pad.right_trigger].into_iter().enumerate() {
            if level >= PULLED {
                seen |= trigger_bit(i);
            }
        }
        self.taps.saw(seen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::gameinput::{A, B, LEFT};

    fn pad(buttons: u32) -> PadState {
        PadState {
            buttons,
            ..PadState::default()
        }
    }

    /// What the title sees reading `t` after a poll with `keys` at `now` ms.
    fn read(t: &mut Taps, keys: PadState, now: u64) -> PadState {
        let pad = t.poll(keys, true, now * 1000);
        t.read(pad);
        pad
    }

    #[test]
    fn a_16ms_press_reaches_a_30fps_reader_once_on_its_own_device() {
        let neutral = PadState::default();
        let held = PadState {
            buttons: A,
            right_trigger: 1.,
            ..neutral
        };
        let mut slots: [Taps; 2] = Default::default();
        for slot in &mut slots {
            slot.poll(held, true, 8_000);
            assert_eq!(slot.poll(neutral, true, 24_000), held);
        }
        slots[1].read(held);
        assert_eq!(slots[1].poll(neutral, true, 32_000), neutral);
        let read = slots[0].poll(neutral, true, 32_000);
        assert_eq!(read, held);
        slots[0].read(read);
        assert_eq!(slots[0].poll(neutral, true, 40_000), neutral);
    }

    #[test]
    fn a_tap_waits_out_a_hitch_and_a_long_stall_drops_it() {
        let rest = PadState::default();
        let jump = PadState { buttons: A, ..rest };
        let mut t = Taps::default();
        t.poll(jump, true, 8_000);
        // Released 8 ms later; the title's next read comes after an 800 ms frame.
        for now in (16..800).step_by(8) {
            t.poll(rest, true, now * 1000);
        }
        assert_eq!(read(&mut t, rest, 808), jump);
        assert_eq!(read(&mut t, rest, 841), rest);
        // One the title does not read for longer than KEEP is gone.
        t.poll(jump, true, 900_000);
        t.poll(rest, true, 960_000);
        assert_eq!(t.poll(rest, true, 1_890_000), jump);
        assert_eq!(read(&mut t, rest, 1_910), rest);
    }

    #[test]
    fn presses_between_two_reads_reach_the_title_one_by_one() {
        let rest = PadState::default();
        let tap = PadState {
            buttons: LEFT,
            ..rest
        };
        let mut t = Taps::default();
        // Three wheel notches, a press each, before the title reads once.
        for now in [8, 24, 40] {
            t.poll(tap, true, now * 1000);
            t.poll(rest, true, (now + 8) * 1000);
        }
        let seen: Vec<bool> = (0..6)
            .map(|n| read(&mut t, rest, 60 + 33 * n).buttons & LEFT != 0)
            .collect();
        assert_eq!(seen, [true, false, true, false, true, false]);
    }

    #[test]
    fn a_press_after_a_read_hold_shows_a_release_first() {
        let rest = PadState::default();
        let crouch = PadState {
            buttons: B,
            left_trigger: 1.,
            ..rest
        };
        let mut t = Taps::default();
        assert_eq!(read(&mut t, crouch, 8), crouch);
        // Let go and pressed again, held, before the next read.
        t.poll(rest, true, 16_000);
        assert_eq!(read(&mut t, crouch, 41), rest);
        assert_eq!(read(&mut t, crouch, 74), crouch);
        assert_eq!(read(&mut t, crouch, 107), crouch);
        assert_eq!(read(&mut t, rest, 140), rest);
    }

    #[test]
    fn unread_presses_are_capped_and_capture_changes_discard_them() {
        let rest = PadState::default();
        let tap = PadState { buttons: A, ..rest };
        let mut t = Taps::default();
        for n in 0..10 {
            t.poll(tap, true, (8 + 16 * n) * 1000);
            t.poll(rest, true, (16 + 16 * n) * 1000);
        }
        let presses = (0..30)
            .filter(|n| read(&mut t, rest, 200 + 33 * n).buttons & A != 0)
            .count();
        assert_eq!(presses, usize::from(MOST));
        t.poll(tap, true, 2_000_000);
        assert_eq!(t.poll(rest, false, 2_008_000), rest);
        assert_eq!(t.poll(rest, true, 2_016_000), rest);
    }

    // From larpcity/larp#3596 (mihalij).
    #[test]
    fn a_physical_pad_does_not_hide_a_queued_keyboard_release() {
        let neutral = PadState::default();
        let held = pad(A);
        let mut taps = Taps::default();
        taps.poll(held, true, 8_000);
        let press = taps.poll(held, true, 16_000);
        taps.read(press);

        taps.poll(neutral, true, 24_000);
        let release = taps.poll(neutral, true, 32_000);
        assert_eq!(release.buttons & A, 0);
        taps.read(held); // The physical pad still holds A, so the release was not observed.
        let release = taps.poll(neutral, true, 40_000);
        assert_eq!(release.buttons & A, 0);
        taps.read(release);
    }

    // From the review of larpcity/larp#3364 (byburak3525): a keyboard tap at
    // 200 ms while a pad holds the same button until `pad_release_ms`, the
    // title reading every 32 ms. No read may go up -> down once the pad let go.
    #[test]
    fn a_keyboard_tap_inside_a_pad_hold_does_not_press_after_it() {
        for pad_release_ms in [400, 700, 1100] {
            let physical = |ms: u64| if ms < pad_release_ms { A } else { 0 };
            let mut taps = Taps::default();
            let mut was = false;
            for ms in (8..=pad_release_ms + 400).step_by(8) {
                let key = if (200..216).contains(&ms) { A } else { 0 };
                let keys = taps.poll(pad(key), true, ms * 1000);
                if ms % 32 == 0 {
                    let merged = pad(keys.buttons | physical(ms));
                    taps.read(merged);
                    let down = merged.buttons & A != 0;
                    assert!(
                        !(down && !was && ms >= pad_release_ms),
                        "a late press at {ms} ms (the pad let go at {pad_release_ms} ms)"
                    );
                    was = down;
                }
            }
        }
    }

    fn trigger(right_trigger: f32) -> PadState {
        PadState { right_trigger, ..PadState::default() }
    }

    /// The title reads after a poll that finds `physical` on the pad of slot 0.
    fn read_pad(t: &mut PadTaps, physical: PadState, now: u64) -> PadState {
        let shown = t.poll(physical, Some(0), true, now * 1000);
        t.read(shown);
        shown
    }

    #[test]
    fn a_pad_press_inside_a_long_frame_reaches_one_read() {
        for (tap, rest) in [(pad(A), pad(0)), (trigger(0.8), trigger(0.0)), (trigger(0.3), trigger(0.05))] {
            let mut t = PadTaps::default();
            assert_eq!(read_pad(&mut t, rest, 0), rest);
            for now in (8..160).step_by(8) {
                let held = if (40..96).contains(&now) { tap } else { rest };
                t.poll(held, Some(0), true, now * 1000);
            }
            assert_eq!(read_pad(&mut t, rest, 160), tap);
            assert_eq!(read_pad(&mut t, rest, 193), rest);
        }
    }

    #[test]
    fn a_held_pad_button_and_a_moving_trigger_pass_as_they_are() {
        let mut t = PadTaps::default();
        for now in (0..400).step_by(8) {
            assert_eq!(read_pad(&mut t, pad(A), now), pad(A));
        }
        assert_eq!(read_pad(&mut t, pad(0), 400), pad(0));
        // Read at every second poll, around both limits.
        for (n, level) in [0.1, 0.2, 0.7, 0.9, 0.4, 0.3, 0.2, 0.15, 0.26, 0.2, 0.6, 0.1, 0.0].into_iter().enumerate() {
            let shown = t.poll(trigger(level), Some(0), true, (408 + 8 * n as u64) * 1000);
            assert_eq!(shown, trigger(level), "sample {n}");
            if n % 2 == 0 {
                t.read(shown);
            }
        }
    }

    #[test]
    fn two_pad_presses_between_reads_show_the_release_between_them() {
        for (first, up, second) in [(pad(A), pad(0), pad(A)), (trigger(0.9), trigger(0.05), trigger(0.7))] {
            let mut t = PadTaps::default();
            assert_eq!(read_pad(&mut t, first, 0), first);
            t.poll(up, Some(0), true, 8_000);
            assert_eq!(read_pad(&mut t, second, 33), up);
            assert_eq!(read_pad(&mut t, second, 66), second);
            assert_eq!(read_pad(&mut t, up, 99), up);
        }
    }

    #[test]
    fn a_mashed_pad_button_ends_with_the_finger() {
        let mut t = PadTaps::default();
        for n in 0..10 {
            t.poll(pad(A), Some(0), true, (8 + 16 * n) * 1000);
            t.poll(pad(0), Some(0), true, (16 + 16 * n) * 1000);
        }
        let seen: Vec<bool> = (0..6).map(|n| read_pad(&mut t, pad(0), 200 + 33 * n).buttons & A != 0).collect();
        assert_eq!(seen, [true, false, true, false, false, false]);
    }

    #[test]
    fn a_pad_press_is_dropped_by_a_menu_another_pad_and_a_long_stall() {
        let waiting = || {
            let mut t = PadTaps::default();
            t.poll(pad(A), Some(0), true, 0);
            assert_eq!(t.poll(pad(0), Some(0), true, 8_000), pad(A));
            t
        };
        let mut t = waiting();
        assert_eq!(t.poll(pad(0), Some(0), false, 16_000), pad(0));
        assert_eq!(t.poll(pad(0), Some(0), true, 24_000), pad(0));
        let mut t = waiting();
        assert_eq!(t.poll(pad(B), Some(1), true, 16_000), pad(B));
        let mut t = waiting();
        assert_eq!(t.poll(pad(0), Some(0), true, KEEP + 1), pad(0));
    }
}
