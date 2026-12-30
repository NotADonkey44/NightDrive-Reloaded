//! Textures back from the PC's memory (`super::in_ram`): what the store and
//! a handle's changes do with a texture's image, and that no change is
//! answered with bytes other than its own texture's.
//!
//! The title, the front end, the storage queue and the side's thread are
//! played by [`Handle`], as `gap_tests` plays the first three: the texture
//! each change would get from the host is described and never made, a read
//! that landed says which levels it brought and leaves their pieces in the
//! PC's memory, and a copy from an image is completed as [`bring`] completes
//! it but for the upload, which needs a card (the last test here has one).

use std::sync::atomic::Ordering::Relaxed;

use super::in_ram::tests::{PIECE, image, pieces};
use super::*;
use crate::commit_pressure::CommitPressure;

/// One slice of 128 by 128 texels, four bytes each, with 8 levels.
const KEY: [u32; 14] = [3, 0, 0, 0, 128, 0, 128, 1 | (8 << 16), 28, 1, 0, 0, 0, 0];
/// One of 64 by 64 texels with 7 levels.
const OTHER: [u32; 14] = [3, 0, 0, 0, 64, 0, 64, 1 | (7 << 16), 28, 1, 0, 0, 0, 0];
const LEVELS: u32 = 8;
const CONTENT: Content = Content { path: 9, index: 4 };
const MIB: u64 = 1 << 20;

fn name(first: u32) -> Name {
    Name { path: CONTENT.path, index: CONTENT.index, first }
}

/// A store with room to spare on the card (it drops nothing of its own
/// accord), whose side is on with room for a megabyte.
fn store<T: StoreTexture>() -> Store<T> {
    let mut store = Store::<T> { limit: u64::MAX, ..Store::default() };
    store.ram.turn(true);
    store.ram.meter().set_limit(MIB);
    store
}

fn now() -> u64 {
    crate::host::now_ms()
}

/// A texture of the store's that the host made, of `bytes` on the card,
/// until it is refused.
#[derive(Clone)]
struct Made(Arc<(u64, std::sync::atomic::AtomicBool)>);

impl Made {
    fn of(bytes: u64) -> Self {
        Made(Arc::new((bytes, false.into())))
    }

    fn refuse(&self) {
        self.0.1.store(true, Relaxed);
    }
}

impl StoreTexture for Made {
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn unmade(&self) -> bool {
        self.0.1.load(Relaxed)
    }

    fn bytes(&self) -> Option<u64> {
        (!self.unmade()).then_some(self.0.0)
    }

    fn complete_for_reclaim(&self, _finished: u64) -> bool {
        !self.unmade()
    }

    fn placement(&self) -> Option<&crate::texheap::Placement> {
        None
    }
}

/// A texture of `name` enters `store` with `image`, and its one user lets it
/// go: kept on the card.
fn kept(store: &mut Store<Made>, name: Name, key: [u32; 14], image: &Arc<in_ram::Image>) -> Made {
    let texture = Made::of(64);
    assert!(store.enter_at(name, key, &texture, None, 1));
    store.attach(name, &texture, image.clone());
    store.release_at(name, &texture, 1, |_| {});
    assert!(store.kept.values().any(|kept| *kept == name), "kept on the card");
    texture
}

#[test]
fn a_texture_the_store_drops_for_room_leaves_its_image_waiting() {
    let mut store = store::<Made>();
    let key = [5; 14];
    let taken = image(&store.ram, 3, 6, 10);
    let texture = kept(&mut store, name(3), key, &taken);
    assert!(store.image_of(name(3), &texture).is_some_and(|image| Arc::ptr_eq(&image, &taken)));
    assert!(store.ram.take(name(3), &key, now()).is_none(), "on the card: nothing waits");
    // A texture of other content with no image, kept beside it.
    let other = Name { index: CONTENT.index + 1, ..name(3) };
    let plain = Made::of(64);
    assert!(store.enter_at(other, key, &plain, None, 1));
    store.release_at(other, &plain, 1, |_| {});
    assert_eq!(store.kept_bytes, 128);
    assert_eq!(store.drop_oldest(2, crate::cardmem::KeptDrop::Ceiling), Some(64));
    assert_eq!(store.drop_oldest(2, crate::cardmem::KeptDrop::Target), Some(64));
    assert!(store.by_name.is_empty());
    let back = store.ram.take(name(3), &key, now()).expect("its image waits");
    assert!(Arc::ptr_eq(&back, &taken), "the very image the texture had");
    assert!(store.ram.take(other, &key, now()).is_none(), "a texture with no image leaves none");
    let counts = store.ram.take_counts().0;
    assert_eq!((counts.parked, counts.parked_bytes), (1, 3 * PIECE));
}

