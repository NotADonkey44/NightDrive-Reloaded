//! Gives the card's driver the pipelines it no longer has after larp was moved.
//!
//! A pipeline created from its blob (`super::blobs`) is quick only if the
//! driver finds what it compiled for it in the shader caches it keeps itself.
//! At least one of those goes by the path of the program: with larp and its
//! cache in another folder the blobs are all there, and the driver compiles
//! behind each again. The warm-up does not notice, because it passes a
//! pipeline over when its blob is on disk (`super::blobs::unless_on_disk`), and
//! the first draw with it then waits for the driver.
//!
//! So a small file beside the blobs says, for each path of `larp.exe` and each
//! pipeline-description configuration, what the driver has been given of them
//! ([`Record`]). The folder is already one of this card, this driver and with
//! or without PIX. A configuration tried and taken back finds its old record.
//!
//! - No record: a sample of the pipelines passed over is created and timed.
//!   Quick, the driver has them (larp was updated in its folder, or this is its
//!   first run here): that is recorded and nothing else happens. Slow, they are
//!   created one after the other in the background.
//! - A record of a part: the rest is created. Before that a sample of the part
//!   is timed, and if the driver no longer has it, all are created anew.
//! - A record of the whole: a sample is timed too, as the driver's cache can be
//!   cleaned or pushed out while larp stays where it is. Quick, nothing else
//!   happens. Slow, they are all created again.
//!
//! A driver that keeps nothing would get the same work at every start. So what is
//! gone at the first look since it was given counts as a loss ([`Past`]), and
//! after a second one with none kept in between the driver gets no more. It is no
//! loss if the driver's own store has been emptied since: the launcher says so
//! when it did that (`larp_recommend::driver_store`), and after a cleaning tool
//! the size tells ([`fell`]). The launcher's word also gives a driver that gets
//! no more one new try. The size alone does not: one that keeps nothing may
//! empty its store itself, at every start.
//!
//! Nothing waits for this: the pipelines are not in the queue of `super::make`,
//! which the title's loading screen waits for. The menu gets most of the
//! threads, play a few, the loading of the world none ([`threads`]). Each creation
//! takes one of the permits that hold down how many the driver compiles at once,
//! and only one that no queued pipeline wants (`Pending::create_for_driver`).
//!
//! A record never says more than was done: one of a part names each pipeline the
//! driver was given ([`Proof`]), once it was created some time before
//! ([`Marks`]). The next start creates those it does not name, and no other
//! again: the rest of a run that was cut short, one that could not be created,
//! one whose rules or replacement changed, and one that is new in the list, which
//! gets longer with every hour of play and can also come from another folder's
//! cache. The verdicts on the whole name none, so that they outlive a longer list.
//! A record that is damaged, cut short or of another path or configuration counts
//! as none, and one that cannot be written only costs the work again.

use std::collections::BTreeSet;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use larp_recommend::driver_store::{self, Driver};

use super::make::{self, DriverCreation, Pending};

/// A pipeline's key across runs ([`Pending::key`]), as bytes: they sort as the text does.
pub(super) type Key = [u8; 16];

/// What is known of the driver's caches for one path of `larp.exe` and one
/// pipeline-description configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Record {
    /// It was found without them, and nothing given to it since has settled.
    Pending,
    /// It was given a part: the pipelines the record names.
    Filling,
    /// It has them all. `seen`: a start found them there; if not, they were
    /// given to it and no start has looked since.
    Whole { seen: bool },
    /// It did not keep what it was given: it gets no more.
    NotKept,
}

/// What a record says besides of the runs before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Past {
    /// What the driver was given was gone once, and it has not been seen to
    /// keep any since.
    lost: bool,
    /// The bytes in the driver's stores when the record was written
    /// ([`Stores::held`]); 0 where that was not known.
    held: Held,
    /// The last word of the launcher's that it emptied the store
    /// (`driver_store::last_emptied`) that a run has found, also if it is no longer
    /// there: the same one is not a new one when it comes back.
    word: u64,
}

/// Bytes in the driver's usual store, and in the one that larp has to itself.
type Held = [u64; 2];

/// A pipeline in the record of a part: the start of a hash of its key and of the
/// rules and replacements its shaders are made by (`Pending::refill_hash`).
type Proof = [u8; 8];

fn proof<T>((key, pipeline): &(Key, T), scope: impl Fn(&T, &mut blake3::Hasher)) -> Proof {
    let mut hash = blake3::Hasher::new();
    hash.update(key);
    scope(pipeline, &mut hash);
    *hash.finalize().as_bytes().first_chunk().expect("a hash of 32 bytes")
}

