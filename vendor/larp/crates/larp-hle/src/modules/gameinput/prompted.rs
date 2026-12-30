//! Which pad buttons the title's on-screen prompts ask for (build 1.0.2.1), so
//! that a key with another job at the wheel can answer them too
//! ([`super::mouse`]'s handbrake key).
//!
//! The title goes over its prompts in two passes a frame, one for the context
//! prompts and one for its list. Each prompt shown is gathered as it is drawn;
//! at the end of a pass what was gathered becomes that pass's answer. The hooks
//! only read: memory of the title through [`crate::memcheck`], whose reads fail
//! where a page is gone.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use larp_loader::callhook::{self, Regs};

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, RIGHT, RIGHT_SHOULDER, RIGHT_STICK, UP, VIEW, X, Y,
};
use crate::triggerpressure::{ActionRecords, RECORD_SIZE};

const SHOW_PROMPT: usize = 0x00b1_e6d0;
const SHOW_PROMPT_PROLOGUE: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20];
const SHOW_WORLD_PROMPT_CALL: usize = 0x006f_c1a1;
const SHOW_WORLD_PROMPT: usize = 0x00bb_6ed0;
const CONTEXT_PASS_LAST_CALL: usize = 0x006f_ae80;
const CONTEXT_PASS_TITLE: usize = 0x006f_be30;
const LIST_PASS_LAST_CALL: usize = 0x00ca_bde9;
const LIST_PASS_END: usize = 0x006f_aec0;

/// The input user whose controls count; a prompt's control names the one it is for.
const CURRENT_USER: usize = 0x0ab7_a315;
/// A control's sources: how many, and their address.
const RECORD_SOURCE_COUNT: usize = 0x1c;
const RECORD_SOURCES: usize = 0x20;
const MOST_SOURCES: usize = 64;

const PROMPT_FLAGS: usize = 0x30;
const PROMPT_USABLE: u8 = 0x06;
const PROMPT_CONTROLS: usize = 0x6c;
const PROMPT_CONTROL_COUNT: usize = 0x84;
const MOST_PROMPT_CONTROLS: usize = 6;

/// A pass this old is over: the title draws no prompts now (a menu, a film, the
/// interface hidden).
const PASS_US: u64 = 500_000;

static BASE: AtomicUsize = AtomicUsize::new(0);
static GATHERED: AtomicU32 = AtomicU32::new(0);
static CONTEXT_PASS: Pass = Pass::new();
static LIST_PASS: Pass = Pass::new();

/// What one of the title's passes over its prompts asked for, and when it ended.
struct Pass {
    buttons: AtomicU32,
    ended_us: AtomicU64,
}

impl Pass {
    const fn new() -> Self {
        Self { buttons: AtomicU32::new(0), ended_us: AtomicU64::new(0) }
    }

    fn end(&self, gathered: &AtomicU32, now: u64) {
        self.buttons.store(gathered.swap(0, Ordering::Relaxed), Ordering::Relaxed);
        self.ended_us.store(now, Ordering::Relaxed);
    }

    fn buttons(&self, now: u64) -> u32 {
        let buttons = self.buttons.load(Ordering::Relaxed);
        if now.saturating_sub(self.ended_us.load(Ordering::Relaxed)) > PASS_US { 0 } else { buttons }
    }
}

/// The pad buttons the prompts on the screen ask for; none while the hooks are not in.
pub(super) fn prompted_buttons() -> u32 {
    if BASE.load(Ordering::Relaxed) == 0 {
        return 0;
    }
    let now = super::now();
    CONTEXT_PASS.buttons(now) | LIST_PASS.buttons(now)
}