#[test]
fn a_refused_texture_leaves_no_image_waiting() {
    let mut store = store::<Made>();
    let key = [5; 14];
    // Refused while a handle showed it: it leaves the store at its release.
    let shown = Made::of(64);
    let taken = image(&store.ram, 3, 6, 10);
    assert!(store.enter_at(name(3), key, &shown, None, 1));
    store.attach(name(3), &shown, taken);
    shown.refuse();
    store.release_at(name(3), &shown, 1, |_| {});
    assert!(store.by_name.is_empty());
    assert!(store.ram.take(name(3), &key, now()).is_none());
    // Refused while it was kept: it leaves at the next drop.
    let taken = image(&store.ram, 2, 6, 20);
    let texture = kept(&mut store, name(2), key, &taken);
    texture.refuse();
    assert!(store.drop_oldest(2, crate::cardmem::KeptDrop::Ceiling).is_some());
    assert!(store.ram.take(name(2), &key, now()).is_none());
    drop(taken);
    assert_eq!(store.ram.take_gone().len(), 2, "both images went, to be freed");
    assert_eq!(store.ram.meter().held(), 0);
}

#[test]
fn a_texture_that_takes_a_kept_ones_place_takes_its_images_place_too() {
    let mut store = store::<Made>();
    let key = [5; 14];
    let older = image(&store.ram, 3, 6, 10);
    let first = kept(&mut store, name(3), key, &older);
    // Read again and entered under the name: the kept one is dropped for it.
    let second = Made::of(64);
    assert!(store.enter_at(name(3), key, &second, None, 2));
    assert!(store.image_of(name(3), &second).is_none(), "the newer texture has no image of the older's");
    assert!(store.image_of(name(3), &first).is_none());
    assert!(store.ram.take(name(3), &key, now()).is_none(), "and the older's does not wait");
    let newer = image(&store.ram, 3, 6, 20);
    store.attach(name(3), &second, newer.clone());
    // An image for a texture that is not the name's is not attached.
    let stray = image(&store.ram, 3, 6, 30);
    store.attach(name(3), &first, stray);
    store.attach(name(7), &second, older);
    assert!(store.image_of(name(3), &second).is_some_and(|image| Arc::ptr_eq(&image, &newer)));
    assert!(store.image_of(name(7), &second).is_none());
}

#[test]
fn with_the_side_off_nothing_is_kept_or_given_out() {
    let lender = store::<Made>();
    let taken = image(&lender.ram, 3, 6, 10);
    let mut store = Store::<Made> { limit: u64::MAX, ..Store::default() };
    let key = [5; 14];
    kept(&mut store, name(3), key, &taken);
    assert!(store.drop_oldest(2, crate::cardmem::KeptDrop::Ceiling).is_some());
    assert!(store.ram.take(name(3), &key, now()).is_none());
    assert!(store.ram.room(CommitPressure::Normal).is_none());
}

/// One in-place handle's record, and what the title, the front end, the
/// storage queue and the side's thread do with it.
struct Handle {
    r: Record,
    counts: [AtomicU64; SHORT_COUNTS],
    /// Each texture shown since the hand-out: its first level, and the
    /// pieces copied into it on the card from the texture shown before it.
    shown: Vec<(u32, usize)>,
}

impl Handle {
    /// A handle of description `key` that holds no level yet.
    fn of(key: [u32; 14]) -> Self {
        let range = Range {
            kind: Kind::InPlace,
            texinfo: 0,
            class: 0,
            desc: key,
            first: LEVELS,
            size: 0,
            cpu_read: false,
            shifted: false,
            content: Some(CONTENT),
        };
        let r = Record {
            range,
            key: crate::resource::placed_desc_key(&key),
            shown: None,
            shown_name: None,
            shown_whole: false,
            shown_hashes: None,
            shown_ram: None,
            target: LEVELS,
            changes: VecDeque::new(),
            next_change: 0,
            short: false,
            again_failed: 0,
            cpu_slices: BTreeMap::new(),
            cpu_image: None,
            loaded: None,
        };
        Handle { r, counts: std::array::from_fn(|_| AtomicU64::new(0)), shown: Vec::new() }
    }

