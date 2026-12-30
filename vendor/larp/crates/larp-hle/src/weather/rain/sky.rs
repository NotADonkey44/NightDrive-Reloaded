//! The `weather_rain_sky` option (`LARP_WEATHER_RAIN_SKY=0|1|N`, off by
//! default) changes the sky and requests drops on the checked build.
//!
//! A weather type's entry (0x38 bytes) holds its name's hash, then the
//! hashes of the eight time cycle modifiers it is put together from (+0x04
//! the atmosphere, one of the others what falls), at +0x28 its sky preset
//! (clouds, their textures, the rain the preset carries at +0x18) and at
//! +0x30 its info (whose hash is the type's name, which the phone's app
//! shows). The seasons' types named for rain (DRIZZLE, SHOWER, RAIN, ...)
//! say what falls, and the rain is heard by that. But most of them point at
//! the preset of a type without rain, under an atmosphere of fine weather:
//! the winter's shower (61) draws the sky of "scattered clouds" (59). The
//! sun stays out, no cloud over the player rains, and neither a drop falls
//! nor does the ground get wet.
//!
//! While the weather is free roam's, each such type is lent the preset and
//! the atmosphere of the base type (0-15) of its name; with `N`, type N's
//! (36: the mission's rain). A type whose preset is its own keeps it and is
//! lent the atmosphere only. While one is shown, the drops are asked for
//! ([`super::drops`]). Only those two fields and the drops' place change, in
//! memory: the calendar, the other modifiers, the info and the save stay as
//! they are.
//!
//! In a mission, or while an atmosphere is asked for (a cutscene's),
//! restoration starts at the next successful look. The interval is at least
//! 100 ms and a busy mutex can delay it. A field goes back only where it
//! still holds what it was lent; one that cannot be read or written just then is
//! tried again at each look, and nothing is lent before all are back. A
//! table loaded anew is changed again; one the checks refuse is left as it
//! is.
//!
//! Each look runs whole under the title's script mutex (which the weather
//! natives hold while they set a transition), taken without waiting
//! ([`tick`]): the lock word is read only by the take's atomic Acquire load;
//! then the manager's globals are copied in one read, looked at, the change
//! decided and written, and what the log says copied, before the unlock.
//! While another thread holds the mutex nothing of the manager is read and
//! nothing of the look's state changes.
//!
//! The table itself is read with no lock by the weather task's readers, in
//! the task this runs in (the title's job workers run it, a different one
//! almost every frame). Its only writer is the reallocation at
//! `+0x5bac890`, from the type loader of the session's start
//! (`+0x15ddcb0`), which takes no lock and runs once, before the first
//! weather frame (traced on a session's load: no frame ran while it did).
//! The mutex does not hold that writer off, so the change is also made only
//! after the table was seen steady for two looks.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use larp_game::hooks::{RainDrops, WeatherManager, WeatherRain};

use super::drops::{Asked, Blend, Places};
use super::with_script_lock;

/// A type entry's size, its modifiers (the first is the atmosphere's), its
/// preset pointer and its info pointer.
const ENTRY: usize = 0x38;
const AIR: usize = 0x04;
const MODIFIERS: usize = 8;
const PRESET: usize = 0x28;
const INFO: usize = 0x30;
/// In a sky preset: how hard it rains (f32).
const PRESET_RAIN: usize = 0x18;
/// The checked build's counts: types, presets, infos.
const TYPES: u32 = 168;
const PRESETS: u32 = 25;
const INFOS: u32 = 26;
/// The base types, whose hash is their name's and their preset's.
const BASE_TYPES: usize = 16;
/// How often the weather is looked at.
const LOOK_EVERY: Duration = Duration::from_millis(100);
/// How often a change already made is checked for a table loaded anew in place.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// The title's name hash (`joaat`, lower case).
pub(super) const fn joaat(name: &str) -> u32 {
    let bytes = name.as_bytes();
    let mut h: u32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        h = h.wrapping_add(bytes[i].to_ascii_lowercase() as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// Rain names of the seasons' types, the base type whose sky each gets, and
/// the one whose rain falls (the base thunder's own preset carries none).
const RAIN: [(&str, &str, &str); 11] = [
    ("DRIZZLE", "DRIZZLE", "DRIZZLE"),
    ("SHOWER", "SHOWER", "SHOWER"),
    ("RAIN", "RAIN", "RAIN"),
    ("THUNDER", "THUNDER", "RAIN"),
    ("THUNDERSTORM", "THUNDERSTORM", "THUNDERSTORM"),
    ("HURRICANE", "HURRICANE", "HURRICANE"),
    // No base type of these names: the nearest.
    ("SHOWERS", "SHOWER", "SHOWER"),
    ("HEAVYSHOWER", "THUNDERSTORM", "THUNDERSTORM"),
    ("HEAVYRAIN", "THUNDERSTORM", "THUNDERSTORM"),
    ("THUNDERLIGHTNING", "THUNDERSTORM", "THUNDERSTORM"),
    ("TROPICALSTORM", "HURRICANE", "HURRICANE"),
];
/// Base types checked by hash before anything is written (with the ones `RAIN` names).
const SENTINELS: [&str; 3] = ["SUNNY", "CLOUDS", "OVERCAST"];

/// What a type's modifier says falls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Falls {
    Nothing,
    Drizzle,
    Rain,
    HeavyRain,
}

/// The title's modifiers of what falls, and how hard.
const PRECIPITATION: [(u32, Falls, f32); 16] = [
    (joaat("w_mod_precip_0"), Falls::Nothing, 0.0),
    (joaat("w_mod_precip_20_drizzle"), Falls::Drizzle, 0.2),
    (joaat("w_mod_precip_40_drizzle"), Falls::Drizzle, 0.4),
    (joaat("w_mod_precip_60_drizzle"), Falls::Drizzle, 0.6),
    (joaat("w_mod_precip_80_drizzle"), Falls::Drizzle, 0.8),
    (joaat("w_mod_precip_100_drizzle"), Falls::Drizzle, 1.0),
    (joaat("w_mod_precip_20_rain"), Falls::Rain, 0.2),
    (joaat("w_mod_precip_40_rain"), Falls::Rain, 0.4),
    (joaat("w_mod_precip_60_rain"), Falls::Rain, 0.6),
    (joaat("w_mod_precip_80_rain"), Falls::Rain, 0.8),
    (joaat("w_mod_precip_100_rain"), Falls::Rain, 1.0),
    (joaat("w_mod_precip_20_heavyrain"), Falls::HeavyRain, 0.2),
    (joaat("w_mod_precip_40_heavyrain"), Falls::HeavyRain, 0.4),
    (joaat("w_mod_precip_60_heavyrain"), Falls::HeavyRain, 0.6),
    (joaat("w_mod_precip_80_heavyrain"), Falls::HeavyRain, 0.8),
    (joaat("w_mod_precip_100_heavyrain"), Falls::HeavyRain, 1.0),
];

/// The base types (sky, rain) for a type of the name `name` that says
/// `falls`; `None` for a type without rain. A shower's go by what it says
/// falls, since that is what is heard.
fn bases(name: u32, falls: Option<(Falls, f32)>) -> Option<(&'static str, &'static str)> {
    let &(name, sky, rain) = RAIN.iter().find(|r| joaat(r.0) == name)?;
    let of = match falls {
        // Thunder that says nothing falls is dry on purpose.
        Some((Falls::Nothing, _)) if name == "THUNDER" => return None,
        Some((Falls::HeavyRain, s)) if sky == "SHOWER" && s >= 0.6 => "THUNDERSTORM",
        Some((Falls::HeavyRain, _)) if sky == "SHOWER" => "RAIN",
        Some((Falls::Rain, s)) if sky == "SHOWER" && s >= 0.6 => "RAIN",
        Some((Falls::Rain, s)) if sky == "SHOWER" && s >= 0.4 => "DRIZZLE",
        _ => return Some((sky, rain)),
    };
    Some((of, of))
}

/// What the switch asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    /// Each rain type gets the sky of the base type of its name.
    Base,
    /// Every rain type gets type N's sky.
    Type(u32),
}

/// The mode of the option (`on`) and of the variable's text: off when the
/// option is off; a type 2-167 the variable names; else the base types.
pub(super) fn mode_of(on: bool, value: Option<&str>) -> Mode {
    if !on {
        return Mode::Off;
    }
    match value.map(str::trim).map(str::parse::<u32>) {
        Some(Ok(n)) if (2..TYPES).contains(&n) => Mode::Type(n),
        _ => Mode::Base,
    }
}

/// The title's memory as this module sees it (a fake one in the tests).
pub(super) trait Mem {
    /// Fills `out` from an address; false where it is not all readable.
    fn read(&self, at: usize, out: &mut [u8]) -> bool;
    /// Whether 8 bytes at `at` can be written.
    fn writable(&self, at: usize) -> bool;
    /// Writes 8 bytes; false where it would not.
    ///
    /// # Safety
    /// `at` is an entry's preset pointer of a table [`plan`] read and
    /// checked, and [`Mem::writable`] said yes; the script mutex is held.
    unsafe fn write_ptr(&mut self, at: usize, value: usize) -> bool;
    /// Writes 4 bytes; false where it would not.
    ///
    /// # Safety
    /// As [`Mem::write_ptr`], for an entry's atmosphere ([`Mem::writable`]
    /// said yes of the entry's first 8 bytes).
    unsafe fn write_u32(&mut self, at: usize, value: u32) -> bool;
}

/// The title's script mutex and the manager's globals it guards (a fake one
/// in the tests).
pub(super) trait Script {
    /// Runs `f` with the script mutex held, taken without waiting; `None`
    /// (and `f` not run) while another thread holds it.
    fn locked<R>(&self, f: impl FnOnce() -> R) -> Option<R>;
    /// The table's print and the weather shown, in one read; only with the
    /// mutex held. `None` where they do not read.
    fn snapshot(&self) -> Option<(Print, Blend)>;
    /// Whose the weather is.
    fn owner(&self) -> Owner;
    /// Where drops are asked for; `None` where that part was left out.
    fn drops(&self) -> Option<Places<'_>>;
    /// Whether the rain effect lets drops fall at the camera (not under
    /// water).
    fn in_the_open(&self) -> bool;
}

