//! Asynchronous paging for committed read-only textures via
//! `ID3D12Device3::EnqueueMakeResident`.
//!
//! Creates eligible committed read-only textures with
//! `D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT` and asks for their memory without
//! waiting for it. Until a request is done:
//!
//! - it keeps a reference to its texture (let go of from `host::sweep`);
//! - a queue is told to wait for it before the next lists it runs
//!   ([`wait_before_execute`]);
//! - a view of the texture is not written into a descriptor slot
//!   ([`settle`]): lists sent before the request read slots too, and no wait
//!   on a queue stands in front of those.
//!
//! D3D12 orders signals by enqueue order. Threads can reserve values before
//! enqueueing and publish requests afterwards in a different order. A separate
//! fence per open request keeps a later value from satisfying an earlier wait.
//!
//! Where the device refuses, the texture is made resident at its creation, as
//! without this module: from then on where the refusal is one that stays, for
//! [`PAUSE_MS`] where memory was short.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows::Win32::Foundation::{E_OUTOFMEMORY, HANDLE};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FENCE_FLAG_NONE, D3D12_RESIDENCY_FLAG_NONE, ID3D12CommandQueue, ID3D12Device,
    ID3D12Device3, ID3D12Fence, ID3D12Pageable, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_DRIVER_INTERNAL_ERROR,
};
use windows::Win32::System::Threading::CreateEventW;
use windows::core::{HRESULT, Interface};

/// The queues that run lists with textures in them, as [`wait_before_execute`]
/// tells them apart. The dedicated copy queue copies buffers only and never
/// reads these textures.
pub(crate) const QUEUE_GRAPHICS: usize = 0;
pub(crate) const QUEUE_COMPUTE: usize = 1;

/// How long textures are made resident at their creation after memory was
/// short: a full card gets no second creation per texture meanwhile.
const PAUSE_MS: u64 = 5_000;

/// Most fences kept for later requests.
const MOST_FREE: usize = 64;

/// Keep synchronous creation until paging waits have been measured near the memory budget.
/// Remove once multi-vendor Windows/Linux soak runs confirm no regressions.
fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| enabled_for(
        larp_core::switch::asked("LARP_ASYNC_RESIDENCY"),
        larp_core::switch::asked("LARP_NIGHTDRIVE_ASYNC_TEXTURE_RESIDENCY"),
        crate::host::on_wine(),
    ))
}

// Keep saved Night Drive profiles on the native-Windows route they selected.
// An explicit runtime choice takes precedence over the compatibility alias.
fn enabled_for(runtime: Option<bool>, legacy: Option<bool>, wine: bool) -> bool {
    runtime.unwrap_or_else(|| legacy.unwrap_or(false) && !wine)
}

#[cfg(test)]
mod nightdrive_alias_tests {
    use super::enabled_for;
    #[test]
    fn saved_choice_and_explicit_override_remain_distinct() {
        assert!(!enabled_for(None, None, false));
        assert!(enabled_for(None, Some(true), false));
        assert!(!enabled_for(None, Some(true), true));
        assert!(!enabled_for(Some(false), Some(true), false));
        assert!(enabled_for(Some(true), Some(false), true));
    }
}

/// Whether a committed texture with D3D12 `flags` is eligible for async
/// residency: read-only textures only (no RT, DSV, or UAV flags).
#[inline]
const fn eligible_texture_flags(flags: u32) -> bool {
    crate::residency::for_texture_flags(flags).is_none()
}

/// Where a request stands, by its fence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Progress {
    Open,
    Done,
    /// The device is gone (its fences read `u64::MAX`). Nothing here waits or
    /// reports: whoever signals or waits next names the removal.
    Lost,
}

fn progress(completed: u64, value: u64) -> Progress {
    match completed {
        u64::MAX => Progress::Lost,
        c if c >= value => Progress::Done,
        _ => Progress::Open,
    }
}

fn progress_of(fence: &ID3D12Fence, value: u64) -> Progress {
    // SAFETY: a query of a live fence.
    progress(unsafe { fence.GetCompletedValue() }, value)
}

