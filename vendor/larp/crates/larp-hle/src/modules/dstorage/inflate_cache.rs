//! Short-lived working set for ordinary zlib requests.
//!
//! Changing the camera or streaming nearby cells can repeatedly request the
//! same compressed zlib blocks, even when the archive bytes are already in the
//! OS page cache. Probe this 16-sharded second-chance (Clock) RAM cache before
//! touching disk, the persistent store, or zlib-rs.
//!
//! Adapted from vodka-continued (`dstorage/inflate_cache.rs`), preserving
//! `larp`'s existing `ScratchBuf`, `past_cache`, `io_tally`, and
//! uncached-retry decode path.

use super::{HRESULT, Instance, File, MEMORY_SOURCE, Request, ZLIB};
use std::cell::RefCell;
use std::collections::hash_map::Entry as MapEntry;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

const SHARDS: usize = 16;
const MIB: usize = 1 << 20;
const MAX_ENTRIES: usize = 4096;
const MIN_RECORD_BYTES: u32 = 4096;
const MAX_RECORD_BYTES: usize = 4 * MIB;

/// Maximum evicted output bytes retained per worker for reuse: avoids fresh
/// page faults when a full cache evicts about as fast as it admits.
const SPARE_BYTES: usize = MIB;
const SPARE_COUNT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Source {
    File {
        generation: u64,
        offset: u64,
        bytes: u32,
    },
    Memory([u8; 32]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    source: Source,
    size: u32,
}

#[derive(Default)]
struct Shard {
    used: usize,
    /// Which bit marks a cold entry. Flipped in O(1) when every entry is hot.
    cold: bool,
    referenced: usize,
    order: VecDeque<Key>,
    data: HashMap<Key, (Arc<Vec<u8>>, bool)>,
}

impl Shard {
    fn get(&mut self, key: &Key) -> Option<Arc<Vec<u8>>> {
        let (value, used) = self.data.get_mut(key)?;
        if *used == self.cold {
            *used = !self.cold;
            self.referenced += 1;
        }
        Some(value.clone())
    }

    /// Second-chance eviction so repeated camera-pan assets survive a scan of
    /// unrelated one-shot world blocks. Evicted buffers are pushed to
    /// `retired` without growing it under the lock and dropped after unlock.
    fn insert(
        &mut self,
        key: Key,
        value: Arc<Vec<u8>>,
        budget: usize,
        retired: &mut Vec<Arc<Vec<u8>>>,
    ) {
        let cost = value.capacity();
        if cost > budget || self.data.contains_key(&key) {
            return;
        }
        while self.used + cost > budget || self.order.len() >= MAX_ENTRIES {
            // A full second-chance pass clears every reference and leaves the
            // queue in the same order. Flip the cold polarity in one step.
            if self.referenced == self.order.len() {
                self.cold = !self.cold;
                self.referenced = 0;
            }
            let Some(old) = self.order.pop_front() else {
                return;
            };
            if let MapEntry::Occupied(mut entry) = self.data.entry(old) {
                if entry.get().1 != self.cold {
                    entry.get_mut().1 = self.cold;
                    self.referenced -= 1;
                    self.order.push_back(old);
                    continue;
                }
                let (old, _) = entry.remove();
                self.used -= old.capacity();
                if retired.len() < retired.capacity() {
                    retired.push(old);
                }
            }
        }
        self.order.push_back(key);
        self.used += cost;
        self.data.insert(key, (value, self.cold));
    }
}

struct Spares {
    idle: VecDeque<Vec<u8>>,
    bytes: usize,
}

impl Spares {
    const fn new() -> Self {
        Self {
            idle: VecDeque::new(),
            bytes: 0,
        }
    }

    /// Returns the smallest buffer that fits `size` with at most 1/8 slack.
    /// The returned buffer is cleared so old bytes are never exposed.
    fn take(&mut self, size: usize) -> Option<Vec<u8>> {
        let data = if self.idle.front()?.capacity() == size {
            self.idle.pop_front()?
        } else {
            let max = size.saturating_add(size / 8);
            let (i, _) = self
                .idle
                .iter()
                .enumerate()
                .filter(|(_, data)| (size..=max).contains(&data.capacity()))
                .min_by_key(|(_, data)| data.capacity())?;
            self.idle.remove(i)?
        };
        self.bytes -= data.capacity();
        Some(data)
    }

    /// Retains `data` (if within bounds), evicting oldest buffers first.
    fn put(&mut self, mut data: Vec<u8>) {
        let capacity = data.capacity();
        if !(1..=SPARE_BYTES).contains(&capacity) {
            return;
        }
        while self.bytes + capacity > SPARE_BYTES || self.idle.len() == SPARE_COUNT {
            let Some(oldest) = self.idle.pop_front() else {
                break;
            };
            self.bytes -= oldest.capacity();
        }
        data.clear();
        self.bytes += capacity;
        self.idle.push_back(data);
    }
}

static RELEASES: AtomicU64 = AtomicU64::new(0);
static UNDER_PRESSURE: AtomicBool = AtomicBool::new(false);
static WORKER_SPARES: Mutex<Vec<Weak<Mutex<Spares>>>> = Mutex::new(Vec::new());
static CACHE: OnceLock<[Mutex<Shard>; SHARDS]> = OnceLock::new();

#[allow(dead_code)]
pub(super) fn under_pressure() -> bool {
    UNDER_PRESSURE.load(Relaxed)
}

#[allow(dead_code)]
pub(super) fn set_pressure(low: bool) {
    UNDER_PRESSURE.store(low, Relaxed);
}

thread_local! {
    static RETIRED: RefCell<Vec<Arc<Vec<u8>>>> = const { RefCell::new(Vec::new()) };
    static SPARES: Arc<Mutex<Spares>> = {
        let spares = Arc::new(Mutex::new(Spares::new()));
        let mut workers = WORKER_SPARES.lock().unwrap_or_else(|e| e.into_inner());
        workers.retain(|worker| worker.strong_count() != 0);
        workers.push(Arc::downgrade(&spares));
        spares
    };
}

fn lock_spares(spares: &Mutex<Spares>) -> MutexGuard<'_, Spares> {
    spares.lock().unwrap_or_else(|e| e.into_inner())
}

