//! Streamed textures' bytes in the PC's memory (`LARP_TEXTURES_IN_RAM`): a
//! texture the card had no room to keep comes back from here for some
//! seconds after it left, with no storage read and no detiling.
//!
//! **What is held.** The detiled bytes of a named mip texture (the parent's
//! "Kept textures"), per (level, slice) piece as they went into upload memory
//! ([`Piece`]): taken where a read is detiled, on the thread that detiles it,
//! and put together where the change that made the texture completes
//! ([`Side::compose`]): the pieces its reads brought, and for the levels it
//! copied on the card the pieces of the texture it copied them from. A
//! texture with a piece missing has no image. The image stays with its
//! texture in the store while the texture is on the card and waits here
//! ([`Side::left`]) for [`LIFE_MS`] once the store has dropped the texture
//! for room. A change for the name within that time takes it
//! ([`Side::take`]) and its new levels are copied into upload memory by this
//! module's thread, which completes the change as a read that landed does.
//!
//! **Never old.** A mip texture on the card is written by its change's
//! uploads and card copies alone (the title gets no object at a mip handle),
//! so an image holds what the card held. What could make it wrong is ruled
//! out at the place it would happen:
//! - a name's bytes are taken for fixed for the run, as the kept textures on
//!   the card take them; a texture of the name made again replaces what
//!   waits here ([`Side::forget`]), so reads always win;
//! - an image is given to a change of the same name and description only,
//!   and each piece only into a subresource of the footprint it was taken
//!   with ([`Piece::fits`]);
//! - an image is whole or is not made, and is put together only from pieces
//!   taken since the side was last given up ([`Meter::epoch`]);
//! - a texture the host refused loses its image.
//!
//! **The bound.** Every byte held is counted when its memory is made
//! ([`Chunk`]) and uncounted when it is freed. Nothing is taken in past
//! [`limit_for`]: a quarter of the PC's memory, and only what the PC has
//! available above [`FLOOR`]. The side's thread reads the PC's memory once
//! a second, lets the longest waiting images go when the limit has fallen
//! and, if that is not enough, the images of the textures on the card too.
//! Commit pressure (`crate::commit_pressure`) above normal empties the side
//! and stops intake. A pending upload still owns its source until serviced.
//!
//! **Threads and locks.** A [`Side`] is the store's, under the handles'
//! lock. The short meter lock comes last and is never held over allocation.
//! Nothing here runs on a thread that records or submits a frame: bytes are taken in on the storage
//! worker that detiles a read, and copied back, counted, expired and freed
//! on this module's own thread. The store's drop of a texture hands its
//! image over with one push ([`Side::left`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT;

use super::Name;
use crate::commit_pressure::CommitPressure;

/// How long an image waits for its name to be asked again once its texture
/// left the card.
pub(super) const LIFE_MS: u64 = 30_000;
/// The available memory of the PC that the side leaves alone.
pub(super) const FLOOR: u64 = 6 << 30;
/// The part of the PC's memory the side may hold at most.
const PART: u64 = 4;

/// The bytes the side may hold on a PC with `total` bytes of memory of which
/// `available` are, while it holds `held`: what it holds is not available,
/// so the room above the floor is told with it.
pub(super) fn limit_for(total: u64, available: u64, held: u64) -> u64 {
    (total / PART).min(available.saturating_add(held).saturating_sub(FLOOR))
}

fn decide(asked: Option<bool>, check: bool, start: impl FnOnce() -> bool) -> bool {
    asked == Some(true) && !check && start()
}

/// The handles lock precedes this lock. A storage worker only takes this
/// one and releases it before allocating, detiling or returning a piece.
#[derive(Default)]
pub(super) struct Meter(Mutex<Budget>);

#[derive(Default)]
struct Budget {
    /// Charged immediately, including reservations on other workers.
    held: u64,
    /// Only initialized bytes can already be missing from available RAM.
    allocated: u64,
    limit: u64,
    epoch: u64,
}

impl Meter {
    fn budget(&self) -> std::sync::MutexGuard<'_, Budget> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn held(&self) -> u64 {
        self.budget().held
    }

    pub(super) fn allocated(&self) -> u64 {
        self.budget().allocated
    }

    #[cfg(test)]
    pub(super) fn limit(&self) -> u64 {
        self.budget().limit
    }

    pub(super) fn set_limit(&self, bytes: u64) {
        self.budget().limit = bytes;
    }

    fn epoch(&self) -> u64 {
        self.budget().epoch
    }
}

/// One read takes its generation under the handles lock, before detiling.
pub(super) struct Admission {
    meter: Arc<Meter>,
    epoch: u64,
}

impl Admission {
    fn new(meter: &Arc<Meter>) -> Self {
        Self { meter: meter.clone(), epoch: meter.epoch() }
    }

    /// Returns a charged piece only if the same read is still admitted.
    pub(super) fn zeroed(&self, len: u64) -> Option<Chunk> {
        self.allocate(len, crate::commit_pressure::current, Vec::try_reserve_exact)
    }

    fn allocate(
        &self,
        len: u64,
        pressure: impl Fn() -> CommitPressure,
        reserve: impl FnOnce(&mut Vec<u8>, usize) -> Result<(), std::collections::TryReserveError>,
    ) -> Option<Chunk> {
        let size = usize::try_from(len).ok()?;
        {
            let mut budget = self.meter.budget();
            let next = budget.held.checked_add(len)?;
            if self.epoch != budget.epoch || next > budget.limit || pressure() != CommitPressure::Normal {
                return None;
            }
            budget.held = next;
        }
        let mut bytes = Vec::new();
        if reserve(&mut bytes, size).is_err() {
            self.meter.budget().held -= len;
            return None;
        }
        bytes.resize(size, 0);
        let chunk = Chunk { bytes: bytes.into_boxed_slice(), epoch: self.epoch, meter: self.meter.clone() };
        let valid = {
            let mut budget = self.meter.budget();
            // A subset of held, including this reservation until Chunk drops.
            budget.allocated += len;
            self.epoch == budget.epoch && budget.held <= budget.limit && pressure() == CommitPressure::Normal
        };
        // Drop refunds a refused chunk after releasing the meter lock.
        valid.then_some(chunk)
    }
}