/// Whose the weather is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Owner {
    #[default]
    FreeRoam,
    Mission,
    /// An atmosphere is asked for (a cutscene's), or the list of them does
    /// not read.
    Atmosphere,
}

fn read_u32(mem: &impl Mem, at: usize) -> Option<u32> {
    let mut b = [0; 4];
    mem.read(at, &mut b).then(|| u32::from_le_bytes(b))
}

/// The table as the image globals give it: where, how many types, the presets' table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Print {
    pub table: usize,
    pub count: u32,
    pub presets: usize,
    pub preset_count: u32,
    pub info_count: u32,
}

impl Print {
    /// A saved sky pointer belongs to the original preset allocation too.
    fn same_table(&self, other: &Print) -> bool {
        (self.table, self.count, self.presets) == (other.table, other.count, other.presets)
    }
}

/// What a type draws: its sky preset and its atmosphere's hash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Sky {
    pub preset: usize,
    pub air: u32,
}

/// One type's entry, as read.
#[derive(Clone, Copy, Debug, Default)]
struct Entry {
    hash: u32,
    sky: Sky,
    /// What it says falls, if it says so.
    falls: Option<(Falls, f32)>,
    info: usize,
}

/// One change: the type, its original sky, ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub index: usize,
    // Neither field changes when we lend a sky. A reloaded entry can
    // occupy the same address and even draw the same sky.
    hash: u32,
    info: usize,
    pub original: Sky,
    pub ours: Sky,
}

/// The changes a table takes, and how hard it rains in each type, 0 to 1.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Plan {
    pub changes: Vec<Change>,
    pub rains: Vec<f32>,
}

/// Why nothing was written.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    Counts(u32, u32, u32),
    Unreadable(usize),
    NullPreset(usize),
    BaseHash(&'static str),
    Source(u32),
}

/// The entries of the table, in one read.
fn entries(mem: &impl Mem, print: &Print) -> Result<Vec<Entry>, Refusal> {
    let mut bytes = vec![0u8; print.count as usize * ENTRY];
    if !mem.read(print.table, &mut bytes) {
        return Err(Refusal::Unreadable(print.table));
    }
    let mut out = Vec::with_capacity(print.count as usize);
    for (i, e) in bytes.chunks_exact(ENTRY).enumerate() {
        let word = |at: usize| field(e, 0, at).map_or(0, u32::from_le_bytes);
        let pointer = |at: usize| field(e, 0, at).map_or(0, u64::from_le_bytes) as usize;
        // The atmosphere is passed over: ours may stand there.
        let falls = (1..MODIFIERS).find_map(|k| {
            let modifier = word(AIR + 4 * k);
            let &(_, falls, strength) = PRECIPITATION.iter().find(|p| p.0 == modifier)?;
            Some((falls, strength))
        });
        let sky = Sky {
            preset: pointer(PRESET),
            air: word(AIR),
        };
        if sky.preset == 0 {
            return Err(Refusal::NullPreset(i));
        }
        out.push(Entry {
            hash: word(0),
            sky,
            falls,
            info: pointer(INFO),
        });
    }
    Ok(out)
}

/// The base type of a name, if its hash and its preset's are the name's.
fn base_of(mem: &impl Mem, types: &[Entry], name: &'static str) -> Result<usize, Refusal> {
    let hash = joaat(name);
    let i = types
        .get(..BASE_TYPES)
        .ok_or(Refusal::BaseHash(name))?
        .iter()
        .position(|e| e.hash == hash)
        .ok_or(Refusal::BaseHash(name))?;
    match read_u32(mem, types[i].sky.preset) {
        Some(h) if h == hash => Ok(i),
        Some(_) => Err(Refusal::BaseHash(name)),
        None => Err(Refusal::Unreadable(types[i].sky.preset)),
    }
}

/// How hard it rains in a sky preset, 0 to 1.
fn rain_in(mem: &impl Mem, preset: usize) -> Result<f32, Refusal> {
    let at = preset.checked_add(PRESET_RAIN).ok_or(Refusal::Unreadable(preset))?;
    match read_u32(mem, at).map(f32::from_bits) {
        Some(rain) if rain.is_finite() => Ok(rain.clamp(0.0, 1.0)),
        Some(_) => Ok(0.0),
        None => Err(Refusal::Unreadable(at)),
    }
}

/// The changes `mode` asks of the table and the rain of its types, or why
/// none.
pub(super) fn plan(mem: &impl Mem, print: &Print, mode: Mode) -> Result<Plan, Refusal> {
    if (print.count, print.preset_count, print.info_count) != (TYPES, PRESETS, INFOS) {
        return Err(Refusal::Counts(
            print.count,
            print.preset_count,
            print.info_count,
        ));
    }
    if mode == Mode::Off {
        return Ok(Plan::default());
    }
    let types = entries(mem, print)?;
    for name in SENTINELS {
        base_of(mem, &types, name)?;
    }
    for (_, sky, rain) in RAIN {
        base_of(mem, &types, sky)?;
        base_of(mem, &types, rain)?;
    }
    let named = match mode {
        Mode::Type(n) => Some(types.get(n as usize).ok_or(Refusal::Source(n))?.sky),
        _ => None,
    };
    // Each type's name: its info's hash, or the type's own hash where it has no info (the base).
    let mut names = Vec::with_capacity(types.len());
    for e in &types {
        names.push(if e.info == 0 {
            e.hash
        } else {
            read_u32(mem, e.info).ok_or(Refusal::Unreadable(e.info))?
        });
    }
    let rainy = |h: u32| RAIN.iter().any(|r| joaat(r.0) == h);
    // The skies some type without rain draws. A rain type on one of them is the defect; a rain
    // type with a sky of its own (the mission's 36, say) keeps that sky.
    let plain: Vec<usize> = types
        .iter()
        .zip(&names)
        .filter(|&(_, &h)| !rainy(h))
        .map(|(e, _)| e.sky.preset)
        .collect();
    let mut out = Plan {
        changes: Vec::new(),
        rains: Vec::with_capacity(types.len()),
    };
    for (index, e) in types.iter().enumerate() {
        let Some((sky, rain)) = bases(names[index], e.falls) else {
            out.rains.push(0.0);
            continue;
        };
        let of = named.unwrap_or(types[base_of(mem, &types, sky)?].sky);
        let seasons = index >= BASE_TYPES && e.info != 0;
        let mut ours = e.sky;
        if seasons && plain.contains(&e.sky.preset) {
            ours.preset = of.preset;
        }
        if seasons && of.air != 0 {
            ours.air = of.air;
        }
        // As hard as the sky drawn rains, or its name's; and not less than what is heard.
        let drawn = rain_in(mem, ours.preset)?;
        let falls = if drawn > 0.0 {
            drawn
        } else {
            rain_in(mem, types[base_of(mem, &types, rain)?].sky.preset)?
        };
        out.rains.push(falls.max(e.falls.map_or(0.0, |f| f.1)));
        if ours != e.sky {
            out.changes.push(Change {
                index,
                hash: e.hash,
                info: e.info,
                original: e.sky,
                ours,
            });
        }
    }
    Ok(out)
}

/// Whether both fields of an entry can be written: 8 bytes at its start
/// (the atmosphere is the second half) and its preset pointer.
fn takes(mem: &impl Mem, print: &Print, index: usize) -> bool {
    let entry = print.table + index * ENTRY;
    mem.writable(entry) && mem.writable(entry + PRESET)
}

/// Writes the fields of one entry in which `to` differs from `now`; false
/// where one would not take it.
///
/// # Safety
/// The entry is one of the table [`plan`] checked, [`takes`] said yes, and
/// the script mutex is held.
unsafe fn put(mem: &mut impl Mem, print: &Print, index: usize, now: Sky, to: Sky) -> bool {
    let entry = print.table + index * ENTRY;
    // SAFETY: the caller's promise.
    unsafe {
        (now.preset == to.preset || mem.write_ptr(entry + PRESET, to.preset))
            && (now.air == to.air || mem.write_u32(entry + AIR, to.air))
    }
}

/// What an entry draws now, by itself: whatever the others hold.
fn sky_at(mem: &impl Mem, print: &Print, index: usize) -> Option<Sky> {
    let entry = print.table + index * ENTRY;
    let mut preset = [0; 8];
    mem.read(entry + PRESET, &mut preset).then_some(())?;
    Some(Sky {
        preset: u64::from_le_bytes(preset) as usize,
        air: read_u32(mem, entry + AIR)?,
    })
}

/// Writes the changes, all or none: none where one of their entries is not
/// writable. Returns the ones that then stand, whole or in part, or do not
/// read: all that may have to be given back.
pub(super) fn apply(mem: &mut impl Mem, print: &Print, changes: &[Change]) -> Vec<Change> {
    if !changes.iter().all(|c| takes(mem, print, c.index)) {
        return Vec::new();
    }
    changes
        .iter()
        .copied()
        .filter(|c| {
            // SAFETY: the entries of the table `plan` checked, each said writable just above.
            let whole = unsafe { put(mem, print, c.index, c.original, c.ours) };
            whole || sky_at(mem, print, c.index) != Some(c.original)
        })
        .collect()
}

/// What came of a [`give_back`].
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Returned {
    /// How many entries got something back.
    pub back: usize,
    /// What may still stand: the fields that did not read, or did not take
    /// their own value.
    pub owed: Vec<Change>,
}