fn take_spare(size: usize, limit: usize) -> Option<Vec<u8>> {
    let data = SPARES.with(|spares| lock_spares(spares).take(size))?;
    // Never spend a buffer the shard would reject for its slack.
    (data.capacity() <= limit).then_some(data)
}

fn keep_spares(releases: u64, buffers: impl Iterator<Item = Vec<u8>>) {
    SPARES.with(|spares| {
        let mut spares = lock_spares(spares);
        if RELEASES.load(Relaxed) == releases && !UNDER_PRESSURE.load(Relaxed) {
            buffers.for_each(|data| spares.put(data));
        }
    });
}

fn insert_and_collect(
    releases: u64,
    bucket: &Mutex<Shard>,
    key: Key,
    decoded: &Arc<Vec<u8>>,
    limit: usize,
    retired: &mut Vec<Arc<Vec<u8>>>,
) {
    debug_assert!(retired.is_empty());
    if retired.try_reserve_exact(MAX_ENTRIES).is_err() {
        return;
    }
    let mut shard = bucket.lock().unwrap_or_else(|e| e.into_inner());
    // A release that already drained this shard precedes our lock. One
    // that has yet to drain it must take the same lock after us.
    if releases == RELEASES.load(Relaxed) && !UNDER_PRESSURE.load(Relaxed) {
        shard.insert(key, decoded.clone(), limit, retired);
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static INFLATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REFUSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn reserve_output(data: &mut Vec<u8>, size: usize) -> Result<(), std::collections::TryReserveError> {
    #[cfg(test)]
    if REFUSE.get() {
        return data.try_reserve_exact(usize::MAX);
    }
    data.try_reserve_exact(size)
}

fn allocate_output(
    size: usize,
    mut reserve: impl FnMut(&mut Vec<u8>, usize) -> Result<(), std::collections::TryReserveError>,
    release: impl FnOnce(),
) -> Result<Vec<u8>, ()> {
    let mut data = Vec::new();
    if reserve(&mut data, size).is_err() {
        release();
        reserve(&mut data, size).map_err(|_| ())?;
    }
    Ok(data)
}

fn budget_mb(raw: Option<&std::ffi::OsStr>) -> usize {
    larp_core::switch::number_in::<usize>("LARP_INFLATE_CACHE_MB", raw).unwrap_or(0).min(2048)
}

fn budget() -> usize {
    static BYTES: OnceLock<usize> = OnceLock::new();
    *BYTES.get_or_init(|| {
        let mb = budget_mb(std::env::var_os("LARP_INFLATE_CACHE_MB").as_deref());
        mb * MIB / SHARDS
    })
}

/// Drops all cached decoded blocks and worker spares. In-flight readers keep
/// their `Arc` clones alive. Each shard is dropped outside its lock.
#[cold]
pub(super) fn release_decoded() {
    RELEASES.fetch_add(1, Relaxed);
    let workers: Vec<_> = {
        let mut list = WORKER_SPARES.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|worker| worker.strong_count() != 0);
        list.iter().filter_map(Weak::upgrade).collect()
    };
    for spares in workers {
        let old = std::mem::replace(&mut *lock_spares(&spares), Spares::new());
        drop(old);
    }
    if let Some(shards) = CACHE.get() {
        for shard in shards {
            let mut guard = shard.lock().unwrap_or_else(|e| e.into_inner());
            let old = std::mem::take(&mut *guard);
            drop(guard);
            drop(old);
        }
    }
}

fn shard_for(key: &Key) -> &'static Mutex<Shard> {
    let shards = CACHE.get_or_init(|| std::array::from_fn(|_| Mutex::default()));
    let seed = match key.source {
        Source::File {
            generation, offset, ..
        } => offset ^ generation.wrapping_mul(0x9e3779b97f4a7c15),
        Source::Memory(bytes) => u64::from_le_bytes(bytes[..8].try_into().unwrap()),
    };
    &shards[(seed.wrapping_mul(0x9e3779b97f4a7c15) >> 60) as usize]
}