const MAGIC: &[u8; 8] = b"LARPDRC6";
/// The format without [`Past`]. It is still read, but for [`Record::NotKept`]:
/// that came after one loss, of whatever cause. Those before it name a place without
/// the whole configuration, or a part by its last key.
const WITHOUT_PAST: &[u8; 8] = b"LARPDRC4";
const SUM: usize = 16;

/// The magic, the hash of the path and the configuration, the state, the
/// [`Past`], the pipelines of a part and a checksum.
fn encode(place: &[u8; 32], record: Record, past: Past, given: &[Proof]) -> Vec<u8> {
    let state = match record {
        Record::Filling => 1,
        Record::Whole { seen: false } => 2,
        Record::NotKept => 3,
        Record::Whole { seen: true } => 4,
        Record::Pending => 5,
    };
    let given = given.as_flattened();
    let mut bytes = Vec::with_capacity(MAGIC.len() + place.len() + 26 + given.len() + SUM);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(place);
    bytes.push(state);
    bytes.push(u8::from(past.lost));
    for number in [past.held[0], past.held[1], past.word] {
        bytes.extend_from_slice(&number.to_le_bytes());
    }
    bytes.extend_from_slice(given);
    let sum = blake3::hash(&bytes);
    bytes.extend_from_slice(&sum.as_bytes()[..SUM]);
    bytes
}

/// The record in `bytes`, if they are a whole one of `place`, with its past and the
/// pipelines it names.
fn decode(bytes: &[u8], place: &[u8; 32]) -> Option<(Record, Past, Vec<Proof>)> {
    let (body, sum) = bytes.split_at_checked(bytes.len().checked_sub(SUM)?)?;
    if sum != &blake3::hash(body).as_bytes()[..SUM] {
        return None;
    }
    let (magic, body) = body.split_first_chunk::<8>()?;
    let (&state, mut given) = body.strip_prefix(place.as_slice())?.split_first()?;
    let mut past = Past::default();
    if magic == MAGIC {
        let (&lost, rest) = given.split_first()?;
        let (numbers, rest) = rest.split_first_chunk::<24>()?;
        if lost > 1 {
            return None;
        }
        let [usual, own, word] = std::array::from_fn(|i| u64::from_le_bytes(numbers.as_chunks().0[i]));
        past = Past { lost: lost == 1, held: [usual, own], word };
        given = rest;
    } else if magic != WITHOUT_PAST || state == 3 {
        return None;
    }
    let record = match state {
        1 => Record::Filling,
        2 => Record::Whole { seen: false },
        3 => Record::NotKept,
        4 => Record::Whole { seen: true },
        5 => Record::Pending,
        _ => return None,
    };
    let (given, over) = given.as_chunks();
    // Only a part names pipelines, one at least.
    (over.is_empty() && given.is_empty() != (record == Record::Filling)).then(|| (record, past, given.to_vec()))
}

/// One spelling for the ways to write the same path of a program: without case,
/// with backslashes and without the prefix for long paths. Not resolved any
/// further: Windows' cache goes by the path the program was started with.
fn spelled(exe: &str) -> String {
    let path = exe.replace('/', "\\").to_lowercase();
    if let Some(share) = path.strip_prefix(r"\\?\unc\") {
        return format!(r"\\{share}");
    }
    path.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(path)
}

/// What a record is found by: the path and the configuration ([`record_scope`]) of a run.
fn place_name(exe: &str, scope: &[u8; 32]) -> [u8; 32] {
    let mut name = blake3::Hasher::new();
    name.update(b"larp-driver-cache-place-v4\0");
    name.update(scope);
    name.update(spelled(exe).as_bytes());
    *name.finalize().as_bytes()
}

/// Where this card's driver keeps what it compiled, and where the launcher says that it
/// emptied that.
#[derive(Clone)]
struct Stores {
    driver: Driver,
    /// The folder the driver uses for every program.
    usual: PathBuf,
    /// larp's cache folder.
    cache: PathBuf,
    /// The file name of this program.
    program: String,
}

impl Stores {
    /// `None` for a card whose driver's store is not known. `entries`: the folder of this
    /// driver's blobs, two below larp's cache folder.
    fn of(vendor: u32, entries: &Path, exe: &Path) -> Option<Self> {
        let driver = Driver::of(larp_recommend::Vendor::of(vendor))?;
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        Some(Self {
            driver,
            usual: local.join(match driver {
                Driver::Nvidia => r"NVIDIA\DXCache",
                Driver::Amd => r"AMD\DxcCache",
            }),
            cache: entries.ancestors().nth(2)?.to_owned(),
            program: exe.file_name()?.to_string_lossy().into_owned(),
        })
    }