/// Gives the entries their own sky back, each field only where it still
/// holds what it was lent. A field is let go once it reads as something
/// else: its own value, or one the title gave it.
pub(super) fn give_back(mem: &mut impl Mem, print: &Print, changes: &[Change]) -> Returned {
    let mut out = Returned::default();
    // What of a change stands in an entry that reads `now`.
    let left = |c: &Change, now: Sky| Change {
        ours: Sky {
            preset: if now.preset == c.ours.preset { now.preset } else { c.original.preset },
            air: if now.air == c.ours.air { now.air } else { c.original.air },
        },
        ..*c
    };
    for c in changes {
        // Use the current manager's table, never an address from the journal.
        let mut entry = [0; ENTRY];
        if !mem.read(print.table + c.index * ENTRY, &mut entry) {
            out.owed.push(*c);
            continue;
        }
        if entry[..4] != c.hash.to_le_bytes() || entry[INFO..] != c.info.to_le_bytes() {
            continue;
        }
        let Some(now) = sky_at(mem, print, c.index) else {
            out.owed.push(*c);
            continue;
        };
        let stands = left(c, now);
        if stands.ours == stands.original {
            continue;
        }
        let to = Sky {
            preset: if stands.ours.preset == now.preset { c.original.preset } else { now.preset },
            air: if stands.ours.air == now.air { c.original.air } else { now.air },
        };
        // SAFETY: an entry of the table the changes were made in, said writable just before.
        let _ = takes(mem, print, c.index) && unsafe { put(mem, print, c.index, now, to) };
        let still = sky_at(mem, print, c.index).map_or(stands, |now| left(&stands, now));
        if still.ours != stands.ours {
            out.back += 1;
        }
        if still.ours != still.original {
            out.owed.push(still);
        }
    }
    out
}

/// The title's own memory: reads through `ReadProcessMemory`, which fails
/// instead of faulting on memory that went away.
struct Title;

impl Mem for Title {
    fn read(&self, at: usize, out: &mut [u8]) -> bool {
        super::super::copy(at, out)
    }

    fn writable(&self, at: usize) -> bool {
        writable(at)
    }

    unsafe fn write_ptr(&mut self, at: usize, value: usize) -> bool {
        // SAFETY: the caller's promise: an entry's preset pointer of a table `plan` read and
        // checked, in committed writable memory, 8 bytes, aligned (`writable` checked it; entries
        // are 0x38 apart from an aligned table). One atomic store: a reader sees the old preset
        // or ours, never half of each. Both are the title's own presets, built at the table's
        // load and only read since, so nothing behind the pointer needs publishing. Release,
        // with the script mutex held: the weather update that reads it next runs on this thread
        // after the hook returns, and a thread that takes the mutex next sees it through the
        // title's unlock.
        unsafe { AtomicUsize::from_ptr(at as *mut usize) }.store(value, Ordering::Release);
        true
    }

    unsafe fn write_u32(&mut self, at: usize, value: u32) -> bool {
        // SAFETY: as above, for the atmosphere's hash: 4 aligned bytes, the second half of the
        // 8 at the entry's start that `writable` checked. The hash is one the title's own table
        // holds.
        unsafe { AtomicU32::from_ptr(at as *mut u32) }.store(value, Ordering::Release);
        true
    }
}

/// Whether 8 bytes at `at` are aligned and in committed read-write memory.
fn writable(at: usize) -> bool {
    if !at.is_multiple_of(8) {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_READWRITE,
            VirtualQuery,
        };
        // SAFETY: plain data, filled by the call.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query; `info` is writable for its size.
        let got = unsafe { VirtualQuery(at as *const _, &mut info, std::mem::size_of_val(&info)) };
        got != 0
            && info.State == MEM_COMMIT
            && matches!(info.Protect, PAGE_READWRITE | PAGE_EXECUTE_READWRITE)
            && at + 8 <= info.BaseAddress as usize + info.RegionSize
    }
    #[cfg(not(windows))]
    false
}

/// What a look remembers between frames.
#[derive(Debug)]
pub(super) struct State {
    /// The table's print when it was changed, and the changes.
    done: Option<(Print, Vec<Change>)>,
    /// What of the changes could not be given back yet, and in which table.
    /// While there is any, nothing is lent.
    owed: Option<(Print, Vec<Change>)>,
    /// How hard it rains in each type of the table of this print.
    rains: Option<(Print, Vec<f32>)>,
    /// The print of the last look, and whether it held for two looks.
    last: Option<Print>,
    /// When the weather was looked at last, and when the table was.
    looked: Option<Instant>,
    checked: Option<Instant>,
    /// A refusal was said for this print (said once; looked at again once a
    /// [`CHECK_EVERY`]).
    refused: Option<Print>,
    /// A table with an entry that would not take a write: left alone until
    /// its print changes.
    unwritable: Option<Print>,
    /// Whose the weather was at the last look.
    owner: Owner,
    /// The drops asked for, and whether any are.
    asked: Asked,
    falling: bool,
}

impl State {
    const fn new() -> Self {
        Self {
            done: None,
            owed: None,
            rains: None,
            last: None,
            looked: None,
            checked: None,
            refused: None,
            unwritable: None,
            owner: Owner::FreeRoam,
            asked: Asked::new(),
            falling: false,
        }
    }
}

static STATE: Mutex<State> = Mutex::new(State::new());

fn lately(at: Option<Instant>, now: Instant, every: Duration) -> bool {
    at.is_some_and(|t| now.duration_since(t) < every)
}

/// What a look at the table decides.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Look {
    /// No table yet (or being replaced): look again.
    NotLoaded,
    /// The table's print moved since the last look.
    Unsteady,
    /// The change made still stands.
    Kept,
    /// Nothing to do now (refused, nothing to change, or looked at lately).
    Quiet,
    /// The weather is a mission's or a cutscene's, and nothing is lent.
    Taken,
    /// Write these, still under the script mutex, then [`record`] what was written.
    Write(Vec<Change>),
    /// Give these back, still under the script mutex: the weather is a
    /// mission's or a cutscene's, or the title wrote the table anew in place
    /// (then the next look changes it again), or an earlier look could not.
    /// What then still stands goes to [`State::owed`].
    GiveBack(Vec<Change>),
}

/// One look at the table, with the script mutex held, from what [`tick`]
/// read of the title under it: the table's `print`, whose the weather is,
/// and the time. Writes nothing.
pub(super) fn advance(
    mem: &impl Mem,
    state: &mut State,
    print: Print,
    owner: Owner,
    now: Instant,
    mode: Mode,
) -> Look {
    if mode == Mode::Off {
        return Look::Quiet;
    }
    if state.rains.as_ref().is_some_and(|r| r.0 != print) {
        state.rains = None;
    }
    // An incomplete snapshot cannot establish a replacement. Do not
    // touch the table until the manager names both allocations again.
    if print.table == 0
        || print.count == 0
        || print.presets == 0
        || print.preset_count == 0
        || print.info_count == 0
        || (print.count != TYPES && (state.done.is_some() || state.owed.is_some()))
    {
        if state.done.is_some() {
            state.owed = state.done.take();
        }
        state.last = Some(print);
        return Look::NotLoaded;
    }
    for lent in [&mut state.done, &mut state.owed] {
        if lent.as_ref().is_some_and(|l| !l.0.same_table(&print)) {
            // Loaded anew elsewhere: the old table is not ours to write.
            tracing::info!("weather rain sky: the type table was loaded anew; changing it again");
            *lent = None;
        }
    }
    // The same table, with other counts beside it: what was lent goes back first.
    if state.done.as_ref().is_some_and(|d| d.0 != print) {
        state.owed = state.done.take();
    }
    if let Some((_, owed)) = state.owed.take() {
        state.last = Some(print);
        return Look::GiveBack(owed);
    }
    if owner != Owner::FreeRoam {
        state.last = Some(print);
        return match state.done.take() {
            Some((_, changes)) => Look::GiveBack(changes),
            None => Look::Taken,
        };
    }
    if let Some((_, changes)) = &state.done {
        if lately(state.checked, now, CHECK_EVERY) {
            return Look::Kept;
        }
        state.checked = Some(now);
        let stands = entries(mem, &print).is_ok_and(|types| {
            changes
                .iter()
                .all(|c| types.get(c.index).is_some_and(|e| e.sky == c.ours))
        });
        if stands {
            return Look::Kept;
        }
        tracing::info!(
            "weather rain sky: the type table was written anew in place; changing it again"
        );
        return state
            .done
            .take()
            .map_or(Look::Quiet, |(_, changes)| Look::GiveBack(changes));
    }
    // The same print two looks running: not a table being built.
    let steady = state.last == Some(print);
    state.last = Some(print);
    if !steady {
        return Look::Unsteady;
    }
    // Left alone until its print changes.
    if state.unwritable == Some(print) {
        return Look::Quiet;
    }
    // A table refused (or with nothing to change) is looked at again once a while.
    let said = state.refused == Some(print);
    if said && lately(state.checked, now, CHECK_EVERY) {
        return Look::Quiet;
    }
    state.checked = Some(now);
    match plan(mem, &print, mode) {
        Ok(Plan { changes, rains }) => {
            state.rains = Some((print, rains));
            if !changes.is_empty() {
                return Look::Write(changes);
            }
            if !said {
                tracing::info!("weather rain sky: nothing to change ({mode:?})");
            }
        }
        Err(why) => {
            state.rains = None;
            if !said {
                tracing::warn!(
                    "weather rain sky: not the checked build's table, nothing changed: {why:?}"
                );
            }
        }
    }
    state.refused = Some(print);
    Look::Quiet
}

/// After a [`Look::Write`]: what was written becomes the change made; with
/// nothing written, the table is left alone.
pub(super) fn record(state: &mut State, print: Print, written: Vec<Change>, now: Instant) {
    if written.is_empty() {
        state.unwritable = Some(print);
        // Its sky stays dry: no drops either.
        state.rains = None;
        return;
    }
    // A change undone in place is made again as soon as it is seen.
    state.refused = None;
    state.done = Some((print, written));
    state.checked = Some(now);
}