fn source_button(source: u32) -> u32 {
    match source {
        0x3000 => UP,
        0x3001 => RIGHT,
        0x3002 => DOWN,
        0x3003 => LEFT,
        0x3004 => Y,
        0x3005 => B,
        0x3006 => A,
        0x3007 => X,
        0x3008 => LEFT_SHOULDER,
        0x300a => LEFT_STICK,
        0x300b => RIGHT_SHOULDER,
        0x300d => RIGHT_STICK,
        0x300e => VIEW,
        0x300f => MENU,
        _ => 0,
    }
}

fn read<T: crate::memcheck::Plain>(at: usize) -> Option<T> {
    // SAFETY: the callers ask only for the title's prompts and control records, memory no Rust
    // value owns; a page that is gone fails the read.
    unsafe { crate::memcheck::read(at) }
}

/// The title's controls as an input user has them.
#[derive(Clone, Copy)]
struct Controls {
    records: ActionRecords,
    user: u8,
}

impl Controls {
    fn now(base: usize) -> Option<Self> {
        Some(Self { records: ActionRecords::now(base)?, user: read(base + CURRENT_USER)? })
    }

    /// The buttons `control` is mapped to, if it is a control of the current user.
    fn buttons(&self, control: u16, user: u8) -> Option<u32> {
        let control = usize::from(control);
        if user == 0 || user != self.user || !(1..self.records.count).contains(&control) {
            return None;
        }
        let record = self.records.at + control * RECORD_SIZE;
        let count = read::<u32>(record + RECORD_SOURCE_COUNT)? as usize;
        let sources = read::<usize>(record + RECORD_SOURCES)?;
        if count > MOST_SOURCES {
            return None;
        }
        (0..count).try_fold(0, |all, n| Some(all | source_button(read(sources.checked_add(n * 4)?)?)))
    }

    /// The buttons the prompt at `prompt` asks for.
    fn prompt_buttons(&self, prompt: usize) -> Option<u32> {
        let flags = read::<u8>(prompt.checked_add(PROMPT_FLAGS)?)?;
        if flags & PROMPT_USABLE == 0 {
            return None;
        }
        let count = usize::try_from(read::<i32>(prompt.checked_add(PROMPT_CONTROL_COUNT)?)?).ok()?;
        let controls = prompt.checked_add(PROMPT_CONTROLS)?;
        Some((0..count.min(MOST_PROMPT_CONTROLS)).fold(0, |all, n| {
            let [low, high, user, _] = read::<[u8; 4]>(controls + n * 4).unwrap_or_default();
            all | self.buttons(u16::from_le_bytes([low, high]), user).unwrap_or(0)
        }))
    }
}

fn gather(shown: u64, prompt: u64) {
    let base = BASE.load(Ordering::Acquire);
    if base != 0
        && shown & 0xff != 0
        && let Some(buttons) = Controls::now(base).and_then(|controls| controls.prompt_buttons(prompt as usize))
    {
        GATHERED.fetch_or(buttons, Ordering::Relaxed);
    }
}

unsafe extern "C" fn prompt_shown(regs: *mut Regs) {
    // SAFETY: `callhook` passes the registers it saved on this thread's stack.
    let regs = unsafe { &*regs };
    gather(regs.rdx, regs.r8);
}

unsafe extern "C" fn world_prompt_shown(regs: *mut Regs) {
    // SAFETY: as in `prompt_shown`.
    let regs = unsafe { &*regs };
    gather(regs.r8, regs.rdx);
}

unsafe extern "C" fn context_pass_done(_: *mut Regs) {
    CONTEXT_PASS.end(&GATHERED, super::now());
}

unsafe extern "C" fn list_pass_done(_: *mut Regs) {
    LIST_PASS.end(&GATHERED, super::now());
}

/// `LARP_HANDBRAKE_PROMPTS`: on unless switched off.
fn wanted_in(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_HANDBRAKE_PROMPTS", value).unwrap_or(true)
}