    /// What is in each store now, `None` for one that cannot be read whole. NVIDIA's usual
    /// one has the entries of every program and does not say whose they are; of AMD's only
    /// this program's count. `larp nv-profile` can move NVIDIA's into larp's cache folder.
    fn held(&self) -> [Option<u64>; 2] {
        let amd = |file: &str| driver_store::amd_file_of(file, &self.program);
        match self.driver {
            Driver::Nvidia => [bytes_in(&self.usual, |_| true), bytes_in(&self.cache.join("nv-dxcache"), |_| true)],
            Driver::Amd => [bytes_in(&self.usual, amd), Some(0)],
        }
    }

    /// The launcher's last word, `None` where that cannot be read.
    fn word(&self) -> Option<u64> {
        driver_store::last_emptied(&self.cache, self.driver).ok()
    }
}

/// The bytes of the files directly in `folder` whose names count. A folder that is not there
/// has none; `None` if one of them, or the folder, cannot be read.
fn bytes_in(folder: &Path, counts: impl Fn(&str) -> bool) -> Option<u64> {
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) => return gone(&e).then_some(0),
    };
    let mut bytes = 0;
    for entry in entries {
        let entry = entry.ok()?;
        if !counts(&entry.file_name().to_string_lossy()) {
            continue;
        }
        match entry.metadata() {
            Ok(file) if file.is_file() => bytes += file.len(),
            Ok(_) => {}
            Err(e) if gone(&e) => {}
            Err(_) => return None,
        }
    }
    Some(bytes)
}

/// Whether the store in use was emptied while larp did not run: it holds less than a
/// quarter of what it did (`then`). Not nothing: what another program has open stays, and
/// other games fill it again. A driver that pushes old entries out for new ones keeps it near
/// its limit, and one that keeps nothing had nothing in it `then`. The store that larp has to
/// itself is the one in use if it had anything in it. One that cannot be read says nothing.
fn fell(then: Held, now: [Option<u64>; 2]) -> bool {
    let used = usize::from(then[1] > 0);
    now[used].is_some_and(|now| now < then[used] / 4)
}

/// The path of `larp.exe` and the configuration in this run, and their record.
#[derive(Clone)]
struct Place {
    path: PathBuf,
    name: [u8; 32],
    /// `LARP_PRELOAD=1`: the run ends once its warm-up is over.
    preload: bool,
    at_start: Option<Record>,
    /// The pipelines it names, sorted.
    given: Vec<Proof>,
    /// What it says of the runs before; `lost` and `word` as known now.
    past: Past,
    stores: Option<Stores>,
    /// The driver's store was emptied since the record.
    emptied: bool,
}

static PLACE: OnceLock<Place> = OnceLock::new();

impl Place {
    fn at(dir: &Path, exe: &str, scope: &[u8; 32], preload: bool) -> Self {
        let name = place_name(exe, scope);
        let short = blake3::Hash::from_bytes(name).to_hex();
        let path = dir.join(format!("driver-cache-v4-{}.bin", &short[..16]));
        let found = std::fs::read(&path).ok().and_then(|bytes| decode(&bytes, &name));
        let at_start = found.as_ref().map(|found| found.0);
        let (past, mut given) = found.map(|(_, past, given)| (past, given)).unwrap_or_default();
        given.sort_unstable();
        Self { path, name, preload, at_start, given, past, stores: None, emptied: false }
    }

    /// With the driver's `stores`, as they are before this run's first pipeline.
    fn beside(mut self, stores: Option<Stores>) -> Self {
        let Some(stores) = stores else { return self };
        // None there now (0) says nothing: somebody deleted the file, or the cache folder was
        // copied without it.
        let told = stores.word().filter(|word| *word != 0 && *word != self.past.word);
        if let Some(word) = told {
            self.past.word = word;
            if self.at_start == Some(Record::NotKept) {
                // One more try. The losses before it stay: if this one is lost too, it was
                // the last.
                self.at_start = Some(Record::Pending);
                self.past.lost = true;
            }
        }
        self.emptied = told.is_some() || fell(self.past.held, stores.held());
        self.stores = Some(stores);
        self
    }

    /// What follows from the sample (`None`: too little was given for one), and this
    /// place as it goes on from there.
    fn judged(&self, cold: Option<bool>) -> (Verdict, Self) {
        let mut next = self.clone();
        next.past.lost &= cold != Some(false);
        let verdict = verdict(self.at_start, cold == Some(true), self.past.lost, self.emptied);
        if verdict == Verdict::Again {
            next.past.lost |= !self.emptied;
            next.given.clear();
            next.at_start = Some(Record::Pending);
            // Before the first is created: this loss counts however short the run is.
            next.save(Record::Pending, &[]);
        }
        (verdict, next)
    }

