//! Depth clears that a rebuild of the depth summary follows.
//!
//! A console clear can touch only the summary. A rebuild then exposes the old depth, thought to be zero at
//! the mirror. On the host a clear changes the texture itself. Try zero only within one uninterrupted list.

use std::sync::Arc;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_DEPTH_STENCIL_VIEW_DESC, D3D12_DSV_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
};

use crate::barriers::{self, LAYOUT_DEPTH_STENCIL_WRITE, WHOLE};
use crate::descriptor::RtvRecord;
use crate::host::HostList;
use crate::object::This;
use crate::resource::HostTexture;

/// The flag of `CopyResourceX` that rebuilds the depth summary.
pub(crate) const REBUILD: u32 = 0x10;

/// The console's resource flag that keeps the state "cleared" out of a part of the summary that holds depth.
pub(crate) const KEEPS_NO_CLEAR: u32 = 0x0100_0000;

/// Why the rebuild kept the texture as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Skip { NoClear, Drawn, Written, Cut, Shared, Layout, Shape }

/// The recording watches just the texture whose clear could still be repeated.
#[derive(Default)]
pub(crate) struct Writes {
    id: u64,
    shared: bool,
    skip: Option<Skip>,
}

impl Writes {
    /// Tier 2 heaps can put a buffer on the same pages as a depth texture.
    pub(crate) fn stage(&mut self, t: &crate::pipeline::Translated) {
        if t.stores_images || t.stores || t.stores_by_address {
            self.invalidate(None);
        }
    }

    /// Do not insert a clear after the last access or between the halves of a split barrier.
    pub(crate) fn end_access(&mut self, copy: &HostTexture) {
        if self.id == copy.id() {
            self.skip.get_or_insert(Skip::Layout);
        }
    }

    /// A named write, or a possible handoff through an alias with no known destination.
    pub(crate) fn invalidate(&mut self, copy: Option<&HostTexture>) {
        if copy.is_some_and(|c| c.id() == self.id) {
            self.skip = Some(Skip::Written);
        } else if self.shared {
            self.skip.get_or_insert(Skip::Shared);
        }
    }
}

/// A whole clear, with the plane range and layout for a possible second clear.
pub(crate) struct Clear {
    pub(crate) view: RtvRecord,
    pub(crate) flags: u32,
    pub(crate) copy: Arc<HostTexture>,
    pub(crate) sub: [u32; 6],
    pub(crate) layout: u32,
}

/// What to clear, or the reason for leaving the texture alone.
pub(crate) type Decision = Result<Clear, Skip>;

/// A single cleared plane says nothing about the layout of the other plane.
/// With one mip and slice each plane number is also its subresource index.
fn range(shape: [u32; 3], format: u32, desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>, flags: u32) -> Option<[u32; 6]> {
    if let Some(d) = desc {
        // SAFETY: only a plain 2D view selects the Texture2D member.
        if d.ViewDimension != D3D12_DSV_DIMENSION_TEXTURE2D || d.Flags.0 as u32 & flags != 0
            || unsafe { d.Anonymous.Texture2D.MipSlice } != 0 {
            return None;
        }
    }
    match (shape, format, flags) {
        ([1, 1, 1], 39 | 40 | 53 | 55, 1) => Some(WHOLE),
        ([1, 1, 2], 19 | 20 | 44 | 45, 3) => Some(WHOLE),
        ([1, 1, 2], 19 | 20 | 44 | 45, 1 | 2) => Some([flags >> 1, 0, 0, 0, 0, 0]),
        _ => None,
    }
}

/// A cut retains only the title address for the diagnostic.
#[derive(Default)]
pub(crate) struct LastClear(Option<(usize, Decision)>);

impl LastClear {
    #[cfg(test)]
    fn cleared(&mut self, view: RtvRecord, flags: u32, whole: bool, list: &HostList) -> bool {
        let copy = crate::resource::host_copy_made(view.resource).expect("a hosted test view");
        self.cleared_copy(view, flags, whole, list, copy)
    }