/// Bytes the side holds: counted in its meter from their making to their end.
pub(super) struct Chunk {
    bytes: Box<[u8]>,
    epoch: u64,
    meter: Arc<Meter>,
}

impl Chunk {
    #[cfg(test)]
    fn zeroed(meter: &Arc<Meter>, len: u64, pressure: CommitPressure) -> Option<Chunk> {
        Admission::new(meter).allocate(len, || pressure, Vec::try_reserve_exact)
    }

    /// The bytes, to fill before the chunk is shared.
    pub(super) fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        let mut budget = self.meter.budget();
        let len = self.bytes.len() as u64;
        budget.allocated -= len;
        budget.held -= len;
    }
}

/// What a piece's bytes are laid out for: the footprint of its subresource
/// in upload memory and its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Form {
    format: i32,
    width: u32,
    height: u32,
    depth: u32,
    row_pitch: u32,
    rows: u32,
}

impl Form {
    /// (Where the footprint lies in upload memory is no part of it.)
    pub(super) fn of(footprint: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT, rows: u32) -> Self {
        let f = footprint.Footprint;
        Form { format: f.Format.0, width: f.Width, height: f.Height, depth: f.Depth, row_pitch: f.RowPitch, rows }
    }

    /// The bytes of a piece of this form: every pitched row of every depth
    /// plane (`crate::texture::part_slice_bytes`).
    pub(super) fn bytes(&self) -> Option<u64> {
        u64::from(self.row_pitch).checked_mul(u64::from(self.rows))?.checked_mul(u64::from(self.depth))
    }
}

/// One (level, slice) piece of a texture as it went into upload memory, in
/// memory of its own: a texture that keeps some levels of another holds
/// those pieces and no more.
#[derive(Clone)]
pub(super) struct Piece {
    chunk: Arc<Chunk>,
    form: Form,
}

impl Piece {
    /// `chunk` as a piece of `form`; none unless it is exactly its bytes.
    pub(super) fn new(chunk: Chunk, form: Form) -> Option<Piece> {
        (form.bytes() == Some(chunk.bytes.len() as u64)).then(|| Piece { chunk: Arc::new(chunk), form })
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.chunk.bytes
    }

    /// Whether the piece is laid out for a subresource of `footprint` and
    /// `rows`: only then may its bytes be copied into one.
    pub(super) fn fits(&self, footprint: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT, rows: u32) -> bool {
        self.form == Form::of(footprint, rows)
    }
}

/// Pieces by their (level, slice), as a change collects them.
pub(super) type Pieces = Vec<((u32, u32), Piece)>;

/// Every piece of a complete texture.
pub(super) struct Image {
    epoch: u64,
    pieces: BTreeMap<(u32, u32), Piece>,
    /// Its pieces' bytes (those it shares with another image too).
    bytes: u64,
}

impl Image {
    pub(super) fn piece(&self, level: u32, slice: u32) -> Option<&Piece> {
        self.pieces.get(&(level, slice))
    }

    /// Whether it holds every piece of `levels` of `slices` slices.
    pub(super) fn covers(&self, mut levels: std::ops::Range<u32>, slices: u32) -> bool {
        levels.all(|level| (0..slices).all(|slice| self.pieces.contains_key(&(level, slice))))
    }
}

/// What left the side, to be freed by [`Side::take_gone`]'s caller.
pub(super) enum Gone {
    Image(Arc<Image>),
    Pieces(Pieces),
}

impl Gone {
    /// The bytes it frees at most (none of a piece another image holds too).
    fn bytes(&self) -> u64 {
        match self {
            Gone::Image(image) => image.bytes,
            Gone::Pieces(pieces) => pieces.iter().map(|(_, p)| p.chunk.bytes.len() as u64).sum(),
        }
    }
}

/// An image whose texture left the card.
struct Parked {
    key: [u32; 14],
    image: Arc<Image>,
    /// The time (ms) after which it is not given out.
    until: u64,
    /// Its place in [`Side::order`].
    turn: u64,
}

/// What the side did since [`Side::take_counts`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    /// Images that began to wait, and their bytes.
    pub(super) parked: u64,
    pub(super) parked_bytes: u64,
    /// Changes answered from an image, and the bytes they did not read.
    pub(super) returned: u64,
    pub(super) returned_bytes: u64,
    /// Images that waited their time out.
    pub(super) expired: u64,
    /// Images let go for the limit.
    pub(super) over_limit: u64,
    /// Images that waited when the side was given up.
    pub(super) given_up: u64,
    /// Images let go because a texture of their name was made again, or the
    /// name was asked for with another description.
    pub(super) replaced: u64,
}

impl Counts {
    pub(super) fn sum(&mut self, more: Counts) {
        self.parked += more.parked;
        self.parked_bytes += more.parked_bytes;
        self.returned += more.returned;
        self.returned_bytes += more.returned_bytes;
        self.expired += more.expired;
        self.over_limit += more.over_limit;
        self.given_up += more.given_up;
        self.replaced += more.replaced;
    }
}

/// The images of a store's textures that left the card, and what its other
/// images go by. Under the handles' lock.
#[derive(Default)]
pub(super) struct Side {
    on: bool,
    meter: Arc<Meter>,
    /// Images handed over by the store's drop, in the order they left: put
    /// among those that wait by the next call that looks at them
    /// ([`Side::settle`]), so that the drop pays one push.
    left: Vec<(Name, [u32; 14], Arc<Image>, u64)>,
    parked: HashMap<Name, Parked>,
    /// The names waiting, the longest first. Every image waits the same
    /// time, so this is the order they run out in too.
    order: BTreeMap<u64, Name>,
    turns: u64,
    /// What left, for the side's thread to free with the lock released:
    /// freed where it left, it held up that thread and the lock.
    gone: Vec<Gone>,
    counts: Counts,
}