fn count(hit: bool, size: usize, memory: bool) {
    static REPORT: OnceLock<bool> = OnceLock::new();
    if !*REPORT.get_or_init(|| larp_core::switch::asked("LARP_INFLATE_STATS") == Some(true)) {
        return;
    }
    static REQUESTS: AtomicU64 = AtomicU64::new(0);
    static MEMORY: AtomicU64 = AtomicU64::new(0);
    static HITS: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    if hit {
        HITS.fetch_add(1, Relaxed);
        BYTES.fetch_add(size as u64, Relaxed);
    }
    if memory {
        MEMORY.fetch_add(1, Relaxed);
    }
    let requests = REQUESTS.fetch_add(1, Relaxed) + 1;
    if requests % 1024 == 0 {
        tracing::info!(
            requests,
            memory = MEMORY.load(Relaxed),
            hits = HITS.load(Relaxed),
            reused_mb = BYTES.load(Relaxed) >> 20,
            "dstorage: zlib reuse"
        );
    }
}

pub(super) enum Lookup {
    Hit(Arc<Vec<u8>>),
    Miss(Miss),
    Direct,
}

pub(super) struct Miss {
    releases: u64,
    key: Key,
    limit: usize,
}

/// Probes the RAM working set for an ordinary zlib request (no BCPack).
///
/// File sources use a monotonic per-open generation so closing and reopening
/// the same path or reusing the same object address never aliases. Memory
/// sources are hashed with BLAKE3 because the title may overwrite them between
/// requests.
pub(super) fn lookup(request: &Request) -> Lookup {
    let (limit, checking) = lookup_policy(super::store::check());
    lookup_with_limit(request, limit, checking, count)
}

fn lookup_policy(checking: bool) -> (usize, bool) {
    // The fixtures that force cache misses and hits also need a fixed
    // verification mode, even in a shell set up to check the disk store.
    #[cfg(test)]
    let (limit, checking) = tests::LIMIT.get().map_or_else(|| (budget(), checking), |n| (n, false));
    #[cfg(not(test))]
    let limit = budget();
    (if under_pressure() { 0 } else { limit }, checking)
}