    /// The title grows or drops the handle to the levels from `first` on:
    /// the change's number, what the layer asked the reads to bring
    /// ([`set_levels`]) and, if the change is answered from the PC's memory,
    /// its copy from there. The front end asks for one read of a change
    /// that reads ([`wants_reads`]) and issues the change.
    fn levels(&mut self, store: &mut Store, first: u32) -> (u64, Option<u32>, Option<in_ram::Bring>) {
        let asked = set_levels_in(store, &mut self.r, first, true, |shape: &Shape| Hosted::described_for_test(shape, false));
        let job = bring_of(&mut self.r, HANDLE);
        let c = self.r.changes.back_mut().expect("a change was opened");
        assert_eq!(c.from_ram, job.is_some());
        assert_eq!(c.open, u32::from(c.from_ram), "a copy from the PC's memory is waited for as one read is");
        let reads = !(c.found || c.from_ram) && c.new.0 < c.new.1;
        c.open += u32::from(reads);
        c.issued = true;
        let id = c.id;
        self.advance(store);
        (id, asked, job)
    }

    /// A read of change `id` landed and brought the levels `levels`. With
    /// `salt`, their bytes stay in the PC's memory, each level's its number
    /// plus `salt`; without, they found no room there.
    fn lands(&mut self, store: &mut Store, id: u64, levels: std::ops::Range<u32>, salt: Option<u8>) {
        let c = self.r.changes.iter_mut().find(|c| c.id == id).expect("the change is open");
        c.done.extend(levels.clone().map(|level| (level, 0)).collect());
        if let Some(salt) = salt {
            c.ram.extend(pieces(store.ram.meter(), levels, salt));
        }
        c.open -= 1;
        self.advance(store);
    }

    /// The pieces [`bring`] copies for `job`: its image's, of the levels
    /// its change brings.
    fn copied(job: &in_ram::Bring) -> in_ram::Pieces {
        let (levels, slices) = piece_bounds(job.shape.layout(), job.new);
        levels
            .flat_map(|level| (0..slices).map(move |slice| (level, slice)))
            .map(|(level, slice)| {
                let piece = job.image.piece(level, slice).expect("the image covers the change");
                ((level, slice), piece.clone())
            })
            .collect()
    }

    /// The side's thread copied the levels of `job`'s change from its image.
    fn brought(&mut self, store: &mut Store, job: in_ram::Bring) {
        let copied = Self::copied(&job);
        let bytes = copied.len() as u64 * PIECE;
        assert!(brought_in(&mut store.ram, &mut self.r, job.id, Some((copied, bytes))));
        self.advance(store);
    }

    fn advance(&mut self, store: &mut Store) {
        let shown = &mut self.shown;
        advance_with(
            store,
            HANDLE,
            &mut self.r,
            &mut |_: u64, _: &Record, first: u32, _: Arc<Shape>, _: Arc<Hosted>, ops: Vec<Op>| {
                let copied: usize = ops
                    .iter()
                    .map(|op| match op {
                        Op::Copy { subresources, .. } => subresources.len(),
                        _ => 0,
                    })
                    .sum();
                shown.push((first, copied));
            },
            &self.counts,
        );
    }

    /// The first level of the texture shown, whether it holds every piece
    /// of its levels, and whether it has an image.
    fn shows(&self) -> Option<(u32, bool, bool)> {
        self.r.shown.as_ref().map(|(first, ..)| (*first, self.r.shown_whole, self.r.shown_ram.is_some()))
    }

    /// The texture shown.
    fn texture(&self) -> Arc<Hosted> {
        self.r.shown.as_ref().expect("a texture is shown").2.clone()
    }

    /// What the image of the texture shown holds: each level it has, and
    /// the byte its piece is filled with.
    fn image_bytes(&self) -> Vec<(u32, u8)> {
        let image = self.r.shown_ram.as_ref().expect("the texture shown has an image");
        (0..LEVELS)
            .filter_map(|level| {
                let bytes = image.piece(level, 0)?.bytes();
                assert_eq!(bytes.len() as u64, PIECE);
                assert!(bytes.iter().all(|byte| *byte == bytes[0]), "one read's bytes");
                Some((level, bytes[0]))
            })
            .collect()
    }
}

/// What every level from 3 on holds when each was read with no salt.
const FROM_3: [(u32, u8); 5] = [(3, 3), (4, 4), (5, 5), (6, 6), (7, 7)];