impl Side {
    /// Switches the side on or off. Off, it gives up what waits.
    pub(super) fn turn(&mut self, on: bool) {
        if self.on && !on {
            self.give_up();
        }
        self.on = on;
    }

    pub(super) fn on(&self) -> bool {
        self.on
    }

    pub(super) fn meter(&self) -> &Arc<Meter> {
        &self.meter
    }

    /// The meter bytes are taken in by at the commit `pressure` now; none:
    /// nothing is taken in.
    pub(super) fn room(&self, pressure: CommitPressure) -> Option<Admission> {
        (self.on && pressure == CommitPressure::Normal).then(|| Admission::new(&self.meter))
    }

    /// A trim can run while a worker is making the ordinary upload.
    /// Finish the upload, but never retain its old bytes on an open change.
    pub(super) fn current_pieces(&self, pieces: &Pieces) -> bool {
        let epoch = self.meter.epoch();
        self.on && pieces.iter().all(|(_, p)| p.chunk.epoch == epoch)
    }

    /// The image of a texture complete just now: `brought`, the pieces its
    /// change's reads (or an image) brought, and the pieces of the levels
    /// `kept` from `shown`, the image of the texture they were copied from
    /// on the card. Made only if every piece of the levels `new` and `kept`
    /// of `slices` slices is there, taken since the side was last given up;
    /// else `brought` comes back, for [`Side::let_go_pieces`].
    pub(super) fn compose(
        &self,
        brought: Pieces,
        new: std::ops::Range<u32>,
        kept: &[u32],
        slices: u32,
        shown: Option<&Image>,
    ) -> Result<Arc<Image>, Pieces> {
        if !self.on {
            return Err(brought);
        }
        let epoch = self.meter.epoch();
        let pieces = {
            let shown = shown.filter(|image| image.epoch == epoch);
            let mut pieces = BTreeMap::new();
            let mut whole = true;
            'pieces: for level in new.clone().chain(kept.iter().copied()) {
                for slice in 0..slices {
                    // A level its reads were to bring is theirs alone. (The
                    // last of a piece brought twice is the one taken.)
                    let piece = if new.contains(&level) {
                        brought.iter().rev().find(|(place, _)| *place == (level, slice)).map(|(_, piece)| piece)
                    } else {
                        shown.and_then(|image| image.piece(level, slice))
                    };
                    match piece.filter(|piece| piece.chunk.epoch == epoch) {
                        Some(piece) => {
                            pieces.insert((level, slice), piece.clone());
                        }
                        None => {
                            whole = false;
                            break 'pieces;
                        }
                    }
                }
            }
            (whole && !pieces.is_empty()).then_some(pieces)
        };
        match pieces {
            Some(pieces) => {
                let bytes = pieces.values().map(|p| p.chunk.bytes.len() as u64).sum();
                Ok(Arc::new(Image { epoch, pieces, bytes }))
            }
            None => Err(brought),
        }
    }

    /// The store dropped the texture of `name` (of description `key`) for
    /// room at `now` (ms): its image waits from now on.
    pub(super) fn left(&mut self, name: Name, key: [u32; 14], image: Arc<Image>, now: u64) {
        if self.on {
            self.left.push((name, key, image, now));
        } else {
            self.gone.push(Gone::Image(image));
        }
    }

    /// The images handed over ([`Side::left`]) wait among the others, each
    /// from when it left. One of a name that waits already takes its place.
    fn settle(&mut self) {
        if self.left.is_empty() {
            return;
        }
        let epoch = self.meter.epoch();
        let mut left = std::mem::take(&mut self.left);
        for (name, key, image, now) in left.drain(..) {
            if image.epoch != epoch {
                self.gone.push(Gone::Image(image));
                continue;
            }
            self.remove(name);
            self.turns += 1;
            self.counts.parked += 1;
            self.counts.parked_bytes += image.bytes;
            self.order.insert(self.turns, name);
            self.parked.insert(name, Parked { key, image, until: now.saturating_add(LIFE_MS), turn: self.turns });
        }
        // (Its room is kept for the next drops.)
        self.left = left;
    }

    /// The image of `name` for a change of a handle of description `key`
    /// at `now` (ms), if one waits that may be given out: it waits no more.
    /// One of another description, or past its time, goes.
    pub(super) fn take(&mut self, name: Name, key: &[u32; 14], now: u64) -> Option<Arc<Image>> {
        if !self.on {
            return None;
        }
        self.settle();
        let p = self.parked.remove(&name)?;
        self.order.remove(&p.turn);
        if p.key != *key {
            self.counts.replaced += 1;
            self.gone.push(Gone::Image(p.image));
            return None;
        }
        if now > p.until {
            self.counts.expired += 1;
            self.gone.push(Gone::Image(p.image));
            return None;
        }
        Some(p.image)
    }

    /// A change was answered from an image and brought `bytes` from it
    /// (counted).
    pub(super) fn returned(&mut self, bytes: u64) {
        self.counts.returned += 1;
        self.counts.returned_bytes += bytes;
    }

    /// A texture of `name` was made again: an image of the name that waits
    /// goes, so that the name is answered from the newer texture.
    pub(super) fn forget(&mut self, name: Name) {
        if !self.on {
            return;
        }
        self.settle();
        if self.remove(name) {
            self.counts.replaced += 1;
        }
    }

    fn remove(&mut self, name: Name) -> bool {
        let Some(p) = self.parked.remove(&name) else { return false };
        self.order.remove(&p.turn);
        self.gone.push(Gone::Image(p.image));
        true
    }

    /// Every image that waits goes, and no piece taken until now makes an
    /// image again. The images of the textures on the card are the
    /// caller's to take away.
    pub(super) fn give_up(&mut self) {
        self.settle();
        {
            let mut budget = self.meter.budget();
            budget.epoch = budget.epoch.wrapping_add(1);
        }
        self.counts.given_up += self.parked.len() as u64;
        self.order.clear();
        self.gone.extend(self.parked.drain().map(|(_, p)| Gone::Image(p.image)));
    }

    /// At `now` (ms), with the bytes the side may hold at `limit`: the
    /// images past their time go, then the longest waiting ones while more
    /// is held than seven eighths of the limit, which leaves the textures
    /// read next their room. Whether more is held than the limit with
    /// nothing left waiting: the caller takes the other images away then.
    pub(super) fn tend(&mut self, now: u64, limit: u64) -> bool {
        self.settle();
        self.meter.set_limit(limit);
        while let Some((&turn, &name)) = self.order.first_key_value() {
            if self.parked.get(&name).is_some_and(|p| now <= p.until) {
                break;
            }
            self.order.remove(&turn);
            if let Some(p) = self.parked.remove(&name) {
                self.counts.expired += 1;
                self.gone.push(Gone::Image(p.image));
            }
        }
        // What is in `gone` is counted as held until the caller frees it.
        // A piece two images share is freed with the second: then this
        // counts too much as leaving, and the next look lets more go.
        let leaving = self.gone.iter().fold(0u64, |sum, gone| sum.saturating_add(gone.bytes()));
        let mut held = self.meter.held().saturating_sub(leaving);
        let aim = limit - limit / 8;
        while held > aim {
            let Some((_, name)) = self.order.pop_first() else { break };
            if let Some(p) = self.parked.remove(&name) {
                held = held.saturating_sub(p.image.bytes);
                self.counts.over_limit += 1;
                self.gone.push(Gone::Image(p.image));
            }
        }
        let drop_all = self.parked.is_empty() && held > limit;
        if drop_all {
            // A queued upload or a detile still owns its pieces. It can finish
            // after the caller clears the store, but must not refill it.
            self.give_up();
        }
        drop_all
    }

    /// An image that left some other way, for [`Side::take_gone`].
    pub(super) fn let_go(&mut self, image: Arc<Image>) {
        self.gone.push(Gone::Image(image));
    }

    /// Pieces that make no image, for [`Side::take_gone`].
    pub(super) fn let_go_pieces(&mut self, pieces: Pieces) {
        if !pieces.is_empty() {
            self.gone.push(Gone::Pieces(pieces));
        }
    }

    /// What left, to free with the handles' lock released.
    pub(super) fn take_gone(&mut self) -> Vec<Gone> {
        std::mem::take(&mut self.gone)
    }

    /// The counts since the last call, the images waiting now and their
    /// bytes.
    pub(super) fn take_counts(&mut self) -> (Counts, usize, u64) {
        self.settle();
        let waiting = self.parked.values().map(|p| p.image.bytes).sum();
        (std::mem::take(&mut self.counts), self.parked.len(), waiting)
    }
}