fn lookup_with_limit(
    request: &Request,
    limit: usize,
    checking: bool,
    count: impl FnOnce(bool, usize, bool),
) -> Lookup {
    if limit == 0 || checking {
        return Lookup::Direct;
    }
    let releases = RELEASES.load(Relaxed);
    if request.options != ZLIB && request.options != (ZLIB | MEMORY_SOURCE) {
        return Lookup::Direct;
    }
    let size = request.destination_size;
    if size < MIN_RECORD_BYTES
        || size as usize > MAX_RECORD_BYTES
        || size as usize > limit
        || request.source_size == 0
        || request.source.is_null()
    {
        return Lookup::Direct;
    }
    let memory = request.options & MEMORY_SOURCE != 0;
    let source = if memory {
        // SAFETY: request validation and lifetime match read_source.
        let bytes = unsafe {
            std::slice::from_raw_parts(request.source.cast::<u8>(), request.source_size as usize)
        };
        Source::Memory(*blake3::hash(bytes).as_bytes())
    } else {
        // SAFETY: queued file requests keep the file handle alive until done.
        let file = unsafe { &*request.source.cast::<Instance<File>>() };
        Source::File {
            generation: file.state.generation,
            offset: request.offset,
            bytes: request.source_size,
        }
    };
    let key = Key { source, size };
    let bucket = shard_for(&key);
    let hit = bucket.lock().unwrap_or_else(|e| e.into_inner()).get(&key);
    // Valid streams can end short of the requested destination.
    count(hit.is_some(), hit.as_ref().map_or(0, |bytes| bytes.len()), memory);
    match hit {
        Some(data) => Lookup::Hit(data),
        None => Lookup::Miss(Miss { key, limit, releases }),
    }
}

impl Miss {
    /// Promotes a verified persistent-store hit into the RAM working set.
    pub(super) fn remember_stored(&self, bytes: &[u8]) {
        let size = self.key.size as usize;
        if bytes.len() > size || UNDER_PRESSURE.load(Relaxed) {
            return;
        }
        let mut data = take_spare(size, self.limit).unwrap_or_default();
        if data.try_reserve_exact(size).is_err() {
            return;
        }
        data.extend_from_slice(bytes);
        self.remember(data);
    }

    /// No buffer leaves both inflate attempts to the normal destination path.
    /// A bad stream leaves just the uncached retry.
    pub(super) fn decode(&self, source: &[u8]) -> Result<Option<Arc<Vec<u8>>>, HRESULT> {
        let size = self.key.size as usize;
        let mut data = match take_spare(size, self.limit) {
            Some(data) => data,
            None => match allocate_output(size, reserve_output, release_decoded) {
                Ok(data) => data,
                Err(()) => return Ok(None),
            },
        };
        data.resize(size, 0);
        match super::inflate(source, &mut data) {
            Ok(written) => {
                data.truncate(written);
                Ok(Some(self.remember(data)))
            }
            Err(first) => {
                keep_spares(self.releases, std::iter::once(data));
                Err(first)
            }
        }
    }

    fn remember(&self, data: Vec<u8>) -> Arc<Vec<u8>> {
        let decoded = Arc::new(data);
        RETIRED.with_borrow_mut(|retired| {
            insert_and_collect(self.releases, shard_for(&self.key), self.key, &decoded, self.limit, retired);
            keep_spares(self.releases, retired.drain(..).filter_map(Arc::into_inner));
        });
        decoded
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::Mutex as StdMutex;

    thread_local! {
        pub(super) static LIMIT: Cell<Option<usize>> = const { Cell::new(None) };
    }

    static TEST_LOCK: StdMutex<()> = StdMutex::new(());

    fn key(offset: u64, size: u32) -> Key {
        Key {
            source: Source::File {
                generation: 42,
                offset,
                bytes: 128,
            },
            size,
        }
    }

    fn buf(len: usize, fill: u8) -> Arc<Vec<u8>> {
        let mut v = Vec::new();
        v.try_reserve_exact(len).unwrap();
        v.resize(len, fill);
        Arc::new(v)
    }

    #[test]
    fn forced_cache_fixtures_are_independent_of_store_verification() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        LIMIT.set(Some(4096));
        let forced = lookup_policy(true);
        LIMIT.set(None);
        assert_eq!(forced, (4096, false));
        assert!(lookup_policy(true).1);
        assert!(!lookup_policy(false).1);
    }

    #[test]
    fn only_a_positive_budget_enables_retention() {
        assert_eq!(budget_mb(None), 0);
        for (raw, mb) in [(" 0 ", 0), ("\"0\"", 0), (" ", 0), (" 32 ", 32), ("4096", 2048)] {
            assert_eq!(budget_mb(Some(raw.as_ref())), mb);
        }
    }