#[test]
fn a_texture_that_left_the_card_comes_back_from_the_pc_memory_with_its_own_bytes() {
    let mut store = store::<Arc<Hosted>>();
    let mut first = Handle::of(KEY);
    // Levels 5 to 7 by one read, then a growth to level 3 by another.
    let (id, _, job) = first.levels(&mut store, 5);
    assert!(job.is_none(), "nothing waits yet: read");
    first.lands(&mut store, id, 5..LEVELS, Some(0));
    assert_eq!(first.shows(), Some((5, true, true)));
    let (id, _, job) = first.levels(&mut store, 3);
    assert!(job.is_none());
    first.lands(&mut store, id, 3..5, Some(0));
    assert_eq!(first.shows(), Some((3, true, true)));
    assert_eq!(first.shown, [(5, 0), (3, 3)], "levels 5, 6 and 7 were copied on the card");
    assert_eq!(first.image_bytes(), FROM_3, "their bytes are those of the image they were copied from");
    assert_eq!(store.ram.meter().held(), 5 * PIECE, "each level's bytes once");

    // The title lets the handle go and the store drops its texture for
    // room, which leaves its image waiting (the store's tests above).
    let left = store.image_of(name(3), &first.texture()).expect("the store's texture has the image");
    let_go(&mut store, &first.r);
    record_images_go(&mut store.ram, &mut first.r);
    assert!(store.by_name.is_empty());
    store.ram.left(name(3), first.r.key, left, now());

    // Handed out again from level 3: answered from the PC's memory.
    let mut second = Handle::of(KEY);
    let (id, asked, job) = second.levels(&mut store, 3);
    let job = job.expect("answered from the PC's memory");
    assert_eq!((job.id, job.new, asked), (id, (3, LEVELS), None));
    let c = second.r.changes.back().expect("the change waits for its copy");
    assert!(c.issued && c.open == 1 && !c.found && c.from_ram, "no read was asked for");
    assert!(!second.r.changes.iter().any(|c| c.open > 0 && !c.from_ram), "nor is one said to be on its way");
    assert_eq!(second.shows(), None, "nothing is shown before its levels are copied");
    assert!(store.ram.take(name(3), &second.r.key, now()).is_none(), "an image is given out once");
    second.brought(&mut store, job);
    assert_eq!(second.shows(), Some((3, true, true)));
    assert_eq!(second.shown, [(3, 0)], "every level came from the PC's memory, none from another texture");
    assert_eq!(second.image_bytes(), FROM_3);
    assert_eq!(store.ram.meter().held(), 5 * PIECE, "the same memory: nothing was taken in again");
    assert!(store.image_of(name(3), &second.texture()).is_some(), "the texture is the store's, with its image");
    let counts = store.ram.take_counts().0;
    assert_eq!((counts.parked, counts.returned, counts.returned_bytes), (1, 1, 5 * PIECE));
}

#[test]
fn a_name_read_again_is_answered_from_the_newer_texture_not_from_what_waited() {
    let mut store = store::<Arc<Hosted>>();
    // A read of the levels from 3 on is on its way: nothing waited when its
    // change was opened.
    let mut reader = Handle::of(KEY);
    let (id, _, job) = reader.levels(&mut store, 3);
    assert!(job.is_none());
    // Meanwhile an older texture of the name leaves the card, and its image
    // begins to wait.
    let older = image(&store.ram, 3, LEVELS, 100);
    store.ram.left(name(3), reader.r.key, older, now());
    // The read lands. The texture made from it is the name's now, and what
    // waited goes.
    reader.lands(&mut store, id, 3..LEVELS, Some(0));
    assert_eq!(reader.shows(), Some((3, true, true)));
    assert!(store.ram.take(name(3), &reader.r.key, now()).is_none());
    // The next handle of the name is given the texture on the card, whose
    // image holds the bytes read.
    let mut next = Handle::of(KEY);
    let (_, _, job) = next.levels(&mut store, 3);
    assert!(job.is_none());
    assert_eq!(next.shows(), Some((3, true, true)), "found in the store: shown at once");
    assert_eq!(next.image_bytes(), FROM_3);
    let counts = store.ram.take_counts().0;
    assert_eq!((counts.parked, counts.returned, counts.replaced), (1, 0, 1));
}