/// A change answered from an image: its new levels are copied into upload
/// memory by the side's thread (`super::bring`).
pub(super) struct Bring {
    pub(super) handle: u64,
    /// The change's number among its handle's.
    pub(super) id: u64,
    pub(super) shape: Arc<crate::texevents::Shape>,
    pub(super) hosted: Arc<crate::texevents::Hosted>,
    /// The title levels the change brings.
    pub(super) new: (u32, u32),
    pub(super) image: Arc<Image>,
}

/// Start the worker only for an explicit request. Publish success after
/// the worker exists, so a racing caller cannot enable a failed start.
pub(super) fn gate() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if !decide(larp_core::switch::asked("LARP_TEXTURES_IN_RAM"), super::kept_check(), || {
            if thread().is_some() {
                return true;
            }
            tracing::warn!("textures in PC memory: worker unavailable, using storage reads (said once)");
            false
        }) {
            return false;
        }
        let memory = crate::host::physical_memory();
        tracing::info!(
            ram_mb = memory.as_ref().map_or(0, |m| m.total_bytes >> 20),
            most_mb = memory.as_ref().map_or(0, |m| (m.total_bytes / PART) >> 20),
            floor_mb = FLOOR >> 20,
            life_s = LIFE_MS / 1000,
            "textures in PC memory: enabled by LARP_TEXTURES_IN_RAM"
        );
        true
    })
}

/// How often the side's thread reads the PC's memory and tends the side.
const TEND_MS: u64 = 1000;
/// How often it says what the side did, if anything.
const LINE_MS: u64 = 60_000;

/// The hand-over to the side's thread, which the first call starts; none
/// where it could not be started.
fn thread() -> Option<&'static std::sync::mpsc::Sender<Box<Bring>>> {
    static THREAD: std::sync::OnceLock<Option<std::sync::mpsc::Sender<Box<Bring>>>> = std::sync::OnceLock::new();
    THREAD
        .get_or_init(|| {
            let (send, receive) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new().name("larp-textures-in-ram".to_owned()).spawn(move || run(&receive));
            match spawned {
                Ok(_) => Some(send),
                Err(error) => {
                    tracing::debug!(%error, "textures in PC memory: no thread");
                    None
                }
            }
        })
        .as_ref()
}

/// What a look of the side's thread found (`super::tend_in_ram`).
pub(super) struct Tended {
    pub(super) counts: Counts,
    /// The images waiting, and their bytes.
    pub(super) waiting: usize,
    pub(super) waiting_bytes: u64,
    /// The bytes held, of at most `limit`.
    pub(super) held: u64,
    pub(super) limit: u64,
}