    /// Hold the exact DSV owner. A fresh lookup could arm a replacement that was never cleared.
    /// Returns whether a possible write to shared backing must now be tracked.
    pub(crate) fn cleared_copy(
        &mut self, view: RtvRecord, flags: u32, whole: bool, list: &HostList, copy: Arc<HostTexture>,
    ) -> bool {
        self.0 = Some((view.resource as usize, Err(Skip::Shape)));
        let flags = flags & 3;
        let Some((_, desc)) = crate::resource::texture_memory(view.resource) else { return false };
        if !whole || copy.rest().is_some() || !desc.is_2d() || desc.samples() != 1
            || copy.flags() & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0 as u32 == 0 {
            return false;
        }
        let Some(sub) = range(copy.shape(), copy.format(), view.depth_desc().as_ref(), flags) else { return false };
        // No other writer or handoff (including UNDEFINED in poolheap) in this list. Another queue must
        // already order its use of the same pages against the title's clear, and waits split the list.
        let shared = copy.pooled() || crate::resource::creation(view.resource) != crate::resource::Creation::Committed;
        list.pending_depth(|w| *w = Writes { id: copy.id(), shared, skip: None });
        let clear = Clear { view, flags, sub, layout: LAYOUT_DEPTH_STENCIL_WRITE, copy };
        self.0 = Some((view.resource as usize, Ok(clear)));
        shared
    }

    /// A draw affects only its depth target. A cut drops any clear, leaving just the reason.
    pub(crate) fn stop(&mut self, target: Option<usize>) {
        let Some((key, decision)) = &mut self.0 else { return };
        if decision.is_ok() && target.is_none_or(|d| d == *key) {
            *decision = Err(if target.is_some() { Skip::Drawn } else { Skip::Cut });
        }
    }

    /// Consume a matching clear once, using only this list's plane layouts.
    pub(crate) fn rebuilt(&mut self, resource: This, list: &HostList) -> Decision {
        let (_, decision) = self.0.take_if(|(key, _)| *key == resource as usize).ok_or(Skip::NoClear)?;
        let mut clear = decision?;
        if crate::resource::host_copy_at(resource) != Some(Arc::as_ptr(&clear.copy)) {
            return Err(Skip::Shared);
        }
        let writes = list.pending_depth(std::mem::take);
        if writes.id != clear.copy.id() { return Err(Skip::Cut); }
        if let Some(why) = writes.skip { return Err(why); }
        let layout = |plane| list.own_layout_of(&clear.copy, plane).unwrap_or(LAYOUT_DEPTH_STENCIL_WRITE);
        clear.layout = layout(u32::from(clear.flags == 2));
        if !barriers::depth_layout(clear.layout) || (clear.flags == 3 && layout(1) != clear.layout) {
            return Err(Skip::Layout);
        }
        Ok(clear)
    }
}

/// Report each outcome once. Return whether the clear was repeated.
pub(crate) fn report(resource: This, skip: Option<Skip>) -> bool {
    use Skip::*;
    use std::sync::Once;
    static SAID: [Once; Shape as usize + 2] = [const { Once::new() }; Shape as usize + 2];
    SAID[skip.map_or(0, |s| s as usize + 1)].call_once(|| {
        let pooled = crate::resource::host_copy_made(resource).is_some_and(|copy| copy.pooled());
        let backing = crate::resource::creation(resource);
        let placed = pooled || matches!(backing, crate::resource::Creation::Heap | crate::resource::Creation::PlacedView);
        let outcome = match skip {
            None => "repeated an untouched depth clear at 0",
            Some(NoClear) => "skipped (no clear)",
            Some(Drawn) => "skipped (drawn)",
            Some(Written) => "skipped (written)",
            Some(Cut) => "skipped (cut between clear and rebuild)",
            Some(Shared) => "skipped (shared memory)",
            Some(Layout) => "skipped (layout)",
            Some(Shape) => "skipped (shape)",
        };
        tracing::info!(pooled, placed, ?backing, "depth rebuild: {outcome}, {} (said once)", crate::resource::shape(resource));
    });
    skip.is_none()
}