#[test]
fn an_image_is_given_only_to_a_change_of_its_description_that_it_covers() {
    let mut store = store::<Arc<Hosted>>();
    // Under the name, the image of a texture of another description.
    let mut handle = Handle::of(KEY);
    let other = crate::resource::placed_desc_key(&OTHER);
    assert_ne!(other, handle.r.key);
    let foreign = image(&store.ram, 3, LEVELS, 100);
    store.ram.left(name(3), other, foreign, now());
    let (id, _, job) = handle.levels(&mut store, 3);
    assert!(job.is_none(), "read from the drive");
    handle.lands(&mut store, id, 3..LEVELS, Some(0));
    assert_eq!(handle.image_bytes(), FROM_3);
    // An image that lacks a level the change brings.
    let mut finer = Handle::of(KEY);
    let lacking = image(&store.ram, 3, LEVELS, 100);
    store.ram.left(name(2), finer.r.key, lacking, now());
    let (id, _, job) = finer.levels(&mut store, 2);
    assert!(job.is_none(), "read from the drive");
    assert!(store.ram.take(name(2), &finer.r.key, now()).is_none(), "nor does it wait for another change");
    finer.lands(&mut store, id, 2..LEVELS, Some(0));
    assert_eq!(finer.image_bytes(), [(2, 2), (3, 3), (4, 4), (5, 5), (6, 6), (7, 7)]);
    // A drop brings no level: it takes nothing from the PC's memory.
    let waiting = image(&store.ram, 6, LEVELS, 100);
    store.ram.left(name(6), finer.r.key, waiting, now());
    let (_, _, job) = finer.levels(&mut store, 6);
    assert!(job.is_none());
    assert_eq!(finer.shows(), Some((6, true, true)));
    assert_eq!(finer.image_bytes(), [(6, 6), (7, 7)], "the levels kept, from the image of the texture they were copied from");
    assert!(store.ram.take(name(6), &finer.r.key, now()).is_none(), "a texture of the name was made again");
}

#[test]
fn a_texture_with_a_piece_missing_has_no_image_and_none_is_made_from_it() {
    let mut store = store::<Arc<Hosted>>();
    let mut handle = Handle::of(KEY);
    // The read's bytes found no room in the PC's memory.
    let (id, _, _) = handle.levels(&mut store, 5);
    handle.lands(&mut store, id, 5..LEVELS, None);
    assert_eq!(handle.shows(), Some((5, true, false)), "whole on the card, with no image");
    // A growth keeps levels 5 to 7 of it: its image would lack them.
    let (id, _, _) = handle.levels(&mut store, 3);
    handle.lands(&mut store, id, 3..5, Some(0));
    assert_eq!(handle.shows(), Some((3, true, false)));
    assert!(store.image_of(name(3), &handle.texture()).is_none());
    // What the growth's read left in the PC's memory goes with its change.
    drop(store.ram.take_gone());
    assert_eq!(store.ram.meter().held(), 0);
    // A read that leaves the bytes of two of its three levels only.
    let mut partial = Handle::of(KEY);
    partial.levels(&mut store, 5);
    let c = partial.r.changes.back_mut().expect("the change is open");
    c.done.extend(vec![(5, 0), (6, 0), (7, 0)]);
    c.ram.extend(pieces(store.ram.meter(), 5..7, 0));
    c.open -= 1;
    partial.advance(&mut store);
    assert_eq!(partial.shows(), Some((5, true, false)));
}

#[test]
fn a_texture_the_host_refused_loses_its_image() {
    let mut store = store::<Arc<Hosted>>();
    let mut handle = Handle::of(KEY);
    let (id, _, _) = handle.levels(&mut store, 5);
    handle.lands(&mut store, id, 5..LEVELS, Some(0));
    assert_eq!(handle.shows(), Some((5, true, true)));
    // The host refuses it after the change completed it.
    let texture = handle.texture();
    texture.refuse();
    refused_in(&mut store, &mut handle.r, &texture);
    assert!(handle.r.shown_ram.is_none());
    assert!(store.by_name.is_empty());
    assert!(store.ram.take(name(5), &handle.r.key, now()).is_none(), "nothing of it waits");
    drop(store.ram.take_gone());
    assert_eq!(store.ram.meter().held(), 0);
    // An image that waits is not taken for a texture the host has no memory for.
    let waiting = image(&store.ram, 3, LEVELS, 0);
    store.ram.left(name(3), handle.r.key, waiting, now());
    set_levels_in(&mut store, &mut handle.r, 3, true, |shape: &Shape| Hosted::described_for_test(shape, true));
    assert!(bring_of(&mut handle.r, HANDLE).is_none());
    assert!(store.ram.take(name(3), &handle.r.key, now()).is_some(), "it waits on, for a texture that can be made");
}