/// What a refusal says about the textures after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// Memory is short now.
    Memory,
    /// The device is gone.
    Lost,
    /// The device or the driver does not do this.
    Lasting,
}

fn refusal(code: HRESULT) -> Refusal {
    match code {
        E_OUTOFMEMORY => Refusal::Memory,
        DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_HUNG | DXGI_ERROR_DEVICE_RESET | DXGI_ERROR_DRIVER_INTERNAL_ERROR => {
            Refusal::Lost
        }
        _ => Refusal::Lasting,
    }
}

/// A request for a texture's memory that is not known to be done.
struct Request<R, F> {
    id: u64,
    /// The texture's address, [`settle`]'s name for it.
    key: usize,
    /// Held, so that neither the texture nor its address goes meanwhile.
    resource: R,
    /// Reaches `value` when the memory is there. No other open request has it.
    fence: F,
    value: u64,
    /// The queues told to wait for it.
    told: [bool; 2],
}

/// A request as the calls into D3D12 need it, copied out of the lock.
struct Asked<F> {
    id: u64,
    fence: F,
    value: u64,
    told: bool,
}

#[derive(Default)]
struct ViewWaits {
    count: u64,
    micros: u64,
}

struct Requests<R, F> {
    waits: ViewWaits,
    next: u64,
    open: Vec<Request<R, F>>,
    /// The textures of requests that are done, for [`sweep`] to let go of.
    done: Vec<R>,
    /// Fences no open request has, with the value each reached.
    free: Vec<(F, u64)>,
}

impl<R, F: Clone> Requests<R, F> {
    const fn new() -> Self {
        Self {
            waits: ViewWaits { count: 0, micros: 0 },
            next: 0,
            open: Vec::new(),
            done: Vec::new(),
            free: Vec::new(),
        }
    }

    fn opened(&mut self, key: usize, resource: R, fence: F, value: u64) -> u64 {
        self.next += 1;
        self.open.push(Request { id: self.next, key, resource, fence, value, told: [false; 2] });
        self.next
    }

    /// The open requests, with whether `queue` was told to wait for each.
    fn asked(&self, queue: usize) -> smallvec::SmallVec<[Asked<F>; 8]> {
        self.open
            .iter()
            .map(|r| Asked { id: r.id, fence: r.fence.clone(), value: r.value, told: r.told[queue] })
            .collect()
    }

    /// The open request for the texture at `key`.
    fn of(&self, key: usize) -> Option<Asked<F>> {
        let r = self.open.iter().find(|r| r.key == key)?;
        Some(Asked { id: r.id, fence: r.fence.clone(), value: r.value, told: false })
    }

    fn told(&mut self, queue: usize, ids: &[u64]) {
        for r in self.open.iter_mut().filter(|r| ids.contains(&r.id)) {
            r.told[queue] = true;
        }
    }

    /// The requests `ids` are done: their fences serve again.
    fn finish(&mut self, ids: &[u64]) {
        for id in ids {
            let Some(i) = self.open.iter().position(|r| r.id == *id) else { continue };
            let r = self.open.swap_remove(i);
            self.done.push(r.resource);
            self.free.push((r.fence, r.value));
        }
    }
}

/// The requests of one device.
struct Pager {
    /// Never held across a D3D12 call or the release of a resource.
    requests: Mutex<Requests<ID3D12Resource, ID3D12Fence>>,
    /// How many are open. Stored with `Release` under the lock, before the
    /// thread that made a texture hands it on; pairs with the `Acquire` loads
    /// of [`Pager::wait_before`] and [`Pager::settle`], which leave at 0.
    open: AtomicUsize,
    /// A refusal that stays was met.
    off: AtomicBool,
    /// Until when ([`crate::host::now_ms`]) memory counts as short.
    paused_until: AtomicU64,
    enqueued: AtomicU64,
    fallbacks: AtomicU64,
    #[cfg(test)]
    views_started: AtomicU64,
}

/// The host device's.
static PAGER: Pager = Pager::new();

