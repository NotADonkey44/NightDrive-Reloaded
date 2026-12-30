//! Which dispatches [`super::unbuilt`] leaves out, and when the log says so. Whole dispatches on
//! a list: `pipeline/make/unbuilt_structures_test.rs`.

use super::*;
use crate::host::pix_test_support::mock_resource;

/// A block of the title's structure memory at `at`, `len` bytes, as [`block`] notes one.
pub(crate) fn note_block(at: u64, len: u64) {
    let block = Block { resource: mock_resource(), sparse: None, len, width: len, arena: false };
    blocks().by_gpu.insert(at, block);
}

/// A structure built at `at`.
fn built(at: u64, top: bool) -> Structure {
    Structure {
        resource: mock_resource(),
        gpu: at,
        size: 256,
        lease: None,
        span: None,
        top,
        updatable: false,
        build_flags: 0,
        card_flags: 0,
        geom_sig: 0,
        holds: None,
        range: None,
        ranges: None,
        compactable: false,
        compacted: None,
        updated: None,
        indices: None,
    }
}

/// A structure built at `at`, noted as the recording of a build notes it ([`record_jobs`]).
pub(crate) fn note_build(at: u64, top: bool) {
    let entry =
        PendingBuild { job: 0, dest: at, needs_layer_scratch: false, cleared: false, value: built(at, top) };
    publish_builds(map().get_or_insert_with(BTreeMap::new), vec![entry], true, put);
}

/// The structure at `at` ends, as the title gives its memory back.
pub(crate) fn note_end(at: u64) {
    let gone = map().as_mut().and_then(|m| gone(m, at));
    assert!(gone.is_some(), "nothing was built at {at:#x}");
}

/// Dispatches left out so far.
pub(crate) fn left_out() -> u64 {
    LEFT_OUT.load(Ordering::Relaxed)
}

#[test]
fn a_structure_copied_onto_itself_stays_and_any_other_copy_is_made() {
    const AT: u64 = 0x50_0000_0000;
    const OTHER: u64 = AT + 0x1_0000;
    let structures = BTreeMap::from([(AT, built(AT, false))]);
    for compacts in [false, true] {
        assert_eq!(copy_of(Some(&structures), AT, AT, compacts), CopyOf::InPlace, "compacts: {compacts}");
        assert_eq!(copy_of(Some(&structures), OTHER, AT, compacts), CopyOf::Made(None, (AT, 256, false)));
        assert_eq!(copy_of(Some(&structures), OTHER, OTHER, compacts), CopyOf::Nothing, "nothing stands there");
        assert_eq!(copy_of(None, AT, AT, compacts), CopyOf::Nothing);
    }
}

#[test]
fn an_address_is_in_a_block_from_its_first_byte_to_its_last() {
    let blocks = BTreeMap::from([(0x1000, 0x100u64), (0x8000, 0x4000)]);
    for (at, inside) in [
        (0, false),
        (0xFFF, false),
        (0x1000, true),
        (0x10FF, true),
        (0x1100, false),
        (0x7FFF, false),
        (0x8000, true),
        (0xBFFF, true),
        (0xC000, false),
        (u64::MAX, false),
    ] {
        assert_eq!(in_blocks(&blocks, at, |len| *len), inside, "{at:#x}");
    }
}

#[test]
fn only_a_place_of_the_titles_without_a_top_level_is_unbuilt() {
    crate::host::alone_in_process::alone(
        module_path!(),
        "only_a_place_of_the_titles_without_a_top_level_is_unbuilt",
        &[],
        || {
            const AT: u64 = 0x50_0000_0000;
            let hash = "3592426e3e9142d8";
            assert!(!unbuilt(AT, hash), "no block there: no build can follow");
            note_block(AT, 0x10000);
            assert!(unbuilt(AT, hash));
            assert!(unbuilt(AT + 0x8000, hash), "a place inside the block");
            assert!(!unbuilt(AT + 0x10000, hash), "behind the block");
            note_build(AT, true);
            assert!(!unbuilt(AT, hash), "built");
            assert!(unbuilt(AT + 0x8000, hash), "a build elsewhere in the block does not count");
            note_build(AT + 0x8000, false);
            assert!(unbuilt(AT + 0x8000, hash), "a bottom level is none to trace");
            note_end(AT);
            assert!(unbuilt(AT, hash), "it ended");
            assert_eq!(left_out(), 5);
        },
    );
}

#[test]
fn the_log_counts_a_frame_when_it_is_over_and_a_long_run_in_few_lines() {
    assert!(!tells_left_out(0, 0, 0, 9), "none left out");
    assert!(!tells_left_out(21, 0, 7, 7), "their frame is not over");
    assert!(tells_left_out(21, 0, 7, 8));
    assert!(!tells_left_out(21, 21, 7, 8), "told already");
    // Twenty in every frame for 1000 frames.
    let (mut told, mut lines) = (0, 0);
    for frame in 1..=1000 {
        if tells_left_out(20 * frame, told, frame, frame + 1) {
            (told, lines) = (20 * frame, lines + 1);
        }
    }
    assert_eq!((told, lines), (20 * 512, 10));
}

/// The switch decides for every program and card; without it, only the program that never ends on
/// the empty structure, and only on AMD's own Windows driver.
#[test]
fn only_the_endless_program_on_amd_under_windows_is_left_out_by_itself() {
    const AMD: u32 = 0x1002;
    for (vendor, wine, by_itself) in [
        (AMD, false, true),
        (AMD, true, false),
        (0x10de, false, false),
        (0x8086, false, false),
        (0, false, false),
    ] {
        assert_eq!(leaves_out_for(None, "3592426e3e9142d8", vendor, wine), by_itself, "{vendor:#x} wine {wine}");
        assert!(!leaves_out_for(None, "1111111111111111", vendor, wine), "{vendor:#x} wine {wine}: another program");
        for hash in ["3592426e3e9142d8", "1111111111111111"] {
            assert!(leaves_out_for(Some(true), hash, vendor, wine), "{hash} {vendor:#x} wine {wine}: asked for");
            assert!(!leaves_out_for(Some(false), hash, vendor, wine), "{hash} {vendor:#x} wine {wine}: switched off");
        }
    }
}