#[test]
fn a_copy_that_cannot_be_made_loses_the_change_its_levels_as_a_read_that_failed() {
    let mut store = store::<Arc<Hosted>>();
    let mut handle = Handle::of(KEY);
    let waiting = image(&store.ram, 3, LEVELS, 0);
    store.ram.left(name(3), handle.r.key, waiting, now());
    let (id, _, job) = handle.levels(&mut store, 3);
    let job = job.expect("answered from the PC's memory");
    // There was no upload memory for it.
    assert!(brought_in(&mut store.ram, &mut handle.r, id, None));
    handle.advance(&mut store);
    assert_eq!(handle.shows(), Some((3, false, false)), "short of its levels, with no image");
    assert!(handle.r.short);
    // The next growth is asked to bring them again, and reads them.
    let (again, asked, none) = handle.levels(&mut store, 2);
    assert!(none.is_none());
    assert_eq!(asked, Some(LEVELS), "every level from 2 on");
    handle.lands(&mut store, again, 2..LEVELS, Some(0));
    assert_eq!(handle.shows(), Some((2, true, true)));
    assert!(!handle.r.short);
    // A copy whose change is gone (the handle was released): its pieces
    // are dropped, and nothing is completed.
    let copied = Handle::copied(&job);
    assert!(!brought_in(&mut store.ram, &mut handle.r, id, Some((copied, 5 * PIECE))));
    assert_eq!(handle.shows(), Some((2, true, true)));
    assert_eq!(store.ram.take_counts().0.returned, 0);
}

#[test]
fn a_trim_during_a_bring_keeps_the_upload_but_no_cache_copy() {
    let mut store = store::<Arc<Hosted>>();
    let mut handle = Handle::of(KEY);
    let waiting = image(&store.ram, 3, LEVELS, 0);
    store.ram.left(name(3), handle.r.key, waiting, now());
    let (id, _, job) = handle.levels(&mut store, 3);
    let job = job.expect("a pending upload");
    let copied = Handle::copied(&job);
    assert!(store.ram.current_pieces(&copied));
    store.ram.give_up();
    assert!(!store.ram.current_pieces(&copied));
    assert!(brought_in(&mut store.ram, &mut handle.r, id, Some((copied, 5 * PIECE))));
    assert!(handle.r.changes[0].ram.is_empty());
    assert!(!brought_in(&mut store.ram, &mut handle.r, id, None));
    drop(job);
    assert_eq!(store.ram.meter().held(), 0);
    handle.advance(&mut store);
    assert_eq!(handle.shows(), Some((3, true, false)));
}

#[test]
fn a_queued_upload_cannot_refill_the_cache_after_the_limit_falls() {
    let mut store = store::<Arc<Hosted>>();
    let mut handle = Handle::of(KEY);
    let waiting = image(&store.ram, 3, LEVELS, 0);
    store.ram.left(name(3), handle.r.key, waiting, now());
    let (_, _, job) = handle.levels(&mut store, 3);
    let job = job.expect("queued before the limit fell");
    let mut m = Mips { store, ..Mips::default() };
    let (_, gone, meter) = tend_in(&mut m, now(), |_| 0);
    drop(gone);
    assert_eq!(meter.held(), 5 * PIECE, "the queued job still owns its source");
    drop(tend_in(&mut m, now(), |_| MIB));
    handle.brought(&mut m.store, job);
    assert_eq!(handle.shows(), Some((3, true, false)), "upload only");
    assert_eq!(meter.held(), 0);
    let mut fresh = Handle::of(KEY);
    let (id, _, _) = fresh.levels(&mut m.store, 2);
    fresh.lands(&mut m.store, id, 2..LEVELS, Some(0));
    assert_eq!(fresh.shows(), Some((2, true, true)), "a fresh read can be kept");
}

#[test]
fn a_reused_slot_does_not_prepare_the_old_handles_upload() {
    let mut store = store::<Arc<Hosted>>();
    let mut handle = Handle::of(KEY);
    let waiting = image(&store.ram, 3, LEVELS, 0);
    store.ram.left(name(3), handle.r.key, waiting, now());
    let (_, _, job) = handle.levels(&mut store, 3);
    let mut job = job.expect("a pending upload");
    job.handle = handle_of(0, 1);
    let mut slots = [Slot { generation: 1, record: Some(handle.r) }];
    assert!(pending_bring(&mut slots, &job));
    slots[0].generation = 2;
    assert!(!pending_bring(&mut slots, &job));
}