    #[test]
    fn clock_evicts_cold_entries_before_hot_entries() {
        let mut shard = Shard::default();
        let mut retired = Vec::with_capacity(8);
        let k1 = key(1, 100);
        let k2 = key(2, 100);
        let k3 = key(3, 100);
        shard.insert(k1, buf(100, 1), 200, &mut retired);
        shard.insert(k2, buf(100, 2), 200, &mut retired);
        // Mark k1 hot.
        assert_eq!(shard.get(&k1).unwrap()[0], 1);
        // Insert k3: k2 (cold) must be evicted, k1 (hot) stays.
        shard.insert(k3, buf(100, 3), 200, &mut retired);
        assert!(shard.get(&k1).is_some());
        assert!(shard.get(&k2).is_none());
        assert_eq!(shard.get(&k3).unwrap()[0], 3);
        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0][0], 2);
    }

    #[test]
    fn clock_flips_when_all_entries_are_hot() {
        let mut shard = Shard::default();
        let mut retired = Vec::with_capacity(8);
        let k1 = key(1, 100);
        let k2 = key(2, 100);
        let k3 = key(3, 100);
        shard.insert(k1, buf(100, 1), 200, &mut retired);
        shard.insert(k2, buf(100, 2), 200, &mut retired);
        assert!(shard.get(&k1).is_some());
        assert!(shard.get(&k2).is_some());
        assert_eq!(shard.referenced, 2);
        // Every entry is hot; polarity flips in one step and k1 (oldest) exits.
        shard.insert(k3, buf(100, 3), 200, &mut retired);
        assert!(shard.get(&k1).is_none());
        assert!(shard.get(&k2).is_some());
        assert!(shard.get(&k3).is_some());
    }

    #[test]
    fn spares_match_slack_limit_and_clear_contents() {
        let mut spares = Spares::new();
        let mut big = Vec::new();
        big.try_reserve_exact(4096).unwrap();
        big.resize(4096, 0xAB);
        spares.put(big);
        // Too much slack (> 1/8).
        assert!(spares.take(3000).is_none());
        // Within 1/8 slack and cleared.
        let reused = spares.take(3800).unwrap();
        assert!(reused.is_empty());
        assert_eq!(reused.capacity(), 4096);
    }

    #[test]
    fn oom_allocator_releases_once_and_retries() {
        let mut attempts = 0usize;
        let mut released = 0usize;
        let out = allocate_output(
            4096,
            |v, len| {
                attempts += 1;
                if attempts == 1 {
                    let _ = v.try_reserve_exact(usize::MAX);
                    v.try_reserve_exact(usize::MAX)
                } else {
                    v.try_reserve_exact(len)
                }
            },
            || released += 1,
        )
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(released, 1);
        assert!(out.capacity() >= 4096);
    }

    #[test]
    fn memory_requests_hash_content_and_reuse_cached_bytes() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_pressure(false);
        release_decoded();

        let payload = vec![0x5Au8; 8192];
        let mut compressed = vec![0u8; 4096];
        let (out, err) = zlib_rs::compress_slice(
            &mut compressed,
            &payload,
            zlib_rs::DeflateConfig::default(),
        );
        assert_eq!(err, zlib_rs::ReturnCode::Ok);
        let written = out.len();
        compressed.truncate(written);

        let mut req = Request {
            options: ZLIB | MEMORY_SOURCE,
            destination: std::ptr::null_mut(),
            _page_offset: 0,
            destination_size: payload.len() as u32,
            source: compressed.as_ptr().cast(),
            offset: 0,
            source_size: compressed.len() as u32,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };

        LIMIT.set(Some(64 * 1024));
        let Lookup::Miss(miss) = lookup(&req) else {
            panic!("expected initial miss");
        };
        release_decoded();
        miss.remember_stored(&payload);
        assert!(matches!(lookup(&req), Lookup::Miss(_)), "late store promotion");
        let stale = miss.decode(&compressed).unwrap().unwrap();
        assert_eq!(stale.as_slice(), payload.as_slice());
        let Lookup::Miss(miss) = lookup(&req) else {
            panic!("pre-release inflate repopulated the cache");
        };
        assert!(matches!(lookup_with_limit(&req, 64 * 1024, true, count), Lookup::Direct));
        let decoded = miss.decode(&compressed).unwrap().unwrap();
        assert_eq!(decoded.as_slice(), payload.as_slice());

        let Lookup::Hit(hit) = lookup(&req) else {
            panic!("expected cache hit");
        };
        assert_eq!(hit.as_slice(), payload.as_slice());
        assert!(matches!(lookup_with_limit(&req, 64 * 1024, true, count), Lookup::Direct));

        // Overwriting the memory source must produce a different key (miss).
        let mut other = compressed.clone();
        other[0] ^= 0x01;
        req.source = other.as_ptr().cast_mut().cast();
        assert!(matches!(lookup(&req), Lookup::Miss(_)));

        // Non-ZLIB and oversized requests bypass the cache.
        req.options = MEMORY_SOURCE;
        assert!(matches!(lookup(&req), Lookup::Direct));

        // Pressure prevents admissions and release clears existing entries.
        set_pressure(true);
        req.source = compressed.as_ptr().cast_mut().cast();
        req.options = ZLIB | MEMORY_SOURCE;
        assert!(matches!(lookup(&req), Lookup::Direct));
        release_decoded();
        set_pressure(false);
        assert!(matches!(lookup(&req), Lookup::Miss(_)));
        LIMIT.set(None);
    }

    #[test]
    fn cache_refusal_preserves_one_direct_inflate_and_corruption_gets_one_retry() {
        use super::super::{Destination, execute, INVALID_DATA};
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        release_decoded();
        LIMIT.set(Some(64 * 1024));
        let payload = [0x57u8; 4096];
        let mut compressed = [0u8; 4096];
        let (stream, status) = zlib_rs::compress_slice(
            &mut compressed, &payload, zlib_rs::DeflateConfig::default(),
        );
        assert_eq!(status, zlib_rs::ReturnCode::Ok);
        let mut out = [0xABu8; 4096];
        let mut req = Request {
            options: ZLIB | MEMORY_SOURCE, destination: out.as_mut_ptr().cast(),
            _page_offset: 0, destination_size: out.len() as u32, source: stream.as_ptr().cast(),
            offset: 0, source_size: stream.len() as u32, intermediate_size: 0, tag: 0,
            name: std::ptr::null(),
        };
        let start = RELEASES.load(Relaxed);
        REFUSE.set(true);
        INFLATES.set(0);
        let result = execute(&req, Some(&Destination::Title));
        REFUSE.set(false);
        assert!(result.is_ok());
        assert_eq!(RELEASES.load(Relaxed), start.wrapping_add(1));
        assert_eq!(INFLATES.get(), 1);
        assert_eq!(out, payload);
        assert!(matches!(lookup(&req), Lookup::Miss(_)));

        let bad = [0u8; 16];
        req.source = bad.as_ptr().cast();
        req.source_size = bad.len() as u32;
        INFLATES.set(0);
        assert_eq!(execute(&req, Some(&Destination::Title)).err(), Some(INVALID_DATA));
        assert_eq!(INFLATES.get(), 2);
        assert!(matches!(lookup(&req), Lookup::Miss(_)));
        LIMIT.set(None);
    }

    #[test]
    fn a_short_cache_hit_counts_only_the_bytes_reused() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        release_decoded();
        let payload = [0x51; 17];
        let mut encoded = [0; 128];
        let (stream, status) = zlib_rs::compress_slice(
            &mut encoded, &payload, zlib_rs::DeflateConfig::default(),
        );
        assert_eq!(status, zlib_rs::ReturnCode::Ok);
        let req = Request {
            options: ZLIB | MEMORY_SOURCE, destination: std::ptr::null_mut(),
            _page_offset: 0, destination_size: 4096, source: stream.as_ptr().cast(),
            offset: 0, source_size: stream.len() as u32, intermediate_size: 0, tag: 0,
            name: std::ptr::null(),
        };
        let Lookup::Miss(miss) = lookup_with_limit(&req, 4096, false, count) else {
            panic!("expected a cold zlib block");
        };
        miss.decode(stream).unwrap().unwrap();
        let mut observed = None;
        let lookup = lookup_with_limit(&req, 4096, false, |hit, bytes, memory| {
            observed = Some((hit, bytes, memory));
        });
        assert!(matches!(lookup, Lookup::Hit(data) if data.as_slice() == payload));
        assert_eq!(observed, Some((true, 17, true)));
    }

    #[test]
    fn pressure_blocks_late_spare_retention() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_pressure(false);
        release_decoded();
        let before = RELEASES.load(Relaxed);
        let mut v = Vec::new();
        v.try_reserve_exact(4096).unwrap();
        release_decoded();
        keep_spares(before, std::iter::once(v));
        assert!(take_spare(4096, 64 * 1024).is_none());
    }
}