/// Follows which pad buttons the title's prompts ask for, unless `LARP_HANDBRAKE_PROMPTS` is off.
/// Every site is checked byte by byte before it is written; one that differs leaves the
/// handbrake key a handbrake.
///
/// # Safety
/// `base` is the mapped image of title build 1.0.2.1 and no title thread runs yet.
pub unsafe fn install(base: usize) {
    if !wanted_in(std::env::var_os("LARP_HANDBRAKE_PROMPTS").as_deref()) {
        tracing::info!("vehicle controls: the handbrake key stays a handbrake while a prompt is up (LARP_HANDBRAKE_PROMPTS)");
        return;
    }
    // SAFETY: the caller's promise; each call checks the bytes it replaces first. The hooks do
    // nothing until `BASE` is set, so those in place when a later one is refused are idle.
    let placed = unsafe {
        callhook::redirect_call(base + CONTEXT_PASS_LAST_CALL, base + CONTEXT_PASS_TITLE, context_pass_done)
            .and_then(|()| callhook::redirect_call(base + LIST_PASS_LAST_CALL, base + LIST_PASS_END, list_pass_done))
            .and_then(|()| {
                callhook::redirect_call(base + SHOW_WORLD_PROMPT_CALL, base + SHOW_WORLD_PROMPT, world_prompt_shown)
            })
            .and_then(|()| callhook::hook_entry(base + SHOW_PROMPT, &SHOW_PROMPT_PROLOGUE, prompt_shown))
    };
    match placed {
        Ok(()) => {
            // Release: pairs with the Acquire load in `gather`.
            BASE.store(base, Ordering::Release);
            tracing::info!("vehicle controls: the handbrake key answers on-screen prompts");
        }
        Err(e) => {
            tracing::warn!(error = %e, "vehicle controls: prompts not followed, the handbrake key stays a handbrake");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: u8 = 7;

    /// Control records over memory of the test's own, each with its list of sources.
    struct Title {
        records: Vec<u64>,
        sources: Vec<Vec<u32>>,
    }

    impl Title {
        fn new(controls: &[&[u32]]) -> Self {
            let sources: Vec<Vec<u32>> = controls.iter().map(|sources| sources.to_vec()).collect();
            let mut records = vec![0u64; RECORD_SIZE / 8 * (controls.len() + 1)];
            for (n, sources) in sources.iter().enumerate() {
                let record = RECORD_SIZE / 8 * (n + 1);
                records[record + 3] = (sources.len() as u64) << 32;
                records[record + 4] = sources.as_ptr() as u64;
            }
            Self { records, sources }
        }

        fn controls(&self) -> Controls {
            let records = ActionRecords::checked(self.records.as_ptr() as usize, self.sources.len() as u32 + 1);
            Controls { records: records.expect("a table of the test's own"), user: USER }
        }

        fn asks(&self, prompt: &[u32]) -> Option<u32> {
            self.controls().prompt_buttons(prompt.as_ptr() as usize)
        }
    }

    fn prompt(flags: u8, controls: &[(u16, u8)]) -> [u32; 0x98 / 4] {
        let mut prompt = [0u32; 0x98 / 4];
        prompt[PROMPT_FLAGS / 4] = u32::from(flags);
        for (n, &(control, user)) in controls.iter().enumerate() {
            prompt[PROMPT_CONTROLS / 4 + n] = u32::from(control) | u32::from(user) << 16;
        }
        prompt[PROMPT_CONTROL_COUNT / 4] = controls.len() as u32;
        prompt
    }

    #[test]
    fn a_prompt_asks_for_the_pad_buttons_its_controls_are_mapped_to() {
        let title = Title::new(&[&[0x1020, 0x3007], &[0x3006], &[0x3009, 0x300b], &[0x1041]]);
        let asks = |flags, controls: &[(u16, u8)]| title.asks(&prompt(flags, controls));
        assert_eq!(asks(2, &[(1, USER)]), Some(X));
        assert_eq!(asks(4, &[(1, USER)]), Some(X));
        assert_eq!(asks(2, &[(1, USER), (2, USER)]), Some(X | A));
        assert_eq!(asks(2, &[(3, USER)]), Some(RIGHT_SHOULDER));
        assert_eq!(asks(2, &[(4, USER)]), Some(0), "a key only");
        assert_eq!(asks(1, &[(1, USER)]), None, "not usable");
        assert_eq!(asks(2, &[]), Some(0));
        let others = [(1, USER - 1), (1, 0), (0, USER), (5, USER)];
        assert_eq!(asks(2, &others), Some(0), "another user's, no control's, past the table");
        assert_eq!(title.controls().prompt_buttons(0), None);
    }

    /// Memory of the title that is gone, and numbers that cannot be right, ask for nothing.
    #[test]
    fn a_prompt_or_a_list_of_sources_that_cannot_be_read_asks_for_nothing() {
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
        // SAFETY: reserves address space of the test's own, never committed.
        let gone = unsafe { VirtualAlloc(std::ptr::null(), 0x1000, MEM_RESERVE, PAGE_NOACCESS) } as usize;
        assert_ne!(gone, 0);
        let mut title = Title::new(&[&[0x3007], &[0x3006]]);
        let both = prompt(2, &[(1, USER), (2, USER)]);
        assert_eq!(title.asks(&both), Some(X | A));
        assert_eq!(title.controls().prompt_buttons(gone), None);
        assert_eq!(title.controls().prompt_buttons(usize::MAX - 8), None);
        let first = RECORD_SIZE / 8;
        title.records[first + 4] = gone as u64;
        assert_eq!(title.asks(&both), Some(A), "the other control still counts");
        title.records[first + 4] = u64::MAX - 1;
        assert_eq!(title.asks(&both), Some(A));
        title.records[first + 3] = (MOST_SOURCES as u64 + 1) << 32;
        assert_eq!(title.asks(&both), Some(A));
        let mut negative = both;
        negative[PROMPT_CONTROL_COUNT / 4] = u32::MAX;
        assert_eq!(title.asks(&negative), None);
    }

    #[test]
    fn every_pad_button_source_names_one_distinct_button() {
        let buttons: Vec<u32> = (0x3000..0x3014).map(source_button).filter(|&button| button != 0).collect();
        assert_eq!(buttons.len(), 14);
        assert_eq!(buttons.iter().fold(0, |all, button| all | button), 0x3fff);
        assert!(buttons.iter().all(|button| button.is_power_of_two()));
    }

    #[test]
    fn a_finished_pass_replaces_only_its_own_prompts_and_ends_with_the_title_s_drawing() {
        let (gathered, context, list) = (AtomicU32::new(0), Pass::new(), Pass::new());
        let asked = |now| context.buttons(now) | list.buttons(now);
        gathered.fetch_or(X, Ordering::Relaxed);
        assert_eq!(asked(1_000_000), 0, "nothing before the pass has ended");
        context.end(&gathered, 1_000_000);
        assert_eq!(asked(1_000_000), X);
        gathered.fetch_or(B, Ordering::Relaxed);
        list.end(&gathered, 1_010_000);
        assert_eq!(asked(1_010_000), X | B);
        context.end(&gathered, 1_020_000);
        assert_eq!(asked(1_020_000), B);
        assert_eq!(asked(1_010_000 + PASS_US), B);
        assert_eq!(asked(1_010_001 + PASS_US), 0, "the title stopped drawing prompts");
        list.end(&gathered, 9_000_000);
        assert_eq!(asked(9_000_000), 0);
    }

    #[test]
    fn the_switch_is_on_unless_told_off() {
        let wanted = |value: Option<&str>| wanted_in(value.map(std::ffi::OsStr::new));
        assert!(wanted(None) && wanted(Some("1")) && wanted(Some("on")));
        assert!(!wanted(Some("0")) && !wanted(Some("off")) && !wanted(Some(" no ")));
    }
}