#[test]
fn when_windows_runs_short_of_commit_every_byte_held_goes_at_once() {
    let mut store = store::<Arc<Hosted>>();
    let mut handle = Handle::of(KEY);
    let (id, _, _) = handle.levels(&mut store, 5);
    handle.lands(&mut store, id, 5..LEVELS, Some(0));
    // A growth with two reads, of which one has landed.
    let (growth, _, _) = handle.levels(&mut store, 3);
    handle.r.changes.back_mut().expect("the growth is open").open += 1;
    handle.lands(&mut store, growth, 3..4, Some(0));
    assert_eq!(handle.r.changes.len(), 1);
    // And an image that waits.
    let waiting = image(&store.ram, 0, LEVELS, 50);
    store.ram.left(name(0), handle.r.key, waiting, now());
    let meter = store.ram.meter().clone();
    assert_eq!(meter.held(), (3 + 1 + 8) * PIECE);
    let key = handle.r.key;
    let mips = Mutex::new(Some(Mips { store, slots: vec![Slot { generation: 1, record: Some(handle.r) }], ..Mips::default() }));
    trim_kept_in(&mips, CommitPressure::Normal, 1);
    assert_eq!(meter.held(), 12 * PIECE, "at normal pressure nothing goes");
    trim_kept_in(&mips, CommitPressure::Tight, 1);
    assert_eq!(meter.held(), 0, "freed by the call itself");
    let mut guard = mips.lock().unwrap_or_else(|e| e.into_inner());
    let m = guard.as_mut().expect("the handles");
    let r = m.slots[0].record.as_ref().expect("the record");
    assert!(r.shown_ram.is_none(), "the texture shown has no image");
    assert!(r.changes[0].ram.is_empty(), "the open change holds no piece");
    assert!(m.store.by_name.values().all(|stored| stored.ram.is_none()));
    assert!(m.store.ram.take(name(0), &key, now()).is_none(), "nothing waits");
    assert!(m.store.ram.room(CommitPressure::Tight).is_none(), "and nothing is taken in while it lasts");
    assert!(m.store.ram.room(CommitPressure::Critical).is_none());
}

#[test]
fn when_the_limit_falls_under_what_the_textures_on_the_card_hold_their_images_go_too() {
    let mut store = store::<Arc<Hosted>>();
    let mut handle = Handle::of(KEY);
    let (id, _, _) = handle.levels(&mut store, 5);
    handle.lands(&mut store, id, 5..LEVELS, Some(0));
    let waiting = image(&store.ram, 0, 2, 50);
    store.ram.left(name(0), handle.r.key, waiting, now());
    let mut m = Mips { store, slots: vec![Slot { generation: 1, record: Some(handle.r) }], ..Mips::default() };
    let shown_has_image = |m: &Mips| m.slots[0].record.as_ref().expect("the record").shown_ram.is_some();
    // Room for all five pieces and more: nothing goes.
    let (tended, gone, meter) = tend_in(&mut m, now(), |held| {
        assert_eq!(held, 5 * PIECE);
        16 * PIECE
    });
    assert_eq!((tended.waiting, tended.waiting_bytes, tended.limit), (1, 2 * PIECE, 16 * PIECE));
    assert!(gone.is_empty());
    // Room for four: the image that waits goes, the texture's stays.
    let (tended, gone, _) = tend_in(&mut m, now(), |_| 4 * PIECE);
    assert_eq!((tended.waiting, tended.counts.over_limit), (0, 1));
    drop(gone);
    assert_eq!(meter.held(), 3 * PIECE);
    assert!(shown_has_image(&m));
    // Room for two, less than the texture on the card holds: its image goes.
    let (_, gone, _) = tend_in(&mut m, now(), |_| 2 * PIECE);
    drop(gone);
    assert_eq!(meter.held(), 0);
    assert!(!shown_has_image(&m));
    assert!(m.store.by_name.values().all(|stored| stored.ram.is_none()));
    assert_eq!(meter.limit(), 2 * PIECE, "and no more is taken in than the limit");
}

/// The tight rows of the subresource `sub` at `footprint` in upload memory
/// mapped at `base`.
///
/// # Safety
/// `base` holds the footprint, written before this call.
unsafe fn rows_of(base: *const u8, sub: u32, footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT, rows: u32, row_bytes: u32) -> Vec<u8> {
    // SAFETY: the caller's.
    unsafe { tight_upload(base, &[(sub, footprint)], rows, row_bytes) }
}