    /// Whether it was written. Said once if not: the next start then only
    /// does again what this one did. A whole file takes the old one's place. It
    /// is not flushed: that can hold up everything else that uses a slow disk
    /// in play, and one cut short by a power loss is found out by its checksum.
    fn save(&self, record: Record, given: &[Proof]) -> bool {
        static WARNED: AtomicBool = AtomicBool::new(false);
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let temp = self.path.with_extension(format!("tmp-{}-{}", std::process::id(), SERIAL.fetch_add(1, Relaxed)));
        // (What cannot be read now keeps the figure from before.)
        let now = self.stores.as_ref().map_or([None; 2], Stores::held);
        let past = Past { held: std::array::from_fn(|i| now[i].unwrap_or(self.past.held[i])), ..self.past };
        let written = std::fs::write(&temp, encode(&self.name, record, past, given)).and_then(|()| std::fs::rename(&temp, &self.path));
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        if let Err(e) = &written
            && !WARNED.swap(true, Relaxed)
        {
            tracing::warn!(
                error = %e,
                path = %self.path.display(),
                "driver shader cache: its record is not written, the next start looks again (said once)"
            );
        }
        written.is_ok()
    }
}

/// Reads this path's record, before the first pipeline is made. Without
/// one of these the warm-up is as if there were no records:
/// `LARP_DRIVER_CACHE_FILL=0`; Wine, where Windows' cache does not exist and
/// the driver's is in a folder `linux/` chooses; the compiler guard
/// (`make::guard_on`), which catches a driver's crash on the workers only; no
/// blobs on disk.
pub(super) fn load(preload: bool) {
    if !larp_core::switch::asked("LARP_DRIVER_CACHE_FILL").unwrap_or(true) {
        tracing::info!("driver shader cache: not looked at (LARP_DRIVER_CACHE_FILL=0)");
        return;
    }
    if crate::host::on_wine() || make::guard_on() {
        return;
    }
    let (Some(dir), Ok(exe)) = (super::blobs::entries_dir(), std::env::current_exe()) else {
        return;
    };
    let stores = Stores::of(crate::host::host_vendor(), dir, &exe);
    let _ = PLACE.set(place_now(dir, &exe.to_string_lossy(), preload).beside(stores));
}

/// The place of `exe` in this run's configuration, the settings of the translator among it.
fn place_now(dir: &Path, exe: &str, preload: bool) -> Place {
    let scope = record_scope(super::manifest::refill_identity(dir), larp_shader::scoped_sources().iter().copied());
    Place::at(dir, exe, &scope, preload)
}

/// Whether the warm-up creates a pipeline it would otherwise pass over because
/// its blob is on disk ([`created_in_warm_up`]).
pub(super) fn creates(drawn: impl FnOnce() -> bool) -> bool {
    PLACE.get().is_some_and(|place| created_in_warm_up(place.at_start, place.preload, drawn))
}

/// A preload run has no play behind it and nobody waiting to get in: it creates
/// all, with every worker, and leaves the record as it is. The next start finds
/// by its sample that they are there. Any other start creates only what draws of
/// earlier runs asked for (`drawn`), and only while nothing is known of this
/// path. Those are a small part and the likeliest to be drawn; most PCs create
/// them anyway, to keep them.
fn created_in_warm_up(record: Option<Record>, preload: bool, drawn: impl FnOnce() -> bool) -> bool {
    preload || (record.is_none() && drawn())
}

/// Pipelines timed to tell whether the driver has them.
const SAMPLE: usize = 96;
/// Rounds of [`SAMPLE`] looked through for as many that the title has not asked for.
const SAMPLE_ROUNDS: usize = 4;
/// So many that could not be created end the work for this run: the fault is not
/// in the pipelines then (no memory, say). Every one of the list was created
/// before, as its blob is on disk.
const MOST_FAILED: usize = 64;
/// How long one a draw has asked for is waited for, in [`PAUSE`]s: the title waits
/// for it too, so it is among the next to be made.
const ASKED_FOR: usize = 100;
/// A creation from a blob that keeps the driver this long counts as one it had
/// to compile for: a pipeline it has takes a few milliseconds.
const SLOW: Duration = Duration::from_millis(40);
/// The driver is without the pipelines if at least one in this many was slow.
/// Not most of them: many are small enough to be compiled within [`SLOW`]. With
/// the driver's cache in place a few in a hundred are slow all the same.
const SLOW_ONE_IN: usize = 7;

/// Which of `len` pipelines are timed: up to [`SAMPLE`], spread evenly, moved by
/// `offset`. The offset differs between runs: a run that ended before its first
/// record has given the driver the first ones of the list, or those timed.
fn sampled(len: usize, offset: usize) -> impl Iterator<Item = usize> {
    let n = len.min(SAMPLE);
    (0..n).map(move |i| (i * len / n + offset % len) % len)
}

/// Whether `slow` of `taken` timed pipelines mean that the driver is without them.
fn cold(taken: usize, slow: usize) -> bool {
    taken > 0 && slow * SLOW_ONE_IN >= taken
}