/// Try the mirror correction only on explicit request.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| larp_core::switch::asked("LARP_DEPTH_REBUILD") == Some(true))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::host::pix_test_support::mock_host_list;
    use crate::resource::copyback_tests::{depth_stencil_texture, depth_texture, title_texture_hosted_by};
    use windows::core::Interface;

    /// An explicit DSV so a mock resource needs no host format query.
    pub(crate) fn view(resource: This, words: [u32; 6]) -> RtvRecord {
        let mut handle = [0u64; 16];
        let at = handle.as_mut_ptr() as u64;
        crate::descriptor::create_dsv(std::ptr::null(), resource, &raw const words, at);
        crate::descriptor::dsv_record(at).expect("the descriptor just written")
    }

    #[test]
    fn a_clear_is_consumed_once_and_ends_at_a_cut() {
        let (list, _) = mock_host_list();
        let (other, _) = mock_host_list();
        let (next, _) = mock_host_list();
        let copy = depth_stencil_texture();
        let title = title_texture_hosted_by(copy.clone());
        let d = title.as_raw().cast_const().cast();
        let view = view(d, [20, 3, 0, 0, 0, 0]);
        let mut last = LastClear::default();
        // The card test runs this earlier-recorded copy between the two parts.
        other.uses(d, &copy, 0x400);
        last.cleared(view, 3, true, &list);
        last.stop(None);
        assert_eq!(last.rebuilt(d, &next).err(), Some(Skip::Cut));
        last.cleared(view, 0xffff_fff3, true, &list);
        other.uses(d, &copy, 0x400);
        let clear = last.rebuilt(d, &list).expect("recording another list cannot interrupt this one");
        assert_eq!((clear.view.resource, clear.flags, clear.sub), (d, 3, WHOLE));
        assert_eq!(last.rebuilt(d, &list).err(), Some(Skip::NoClear));
        last.cleared(view, 3, true, &list);
        last.cleared(view, 3, false, &list);
        assert_eq!(last.rebuilt(d, &list).err(), Some(Skip::Shape));
    }

    #[test]
    fn a_replacement_before_tracking_cannot_inherit_the_clear() {
        let (list, _) = mock_host_list();
        let original = depth_stencil_texture();
        let replacement = depth_stencil_texture();
        let title = title_texture_hosted_by(replacement.clone());
        let d = title.as_raw().cast_const().cast();
        let dsv = view(d, [20, 3, 0, 0, 0, 0]);
        let mut last = LastClear::default();
        last.cleared_copy(dsv, 3, true, &list, original);
        assert_eq!(last.rebuilt(d, &list).err(), Some(Skip::Shared));
        last.cleared_copy(dsv, 3, true, &list, replacement);
        assert!(last.rebuilt(d, &list).is_ok());
    }

    #[test]
    fn writes_and_discards_in_this_list_stop_the_clear() {
        let (list, _) = mock_host_list();
        let copy = depth_stencil_texture();
        let title = title_texture_hosted_by(copy.clone());
        let d = title.as_raw().cast_const().cast();
        let view = view(d, [20, 3, 0, 0, 0, 0]);
        let mut last = LastClear::default();
        for state in [0x800, 0x400, 0x1000, 0x8] {
            list.uses(d, &copy, state);
            last.cleared(view, 3, true, &list);
            list.uses(d, &copy, state);
            assert_eq!(last.rebuilt(d, &list).err(), (state != 0x800).then_some(Skip::Written));
        }
        last.cleared(view, 3, true, &list);
        let discard = crate::barriers::discard_whole(&copy.texture, LAYOUT_DEPTH_STENCIL_WRITE);
        list.stated_batch(std::slice::from_ref(&copy), &mut [discard], &[(0, false, false)], &mut Vec::new());
        assert_eq!(last.rebuilt(d, &list).err(), Some(Skip::Written));
        // Different host copies, both title objects at the same address.
        let alias = depth_texture();
        let owner = title_texture_hosted_by(alias.clone());
        let other = owner.as_raw().cast_const().cast();
        last.cleared(view, 3, true, &list);
        assert_eq!(last.rebuilt(other, &list).err(), Some(Skip::NoClear));
        list.uses(other, &alias, 0x400);
        assert_eq!(last.rebuilt(d, &list).err(), Some(Skip::Shared));
    }

    #[test]
    fn a_shared_clear_sees_buffer_stores_and_copies_to_an_already_held_pool_buffer() {
        crate::host::alone_in_process::alone(
            module_path!(), "a_shared_clear_sees_buffer_stores_and_copies_to_an_already_held_pool_buffer",
            &[("LARP_DEPTH_REBUILD", "1")], || {
                use crate::shadow::Shadow;
                let (list, _log) = mock_host_list();
                let copy = crate::resource::copyback_tests::pooled_depth_stencil_texture();
                let title = title_texture_hosted_by(copy);
                let d = title.as_raw().cast_const().cast();
                let dsv = view(d, [20, 3, 0, 0, 0, 0]);
                let mut last = LastClear::default();
                for stores in [false, true] {
                    let stage = crate::pipeline::test_stage_with_root_uavs("00000000000fb1d4", vec![(0, 0)], stores);
                    assert!(last.cleared(dsv, 3, true, &list));
                    list.pending_depth(|writes| writes.stage(stage.translated()));
                    assert_eq!(last.rebuilt(d, &list).err(), stores.then_some(Skip::Shared));
                }
                let start = 0x10_000;
                for buffer in [Shadow::test_owned(start, 4096, false), Shadow::test_pooled(start, 4096)] {
                    list.hold_copy(&buffer);
                    assert!(last.cleared(dsv, 3, true, &list));
                    buffer.gpu_writes(&list, start, 4);
                    assert_eq!(last.rebuilt(d, &list).err(), buffer.aliased_pool().then_some(Skip::Shared));
                }
            },
        );
    }

    #[test]
    fn only_a_single_mip_and_slice_can_be_repeated() {
        let desc = |words| view(std::ptr::null(), words).depth_desc();
        let one = desc([40, 3, 0, 0, 0, 0]);
        assert_eq!(range([1, 1, 1], 40, one.as_ref(), 1), Some(WHOLE));
        assert_eq!(range([2, 1, 1], 40, one.as_ref(), 1), None);
        assert_eq!(range([1, 2, 1], 40, one.as_ref(), 1), None);
        for words in [[40, 3, 0, 1, 0, 0], [40, 4, 0, 0, 0, 1], [40, 3, 1, 0, 0, 0]] {
            assert_eq!(range([1, 1, 1], 40, desc(words).as_ref(), 1), None, "{words:?}");
        }
        assert_eq!(range([1, 1, 1], 20, None, 1), None, "unknown stencil layout");
    }

    #[test]
    fn a_read_layout_needs_a_completed_transition_and_open_access() {
        use crate::barriers::{ACCESS_COPY_SOURCE, ACCESS_NO_ACCESS, LAYOUT_COPY_SOURCE, SYNC_COPY, SYNC_NONE, SYNC_SPLIT};
        let copy = depth_stencil_texture();
        let title = title_texture_hosted_by(copy.clone());
        let d = title.as_raw().cast_const().cast();
        let dsv = view(d, [20, 3, 0, 0, 0, 0]);
        for sync in [SYNC_COPY, SYNC_NONE, SYNC_SPLIT] {
            let (list, _) = mock_host_list();
            let mut last = LastClear::default();
            last.cleared(dsv, 3, true, &list);
            let [mut to, _] = barriers::around(&copy.texture, WHOLE, LAYOUT_DEPTH_STENCIL_WRITE, ACCESS_COPY_SOURCE);
            to.sync[1] = sync;
            if sync != SYNC_COPY {
                to.access[1] = ACCESS_NO_ACCESS;
            }
            let says = [(0, false, sync == SYNC_NONE)];
            list.stated_batch(std::slice::from_ref(&copy), &mut [to], &says, &mut Vec::new());
            let result = last.rebuilt(d, &list).map(|c| c.layout);
            assert_eq!(result, if sync == SYNC_COPY { Ok(LAYOUT_COPY_SOURCE) } else { Err(Skip::Layout) });
        }
    }

    #[test]
    fn a_stencil_transition_does_not_move_depth() {
        use crate::barriers::{LAYOUT_COPY_SOURCE, title_transition};
        let title = title_texture_hosted_by(depth_stencil_texture());
        let resource = title.as_raw().cast_const().cast();
        let dsv = view(resource, [20, 3, 0, 0, 0, 0]);
        for flags in [1, 2, 3] {
            let (list, _) = mock_host_list();
            let mut last = LastClear::default();
            last.cleared(dsv, flags, true, &list);
            title_transition(&list, resource as usize, 1, 0x10, 0x800);
            let actual = last.rebuilt(resource, &list).map(|c| (c.sub, c.layout));
            assert_eq!(actual, match flags {
                1 => Ok(([0; 6], LAYOUT_DEPTH_STENCIL_WRITE)),
                2 => Ok(([1, 0, 0, 0, 0, 0], LAYOUT_COPY_SOURCE)),
                _ => Err(Skip::Layout),
            });
        }
    }
}