#[test]
#[ignore = "requires a D3D12 host"]
fn a_texture_back_from_the_pc_memory_is_uploaded_with_the_bytes_its_read_brought() {
    assert!(crate::host::host().is_some());
    // Three slices of 53 by 32 texels, four bytes each, with 2 levels.
    let desc = [3, 0, 0, 0, 53, 0, 32, 3 | (2 << 16), 28, 1, 0, 0, 0, 0];
    let shape = crate::texevents::handle_shape(&desc, 0).unwrap();
    let hosted = Hosted::for_handle(&shape).unwrap();
    let layout = shape.layout();
    let mut tiled = vec![0; layout.size as usize];
    let mut expected = BTreeMap::new();
    for slice in 0..layout.slices {
        for level in 0..layout.desc.mips {
            let mip = &layout.mips[level as usize];
            let row = mip.width * layout.desc.element_bytes;
            let pixels: Vec<u8> = (0..row * mip.height).map(|i| (i * 17 + i / 11 + slice * 53 + level * 29) as u8).collect();
            layout.tile(&mut tiled, level, slice, &pixels, row as usize, pixels.len()).unwrap();
            expected.insert((level, slice), (pixels, mip.height, row));
        }
    }
    let side = in_ram::tests::side(8 * MIB);
    let plain = detile(&shape, &hosted, (0, 2), 0, &tiled, false, None, DETILED_BYTES, true);
    let kept = detile_kept(&shape, &hosted, (0, 2), 0, &tiled, false, None, DETILED_BYTES, true, side.room(CommitPressure::Normal).as_ref(), false);
    assert!(!plain.misplaced && !kept.misplaced);
    assert_eq!(kept.done, [(0, 0), (1, 0), (0, 1), (1, 1), (0, 2), (1, 2)]);
    assert_eq!(kept.done, plain.done);
    assert_eq!(kept.hashes, plain.hashes, "what is uploaded is the same with the bytes kept as without");
    assert_eq!(kept.ram.len(), 6, "every piece is kept");
    assert!(plain.ram.is_empty());

    // What is kept of each piece is what was tiled, and so is what its upload holds.
    let Some(Op::Upload { copies: read, .. }) = &kept.upload else { panic!("the read is uploaded") };
    for ((place, piece), (sub, footprint)) in kept.ram.iter().zip(read) {
        let (pixels, rows, row) = &expected[place];
        assert!(piece.fits(footprint, *rows), "{place:?}");
        let pitch = footprint.Footprint.RowPitch as usize;
        let held: Vec<u8> = piece.bytes().chunks(pitch).flat_map(|pitched| &pitched[..*row as usize]).copied().collect();
        assert_eq!(&held, pixels, "{place:?} in the PC's memory");
        // SAFETY: the upload is alive, and detiled just now.
        let uploaded = unsafe { rows_of(kept.base, *sub, *footprint, *rows, *row) };
        assert_eq!(&uploaded, pixels, "{place:?} in the read's upload");
    }

    // The texture left the card; one of its description is made again from the image.
    let image = side.compose(kept.ram, 0..2, &[], layout.slices, None).ok().expect("every piece is there");
    let again = Hosted::for_handle(&shape).unwrap();
    let back = bring_upload(&shape, &again, (0, 2), &image).expect("upload memory, and the same footprints");
    assert_eq!(back.pieces.len(), 6);
    let Op::Upload { copies, into, .. } = &back.upload else { panic!("an upload") };
    assert!(Arc::ptr_eq(into, &again));
    assert_eq!(copies.len(), 6);
    let mut bytes = 0;
    for (((place, piece), (sub, footprint)), (read_sub, _)) in back.pieces.iter().zip(copies).zip(read) {
        let (pixels, rows, row) = &expected[place];
        assert_eq!(sub, read_sub, "{place:?} goes into the subresource its read went into");
        // SAFETY: the upload is alive, and written before `bring_upload` returned.
        let uploaded = unsafe { rows_of(back.base, *sub, *footprint, *rows, *row) };
        assert_eq!(&uploaded, pixels, "{place:?} back from the PC's memory");
        bytes += piece.bytes().len() as u64;
    }
    assert_eq!(back.bytes, bytes);
    assert_eq!(side.meter().held(), bytes, "no byte was taken in for the way back");

    // A texture of another description is not filled from the image.
    let wider = [3, 0, 0, 0, 54, 0, 32, 3 | (2 << 16), 28, 1, 0, 0, 0, 0];
    let other_shape = crate::texevents::handle_shape(&wider, 0).unwrap();
    let other = Hosted::for_handle(&other_shape).unwrap();
    assert!(bring_upload(&other_shape, &other, (0, 2), &image).is_none());
    // Nor one of the description from an image that lacks a level.
    let lacking = side.compose(back.pieces.into_iter().filter(|((level, _), _)| *level == 1).collect(), 1..2, &[], layout.slices, None);
    assert!(bring_upload(&shape, &again, (0, 2), &lacking.ok().expect("level 1 alone")).is_none());
}