/// What follows from the sample, given the record at the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// The driver has them all.
    Whole,
    /// It has not kept what earlier runs gave it.
    NotKept,
    /// It gets those it was not given yet.
    Fill,
    /// What it was given is gone: it gets them all once more.
    Again,
}

/// `lost`: this driver has lost what it was given before. `emptied`: its folders were
/// emptied since the record.
fn verdict(record: Option<Record>, cold: bool, lost: bool, emptied: bool) -> Verdict {
    match (record, cold) {
        (None | Some(Record::Whole { .. }), false) => Verdict::Whole,
        (Some(Record::NotKept), _) => Verdict::NotKept,
        (Some(Record::Filling | Record::Whole { seen: false }), true) => {
            if lost && !emptied { Verdict::NotKept } else { Verdict::Again }
        }
        (None | Some(Record::Whole { seen: true }), true) | (Some(Record::Filling), false)
        | (Some(Record::Pending), _) => Verdict::Fill,
    }
}

/// The pipeline-description configuration (including effective translator and
/// nontranslation PSO settings) and scoped translator implementation sources.
/// No candidate keys are part of this identity, so a not-kept verdict does
/// not expire just because the title adds pipelines during play.
fn record_scope<'a>(identity: [u8; 32], scoped: impl IntoIterator<Item = &'a str>) -> [u8; 32] {
    let mut digest = blake3::Hasher::new();
    digest.update(b"larp-driver-cache-scope-v4\0");
    digest.update(&identity);
    for source in scoped {
        digest.update(&(source.len() as u64).to_le_bytes());
        digest.update(source.as_bytes());
    }
    *digest.finalize().as_bytes()
}

/// `list` in two: the pipelines a record names, and the others. The rules of a
/// shader are only looked up where the record names any.
fn split<T>(
    list: Vec<(Key, T)>,
    named: &[Proof],
    scope: impl Fn(&T, &mut blake3::Hasher),
) -> (Vec<(Key, T)>, Vec<(Key, T)>) {
    if named.is_empty() {
        return (Vec::new(), list);
    }
    list.into_iter().partition(|one| named.binary_search(&proof(one, &scope)).is_ok())
}

/// How many are looked at by a sample: of all of them with no record or one of the
/// whole, however few there are; of those `given` with a record of a part, if they
/// are enough for one. Without a sample the work goes on.
fn sample_len(record: Option<Record>, given: usize, total: usize) -> usize {
    match record {
        None | Some(Record::Whole { .. }) => total,
        Some(Record::Filling) if given >= SAMPLE => given,
        _ => 0,
    }
}

/// Where the title is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Menu,
    /// It builds its render phases: the player looks at the loading screen.
    Loading,
    Play,
}

impl Stage {
    /// `hooked`: the title's own steps are seen at all. If not, it may be in
    /// play at any time.
    pub(super) fn of(hooked: bool, building: bool, built: bool) -> Self {
        match (hooked, building, built) {
            (false, _, _) => Self::Play,
            (true, true, _) => Self::Loading,
            (true, false, true) => Self::Play,
            (true, false, false) => Self::Menu,
        }
    }
}

/// What the number of threads goes by.
#[derive(Clone, Copy, Debug)]
pub(super) struct Now {
    pub(super) stage: Stage,
    /// The pipeline workers this PC has outside the warm-up.
    pub(super) workers: usize,
    /// Pipelines the title asked for are queued or waited for.
    pub(super) title_waits: bool,
    /// Windows is short of commit or of free memory ([`short_of_ram`]).
    pub(super) short_of_memory: bool,
}

/// Free physical memory under which no pipeline is created here: the driver's
/// compiler takes hundreds of MiB for some, and Windows would page the title out.
const FREE_RAM: u64 = 2 << 30;

pub(super) fn short_of_ram(available: Option<u64>) -> bool {
    available.is_some_and(|bytes| bytes < FREE_RAM)
}

/// How many threads may create pipelines now. At the menu all but two of the
/// workers' number, which leaves the menu and the driver's own threads room. In
/// play a quarter of it: none on a PC with fewer than four workers, whose
/// processor the title fills. None while the world loads or the title waits for
/// a pipeline of its own: that one would share the processor and the driver's
/// locks with these.
fn threads(now: &Now) -> usize {
    if now.title_waits || now.short_of_memory {
        return 0;
    }
    match now.stage {
        Stage::Menu => now.workers.saturating_sub(2).max(1),
        Stage::Loading => 0,
        Stage::Play => threads_in_play(now.workers),
    }
}

fn threads_in_play(workers: usize) -> usize {
    workers / 4
}

/// How often the record is brought up to date, and how long ago what it names
/// was created at least: the driver may write its cache only after a creation
/// has returned, and a run can end at any moment.
const SETTLE: Duration = Duration::from_secs(20);