impl Pager {
    const fn new() -> Self {
        Self {
            requests: Mutex::new(Requests::new()),
            open: AtomicUsize::new(0),
            off: AtomicBool::new(false),
            paused_until: AtomicU64::new(0),
            enqueued: AtomicU64::new(0),
            fallbacks: AtomicU64::new(0),
            #[cfg(test)]
            views_started: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Requests<ID3D12Resource, ID3D12Fence>> {
        self.requests.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change<T>(&self, f: impl FnOnce(&mut Requests<ID3D12Resource, ID3D12Fence>) -> T) -> T {
        let mut requests = self.lock();
        let out = f(&mut requests);
        self.open.store(requests.open.len(), Ordering::Release);
        out
    }

    fn ready(&self, now: u64) -> bool {
        !self.off.load(Ordering::Relaxed) && now >= self.paused_until.load(Ordering::Relaxed)
    }

    fn refused(&self, code: HRESULT, now: u64) {
        self.fallbacks.fetch_add(1, Ordering::Relaxed);
        match refusal(code) {
            Refusal::Memory => self.paused_until.store(now + PAUSE_MS, Ordering::Relaxed),
            Refusal::Lost => {}
            Refusal::Lasting => {
                if !self.off.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        ?code,
                        "async residency: refused by the device; textures are made resident at their creation from now on"
                    );
                }
            }
        }
    }

    /// The creation without residency was refused with `code`; `made_without`:
    /// the ordinary creation of the same texture was not. Where both were, the
    /// texture's description is at fault and says nothing about the next one.
    fn creation_refused(&self, code: HRESULT, made_without: bool, now: u64) {
        if made_without || refusal(code) != Refusal::Lasting {
            self.refused(code, now);
        } else {
            self.fallbacks.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn enqueue(&self, device: &ID3D12Device, resource: &ID3D12Resource, now: u64) -> bool {
        let asked = (|| -> windows::core::Result<(ID3D12Fence, u64)> {
            let device3: ID3D12Device3 = device.cast()?;
            let pageable: ID3D12Pageable = resource.cast()?;
            let free = self.lock().free.pop();
            let (fence, reached) = match free {
                Some(free) => free,
                // SAFETY: a plain fence of a live device.
                None => (unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }?, 0),
            };
            let value = reached + 1;
            // SAFETY: a live device, resource and fence. No open request has
            // the fence, and `value` is past what it reached.
            unsafe { device3.EnqueueMakeResident(D3D12_RESIDENCY_FLAG_NONE, &[Some(pageable)], &fence, value) }?;
            Ok((fence, value))
        })();
        match asked {
            Ok((fence, value)) => {
                self.change(|r| r.opened(resource.as_raw() as usize, resource.clone(), fence, value));
                self.enqueued.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(error) => {
                self.refused(error.code(), now);
                false
            }
        }
    }

    fn wait_before(&self, device: &ID3D12Device, queue: &ID3D12CommandQueue, slot: usize) {
        // Acquire: see `open`.
        if self.open.load(Ordering::Acquire) == 0 {
            return;
        }
        let asked = self.lock().asked(slot);
        let (mut told, mut done) = (smallvec::SmallVec::<[u64; 8]>::new(), smallvec::SmallVec::<[u64; 8]>::new());
        for r in &asked {
            match progress_of(&r.fence, r.value) {
                Progress::Done => done.push(r.id),
                Progress::Lost => return,
                Progress::Open if r.told => {}
                Progress::Open => {
                    // SAFETY: a live queue and fence of one device.
                    if unsafe { queue.Wait(&r.fence, r.value) }.is_ok() {
                        told.push(r.id);
                    // SAFETY: a plain query.
                    } else if unsafe { device.GetDeviceRemovedReason() }.is_ok() {
                        // The queue takes no wait: this thread waits for it.
                        hold_until(&r.fence, r.value);
                        done.push(r.id);
                    } else {
                        return;
                    }
                }
            }
        }
        if !told.is_empty() || !done.is_empty() {
            self.change(|r| {
                r.told(slot, &told);
                r.finish(&done);
            });
        }
    }

    fn settle(&self, resource: &ID3D12Resource) {
        // Acquire: see `open`.
        if self.open.load(Ordering::Acquire) == 0 {
            return;
        }
        let Some(r) = self.lock().of(resource.as_raw() as usize) else { return };
        match progress_of(&r.fence, r.value) {
            Progress::Done => self.change(|requests| requests.finish(&[r.id])),
            Progress::Lost => {}
            Progress::Open => self.wait_for_view(r.id, || {
                let started = std::time::Instant::now();
                hold_until(&r.fence, r.value);
                started.elapsed().as_micros() as u64
            }),
        }
    }

    fn wait_for_view(&self, id: u64, wait_us: impl FnOnce() -> u64) {
        #[cfg(test)]
        self.views_started.fetch_add(1, Ordering::Relaxed);
        let micros = wait_us();
        // A report can fall inside the wait. Publish its count and time together
        // when it ends, even if a sweep has already retired the request.
        self.change(|requests| {
            requests.waits.count += 1;
            requests.waits.micros += micros;
            requests.finish(&[id]);
        });
    }

    fn take_view_waits(&self) -> ViewWaits {
        std::mem::take(&mut self.lock().waits)
    }

    /// The textures of the requests that are done.
    fn take_done(&self) -> Vec<ID3D12Resource> {
        let asked = self.lock().asked(QUEUE_GRAPHICS);
        let done: Vec<u64> =
            asked.iter().filter(|r| progress_of(&r.fence, r.value) == Progress::Done).map(|r| r.id).collect();
        // (Fences past those kept are released after the lock, with `_extra`.)
        let (textures, _extra) = self.change(|r| {
            r.finish(&done);
            let extra = r.free.split_off(r.free.len().min(MOST_FREE));
            (std::mem::take(&mut r.done), extra)
        });
        textures
    }
}

/// Holds this thread until `fence` has `value`. A device removed meanwhile ends
/// the run, as in every wait for the card.
fn hold_until(fence: &ID3D12Fence, value: u64) {
    let waited = (|| -> windows::core::Result<()> {
        // SAFETY: a private event, closed with `event` after the wait.
        let event = unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None)?.0) };
        let handle = HANDLE(event.as_raw_handle());
        // SAFETY: a live fence and event.
        unsafe { fence.SetEventOnCompletion(value, handle) }?;
        crate::host::wait_card(handle, "a texture on its way into the card's memory");
        Ok(())
    })();
    if let Err(error) = waited {
        tracing::warn!(%error, "async residency: no event to wait with; the fence is looked at each millisecond");
        let _waiting = crate::stall::card_wait("a texture paging fence without an event");
        let started = std::time::Instant::now();
        poll_without_event(
            || {
                if progress_of(fence, value) != Progress::Open || crate::host::device_removed() {
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
                Some(started.elapsed().as_secs())
            },
            |waited_s| tracing::warn!(value, waited_s, "async residency: still waiting for the texture paging fence"),
        );
    }
}

// Like the event wait, report a stall but never publish a view on timeout.
fn poll_without_event(mut poll: impl FnMut() -> Option<u64>, mut report: impl FnMut(u64)) {
    const FIRST_S: u64 = 10;
    const REPEAT_S: u64 = 60;
    let mut next = FIRST_S;
    while let Some(seconds) = poll() {
        if seconds >= next {
            report(seconds);
            next = seconds + REPEAT_S;
        }
    }
}

/// Whether a committed texture with D3D12 `flags` is to be made without its
/// memory now, for [`enqueue_resident`] to ask for.
pub(crate) fn ready(flags: u32) -> bool {
    enabled() && eligible_texture_flags(flags) && PAGER.ready(crate::host::now_ms())
}

/// The device refused with `code` to make a texture with
/// `D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT`; `made_without`: it made the same
/// texture without the flag.
pub(crate) fn creation_refused(code: HRESULT, made_without: bool) {
    PAGER.creation_refused(code, made_without, crate::host::now_ms());
}

/// Asks for the memory of `resource` (created with
/// `D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT`) on the host's `device`. Returns
/// `true` on success; on `false` the caller must drop `resource` and make the
/// texture resident at its creation.
pub(crate) fn enqueue_resident(device: &ID3D12Device, resource: &ID3D12Resource) -> bool {
    PAGER.enqueue(device, resource, crate::host::now_ms())
}

/// Has `queue` wait for every open request before the lists it is given next.
///
/// Caller invariant: `queue_slot` must be serialized by the caller
/// (`graphics_turn` for `QUEUE_GRAPHICS`, submission lock for `QUEUE_COMPUTE`)
/// so that the lists follow the waits on the queue. On a lost device it does
/// nothing: the caller's signal after the lists fails and names the removal.
pub(crate) fn wait_before_execute(device: &ID3D12Device, queue: &ID3D12CommandQueue, queue_slot: usize) {
    PAGER.wait_before(device, queue, queue_slot);
}

/// Waits until `resource` is in the card's memory, if it is still on its way.
/// Called before a view of it is written into a descriptor slot, which a list
/// already running may read.
pub(crate) fn settle(resource: &ID3D12Resource) {
    PAGER.settle(resource);
}

/// Releases references to textures whose memory is there. Called periodically
/// from `host::sweep` (never on the submit turn).
pub(crate) fn sweep() {
    if enabled() {
        crate::host::retire_references(PAGER.take_done());
    }
}

/// Periodic report line for async residency activity, fallbacks and the views
/// that had to wait.
pub(crate) fn line() {
    let take = |count: &AtomicU64| count.swap(0, Ordering::Relaxed);
    let (enqueued, fallbacks) = (take(&PAGER.enqueued), take(&PAGER.fallbacks));
    let ViewWaits { count: views, micros: us } = PAGER.take_view_waits();
    if enqueued != 0 || fallbacks != 0 || views != 0 {
        tracing::debug!(
            off = PAGER.off.load(Ordering::Relaxed),
            "async texture residency since the last line: {enqueued} enqueued, {fallbacks} fallbacks, {views} views \
             waited {:.2} ms in all",
            us as f64 / 1e3
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_wait_belongs_to_the_report_after_it_ends() {
        let pager = Pager::new();
        pager.wait_for_view(1, || {
            assert_eq!(pager.take_view_waits().count, 0, "the wait is still in progress");
            1_250
        });
        let report = pager.take_view_waits();
        assert_eq!((report.count, report.micros), (1, 1_250));
        let next = pager.take_view_waits();
        assert_eq!((next.count, next.micros), (0, 0), "only once");
    }

    #[test]
    fn polling_a_stalled_texture_reports_until_the_wait_ends() {
        let mut seconds = [0, 9, 10, 10, 69, 70, 129, 130, 131].into_iter();
        let mut reports = Vec::new();
        poll_without_event(|| seconds.next(), |elapsed| reports.push(elapsed));
        assert_eq!(reports, [10, 70, 130]);
        assert_eq!(seconds.next(), None);
    }

    /// Requests may end in any order: one that is done says nothing about an
    /// older one, and its fence serves the next request with a higher value.
    #[test]
    fn a_request_done_early_leaves_the_older_one_waited_for() {
        let mut requests = Requests::<u32, &str>::new();
        let old = requests.opened(0x10, 101, "a", 1);
        let new = requests.opened(0x20, 102, "b", 1);
        let ids = |requests: &Requests<u32, &str>, queue: usize| -> Vec<(u64, bool)> {
            requests.asked(queue).iter().map(|r| (r.id, r.told)).collect()
        };
        assert_eq!(ids(&requests, QUEUE_GRAPHICS), [(old, false), (new, false)]);

        requests.finish(&[new]);
        assert_eq!(ids(&requests, QUEUE_GRAPHICS), [(old, false)], "the older one is still open");
        assert!(requests.of(0x20).is_none());
        assert_eq!(requests.of(0x10).map(|r| (r.id, r.fence, r.value)), Some((old, "a", 1)));
        assert_eq!((requests.free.as_slice(), requests.done.as_slice()), (&[("b", 1)][..], &[102][..]));

        requests.told(QUEUE_GRAPHICS, &[old]);
        assert_eq!(ids(&requests, QUEUE_GRAPHICS), [(old, true)]);
        assert_eq!(ids(&requests, QUEUE_COMPUTE), [(old, false)], "the other queue was told nothing");

        // Found done by two threads at once: let go of once.
        requests.finish(&[old]);
        requests.finish(&[old]);
        assert!(requests.open.is_empty());
        assert_eq!((requests.free.len(), requests.done.as_slice()), (2, &[102, 101][..]));
    }

    #[test]
    fn a_lost_device_is_neither_a_request_done_nor_one_to_wait_for() {
        assert_eq!(progress(6, 7), Progress::Open);
        assert_eq!(progress(7, 7), Progress::Done);
        assert_eq!(progress(8, 7), Progress::Done);
        assert_eq!(progress(u64::MAX, 7), Progress::Lost);
    }

    #[test]
    fn a_refusal_that_stays_ends_the_path_and_short_memory_pauses_it() {
        const NO_INTERFACE: HRESULT = windows::Win32::Foundation::E_NOINTERFACE;
        const INVALID: HRESULT = windows::Win32::Foundation::E_INVALIDARG;
        let pager = Pager::new();
        assert!(pager.ready(0));
        pager.refused(E_OUTOFMEMORY, 1_000);
        assert!(!pager.ready(1_000) && !pager.ready(1_000 + PAUSE_MS - 1));
        assert!(pager.ready(1_000 + PAUSE_MS), "memory may be there again");

        // The device's removal ends the run, not this path.
        pager.refused(DXGI_ERROR_DEVICE_REMOVED, 10_000);
        assert!(pager.ready(10_000));
        // A description the device takes in neither form is no refusal of the path.
        pager.creation_refused(INVALID, false, 10_000);
        assert!(pager.ready(10_000));
        pager.creation_refused(E_OUTOFMEMORY, false, 10_000);
        assert!(!pager.ready(10_000), "a full card, whatever became of the second creation");
        assert!(pager.ready(10_000 + PAUSE_MS));

        pager.creation_refused(INVALID, true, 20_000);
        assert!(!pager.ready(u64::MAX), "the device refuses the flag");
        assert_eq!(pager.fallbacks.load(Ordering::Relaxed), 5, "each is counted");

        let pager = Pager::new();
        pager.refused(NO_INTERFACE, 0);
        assert!(!pager.ready(u64::MAX), "a device without EnqueueMakeResident");
    }

    #[test]
    fn texture_paging_requires_an_explicit_opt_in() {
        crate::host::alone_in_process::alone(
            module_path!(),
            "texture_paging_requires_an_explicit_opt_in",
            &[("LARP_ASYNC_RESIDENCY", "")],
            || {
                assert!(eligible_texture_flags(0));
                assert!(!ready(0));
            },
        );
    }

    #[test]
    fn only_read_only_textures_are_eligible() {
        assert!(eligible_texture_flags(0));
        assert!(!eligible_texture_flags(1)); // RENDER_TARGET
        assert!(!eligible_texture_flags(2)); // DEPTH_STENCIL
        assert!(!eligible_texture_flags(4)); // UNORDERED_ACCESS
    }

    /// The view of a title's texture, made while the texture is on its way: the
    /// slot, which running lists can read, is written once the memory is there.
    #[test]
    fn a_view_waits_for_a_texture_on_its_way() {
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        const NAME: &str = "a_view_waits_for_a_texture_on_its_way";
        crate::host::alone_in_process::alone(module_path!(), NAME, &[("LARP_ASYNC_RESIDENCY", "1")], || {
            assert!(ready(0));
            let Some(host) = crate::host::host() else {
                eprintln!("skipped: no host GPU here");
                return;
            };
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                CreationNodeMask: 1,
                VisibleNodeMask: 1,
                ..Default::default()
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 64,
                Height: 32,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            let mut title = std::ptr::null();
            let made = crate::resource::create_committed(
                std::ptr::null(),
                std::ptr::from_ref(&heap).cast(),
                0,
                std::ptr::from_ref(&desc).cast(),
                0,
                std::ptr::null(),
                &crate::resource::PAGEABLE_IIDS[0],
                &mut title,
            );
            assert_eq!(made, crate::object::S_OK);
            let copy = crate::resource::host_copy(title).expect("host texture");
            settle(&copy.texture);
            assert_eq!(PAGER.open.load(Ordering::Acquire), 0, "its own request is done");
            if PAGER.enqueued.load(Ordering::Relaxed) == 0 {
                assert_ne!(PAGER.fallbacks.load(Ordering::Relaxed), 0, "the texture was made without this module");
                eprintln!("the device refuses the request; the view is checked with one of the test's");
            }

            // A request for it that ends when this test says so.
            // SAFETY: a plain fence of the live device.
            let fence: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
            let key = copy.texture.as_raw() as usize;
            PAGER.change(|r| r.opened(key, copy.texture.clone(), fence.clone(), 1));
            let slots = crate::descriptor::host::HostHeap::new(false, 1).expect("a view heap");
            let view = crate::descriptor::View::Shader(title as usize, None);
            let ended = AtomicBool::new(false);
            let before = PAGER.views_started.load(Ordering::Relaxed);
            let seen = std::thread::scope(|threads| {
                let made = threads.spawn(|| {
                    let shown = slots.make_held(0, &view);
                    (ended.load(Ordering::Acquire), shown.is_some())
                });
                while PAGER.views_started.load(Ordering::Relaxed) == before && !made.is_finished() {
                    std::thread::yield_now();
                }
                ended.store(true, Ordering::Release);
                // SAFETY: the test's own live fence.
                unsafe { fence.Signal(1) }.unwrap();
                made.join().unwrap()
            });
            assert_eq!(seen, (true, true), "(the request had ended when the view was there, the view shows the texture)");
            assert_eq!(PAGER.open.load(Ordering::Acquire), 0);
            assert!(PAGER.take_done().iter().any(|t| t.as_raw() as usize == key));
        });
    }

    /// Two requests, and lists that read the texture of one still open: the
    /// queue holds them until its fence says the memory is there.
    #[test]
    fn async_residency_device_roundtrip() {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
        };
        use windows::Win32::System::Threading::WaitForSingleObject;

        let device: ID3D12Device = {
            let mut hw: Option<ID3D12Device> = None;
            // SAFETY: None selects default adapter; &mut hw is a valid out pointer.
            if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut hw) }.is_ok()
                && let Some(d) = hw
            {
                d
            } else {
                let mut warp: Option<ID3D12Device> = None;
                // SAFETY: valid DXGI flags and stack out-pointers.
                let made = unsafe {
                    (|| -> windows::core::Result<()> {
                        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
                        let adapter: IDXGIAdapter1 = factory.EnumWarpAdapter()?;
                        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut warp)
                    })()
                };
                let Some(warp) = warp.filter(|_| made.is_ok()) else {
                    eprintln!("skipped: no D3D12 device here ({made:?})");
                    return;
                };
                warp
            }
        };