/// The manager's globals from its type count through the type put in the
/// blend's place, the span one read of [`manager_snapshot`] covers (the
/// checked build's).
const SNAPSHOT: usize = 0x59C;

/// The manager's globals of the checked image at `base`, in one read
/// through the kernel (which fails instead of faulting); with the script
/// mutex held, so no weather native is halfway through a transition.
fn manager_snapshot(m: &WeatherManager, base: usize) -> Option<(Print, Blend)> {
    let mut bytes = [0u8; SNAPSHOT];
    if !super::super::copy(base.checked_add(m.type_count)?, &mut bytes) {
        return None;
    }
    snapshot_of(m, &bytes)
}

/// The `N` bytes of the global at `rva` out of `bytes`, a copy of the globals from `from` on.
fn field<const N: usize>(bytes: &[u8], from: usize, rva: usize) -> Option<[u8; N]> {
    let start = rva.checked_sub(from)?;
    bytes.get(start..start.checked_add(N)?)?.try_into().ok()
}

/// The print and the weather shown out of `bytes`, a copy of the manager's
/// globals from its type count on; `None` where a field lies outside it.
fn snapshot_of(m: &WeatherManager, bytes: &[u8]) -> Option<(Print, Blend)> {
    let u32_at =
        |rva: usize| -> Option<u32> { field(bytes, m.type_count, rva).map(u32::from_le_bytes) };
    let i32_at = |rva: usize| -> Option<i32> { u32_at(rva).map(|v| v as i32) };
    let usize_at = |rva: usize| -> Option<usize> {
        field(bytes, m.type_count, rva).map(|b| u64::from_le_bytes(b) as usize)
    };
    let print = Print {
        table: usize_at(m.types)?,
        count: u32_at(m.type_count)?,
        presets: usize_at(m.presets)?,
        preset_count: u32_at(m.preset_count)?,
        info_count: u32_at(m.info_count)?,
    };
    let blend = Blend {
        from: i32_at(m.prev)?,
        to: i32_at(m.next)?,
        part: f32::from_bits(u32_at(m.blend)?),
        forced: i32_at(m.pinned)?,
        instead: i32_at(m.instead)?,
    };
    Some((print, blend))
}

/// The title's script mutex and manager at `base`.
struct TitleScript<'a> {
    t: &'a WeatherRain,
    base: usize,
    /// The drops' sites, where they are the checked build's.
    drops: Option<&'a RainDrops>,
}

impl TitleScript<'_> {
    /// The pointer global at `rva`.
    fn pointer(&self, rva: usize) -> usize {
        // SAFETY: made by `step` only, under its caller's promise: an aligned global of the
        // checked image, mapped for the run.
        unsafe { AtomicUsize::from_ptr((self.base + rva) as *mut usize) }.load(Ordering::Relaxed)
    }

    /// The 4-byte global at `rva`.
    fn word(&self, rva: usize) -> &AtomicU32 {
        // SAFETY: as `pointer`.
        unsafe { AtomicU32::from_ptr((self.base + rva) as *mut u32) }
    }
}

impl Script for TitleScript<'_> {
    fn locked<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        // SAFETY: made by `step` only, under its caller's promise: the checked image at `base`,
        // in the weather task before the weather update.
        unsafe { with_script_lock(self.t, self.base, f) }
    }

    fn snapshot(&self) -> Option<(Print, Blend)> {
        manager_snapshot(&self.t.manager, self.base)
    }

    fn owner(&self) -> Owner {
        let o = &self.t.owner;
        // SAFETY: as `pointer`, a byte.
        let mission = unsafe { AtomicU8::from_ptr((self.base + o.on_mission) as *mut u8) };
        if mission.load(Ordering::Relaxed) != 0 {
            return Owner::Mission;
        }
        let list = self.pointer(o.atmospheres);
        if list == 0 || list.checked_add(o.atmospheres_len).and_then(|at| read_u32(&Title, at)) == Some(0) {
            Owner::FreeRoam
        } else {
            Owner::Atmosphere
        }
    }

    fn drops(&self) -> Option<Places<'_>> {
        let d = self.drops?;
        Some(Places {
            asked: self.word(d.asked),
            kept: self.word(d.kept),
        })
    }

    fn in_the_open(&self) -> bool {
        self.drops.is_some_and(|d| {
            let camera = self.pointer(d.camera);
            camera != 0 && read_u32(&Title, camera).is_some_and(|state| state != d.camera_dry)
        })
    }
}

#[cfg(windows)]
pub(super) fn this_thread() -> u32 {
    // SAFETY: no arguments, no state.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

#[cfg(not(windows))]
pub(super) fn this_thread() -> u32 {
    0
}

fn name_of(hash: u32) -> &'static str {
    RAIN.iter()
        .find(|r| joaat(r.0) == hash)
        .map_or("?", |r| r.0)
}

/// One change as the log tells it: the type, its name's hash and its
/// presets' (the original's, ours), read before the mutex is let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Said {
    pub index: usize,
    pub name: u32,
    pub from: u32,
    pub to: u32,
}

fn said(mem: &impl Mem, print: &Print, c: &Change) -> Said {
    let mut info = [0; 8];
    let info = mem
        .read(print.table + c.index * ENTRY + INFO, &mut info)
        .then(|| u64::from_le_bytes(info) as usize);
    Said {
        index: c.index,
        name: info.and_then(|i| read_u32(mem, i)).unwrap_or(0),
        from: read_u32(mem, c.original.preset).unwrap_or(0),
        to: read_u32(mem, c.ours.preset).unwrap_or(0),
    }
}

/// What a frame's [`tick`] did with the table.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Tick {
    /// Off, or looked at lately: neither the mutex nor the manager touched.
    Idle,
    /// Another thread holds the script mutex: nothing of the manager read,
    /// the look's state as it was.
    Busy,
    /// The manager's globals did not read: nothing changed.
    Unreadable,
    /// The look, with nothing to write.
    Looked(Look),
    /// An entry would not take the write: nothing written, this table left
    /// alone.
    Unwritable,
    /// Written, with what the log says of each change.
    Written(Vec<Said>),
    /// This many entries got their own sky back; nothing lent stands.
    GivenBack(usize),
    /// This many entries still hold what they were lent, or do not read:
    /// tried again at the next look.
    Owed(usize),
}

/// What a frame's [`tick`] says of the drops: only a change of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Drops {
    Same,
    /// They begin, this hard, in this weather.
    Begin(f32, Blend),
    End,
}

/// One frame: every [`LOOK_EVERY`] the script mutex taken without waiting,
/// then under it the manager's globals read in one snapshot, the look, the
/// writes it decides, the drops and the log's values; the mutex let go. Held
/// elsewhere: nothing read, nothing of `state` changed, looked at again next
/// frame.
pub(super) fn tick(
    mem: &mut impl Mem,
    script: &impl Script,
    state: &mut State,
    now: Instant,
    mode: Mode,
) -> (Tick, Drops) {
    if mode == Mode::Off || lately(state.looked, now, LOOK_EVERY) {
        return (Tick::Idle, Drops::Same);
    }
    let locked = script.locked(|| {
        state.looked = Some(now);
        let Some((print, blend)) = script.snapshot() else {
            return (Tick::Unreadable, Drops::Same);
        };
        let owner = script.owner();
        state.owner = owner;
        let done = match advance(&*mem, state, print, owner, now, mode) {
            Look::Write(changes) => {
                let written = apply(mem, &print, &changes);
                let told: Vec<Said> = written.iter().map(|c| said(&*mem, &print, c)).collect();
                record(state, print, written, now);
                if told.is_empty() {
                    Tick::Unwritable
                } else {
                    Tick::Written(told)
                }
            }
            Look::GiveBack(changes) => {
                let Returned { back, owed } = give_back(mem, &print, &changes);
                if owed.is_empty() {
                    Tick::GivenBack(back)
                } else {
                    let left = owed.len();
                    state.owed = Some((print, owed));
                    Tick::Owed(left)
                }
            }
            look => Tick::Looked(look),
        };
        (done, rain(script, state, blend))
    });
    locked.unwrap_or((Tick::Busy, Drops::Same))
}

/// Asks for the drops of the weather shown, or takes them back.
fn rain(script: &impl Script, state: &mut State, blend: Blend) -> Drops {
    let Some(at) = script.drops() else {
        return Drops::Same;
    };
    let rain = match &state.rains {
        Some((_, rains)) if state.owner == Owner::FreeRoam && state.owed.is_none() => {
            blend.rain(rains)
        }
        _ => 0.0,
    };
    let rain = if rain > 0.0 && script.in_the_open() {
        rain
    } else {
        0.0
    };
    let fell = state.falling;
    state.falling = state.asked.ask(at, rain).is_some();
    match (fell, state.falling) {
        (false, true) => Drops::Begin(rain, blend),
        (true, false) => Drops::End,
        _ => Drops::Same,
    }
}