/// The pipelines the driver was given, for the record.
struct Marks {
    /// Those of earlier runs, and behind them this run's in the order they were done.
    given: Vec<Proof>,
    /// How many of them there were at the last [`Marks::claim`].
    settled: usize,
    claimed: Instant,
}

impl Marks {
    fn new(given: Vec<Proof>, now: Instant) -> Self {
        Self { settled: given.len(), given, claimed: now }
    }

    /// Every [`SETTLE`], those that were done at the claim before.
    fn claim(&mut self, now: Instant) -> Option<&[Proof]> {
        if now.saturating_duration_since(self.claimed) < SETTLE {
            return None;
        }
        self.claimed = now;
        let settled = std::mem::replace(&mut self.settled, self.given.len());
        Some(&self.given[..settled]).filter(|given| !given.is_empty())
    }
}

/// Pipelines created here in this run and those there are to create, for
/// [`shown`]; 0 of 0 until the driver is found without them.
static DONE: AtomicU64 = AtomicU64::new(0);
static OF: AtomicU64 = AtomicU64::new(0);

/// The run ends, or the card is gone: no more is begun.
static STOP: AtomicBool = AtomicBool::new(false);
/// A thread of this module may be in the driver. Relaxed, as [`STOP`]: neither
/// publishes data.
static RUNNING: AtomicBool = AtomicBool::new(false);

struct Running;

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Relaxed);
    }
}

/// How long a thread that may not create one now waits before it looks again.
const PAUSE: Duration = Duration::from_millis(100);

/// Waits `time`; `false` if the run ends meanwhile.
fn waited(time: Duration) -> bool {
    let began = Instant::now();
    while began.elapsed() < time && !stopped() {
        std::thread::sleep(PAUSE.min(time));
    }
    !stopped()
}

/// Called once the warm-up is over: from then on the pipelines it passed over
/// are known.
pub(super) fn start() {
    let Some(place) = PLACE.get() else { return };
    RUNNING.store(true, Relaxed);
    if let Err(e) = builder(0).spawn(move || run(place)) {
        RUNNING.store(false, Relaxed);
        tracing::warn!(error = %e, "driver shader cache: no thread to look at it");
    }
}

fn builder(index: usize) -> std::thread::Builder {
    let builder = std::thread::Builder::new().name(format!("larp-driver-cache-{index}"));
    // The driver compiles on it as on a worker.
    match make::worker_stack() {
        Some(stack) => builder.stack_size(stack),
        None => builder,
    }
}

fn run(place: &Place) {
    let _running = Running;
    make::set_own_thread_priority(false);
    let at_start = place.at_start;
    if at_start == Some(Record::NotKept) {
        return;
    }
    let mut list = make::passed_over();
    if list.is_empty() {
        return;
    }
    list.sort_unstable_by_key(|(key, _)| *key);
    let total = list.len();
    let (mut given, mut rest) = split(list, &place.given, |pending, hash| pending.refill_hash(hash));
    let asked = if at_start == Some(Record::Filling) { &given } else { &rest };
    let asked = &asked[..sample_len(at_start, given.len(), rest.len())];
    let cold = if asked.is_empty() {
        None
    } else {
        let Some(cold) = without(asked) else { return };
        Some(cold)
    };
    let timed_of = asked.len();
    let (verdict, place) = &place.judged(cold);
    match verdict {
        Verdict::Whole => {
            let seen = Record::Whole { seen: true };
            if at_start != Some(seen) || place.emptied {
                place.save(seen, &[]);
            }
            tracing::info!(passed_over = total, "driver shader cache: the driver has this folder's pipelines");
        }
        Verdict::NotKept => {
            place.save(Record::NotKept, &[]);
            tracing::warn!(
                given = timed_of,
                "driver shader cache: the driver has lost the pipelines it was given in earlier runs twice, with \
                 its store not emptied in between (its cache is full, or off), it gets no more. A larger Shader Cache Size \
                 in the driver's settings can help; empty the driver's store in the launcher afterwards, or delete {}, to \
                 have them created again",
                place.path.display()
            );
        }
        Verdict::Fill => fill(place, &rest),
        Verdict::Again => {
            tracing::info!(
                given = timed_of,
                emptied = place.emptied,
                "driver shader cache: the driver no longer has the pipelines it was given in an earlier run, it gets \
                 them all once more"
            );
            rest.append(&mut given);
            rest.sort_unstable_by_key(|(key, _)| *key);
            fill(place, &rest);
        }
    }
}