        let (Ok(device10), Ok(_)) = (device.cast::<ID3D12Device10>(), device.cast::<ID3D12Device3>()) else {
            eprintln!("skipped: the device has no EnqueueMakeResident or CreateCommittedResource3");
            return;
        };
        // Of this test's own device, beside the host's.
        let pager = Pager::new();

        let width = 64u32;
        let height = 64u32;
        let row_pitch = 256u32;
        let total_bytes = (row_pitch * height) as usize;
        let expected: Vec<u8> = (0..total_bytes).map(|i| ((i * 37 + 13) & 0xff) as u8).collect();

        let heap_default = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let tex_desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(width),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        };
        let make_texture = || {
            let mut tex: Option<ID3D12Resource> = None;
            // SAFETY: valid description and out-pointer on live device10.
            unsafe {
                device10
                    .CreateCommittedResource3(
                        &heap_default,
                        D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT,
                        &tex_desc,
                        D3D12_BARRIER_LAYOUT_COPY_DEST,
                        None,
                        None::<&ID3D12ProtectedResourceSession>,
                        None,
                        &mut tex,
                    )
                    .expect("CreateCommittedResource3(CREATE_NOT_RESIDENT)");
            }
            tex.expect("non-resident texture")
        };
        let (tex, other) = (make_texture(), make_texture());
        for texture in [&tex, &other] {
            assert!(pager.enqueue(&device, texture, 0), "EnqueueMakeResident must succeed");
        }
        let fences: Vec<_> = pager.lock().open.iter().map(|r| (r.fence.as_raw() as usize, r.value)).collect();
        assert_eq!(fences.len(), 2);
        assert_ne!(fences[0].0, fences[1].0, "a fence for each open request");
        pager.settle(&tex);
        pager.settle(&other);
        assert_eq!(pager.open.load(Ordering::Acquire), 0, "both requests are done");
        assert_eq!(pager.lock().free.len(), 2, "their fences serve again");
        assert!(pager.enqueue(&device, &other, 0));
        {
            let requests = pager.lock();
            let again = &requests.open[0];
            assert!(fences.contains(&(again.fence.as_raw() as usize, 1)) && again.value == 2);
        }
        pager.settle(&other);

        // A request that ends when this test says so, for the queue to wait for.
        // SAFETY: a plain fence of a live device.
        let paging: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("fence");
        pager.change(|r| r.opened(tex.as_raw() as usize, tex.clone(), paging.clone(), 1));

        let make_buf = |heap_type: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES| -> ID3D12Resource {
            let hp = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
            let bd = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: total_bytes as u64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let mut out: Option<ID3D12Resource> = None;
            // SAFETY: valid buffer desc and out-pointer.
            unsafe {
                device
                    .CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &bd, state, None, &mut out)
                    .expect("staging buffer");
            }
            out.expect("staging resource")
        };

        let upload = make_buf(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        let readback = make_buf(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        // SAFETY: upload buffer is CPU-mappable and sized to total_bytes.
        unsafe {
            let mut ptr = std::ptr::null_mut();
            upload.Map(0, None, Some(&mut ptr)).expect("map upload");
            std::ptr::copy_nonoverlapping(expected.as_ptr(), ptr.cast::<u8>(), total_bytes);
            upload.Unmap(0, None);
        }

        // SAFETY: creating direct queue, allocator, list, and fence on live device.
        unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .expect("queue");
            let alloc: ID3D12CommandAllocator = device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .expect("allocator");
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
                .expect("list");
            let fence: ID3D12Fence = device
                .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                .expect("fence");

            let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Width: width,
                    Height: height,
                    Depth: 1,
                    RowPitch: row_pitch,
                },
            };
            let dst_tex = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&tex),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let src_buf = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&upload),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            list.CopyTextureRegion(&dst_tex, 0, 0, 0, &src_buf, None);
            let barrier = crate::host::transition(
                &tex,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            list.ResourceBarrier(&[barrier]);
            let dst_buf = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&readback),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            let src_tex = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&tex),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&dst_buf, 0, 0, 0, &src_tex, None);
            list.Close().expect("close");

            pager.wait_before(&device, &queue, QUEUE_GRAPHICS);
            assert!(pager.lock().asked(QUEUE_GRAPHICS)[0].told, "the queue waits for the open request");
            assert!(!pager.lock().asked(QUEUE_COMPUTE)[0].told);
            let cmd: ID3D12CommandList = list.cast().expect("cast list");
            queue.ExecuteCommandLists(&[Some(cmd)]);
            queue.Signal(&fence, 1).expect("signal");
            let event = CreateEventW(None, false, false, None).expect("event");
            fence.SetEventOnCompletion(1, event).expect("event completion");
            assert_eq!(WaitForSingleObject(event, 200), WAIT_TIMEOUT, "the lists ran before the texture was there");
            paging.Signal(1).expect("the test's request ends");
            assert_eq!(WaitForSingleObject(event, 10_000), WAIT_OBJECT_0);
            let _ = CloseHandle(event);

            let mut ptr = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut ptr)).expect("map readback");
            let actual = std::slice::from_raw_parts(ptr.cast::<u8>(), total_bytes);
            assert_eq!(actual, expected.as_slice(), "async resident texture bytes must round-trip");
            readback.Unmap(0, None);
        }
        // `tex` twice and `other` twice: each request held its texture.
        assert_eq!(pager.take_done().len(), 4);
        assert_eq!(pager.open.load(Ordering::Acquire), 0);
    }
}