/// The step for this frame, before the weather update.
///
/// # Safety
/// The checked image at `base` (the sites of `t`, and of `drops` where given), in the weather
/// task before the weather update.
pub(super) unsafe fn step(t: &WeatherRain, drops: Option<&RainDrops>, base: usize, mode: Mode) {
    let Ok(mut state) = STATE.try_lock() else {
        return;
    };
    let script = TitleScript { t, base, drops };
    let was = state.owner;
    let owed = state.owed.is_some();
    // The mutex is let go when `tick` returns; the log uses only what it copied.
    let (table, rain) = tick(&mut Title, &script, &mut state, Instant::now(), mode);
    if state.owner != was {
        tracing::info!(
            "weather rain sky: the weather is now of: {:?} (was {was:?})",
            state.owner
        );
    }
    match table {
        Tick::Unwritable => tracing::warn!(
            "weather rain sky: a type entry is not writable; nothing changed, this table is left alone"
        ),
        Tick::Written(told) => {
            for s in &told {
                tracing::debug!(
                    "weather rain sky: type {} {} preset {:#010x} -> {:#010x}",
                    s.index,
                    name_of(s.name),
                    s.from,
                    s.to
                );
            }
            tracing::info!(
                "weather rain sky: {} rain types now draw a sky with rain ({mode:?})",
                told.len()
            );
        }
        Tick::GivenBack(n) => {
            tracing::info!("weather rain sky: {n} rain types have their own sky again")
        }
        // Said once, not at each try.
        Tick::Owed(n) if !owed => tracing::warn!(
            "weather rain sky: {n} rain types could not be given their own sky back yet; tried again until they are, and nothing is lent meanwhile"
        ),
        Tick::Owed(_) => {}
        Tick::Idle | Tick::Busy | Tick::Unreadable | Tick::Looked(_) => {}
    }
    match rain {
        Drops::Same => {}
        Drops::Begin(rain, b) => tracing::info!(
            "weather rain sky: drops asked for at {rain:.2} (types {} to {}, part {:.2}, forced {}, in their place {})",
            b.from,
            b.to,
            b.part,
            b.forced,
            b.instead
        ),
        Drops::End => tracing::info!("weather rain sky: drops no longer asked for"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MUTEX_FREE, ScriptMutex, Taken, try_take};
    use super::*;
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::sync::Barrier;
    use std::sync::atomic::AtomicU64;

    /// A fake title: a type table, presets and infos at made-up addresses.
    #[derive(Clone)]
    struct Fake {
        bytes: BTreeMap<usize, u8>,
        /// Addresses that refuse a write.
        locked: Vec<usize>,
        /// Addresses whose writes are lost.
        dropped: Vec<usize>,
        /// Reads made.
        reads: Cell<usize>,
    }

    impl Fake {
        fn put(&mut self, at: usize, data: &[u8]) {
            for (i, b) in data.iter().enumerate() {
                self.bytes.insert(at + i, *b);
            }
        }
    }

    impl Mem for Fake {
        fn read(&self, at: usize, out: &mut [u8]) -> bool {
            self.reads.set(self.reads.get() + 1);
            for (i, o) in out.iter_mut().enumerate() {
                match self.bytes.get(&(at + i)) {
                    Some(b) => *o = *b,
                    None => return false,
                }
            }
            true
        }
        fn writable(&self, at: usize) -> bool {
            !self.locked.contains(&at)
        }
        unsafe fn write_ptr(&mut self, at: usize, value: usize) -> bool {
            let takes = !self.dropped.contains(&at);
            if takes {
                self.put(at, &(value as u64).to_le_bytes());
            }
            takes
        }
        unsafe fn write_u32(&mut self, at: usize, value: u32) -> bool {
            let takes = !self.dropped.contains(&at);
            if takes {
                self.put(at, &value.to_le_bytes());
            }
            takes
        }
    }

    const TABLE: usize = 0x10_0000;
    const PRESET_AT: usize = 0x20_0000;
    const INFO_AT: usize = 0x30_0000;
    /// The base types' names, and the rain their presets carry.
    const BASE: [(&str, f32); 16] = [
        ("HIGHPRESSURE", 0.0),
        ("SUNNY", 0.0),
        ("B2", 0.0),
        ("B3", 0.0),
        ("CLOUDS", 0.0),
        ("OVERCAST", 0.0),
        ("B6", 0.0),
        ("DRIZZLE", 0.25),
        ("RAIN", 0.5),
        ("THUNDER", 0.0),
        ("THUNDERSTORM", 0.75),
        ("HURRICANE", 1.0),
        ("SHOWER", 0.375),
        ("B13", 0.0),
        ("B14", 0.0),
        ("B15", 0.0),
    ];
    const SPARSE: u32 = 0x6c98_f28e;
    /// The atmosphere of fine weather, and the one of base type `i`.
    const FINE: u32 = joaat("w_mod_atmos_hipr");
    fn base_air(i: usize) -> u32 {
        0xA000_0000 + i as u32
    }
    fn preset(k: usize) -> usize {
        PRESET_AT + k * 0x200
    }

    /// 168 types: the base with own presets; 60 (DRIZZLE), 61 (SHOWER, which says 100 % rain) and
    /// 62 (THUNDER, which says nothing falls) on the sparse preset; 36 (RAIN) on a dense one of
    /// its own; 45 (HURRICANE) on the base's; the rest SUNNY by name on the sparse preset.
    fn fake() -> (Fake, Print) {
        let mut f = Fake {
            bytes: BTreeMap::new(),
            locked: Vec::new(),
            dropped: Vec::new(),
            reads: Cell::new(0),
        };
        let info = |k: usize| INFO_AT + k * 0x40;
        // Presets 0-15: the base's; 16: sparse; 17: dense.
        let sixteen = BASE.iter().map(|&(n, rain)| (joaat(n), rain));
        for (k, (hash, rain)) in sixteen
            .chain([(SPARSE, 0.0), (0xd117_1f87, 0.625)])
            .enumerate()
        {
            f.put(preset(k), &hash.to_le_bytes());
            f.put(preset(k) + PRESET_RAIN, &rain.to_bits().to_le_bytes());
        }
        let names = [
            "SUNNY",
            "DRIZZLE",
            "SHOWER",
            "RAIN",
            "HURRICANE",
            "CLOUDS",
            "THUNDER",
        ];
        for (k, n) in names.iter().enumerate() {
            f.put(info(k), &joaat(n).to_le_bytes());
        }
        for i in 0..TYPES as usize {
            let mut e = [0u8; ENTRY];
            let (hash, air, p, inf) = if i < 16 {
                (joaat(BASE[i].0), base_air(i), preset(i), 0)
            } else {
                let (p, inf) = match i {
                    60 => (preset(16), info(1)),
                    61 => (preset(16), info(2)),
                    62 => (preset(16), info(6)),
                    36 => (preset(17), info(3)),
                    45 => (preset(11), info(4)),
                    58 => (preset(5), info(5)),
                    _ => (preset(16), info(0)),
                };
                (0x1000_0000 + i as u32, FINE, p, inf)
            };
            e[..4].copy_from_slice(&hash.to_le_bytes());
            e[AIR..AIR + 4].copy_from_slice(&air.to_le_bytes());
            let falls = match i {
                61 => joaat("w_mod_precip_100_rain"),
                62 => joaat("w_mod_precip_0"),
                _ => 0,
            };
            e[AIR + 8..AIR + 12].copy_from_slice(&falls.to_le_bytes());
            e[PRESET..PRESET + 8].copy_from_slice(&(p as u64).to_le_bytes());
            e[INFO..INFO + 8].copy_from_slice(&(inf as u64).to_le_bytes());
            f.put(TABLE + i * ENTRY, &e);
        }
        (
            f,
            Print {
                table: TABLE,
                count: TYPES,
                presets: 0x40_0000,
                preset_count: PRESETS,
                info_count: INFOS,
            },
        )
    }

    fn sky_in(f: &Fake, table: usize, i: usize) -> Sky {
        let mut b = [0; 8];
        assert!(f.read(table + i * ENTRY + PRESET, &mut b));
        Sky {
            preset: u64::from_le_bytes(b) as usize,
            air: read_u32(f, table + i * ENTRY + AIR).unwrap(),
        }
    }

    fn sky_of(f: &Fake, i: usize) -> Sky {
        sky_in(f, TABLE, i)
    }

    /// What the table of `fake` changes to: the types, their preset and their atmosphere.
    fn lent() -> [(usize, Sky); 4] {
        let sky = |p: usize, base: usize| Sky {
            preset: preset(p),
            air: base_air(base),
        };
        // 36 and 45 keep the preset that is theirs; 61 says 100 % rain and gets RAIN's sky.
        [
            (36, sky(17, 8)),
            (45, sky(11, 11)),
            (60, sky(7, 7)),
            (61, sky(8, 8)),
        ]
    }

    fn all_back(back: usize) -> Returned {
        Returned { back, owed: Vec::new() }
    }

    #[test]
    fn names_hash_as_the_title_hashes_them() {
        assert_eq!(joaat("DRIZZLE"), 0x995c_7f44);
        assert_eq!(joaat("SHOWER"), 0xe726_79d5);
        assert_eq!(joaat("SUNNY"), 0x614a_1f91);
        assert_eq!(joaat("OVERCAST"), 0xbb89_8d2d);
        // The modifiers of what falls, as the title's data holds them.
        assert_eq!(PRECIPITATION[0].0, 0x03ab_85b6);
        assert_eq!(PRECIPITATION[10].0, 0x2045_4440);
        assert_eq!(PRECIPITATION[15].0, 0x60ce_51bb);
    }

    #[test]
    fn the_switch_reads_on_a_type_or_off() {
        // On (the option, or the variable's switch words): the base types, or the type named.
        assert_eq!(mode_of(true, Some("1")), Mode::Base);
        assert_eq!(mode_of(true, Some("on")), Mode::Base);
        assert_eq!(mode_of(true, None), Mode::Base);
        assert_eq!(mode_of(true, Some(" 36 ")), Mode::Type(36));
        // Out of the types' range: no type, so the base types.
        assert_eq!(mode_of(true, Some("168")), Mode::Base);
        // Off whatever the variable's text (the settings layer turns `0` and `off` into off).
        assert_eq!(mode_of(false, Some("36")), Mode::Off);
        assert_eq!(mode_of(false, None), Mode::Off);
        assert_eq!(super::super::sky_type("36"), Some(36));
        assert_eq!(super::super::sky_type("1"), None);
        assert_eq!(super::super::sky_type("168"), None);
        assert_eq!(super::super::sky_type("x"), None);
    }

    #[test]
    fn a_showers_sky_goes_by_what_is_heard() {
        let of = |name: &str, falls, s| bases(joaat(name), Some((falls, s)));
        let both = |name| Some((name, name));
        assert_eq!(of("SHOWER", Falls::HeavyRain, 0.6), both("THUNDERSTORM"));
        assert_eq!(of("SHOWER", Falls::HeavyRain, 0.4), both("RAIN"));
        assert_eq!(of("SHOWERS", Falls::Rain, 0.6), both("RAIN"));
        assert_eq!(of("SHOWER", Falls::Rain, 0.4), both("DRIZZLE"));
        assert_eq!(of("SHOWER", Falls::Rain, 0.2), both("SHOWER"));
        assert_eq!(of("SHOWER", Falls::Drizzle, 1.0), both("SHOWER"));
        assert_eq!(bases(joaat("SHOWER"), None), both("SHOWER"));
        // Any other name keeps its own.
        assert_eq!(of("DRIZZLE", Falls::HeavyRain, 1.0), both("DRIZZLE"));
        // Thunder keeps its clouds and gets the rain of rain, unless it says nothing falls.
        assert_eq!(of("THUNDER", Falls::Rain, 0.2), Some(("THUNDER", "RAIN")));
        assert_eq!(of("THUNDER", Falls::Nothing, 0.0), None);
        assert_eq!(bases(joaat("SUNNY"), Some((Falls::Rain, 1.0))), None);
    }

    #[test]
    fn only_the_rain_types_sky_and_atmosphere_change() {
        let (mut f, p) = fake();
        let before = f.bytes.clone();
        let changes = plan(&f, &p, Mode::Base).unwrap().changes;
        assert_eq!(apply(&mut f, &p, &changes), changes);
        assert_eq!(
            changes
                .iter()
                .map(|c| (c.index, c.ours))
                .collect::<Vec<_>>(),
            lent()
        );
        for (i, sky) in lent() {
            assert_eq!(sky_of(&f, i), sky, "type {i}");
        }
        // Not one other byte: the name, the other modifiers, the info, the other types.
        for (at, b) in &f.bytes {
            let (i, field) = (at.wrapping_sub(TABLE) / ENTRY, at.wrapping_sub(TABLE) % ENTRY);
            let ours = lent().iter().any(|l| l.0 == i)
                && ((AIR..AIR + 4).contains(&field) || (PRESET..INFO).contains(&field));
            assert!(ours || before[at] == *b, "byte {at:#x}");
        }
        // Given back: as it was, to the byte.
        assert_eq!(give_back(&mut f, &p, &changes), all_back(changes.len()));
        assert_eq!(f.bytes, before);
    }

    #[test]
    fn a_type_number_gives_its_sky_to_every_rain_type() {
        let (f, p) = fake();
        let changes = plan(&f, &p, Mode::Type(58)).unwrap().changes;
        let ours: Vec<_> = changes.iter().map(|c| (c.index, c.ours.preset)).collect();
        // 58's atmosphere is the one they have.
        assert_eq!(ours, [(60, preset(5)), (61, preset(5))]);
    }

    #[test]
    fn the_rain_is_the_skys_or_what_is_heard() {
        let (f, p) = fake();
        let rains = plan(&f, &p, Mode::Base).unwrap().rains;
        assert_eq!(rains.len(), TYPES as usize);
        assert_eq!(rains[60], 0.25);
        // 61 says 100 % rain, more than RAIN's preset carries.
        assert_eq!(rains[61], 1.0);
        assert_eq!((rains[36], rains[45]), (0.625, 1.0));
        // The base's own, and thunder with the rain of rain.
        assert_eq!((rains[8], rains[9]), (0.5, 0.5));
        for dry in [0, 1, 5, 58, 59, 62, 100] {
            assert_eq!(rains[dry], 0.0, "type {dry}");
        }
    }

    #[test]
    fn only_what_was_lent_goes_back() {
        let (mut f, p) = fake();
        let changes = plan(&f, &p, Mode::Base).unwrap().changes;
        apply(&mut f, &p, &changes);
        // The title gives 61 another sky meanwhile: that stays, the atmosphere goes back.
        let theirs = preset(5);
        f.put(
            TABLE + 61 * ENTRY + PRESET,
            &(theirs as u64).to_le_bytes(),
        );
        assert_eq!(give_back(&mut f, &p, &changes), all_back(changes.len()));
        assert_eq!(
            sky_of(&f, 61),
            Sky {
                preset: theirs,
                air: FINE
            }
        );
        // Nothing of ours left: nothing written.
        assert_eq!(give_back(&mut f, &p, &changes), all_back(0));
    }

    /// One field takes its own value, the other does not: only that one stays owed, and the title
    /// may change the first meanwhile.
    #[test]
    fn a_field_that_does_not_take_its_value_stays_owed() {
        let (mut f, p) = fake();
        let changes = plan(&f, &p, Mode::Base).unwrap().changes;
        apply(&mut f, &p, &changes);
        f.dropped.push(TABLE + 60 * ENTRY + AIR);
        let Returned { back, owed } = give_back(&mut f, &p, &changes);
        assert_eq!((back, owed.len()), (changes.len(), 1));
        assert_eq!((owed[0].index, owed[0].ours.preset), (60, owed[0].original.preset));
        assert_eq!(sky_of(&f, 60), Sky { preset: preset(16), air: base_air(7) });
        // The title now gives it the very sky it was lent before: that is the title's.
        f.put(TABLE + 60 * ENTRY + PRESET, &(preset(7) as u64).to_le_bytes());
        f.dropped.clear();
        assert_eq!(give_back(&mut f, &p, &owed), all_back(1));
        assert_eq!(sky_of(&f, 60), Sky { preset: preset(7), air: FINE });
    }

    #[test]
    fn a_preset_offset_cannot_wrap_to_a_readable_address() {
        let (mut f, p) = fake();
        assert_eq!(rain_in(&f, preset(17)), Ok(0.625));
        // Type 36 uses its own preset. A wrapped read would find rain at +0x10.
        let invalid = usize::MAX - 7;
        f.put(0x10, &1.0f32.to_le_bytes());
        f.put(TABLE + 36 * ENTRY + PRESET, &invalid.to_le_bytes());
        assert_eq!(plan(&f, &p, Mode::Base), Err(Refusal::Unreadable(invalid)));
    }

    #[test]
    fn another_build_is_left_alone() {
        let refused = |f: &Fake, p: &Print| plan(f, p, Mode::Base).unwrap_err();
        let (f, mut p) = fake();
        p.count = 167;
        assert!(matches!(refused(&f, &p), Refusal::Counts(..)));
        let (mut f, p) = fake();
        f.put(preset(7), &0u32.to_le_bytes());
        assert_eq!(refused(&f, &p), Refusal::BaseHash("DRIZZLE"));
        let (mut f, p) = fake();
        f.put(TABLE + 70 * ENTRY + PRESET, &0u64.to_le_bytes());
        assert_eq!(refused(&f, &p), Refusal::NullPreset(70));
        let (mut f, p) = fake();
        f.bytes.remove(&(TABLE + 100 * ENTRY));
        assert_eq!(refused(&f, &p), Refusal::Unreadable(TABLE));
    }

    #[test]
    fn a_second_plan_after_the_change_changes_nothing_more() {
        let (mut f, p) = fake();
        let first = plan(&f, &p, Mode::Base).unwrap();
        apply(&mut f, &p, &first.changes);
        let second = plan(&f, &p, Mode::Base).unwrap();
        assert!(second.changes.is_empty());
        assert_eq!(second.rains, first.rains);
    }

    #[test]
    fn one_unwritable_entry_writes_none() {
        for field in [0, PRESET] {
            let (mut f, p) = fake();
            f.locked.push(TABLE + 61 * ENTRY + field);
            let before = f.bytes.clone();
            let changes = plan(&f, &p, Mode::Base).unwrap().changes;
            assert!(apply(&mut f, &p, &changes).is_empty());
            assert_eq!(f.bytes, before);
        }
    }

    const RETAIL: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

    #[test]
    fn one_snapshot_holds_the_managers_globals() {
        let m = larp_game::hooks::hooks(RETAIL)
            .and_then(|h| h.weather_rain.as_ref())
            .expect("build 1.0.2.1 has the rain sites")
            .manager;
        let mut bytes = [0u8; SNAPSHOT];
        let mut put = |rva: usize, v: &[u8]| {
            bytes[rva - m.type_count..][..v.len()].copy_from_slice(v);
        };
        put(m.types, &(TABLE as u64).to_le_bytes());
        put(m.type_count, &TYPES.to_le_bytes());
        put(m.presets, &0x40_0000u64.to_le_bytes());
        put(m.preset_count, &PRESETS.to_le_bytes());
        put(m.info_count, &INFOS.to_le_bytes());
        put(m.prev, &59u32.to_le_bytes());
        put(m.next, &60u32.to_le_bytes());
        put(m.blend, &0.25f32.to_bits().to_le_bytes());
        put(m.pinned, &(-1i32).to_le_bytes());
        put(m.instead, &36i32.to_le_bytes());
        let (_, p) = fake();
        let blend = Blend {
            from: 59,
            to: 60,
            part: 0.25,
            forced: -1,
            instead: 36,
        };
        assert_eq!(snapshot_of(&m, &bytes), Some((p, blend)));
        // A copy one byte short: the last field is not in it, so nothing is read.
        assert_eq!(snapshot_of(&m, &bytes[..SNAPSHOT - 1]), None);
    }

    /// Thread ids: this test's frame, and a weather native's.
    const READER: u32 = 5;
    const WRITER: u32 = 77;
    /// The title's "no drops asked for".
    const NONE: u32 = (-1.0f32).to_bits();

    /// The weather of the types `from` and `to`, half way.
    fn between(from: i32, to: i32) -> Blend {
        Blend {
            from,
            to,
            part: 0.5,
            forced: -1,
            instead: -1,
        }
    }

    /// A fake title's script mutex (its lock word, taken as the title's lock takes it) and what
    /// is read under it, with the snapshots counted.
    struct Manager {
        mutex: ScriptMutex,
        print: Mutex<Print>,
        shown: Mutex<Blend>,
        owner: Mutex<Owner>,
        dry: Mutex<bool>,
        asked: AtomicU32,
        kept: AtomicU32,
        snapshots: AtomicUsize,
    }

    impl Manager {
        /// Between two types without rain, in free roam.
        fn new(print: Print) -> Self {
            Self {
                mutex: ScriptMutex {
                    word: AtomicU64::new(MUTEX_FREE),
                    _waiters: AtomicU64::new(0),
                    recursion: AtomicU32::new(0),
                },
                print: Mutex::new(print),
                shown: Mutex::new(between(59, 58)),
                owner: Mutex::new(Owner::FreeRoam),
                dry: Mutex::new(false),
                asked: AtomicU32::new(NONE),
                kept: AtomicU32::new(NONE),
                snapshots: AtomicUsize::new(0),
            }
        }

        fn free(&self) -> bool {
            self.mutex.word.load(Ordering::Relaxed) == MUTEX_FREE
                && self.mutex.recursion.load(Ordering::Relaxed) == 0
        }

        fn looks(&self) -> usize {
            self.snapshots.load(Ordering::Relaxed)
        }

        fn asked(&self) -> f32 {
            f32::from_bits(self.asked.load(Ordering::Relaxed))
        }
    }

    /// The title's unlock, with no waiters: the count one less, and the word free at 0.
    fn let_go(m: &ScriptMutex) {
        if m.recursion.fetch_sub(1, Ordering::Relaxed) == 1 {
            m.word.store(MUTEX_FREE, Ordering::Release);
        }
    }

    /// The manager as thread [`READER`] sees it.
    struct FakeScript<'a>(&'a Manager);

    impl Script for FakeScript<'_> {
        fn locked<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
            if try_take(&self.0.mutex, READER) == Taken::No {
                return None;
            }
            let out = f();
            let_go(&self.0.mutex);
            Some(out)
        }
        fn snapshot(&self) -> Option<(Print, Blend)> {
            self.0.snapshots.fetch_add(1, Ordering::Relaxed);
            Some((*self.0.print.lock().unwrap(), *self.0.shown.lock().unwrap()))
        }
        fn owner(&self) -> Owner {
            *self.0.owner.lock().unwrap()
        }
        fn drops(&self) -> Option<Places<'_>> {
            Some(Places {
                asked: &self.0.asked,
                kept: &self.0.kept,
            })
        }
        fn in_the_open(&self) -> bool {
            !*self.0.dry.lock().unwrap()
        }
    }

    /// A title, our state and the time the test began.
    struct Run<'a> {
        f: Fake,
        m: &'a Manager,
        state: State,
        t0: Instant,
    }

    impl<'a> Run<'a> {
        fn new(f: Fake, m: &'a Manager) -> Self {
            Self {
                f,
                m,
                state: State::new(),
                t0: Instant::now(),
            }
        }

        fn at(&mut self, ms: u64) -> (Tick, Drops) {
            let now = self.t0 + Duration::from_millis(ms);
            tick(
                &mut self.f,
                &FakeScript(self.m),
                &mut self.state,
                now,
                Mode::Base,
            )
        }

        /// The two looks that change the table.
        fn change(&mut self, ms: u64) {
            assert_eq!(self.at(ms).0, Tick::Looked(Look::Unsteady));
            let (done, _) = self.at(ms + 100);
            assert!(matches!(&done, Tick::Written(w) if w.len() == lent().len()), "{done:?}");
        }
    }

    #[test]
    fn a_table_not_loaded_is_waited_for_then_changed() {
        let (f, p) = fake();
        for missing in [
            Print { table: 0, ..p },
            Print { count: 0, ..p },
            Print { presets: 0, ..p },
        ] {
            let m = Manager::new(missing);
            let mut run = Run::new(f.clone(), &m);
            for k in 0..5 {
                let not_yet = (Tick::Looked(Look::NotLoaded), Drops::Same);
                assert_eq!(run.at(1000 * k), not_yet);
            }
            assert_eq!(run.f.bytes, f.bytes);
            // Loaded: one look to see it hold still, then the change, which then stands.
            *m.print.lock().unwrap() = p;
            run.change(5000);
            assert_eq!(run.at(5200).0, Tick::Looked(Look::Kept));
            assert_eq!(run.at(7000).0, Tick::Looked(Look::Kept));
            assert!(m.free());
        }
    }

    #[test]
    fn a_look_is_made_ten_times_a_second() {
        let (f, p) = fake();
        let m = Manager::new(p);
        let mut run = Run::new(f, &m);
        // Ten seconds of 125 frames each: a look at every 104 ms.
        for k in 0..1250 {
            run.at(8 * k);
        }
        assert_eq!(m.looks(), 97);
        // The table is read by the change and then once a second only: as many reads again in
        // the ten seconds after as there are seconds.
        let reads = run.f.reads.get();
        for k in 1250..2500 {
            run.at(8 * k);
        }
        assert!((9..=10).contains(&(run.f.reads.get() - reads)));
    }

    #[test]
    fn a_mission_and_a_cutscene_get_the_titles_own_back() {
        let (f, p) = fake();
        for owner in [Owner::Mission, Owner::Atmosphere] {
            let m = Manager::new(p);
            let mut run = Run::new(f.clone(), &m);
            *m.shown.lock().unwrap() = between(60, 60);
            run.change(0);
            assert_eq!(sky_of(&run.f, 60), lent()[2].1);
            assert_eq!(m.asked(), 0.25);
            // The next look gives everything back, to the byte.
            *m.owner.lock().unwrap() = owner;
            assert_eq!(run.at(200), (Tick::GivenBack(lent().len()), Drops::End));
            assert_eq!(run.f.bytes, f.bytes);
            assert_eq!(m.asked(), -1.0);
            for k in 3..30 {
                let taken = (Tick::Looked(Look::Taken), Drops::Same);
                assert_eq!(run.at(100 * k), taken);
            }
            assert_eq!(run.f.bytes, f.bytes);
            // Over: lent again at the next look, and the drops with it.
            *m.owner.lock().unwrap() = Owner::FreeRoam;
            let (done, drops) = run.at(3000);
            assert!(matches!(done, Tick::Written(_)), "{done:?}");
            assert_eq!(drops, Drops::Begin(0.25, between(60, 60)));
            assert_eq!(sky_of(&run.f, 60), lent()[2].1);
            assert!(m.free());
        }
    }

    /// A mission starts and an entry cannot be given back: not forgotten, tried again at each look
    /// in the mission and after it, and nothing lent until it is back.
    #[test]
    fn what_could_not_be_given_back_is_owed_until_it_is() {
        let entry = TABLE + 60 * ENTRY;
        let (f, p) = fake();
        for unreadable in [false, true] {
            let m = Manager::new(p);
            let mut run = Run::new(f.clone(), &m);
            *m.shown.lock().unwrap() = between(60, 60);
            run.change(0);
            let byte = run.f.bytes[&(entry + PRESET)];
            if unreadable {
                run.f.bytes.remove(&(entry + PRESET));
            } else {
                run.f.locked.push(entry + PRESET);
            }
            *m.owner.lock().unwrap() = Owner::Mission;
            assert_eq!(run.at(200), (Tick::Owed(1), Drops::End));
            // The others are back, and in the mission it is tried at each look.
            assert_eq!(sky_of(&run.f, 61), sky_of(&f, 61));
            assert_eq!(run.at(300), (Tick::Owed(1), Drops::Same));
            // Free roam again: still nothing lent, and no drops.
            *m.owner.lock().unwrap() = Owner::FreeRoam;
            for k in 4..20 {
                assert_eq!(run.at(100 * k), (Tick::Owed(1), Drops::Same));
            }
            assert_eq!(sky_of(&run.f, 61), sky_of(&f, 61));
            assert_eq!(m.asked(), -1.0);
            // It can be given back: then all is the title's, the drops are asked for again, and
            // the next look lends again.
            if unreadable {
                run.f.bytes.insert(entry + PRESET, byte);
            } else {
                run.f.locked.clear();
            }
            assert!(matches!(run.at(2000), (Tick::GivenBack(1), Drops::Begin(..))));
            assert_eq!(run.f.bytes, f.bytes);
            assert!(matches!(run.at(2100), (Tick::Written(_), Drops::Same)));
            assert!(m.free());
        }
    }

    /// An entry of no change that reads as nothing does not keep the lent ones from going back.
    #[test]
    fn another_types_empty_preset_holds_nothing_up() {
        let (f, p) = fake();
        let m = Manager::new(p);
        let mut run = Run::new(f.clone(), &m);
        run.change(0);
        let empty = 0u64.to_le_bytes();
        run.f.put(TABLE + 100 * ENTRY + PRESET, &empty);
        *m.owner.lock().unwrap() = Owner::Mission;
        assert_eq!(run.at(200).0, Tick::GivenBack(lent().len()));
        for (i, _) in lent() {
            assert_eq!(sky_of(&run.f, i), sky_of(&f, i), "type {i}");
        }
    }

    /// What is owed belongs to its table: with the same table it goes back though the counts
    /// beside it changed, and with another one it is let go.
    #[test]
    fn what_is_owed_belongs_to_its_table() {
        let (f, p) = fake();
        for same in [true, false] {
            let m = Manager::new(p);
            let mut run = Run::new(f.clone(), &m);
            run.change(0);
            run.f.locked.push(TABLE + 60 * ENTRY + PRESET);
            *m.owner.lock().unwrap() = Owner::Mission;
            assert_eq!(run.at(200).0, Tick::Owed(1));
            let held = run.f.bytes.clone();
            run.f.locked.clear();
            let other = Print { table: TABLE + 0x8_0000, ..p };
            *m.print.lock().unwrap() = if same { Print { info_count: 1, ..p } } else { other };
            let (done, _) = run.at(300);
            if same {
                assert_eq!(done, Tick::GivenBack(1));
                assert_eq!(run.f.bytes, f.bytes);
            } else {
                assert_eq!(done, Tick::Looked(Look::Taken));
                assert_eq!(run.f.bytes, held);
            }
        }
    }

    #[test]
    fn a_missing_count_defers_restoration_until_the_same_entry_returns() {
        let (f, p) = fake();
        let entry = TABLE + 61 * ENTRY;
        for replacement in [None, Some(0), Some(INFO), Some(PRESET)] {
            let m = Manager::new(p);
            let mut run = Run::new(f.clone(), &m);
            run.change(0);
            run.f.locked.push(entry + PRESET);
            *m.owner.lock().unwrap() = Owner::Mission;
            assert_eq!(run.at(200).0, Tick::Owed(1));
            run.f.locked.clear();
            m.print.lock().unwrap().count = 0;
            let reads = run.f.reads.get();
            assert_eq!(run.at(300).0, Tick::Looked(Look::NotLoaded));
            assert_eq!(run.f.reads.get(), reads);
            *m.print.lock().unwrap() = p;
            match replacement {
                Some(PRESET) => m.print.lock().unwrap().presets += 0x1000,
                Some(offset) => run.f.put(entry + offset, &0x30_0040u32.to_le_bytes()),
                None => {}
            }
            let held = run.f.bytes.clone();
            let result = run.at(400).0;
            if replacement.is_none() {
                assert_eq!(result, Tick::GivenBack(1));
                assert_eq!(run.f.bytes, f.bytes);
            } else {
                assert_eq!(run.f.bytes, held);
            }
        }
    }

    #[test]
    fn a_game_begun_in_a_mission_is_left_alone() {
        let (f, p) = fake();
        let m = Manager::new(p);
        *m.owner.lock().unwrap() = Owner::Mission;
        *m.shown.lock().unwrap() = between(61, 61);
        let mut run = Run::new(f.clone(), &m);
        for k in 0..30 {
            let taken = (Tick::Looked(Look::Taken), Drops::Same);
            assert_eq!(run.at(100 * k), taken);
        }
        assert_eq!(run.f.bytes, f.bytes);
        assert_eq!(m.asked(), -1.0);
    }

    #[test]
    fn drops_fall_while_a_rain_type_is_shown_and_not_under_water() {
        let (f, p) = fake();
        let m = Manager::new(p);
        let mut run = Run::new(f, &m);
        run.change(0);
        assert_eq!(m.asked(), -1.0);
        // A shower on its way in, there, and on its way out.
        *m.shown.lock().unwrap() = between(59, 61);
        assert_eq!(run.at(200).1, Drops::Begin(0.5, between(59, 61)));
        assert_eq!(m.asked(), 0.5);
        *m.shown.lock().unwrap() = between(61, 61);
        assert_eq!(run.at(300).1, Drops::Same);
        assert_eq!(m.asked(), 1.0);
        *m.dry.lock().unwrap() = true;
        assert_eq!(run.at(400).1, Drops::End);
        assert_eq!(m.asked(), -1.0);
        *m.dry.lock().unwrap() = false;
        assert!(matches!(run.at(500).1, Drops::Begin(..)));
        *m.shown.lock().unwrap() = between(59, 58);
        assert_eq!(run.at(600).1, Drops::End);
        assert_eq!(m.asked(), -1.0);
    }

    #[test]
    fn a_writer_holding_the_mutex_is_waited_out_then_seen_whole() {
        let (mut f, p) = fake();
        // The table the writer moves the manager to: the same types at another address.
        const MOVED: usize = 0x50_0000;
        for i in 0..TYPES as usize {
            let mut e = [0u8; ENTRY];
            assert!(f.read(TABLE + i * ENTRY, &mut e));
            f.put(MOVED + i * ENTRY, &e);
        }
        let moved = Print {
            table: MOVED,
            presets: p.presets + 0x1000,
            ..p
        };
        let m = Manager::new(p);
        let mut run = Run::new(f, &m);
        assert_eq!(run.at(0).0, Tick::Looked(Look::Unsteady));
        // Written, with what the log says read under the mutex.
        let (Tick::Written(told), _) = run.at(100) else {
            panic!("not written");
        };
        let drizzle = Said {
            index: 60,
            name: joaat("DRIZZLE"),
            from: SPARSE,
            to: joaat("DRIZZLE"),
        };
        assert_eq!(told[2], drizzle);
        assert!(m.free());
        let first = run.f.bytes.clone();
        let was = format!("{:?}", run.state);
        let reads = run.f.reads.get();
        let (paused, go) = (Barrier::new(2), Barrier::new(2));
        // Asserted once both threads are through, so that a failure does not leave one waiting.
        let (busy, writer_took) = std::thread::scope(|threads| {
            let writer = threads.spawn(|| {
                // A weather native: the mutex, the table moved, a pause, the presets moved.
                let took = try_take(&m.mutex, WRITER);
                m.print.lock().unwrap().table = MOVED;
                paused.wait();
                go.wait();
                m.print.lock().unwrap().presets = moved.presets;
                if took != Taken::No {
                    let_go(&m.mutex);
                }
                took
            });
            paused.wait();
            // Halfway through, and due a look.
            let busy = [2000, 3000, 10_000].map(|ms| run.at(ms));
            go.wait();
            (busy, writer.join().unwrap())
        });
        assert_eq!(writer_took, Taken::Fresh);
        // Nothing read, written or changed.
        for b in busy {
            assert_eq!(b, (Tick::Busy, Drops::Same));
        }
        assert_eq!(m.looks(), 2);
        assert_eq!(run.f.reads.get(), reads);
        assert_eq!(run.f.bytes, first);
        assert_eq!(format!("{:?}", run.state), was);
        assert!(m.free());
        // Let go: the table moved whole, seen once; a look later it is changed, the old one
        // left as it was.
        run.change(11_000);
        assert_eq!(m.looks(), 4);
        for (i, sky) in lent() {
            assert_eq!(sky_in(&run.f, MOVED, i), sky);
        }
        for (at, b) in first.range(TABLE..TABLE + TYPES as usize * ENTRY) {
            assert_eq!(run.f.bytes[at], *b, "byte {at:#x} of the old table");
        }
        assert!(m.free());
    }

    #[test]
    fn the_mutex_this_thread_holds_is_entered_again() {
        let (f, p) = fake();
        let m = Manager::new(p);
        // This thread holds it already (a native's frame, say).
        assert_eq!(try_take(&m.mutex, READER), Taken::Fresh);
        Run::new(f, &m).change(0);
        // Given back as it was taken: still this thread's, once.
        assert_eq!(
            m.mutex.word.load(Ordering::Relaxed),
            u64::from(READER) << 32 | 1
        );
        assert_eq!(m.mutex.recursion.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn another_build_is_refused_and_no_drops_are_asked_for() {
        let (f, mut p) = fake();
        p.count = 167;
        let m = Manager::new(p);
        *m.shown.lock().unwrap() = between(61, 61);
        let mut run = Run::new(f.clone(), &m);
        for k in 0..300 {
            let (done, drops) = run.at(500 * k);
            assert!(
                matches!(done, Tick::Looked(Look::Unsteady | Look::Quiet)),
                "{done:?}"
            );
            assert_eq!(drops, Drops::Same);
        }
        assert_eq!(run.f.bytes, f.bytes);
        assert_eq!(m.asked(), -1.0);
        assert!(m.free());
    }

    #[test]
    fn an_unwritable_entry_writes_none_and_leaves_the_table_alone() {
        let (mut f, p) = fake();
        f.locked.push(TABLE + 60 * ENTRY + PRESET);
        let before = f.bytes.clone();
        let m = Manager::new(p);
        *m.shown.lock().unwrap() = between(61, 61);
        let mut run = Run::new(f, &m);
        assert_eq!(run.at(0).0, Tick::Looked(Look::Unsteady));
        assert_eq!(run.at(100), (Tick::Unwritable, Drops::Same));
        let reads = run.f.reads.get();
        for k in 2..100 {
            let quiet = (Tick::Looked(Look::Quiet), Drops::Same);
            assert_eq!(run.at(100 * k), quiet);
        }
        // The table is not even read again.
        assert_eq!(run.f.reads.get(), reads);
        assert_eq!(run.f.bytes, before);
        assert_eq!(m.asked(), -1.0);
        assert!(m.free());
    }

    #[test]
    fn a_change_undone_in_place_is_made_again() {
        let (f, p) = fake();
        let m = Manager::new(p);
        let mut run = Run::new(f.clone(), &m);
        run.change(0);
        let changed = run.f.bytes.clone();
        // One entry written anew in place (the same print): seen by the look a second later,
        // which gives the others back; the next one changes them all again.
        let was = sky_of(&f, 60);
        run.f.put(
            TABLE + 60 * ENTRY + PRESET,
            &(was.preset as u64).to_le_bytes(),
        );
        assert_eq!(run.at(500).0, Tick::Looked(Look::Kept));
        assert_eq!(run.at(1100).0, Tick::GivenBack(lent().len()));
        assert_eq!(run.f.bytes, f.bytes);
        assert!(matches!(run.at(1200).0, Tick::Written(_)));
        assert_eq!(run.f.bytes, changed);
        assert!(m.free());
    }

    #[test]
    fn off_touches_neither_the_mutex_nor_the_manager() {
        let (mut f, p) = fake();
        let m = Manager::new(p);
        let mut state = State::new();
        let t0 = Instant::now();
        for k in 0..3 {
            let now = t0 + Duration::from_secs(k);
            assert_eq!(
                tick(&mut f, &FakeScript(&m), &mut state, now, Mode::Off),
                (Tick::Idle, Drops::Same)
            );
        }
        assert_eq!(m.looks(), 0);
        assert_eq!(f.reads.get(), 0);
        assert_eq!(m.asked(), -1.0);
        assert!(m.free());
    }
}