/// Whether the driver is without the pipelines of `list`, by a sample; `None`
/// if the run ends meanwhile or too few could be timed to tell.
fn without(list: &[(Key, Arc<Pending>)]) -> Option<bool> {
    let offset = std::hash::RandomState::new().hash_one(list.len()) as usize;
    let target = list.len().min(SAMPLE);
    let [mut begun, mut taken, mut slow] = [0; 3];
    let mut seen = BTreeSet::new();
    // More than one round, in place of those the title has made or asked for.
    for at in (0..SAMPLE_ROUNDS).flat_map(|round| sampled(list.len(), offset.wrapping_add(round))) {
        if begun == target {
            break;
        }
        if !seen.insert(at) {
            continue;
        }
        match created(0, &list[at].1)? {
            DriverCreation::VerifiedSuccess(driver) => {
                begun += 1;
                taken += usize::from(driver.is_some());
                slow += usize::from(driver.is_some_and(|driver| driver >= SLOW));
            }
            DriverCreation::Failed => begun += 1,
            DriverCreation::AlreadyCreated | DriverCreation::Asked | DriverCreation::Retry | DriverCreation::Excluded => {}
        }
    }
    tracing::info!(
        timed = taken,
        slow,
        slow_from_ms = SLOW.as_millis() as u64,
        of = list.len(),
        "driver shader cache: a sample of the pipelines passed over at the start was created from their blobs"
    );
    judged(target, taken, slow)
}

/// Whether the driver is without them, by `slow` of `taken` timed pipelines.
/// `None` if fewer than half of the `target` could be timed: nothing timed must
/// not count as a driver that has them.
fn judged(target: usize, taken: usize, slow: usize) -> Option<bool> {
    (taken > 0 && taken * 2 >= target).then(|| cold(taken, slow))
}

/// Whether a worker of the given index may start a refill creation now.
pub(super) enum WorkerAdmission {
    Run,
    Pause,
    Retire,
}

/// A menu worker that wakes in play may no longer fit the narrower play lane,
/// even if some background work is admitted. Recheck before every attempt.
pub(super) fn worker_admission(index: usize, now: &Now) -> WorkerAdmission {
    if index < threads(now) {
        WorkerAdmission::Run
    } else if index > 0 && now.stage == Stage::Play && index >= threads_in_play(now.workers) {
        WorkerAdmission::Retire
    } else {
        WorkerAdmission::Pause
    }
}

/// Creates `pipeline` for the driver as soon as the title leaves room for it;
/// `None` if the run ends before.
fn created(index: usize, pipeline: &Pending) -> Option<DriverCreation> {
    loop {
        match worker_admission(index, &make::refill_now()) {
            WorkerAdmission::Run => {}
            WorkerAdmission::Pause => {
                if !waited(PAUSE) {
                    return None;
                }
                continue;
            }
            WorkerAdmission::Retire => return None,
        }
        if stopped() {
            return None;
        }
        match pipeline.create_for_driver(index) {
            DriverCreation::Retry => {
                if !waited(PAUSE) {
                    return None;
                }
            }
            // With the card gone everything fails, and nothing is known of it.
            DriverCreation::Failed if stopped() => return None,
            created => return Some(created),
        }
    }
}

/// Whether nothing more is to be begun: the run ends, or the card is gone and
/// every creation fails, which must not count as done.
fn stopped() -> bool {
    if !STOP.load(Relaxed) && crate::host::device_removed() {
        STOP.store(true, Relaxed);
    }
    STOP.load(Relaxed)
}

/// What the threads of [`fill`] share.
struct Fill<'a, T> {
    place: &'a Place,
    list: &'a [(Key, T)],
    next: AtomicUsize,
    marks: Mutex<Marks>,
    scope: fn(&T, &mut blake3::Hasher),
    /// Those that could not be created ([`MOST_FAILED`]).
    failed: AtomicUsize,
}

/// Creates `list`, what the record at the start does not name.
fn fill(place: &Place, list: &[(Key, Arc<Pending>)]) {
    let began = Instant::now();
    if !matches!(place.at_start, Some(Record::Filling | Record::Pending)) {
        place.save(Record::Pending, &[]);
    }
    // As many as the menu may get; those too many in play leave then.
    let count = threads(&Now { stage: Stage::Menu, title_waits: false, short_of_memory: false, ..make::refill_now() });
    tracing::info!(
        pipelines = list.len(),
        threads_at_menu = count,
        "driver shader cache: the driver is without this folder's pipelines (larp was moved, or its cache copied or \
         cleaned); they are created in the background, play can start meanwhile (LARP_DRIVER_CACHE_FILL=0 to disable)"
    );
    OF.store(list.len() as u64, Relaxed);
    let fill = Fill::new(place, list, began, |pending, hash| pending.refill_hash(hash));
    std::thread::scope(|scope| {
        for index in 1..count {
            let fill = &fill;
            let spawned = builder(index).spawn_scoped(scope, move || {
                make::set_own_thread_priority(false);
                fill.work(index);
            });
            if let Err(e) = spawned {
                tracing::debug!(error = %e, index, "driver shader cache: fewer threads");
                break;
            }
        }
        fill.work(0);
    });
    let done = DONE.load(Relaxed);
    // The last ones too are recorded only when they have settled.
    let settled = waited(SETTLE);
    if settled && fill.whole() {
        place.save(Record::Whole { seen: false }, &[]);
        tracing::info!(
            pipelines = done,
            secs = began.elapsed().as_secs(),
            "driver shader cache: the driver was given every pipeline for this folder"
        );
    } else {
        if settled {
            fill.save_part();
        }
        tracing::info!(
            pipelines = done,
            failed = fill.failed.load(Relaxed),
            of = list.len(),
            "driver shader cache: this run ends the work before the driver was given them all, the next one goes on"
        );
    }
}