/// The side's thread: copies images back as they are asked for and tends
/// the side every [`TEND_MS`], for the rest of the run.
fn run(receive: &std::sync::mpsc::Receiver<Box<Bring>>) {
    use std::sync::mpsc::RecvTimeoutError;
    let (mut tended, mut said) = (0u64, crate::host::now_ms());
    let mut since = Counts::default();
    loop {
        let wait = tended.saturating_add(TEND_MS).saturating_sub(crate::host::now_ms());
        match receive.recv_timeout(std::time::Duration::from_millis(wait)) {
            Ok(job) => super::bring(*job),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = crate::host::now_ms();
        if now.saturating_sub(tended) < TEND_MS {
            continue;
        }
        tended = now;
        // Do not credit growth between the Windows sample and the trim.
        let before = super::with_mips(|m| m.store.ram.meter().allocated());
        let memory = crate::host::physical_memory();
        let look = super::tend_in_ram(now, |allocated| {
            memory.as_ref().map_or(0, |m| limit_for(m.total_bytes, m.available_bytes, before.min(allocated)))
        });
        since.sum(look.counts);
        if now.saturating_sub(said) < LINE_MS {
            continue;
        }
        said = now;
        if since != Counts::default() {
            tracing::info!(
                "textures in PC memory: in the last minute {} textures ({} MB) came back from it with no read; {} \
                 began to wait there ({} MB), {} waited {} s unasked, {} went for the limit, {} when memory got short, \
                 {} were made again meanwhile; now {} wait ({} MB), {} MB held of at most {} MB",
                since.returned,
                since.returned_bytes >> 20,
                since.parked,
                since.parked_bytes >> 20,
                since.expired,
                LIFE_MS / 1000,
                since.over_limit,
                since.given_up,
                since.replaced,
                look.waiting,
                look.waiting_bytes >> 20,
                look.held >> 20,
                look.limit >> 20,
            );
        }
        since = Counts::default();
    }
}

/// Hands `job` to the side's thread. Where there is none, or it has ended,
/// the caller's thread does it.
pub(super) fn hand(job: Bring) {
    let job = match thread() {
        Some(thread) => match thread.send(Box::new(job)) {
            Ok(()) => return,
            Err(std::sync::mpsc::SendError(job)) => *job,
        },
        None => job,
    };
    super::bring(job);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;

    pub(in crate::mips) fn name(index: u32, first: u32) -> Name {
        Name { path: 7, index, first }
    }

    /// A side that is on, with room for `limit` bytes.
    pub(in crate::mips) fn side(limit: u64) -> Side {
        let mut side = Side::default();
        side.turn(true);
        side.meter.set_limit(limit);
        side
    }

    /// The form of [`piece`]'s pieces: 8 rows of 16 bytes.
    pub(in crate::mips) const FORM: Form = Form { format: 28, width: 4, height: 8, depth: 1, row_pitch: 16, rows: 8 };
    /// Their bytes.
    pub(in crate::mips) const PIECE: u64 = 128;

    /// One piece of [`FORM`], each byte `fill`.
    pub(in crate::mips) fn piece(meter: &Arc<Meter>, fill: u8) -> Piece {
        let mut chunk = Chunk::zeroed(meter, PIECE, CommitPressure::Normal).expect("room for a piece");
        chunk.bytes_mut().fill(fill);
        Piece::new(chunk, FORM).expect("the chunk is the form's bytes")
    }

    /// The pieces of the levels `levels` of one slice, each filled with its
    /// level's number plus `salt`.
    pub(in crate::mips) fn pieces(meter: &Arc<Meter>, levels: std::ops::Range<u32>, salt: u8) -> Pieces {
        levels.map(|level| ((level, 0), piece(meter, level as u8 + salt))).collect()
    }

    /// The image of a texture of the levels `first..levels`, one slice, of
    /// [`pieces`].
    pub(in crate::mips) fn image(side: &Side, first: u32, levels: u32, salt: u8) -> Arc<Image> {
        let made = side.compose(pieces(side.meter(), first..levels, salt), first..levels, &[], 1, None);
        made.ok().expect("every piece is there")
    }

    #[test]
    fn the_limit_is_a_quarter_of_the_memory_and_only_what_is_above_the_floor() {
        // 32 GB with 20 available: the quarter is the lesser.
        assert_eq!(limit_for(32 * GIB, 20 * GIB, 0), 8 * GIB);
        // 9 available: 3 above the floor of 6.
        assert_eq!(limit_for(32 * GIB, 9 * GIB, 0), 3 * GIB);
        // What the side holds is not available: with 2 held and 7 available
        // the room above the floor is still 3, not 1.
        assert_eq!(limit_for(32 * GIB, 7 * GIB, 2 * GIB), 3 * GIB);
        // At the floor and under it nothing may be held.
        assert_eq!(limit_for(32 * GIB, 6 * GIB, 0), 0);
        assert_eq!(limit_for(32 * GIB, 2 * GIB, GIB), 0);
        assert_eq!(limit_for(16 * GIB, 12 * GIB, 0), 4 * GIB);
        assert_eq!(limit_for(u64::MAX, u64::MAX, u64::MAX), u64::MAX / 4);
    }

    #[test]
    fn texture_retention_requires_an_explicit_request_and_no_check() {
        let unexpected = || -> bool { panic!("started a disabled worker") };
        assert!(!decide(None, false, unexpected));
        assert!(!decide(Some(false), false, unexpected));
        assert!(!decide(Some(true), true, unexpected));
        assert!(!decide(Some(true), false, || false));
        assert!(decide(Some(true), false, || true));
    }

    #[test]
    fn a_trim_inside_reservation_invalidates_the_entire_read() {
        let mut side = side(300);
        let normal = || CommitPressure::Normal;
        let old = side.room(normal()).unwrap();
        let refused = old.allocate(200, normal, |bytes, size| {
            assert_eq!(side.meter().held(), 200);
            side.give_up();
            side.tend(1, 300);
            bytes.try_reserve_exact(size)
        });
        assert!(refused.is_none());
        assert_eq!(side.meter().held(), 0);
        assert!(old.allocate(1, normal, |_, _| panic!("stale read reserved")).is_none());
        let fresh = side.room(normal()).unwrap();
        assert!(fresh.allocate(300, normal, Vec::try_reserve_exact).is_some());
    }

    #[test]
    fn a_pending_reservation_cannot_increase_the_memory_limit() {
        let mut m = crate::mips::Mips::default();
        m.store.ram = side(MIB);
        let live = piece(m.store.ram.meter(), 7);
        let read = m.store.ram.room(CommitPressure::Normal).unwrap();
        let pending = read.allocate(PIECE, || CommitPressure::Normal, |bytes, size| {
            let (look, _, meter) = crate::mips::tend_in(&mut m, 1, |allocated| limit_for(32 * GIB, FLOOR, allocated));
            assert_eq!(meter.held(), 2 * PIECE);
            assert_eq!(look.limit, PIECE, "only the live piece has used RAM");
            bytes.try_reserve_exact(size)
        });
        assert!(pending.is_none());
        drop(live);
        assert_eq!(m.store.ram.meter().allocated(), 0);
        assert_eq!(m.store.ram.meter().held(), 0);
    }

    #[test]
    fn a_failed_or_over_budget_allocation_refunds_its_bytes() {
        let side = side(300);
        let normal = || CommitPressure::Normal;
        let read = side.room(normal()).unwrap();
        assert!(read.allocate(200, normal, |v, _| v.try_reserve_exact(usize::MAX)).is_none());
        assert_eq!(side.meter().held(), 0);
        let pressure = std::cell::Cell::new(CommitPressure::Normal);
        assert!(read.allocate(200, || pressure.get(), |v, n| {
            pressure.set(CommitPressure::Critical);
            v.try_reserve_exact(n)
        }).is_none());
        assert_eq!(side.meter().held(), 0);
        assert!(read.allocate(200, normal, |v, n| {
            side.meter().set_limit(100);
            v.try_reserve_exact(n)
        }).is_none());
        assert_eq!(side.meter().held(), 0);
        assert!(read.allocate(100, normal, Vec::try_reserve_exact).is_some());
    }

    #[test]
    fn nothing_is_taken_in_past_the_limit_or_under_commit_pressure() {
        let side = side(300);
        let first = Chunk::zeroed(side.meter(), 200, CommitPressure::Normal).expect("room");
        assert_eq!(side.meter().held(), 200);
        assert!(Chunk::zeroed(side.meter(), 101, CommitPressure::Normal).is_none(), "301 of 300");
        assert_eq!(side.meter().held(), 200, "what was refused is not counted");
        let second = Chunk::zeroed(side.meter(), 100, CommitPressure::Normal).expect("exactly the limit");
        assert_eq!(side.meter().held(), 300);
        drop(first);
        assert_eq!(side.meter().held(), 100, "freed bytes are uncounted");
        assert!(Chunk::zeroed(side.meter(), 1, CommitPressure::Tight).is_none());
        assert!(Chunk::zeroed(side.meter(), 1, CommitPressure::Critical).is_none());
        assert_eq!(side.meter().held(), 100);
        assert!(side.room(CommitPressure::Tight).is_none());
        assert!(side.room(CommitPressure::Critical).is_none());
        assert!(side.room(CommitPressure::Normal).is_some());
        drop(second);
        assert_eq!(side.meter().held(), 0);
        // Off: no room at any pressure; and before the first reading of
        // the PC's memory the limit is 0.
        assert!(Side::default().room(CommitPressure::Normal).is_none());
        assert!(Chunk::zeroed(Side::default().meter(), 1, CommitPressure::Normal).is_none());
    }

    #[test]
    fn an_image_comes_back_with_its_bytes_for_its_name_and_description_within_its_life() {
        let mut side = side(MIB);
        let key = [3; 14];
        let images = [image(&side, 2, 5, 40), image(&side, 2, 5, 80), image(&side, 0, 5, 120)];
        let [own, other, finer] = images;
        side.left(name(1, 2), key, own, 1_000);
        // Decoys: another texture, and the same one from another first level.
        side.left(name(2, 2), key, other, 1_000);
        side.left(name(1, 0), key, finer, 1_000);
        assert!(side.take(name(9, 2), &key, 1_000).is_none(), "a name that never waited");
        let back = side.take(name(1, 2), &key, 1_000 + LIFE_MS).expect("the last moment of its life");
        for level in 2..5 {
            assert_eq!(back.piece(level, 0).expect("every level").bytes(), [level as u8 + 40; 128]);
        }
        assert!(back.piece(1, 0).is_none() && back.piece(5, 0).is_none());
        assert!(back.covers(2..5, 1) && !back.covers(1..5, 1) && !back.covers(2..5, 2));
        assert!(side.take(name(1, 2), &key, 1_000).is_none(), "given out once");
        let other = side.take(name(2, 2), &key, 2_000).expect("the other waits on");
        assert_eq!(other.piece(4, 0).expect("its level 4").bytes(), [84; 128]);
        let counts = side.take_counts();
        assert_eq!(counts.0, Counts { parked: 3, parked_bytes: (3 + 3 + 5) * PIECE, ..Counts::default() });
        assert_eq!((counts.1, counts.2), (1, 5 * PIECE), "the third waits still");
    }

    #[test]
    fn an_image_past_its_life_is_never_given_out() {
        let mut side = side(MIB);
        let key = [3; 14];
        for (index, left) in [(1, 5_000), (2, 5_000), (3, 20_000)] {
            let image = image(&side, 0, 2, 0);
            side.left(name(index, 0), key, image, left);
        }
        assert!(side.take(name(1, 0), &key, 5_001 + LIFE_MS).is_none(), "a millisecond late");
        // The thread's look lets the second go; the third has time left.
        assert!(!side.tend(5_001 + LIFE_MS, MIB));
        assert!(side.take(name(2, 0), &key, 5_001 + LIFE_MS).is_none());
        let third = side.take(name(3, 0), &key, 5_001 + LIFE_MS);
        assert!(third.is_some());
        assert_eq!(side.take_counts().0.expired, 2);
        drop(side.take_gone());
        assert_eq!(side.meter().held(), 2 * PIECE, "only the image handed out is held still");
        drop(third);
        assert_eq!(side.meter().held(), 0);
    }

    #[test]
    fn an_image_of_another_description_is_not_given_out_and_goes() {
        let mut side = side(MIB);
        let image = image(&side, 0, 2, 0);
        side.left(name(1, 0), [3; 14], image, 0);
        let mut other = [3; 14];
        other[6] = 64;
        assert!(side.take(name(1, 0), &other, 0).is_none());
        assert!(side.take(name(1, 0), &[3; 14], 0).is_none(), "it does not wait for a third asker either");
        assert_eq!(side.take_counts().0.replaced, 1);
    }

    #[test]
    fn a_name_made_again_is_never_answered_from_what_waited() {
        let mut side = side(MIB);
        let key = [3; 14];
        let images = [image(&side, 0, 2, 0), image(&side, 0, 2, 50), image(&side, 0, 2, 10), image(&side, 0, 2, 20)];
        let [first, second, older, newer] = images;
        side.left(name(1, 0), key, first, 0);
        side.left(name(2, 0), key, second, 0);
        side.forget(name(1, 0));
        assert!(side.take(name(1, 0), &key, 0).is_none());
        assert!(side.take(name(2, 0), &key, 0).is_some(), "the other name is untouched");
        // A second image of a name takes the first one's place.
        side.left(name(3, 0), key, older, 0);
        side.left(name(3, 0), key, newer, 0);
        let back = side.take(name(3, 0), &key, 0).expect("the newer");
        assert_eq!(back.piece(0, 0).expect("level 0").bytes(), [20; 128]);
        assert!(side.take(name(3, 0), &key, 0).is_none());
    }

    #[test]
    fn given_up_nothing_waits_and_no_older_piece_makes_an_image() {
        let mut side = side(MIB);
        let key = [3; 14];
        let before = piece(side.meter(), 1);
        let shown = image(&side, 1, 3, 0);
        let waiting = image(&side, 0, 2, 0);
        let unsettled = image(&side, 0, 2, 0);
        side.left(name(1, 0), key, waiting.clone(), 0);
        // Handed over and not yet looked at when the side is given up.
        side.left(name(4, 0), key, unsettled, 0);
        side.give_up();
        assert!(side.take(name(1, 0), &key, 0).is_none());
        assert!(side.take(name(4, 0), &key, 0).is_none());
        assert_eq!(side.take_counts().0.given_up, 2);
        // A piece taken before, and a texture shown since before.
        assert!(side.compose(vec![((0, 0), before)], 0..1, &[], 1, None).is_err());
        let fresh = piece(side.meter(), 2);
        assert!(side.compose(vec![((0, 0), fresh.clone())], 0..1, &[1, 2], 1, Some(&shown)).is_err());
        // An image from before does not wait again.
        side.left(name(2, 0), key, waiting, 0);
        assert!(side.take(name(2, 0), &key, 0).is_none());
        // What is taken from now on does.
        let since = side.compose(vec![((0, 0), fresh)], 0..1, &[], 1, None).ok().expect("a piece taken since");
        side.left(name(3, 0), key, since, 0);
        assert!(side.take(name(3, 0), &key, 0).is_some());
    }

    #[test]
    fn an_image_is_whole_or_is_not_made() {
        let side = side(MIB);
        let meter = side.meter();
        let two = || vec![((0, 0), piece(meter, 1)), ((0, 1), piece(meter, 2))];
        assert!(side.compose(two(), 0..1, &[], 2, None).is_ok());
        assert!(side.compose(two(), 0..1, &[], 3, None).is_err(), "the third slice is missing");
        assert!(side.compose(two(), 0..2, &[], 2, None).is_err(), "level 1 is missing");
        assert!(side.compose(Vec::new(), 0..0, &[], 1, None).is_err(), "nothing at all");
        // The levels copied on the card come from the image of their source, or there is none.
        let shown = image(&side, 1, 3, 60);
        let one = || vec![((0, 0), piece(meter, 9))];
        let grown = side.compose(one(), 0..1, &[1, 2], 1, Some(&shown)).ok().expect("whole");
        assert_eq!(grown.piece(0, 0).expect("brought").bytes(), [9; 128]);
        assert_eq!(grown.piece(1, 0).expect("kept").bytes(), [61; 128]);
        assert_eq!(grown.piece(2, 0).expect("kept").bytes(), [62; 128]);
        assert!(side.compose(one(), 0..1, &[1, 2], 1, None).is_err(), "the source has none");
        assert!(side.compose(one(), 0..1, &[1, 2, 3], 1, Some(&shown)).is_err(), "the source has no level 3");
        // A level its reads were to bring is never taken from the source.
        assert!(side.compose(Vec::new(), 1..2, &[2], 1, Some(&shown)).is_err());
        // A piece brought that the texture does not hold is left out.
        let extra = vec![((0, 0), piece(meter, 9)), ((7, 0), piece(meter, 7))];
        let plain = side.compose(extra, 0..1, &[], 1, None).ok().expect("whole");
        assert!(plain.piece(7, 0).is_none());
        // A drop in place keeps a part of the source's image, with its bytes alone held.
        let dropped = side.compose(Vec::new(), 2..2, &[2], 1, Some(&shown)).ok().expect("level 2 alone");
        assert!(dropped.covers(2..3, 1) && dropped.piece(1, 0).is_none());
        drop((shown, grown, plain));
        assert_eq!(meter.held(), PIECE, "the dropped texture's one level");
        // Off, nothing is made.
        assert!(Side::default().compose(two(), 0..1, &[], 2, None).is_err());
    }

    #[test]
    fn a_piece_goes_only_into_a_subresource_of_its_own_footprint() {
        use windows::Win32::Graphics::Direct3D12::D3D12_SUBRESOURCE_FOOTPRINT;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
        let side = side(MIB);
        let footprint = |format: i32, width: u32, height: u32, depth: u32, row_pitch: u32| D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 512,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: DXGI_FORMAT(format),
                Width: width,
                Height: height,
                Depth: depth,
                RowPitch: row_pitch,
            },
        };
        let own = footprint(28, 4, 8, 1, 16);
        assert_eq!(Form::of(&own, 8), FORM);
        let taken = piece(side.meter(), 5);
        assert!(taken.fits(&own, 8));
        // (Where the bytes lie in upload memory is no part of the form.)
        assert!(taken.fits(&D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: 0, ..own }, 8));
        let others: [(D3D12_PLACED_SUBRESOURCE_FOOTPRINT, u32); 6] = [
            (footprint(29, 4, 8, 1, 16), 8),
            (footprint(28, 8, 8, 1, 16), 8),
            (footprint(28, 4, 4, 1, 16), 8),
            (footprint(28, 4, 8, 2, 16), 8),
            (footprint(28, 4, 8, 1, 256), 8),
            (own, 2),
        ];
        for (case, (other, rows)) in others.iter().enumerate() {
            assert!(!taken.fits(other, *rows), "case {case}: another format, width, height, depth, pitch or row count");
        }
        // Bytes that are not exactly a form's make no piece of it.
        let chunk = |len: u64| Chunk::zeroed(side.meter(), len, CommitPressure::Normal).expect("room");
        assert!(Piece::new(chunk(PIECE - 1), FORM).is_none());
        assert!(Piece::new(chunk(PIECE + 1), FORM).is_none());
        assert!(Piece::new(chunk(2 * PIECE), Form { depth: 2, ..FORM }).is_some());
    }

    #[test]
    fn the_longest_waiting_go_first_when_the_limit_falls() {
        let mut side = side(MIB);
        let key = [3; 14];
        for index in 1..=4u32 {
            let image = image(&side, 0, 2, index as u8);
            side.left(name(index, 0), key, image, u64::from(index));
        }
        let each = 2 * PIECE;
        assert_eq!(side.meter().held(), 4 * each);
        assert!(!side.tend(10, 8 * each), "well under the limit nothing goes");
        assert_eq!(side.take_counts().1, 4);
        // Seven eighths of this limit are three and a half images: the one
        // that waited longest goes.
        assert!(!side.tend(10, 4 * each));
        drop(side.take_gone());
        assert_eq!(side.meter().held(), 3 * each);
        assert!(side.take(name(1, 0), &key, 10).is_none());
        // Room for one and three quarters: two more go, the longest waiting first.
        assert!(!side.tend(10, 2 * each));
        drop(side.take_gone());
        assert_eq!(side.meter().held(), each);
        assert!(side.take(name(2, 0), &key, 10).is_none() && side.take(name(3, 0), &key, 10).is_none());
        assert_eq!(side.take_counts().0.over_limit, 3);
        let last = side.take(name(4, 0), &key, 10).expect("the one that left last");
        // An image a texture on the card has is not the side's to drop:
        // with nothing left waiting the caller is told.
        assert!(side.tend(10, each - 1), "more is held than the limit with nothing waiting");
        assert_eq!(side.meter().limit(), each - 1, "and nothing more is taken in");
        assert!(Chunk::zeroed(side.meter(), 1, CommitPressure::Normal).is_none());
        drop(last);
        assert_eq!(side.meter().held(), 0);
        assert!(!side.tend(10, each - 1));
    }

    #[test]
    fn what_left_is_not_counted_as_held_twice() {
        let mut side = side(MIB);
        let key = [3; 14];
        let each = 2 * PIECE;
        let images = [image(&side, 0, 2, 0), image(&side, 0, 2, 0)];
        let [first, second] = images;
        side.left(name(1, 0), key, first, 0);
        side.left(name(2, 0), key, second, 1);
        side.forget(name(1, 0));
        // The forgotten one is still to be freed: with it counted out, what
        // is held is under seven eighths of the limit and the other stays.
        assert_eq!(side.meter().held(), 2 * each);
        assert!(!side.tend(10, 2 * each - each / 2));
        assert!(side.take(name(2, 0), &key, 10).is_some());
        // (The forgotten one still counts against what may be taken in:
        // room for the next pieces comes with the next look.)
        assert!(Chunk::zeroed(side.meter(), 2 * PIECE, CommitPressure::Normal).is_none());
        assert!(!side.tend(10, MIB));
        let loose = pieces(side.meter(), 0..3, 0);
        side.let_go_pieces(loose);
        side.let_go_pieces(Vec::new());
        assert_eq!(side.take_gone().len(), 2, "the image and the three pieces; no entry for none");
        assert_eq!(side.meter().held(), 0);
    }

    #[test]
    fn switched_off_the_side_gives_up_what_waits_and_takes_nothing() {
        let mut side = side(MIB);
        let key = [3; 14];
        let images = [image(&side, 0, 2, 0), image(&side, 0, 2, 0)];
        let [waiting, late] = images;
        side.left(name(1, 0), key, waiting, 0);
        side.turn(false);
        assert!(!side.on());
        assert!(side.take(name(1, 0), &key, 0).is_none());
        side.left(name(2, 0), key, late, 0);
        side.turn(true);
        assert!(side.take(name(1, 0), &key, 0).is_none(), "nor is it back when the side is on again");
        assert!(side.take(name(2, 0), &key, 0).is_none(), "nor one handed over while it was off");
        drop(side.take_gone());
        assert_eq!(side.meter().held(), 0);
    }
}