impl Fill<'_, Arc<Pending>> {
    fn work(&self, index: usize) {
        /// Pipelines after which the translations' code is let go again
        /// (`super::evict_dxil`), as after the warm-up.
        const EVICT_EVERY: u64 = 1024;
        loop {
            if stopped() || self.failed.load(Relaxed) >= MOST_FAILED {
                return;
            }
            match worker_admission(index, &make::refill_now()) {
                WorkerAdmission::Run => {}
                WorkerAdmission::Pause => {
                    std::thread::sleep(PAUSE);
                    continue;
                }
                WorkerAdmission::Retire => return,
            }
            let at = self.next.fetch_add(1, Relaxed);
            let Some((_, pipeline)) = self.list.get(at) else { return };
            let Some(mut made) = created(index, pipeline) else { return };
            for _ in 0..ASKED_FOR {
                if made != DriverCreation::Asked {
                    break;
                }
                if !waited(PAUSE) {
                    return;
                }
                let Some(now) = created(index, pipeline) else { return };
                made = now;
            }
            if !self.took(at, made, Instant::now()) {
                continue;
            }
            if DONE.fetch_add(1, Relaxed) % EVICT_EVERY == EVICT_EVERY - 1 {
                super::evict_dxil();
            }
        }
    }
}

impl<'a, T> Fill<'a, T> {
    fn new(place: &'a Place, list: &'a [(Key, T)], now: Instant, scope: fn(&T, &mut blake3::Hasher)) -> Self {
        Self {
            place,
            list,
            next: AtomicUsize::new(0),
            marks: Mutex::new(Marks::new(place.given.clone(), now)),
            scope,
            failed: AtomicUsize::new(0),
        }
    }

    fn marks(&self) -> std::sync::MutexGuard<'_, Marks> {
        self.marks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether pipeline `at` counts as given to the driver, by what became of it. One
    /// that failed, or that a draw asked for and that was not seen made, does not: the
    /// record does not name it, and the next start creates it.
    fn took(&self, at: usize, made: DriverCreation, now: Instant) -> bool {
        match made {
            DriverCreation::AlreadyCreated | DriverCreation::VerifiedSuccess(_) => {}
            // A listed shader can account for many keys. Skipping them says
            // nothing about whether the driver can create the next one.
            DriverCreation::Asked | DriverCreation::Retry | DriverCreation::Excluded => return false,
            DriverCreation::Failed => {
                if self.failed.fetch_add(1, Relaxed) == 0 {
                    let key: String = self.list[at].0.iter().map(|byte| format!("{byte:02x}")).collect();
                    tracing::warn!(
                        pipeline = %key,
                        "driver shader cache: a pipeline could not be created, the next start tries it again (said \
                         once; the number is in the last line)"
                    );
                }
                return false;
            }
        }
        let one = proof(&self.list[at], self.scope);
        let mut marks = self.marks();
        marks.given.push(one);
        // Under the lock, so that the records are written in their order.
        if let Some(given) = marks.claim(now) {
            self.place.save(Record::Filling, given);
        }
        true
    }

    /// Records everything done, once it has settled, if that is more than at the start.
    fn save_part(&self) {
        let marks = self.marks();
        if marks.given.len() > self.place.given.len() {
            self.place.save(Record::Filling, &marks.given);
        }
    }

    /// Whether the driver was given every one of the list.
    fn whole(&self) -> bool {
        self.marks().given.len() == self.place.given.len() + self.list.len()
    }
}

/// How many pipelines were created here, and of how many, while the title is at
/// its menu: the only place where the player may want to wait for them.
pub(super) fn shown() -> Option<(u64, u64)> {
    let (done, of) = (DONE.load(Relaxed), OF.load(Relaxed));
    (done < of && RUNNING.load(Relaxed) && make::refill_now().stage == Stage::Menu).then_some((done, of))
}

/// At the end of the run: nothing more is begun, and those in the driver now are
/// waited for, up to 2 s.
pub(super) fn end() {
    STOP.store(true, Relaxed);
    let began = Instant::now();
    while RUNNING.load(Relaxed) && began.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests;
