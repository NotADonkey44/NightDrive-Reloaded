//! The rebuild of a depth summary (`crate::depthrebuild`) through the title's own calls, on the card.

use super::thin::list_for_test;
use super::{LIST_FUNCTIONS, List, clear_dsv, copy_resource_x, rebuild_depth_summary};
use crate::barriers::scope_hardware_test::{Callback, depth_and_stencil};
use crate::depthrebuild::{KEEPS_NO_CLEAR, REBUILD};
use crate::object::{Object, This};

/// Depth and stencil of the first texel after `calls`, recorded in one title list.
fn after(more: u32, calls: impl FnOnce(This, u64, This, &mut Option<Box<List>>)) -> (f32, u8) {
    let host = crate::host::host().expect("D3D12 host");
    let (title, texture, _held) = depth_and_stencil(more as i32);
    let mut handle = [0u64; 16];
    let at = handle.as_mut_ptr() as u64;
    crate::descriptor::create_dsv(std::ptr::null(), title, std::ptr::null(), at);

    let mut back = list_for_test(Object::new(&LIST_FUNCTIONS), Some(host.new_list().expect("a list")));
    let this: This = std::ptr::from_mut(&mut *back).cast_const().cast();
    let mut between = None;
    calls(this, at, title, &mut between);

    let list = back.host.as_ref().unwrap();
    crate::barriers::flush(list);
    let (write, source) = (0x10, 0x800);
    crate::barriers::title_transition(list, title as usize, u32::MAX, write, source);
    let (mut depth, mut stencil) = ([0u8; 4], [0u8; 1]);
    for (plane, texel) in [(0, &mut depth[..]), (1, &mut stencil[..])] {
        let (buffer, _) = crate::capture::read_back_of(&host.device, &list.list, &texture, plane).expect("read back");
        list.defer_read_back(buffer, texel.as_mut_ptr(), [texel.len(), 1, texel.len()]);
    }
    crate::barriers::title_transition(list, title as usize, u32::MAX, source, write);
    list.close();
    let mut parts: Vec<_> = back.earlier.iter().map(|part| &part.host).collect();
    if let Some(other) = &between {
        assert_eq!(parts.len(), 1);
        parts.push(other.host.as_ref().expect("the earlier-recorded copy"));
    }
    parts.push(list);
    host.execute(&parts);
    (f32::from_le_bytes(depth), stencil[0])
}

fn clear(this: This, handle: u64) {
    clear_dsv(this, handle, 3, 1.0, 7, 0, std::ptr::null());
}

#[test]
#[ignore = "requires a D3D12 device"]
fn a_depth_rebuild_behind_a_clear_leaves_zero_on_the_card() {
    if !crate::depthrebuild::on() {
        assert_ne!(std::env::var("LARP_DEPTH_REBUILD").as_deref(), Ok("1"), "opt-in failed");
        let name = "list::depth_rebuild_tests::a_depth_rebuild_behind_a_clear_leaves_zero_on_the_card";
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", name, "--ignored", "--nocapture"])
            .env("LARP_DEPTH_REBUILD", "1").output().expect("opted-in readback");
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        eprintln!("{log}");
        assert!(out.status.success() && log.contains("test result: ok. 1 passed"));
        return;
    }
    let Some(host) = crate::host::host() else {
        eprintln!("Skipping depth readback without a supported D3D12 host");
        return;
    };
    eprintln!("D3D12 adapter: {}", crate::host::wait_test_support::adapter_name(host));
    let debug = Callback::strict(host);
    let (other, _, _other) = depth_and_stencil(0);
    let mut slot = [0u64; 16];
    let unrelated = slot.as_mut_ptr() as u64;
    crate::descriptor::create_dsv(std::ptr::null(), other, std::ptr::null(), unrelated);
    let rebuild = |this, handle, title, _: &mut Option<Box<List>>| {
        clear(this, handle);
        clear(this, unrelated);
        copy_resource_x(this, title, title, REBUILD);
    };
    assert_eq!(after(KEEPS_NO_CLEAR, rebuild), (0.0, 0));

    assert_eq!(after(0, rebuild), (1.0, 7), "a texture made without the flag");
    let plain = |this, handle, title, _: &mut Option<Box<List>>| {
        clear(this, handle);
        copy_resource_x(this, title, title, 0);
    };
    assert_eq!(after(KEEPS_NO_CLEAR, plain), (1.0, 7), "a copy that rebuilds nothing");
    let again = |this, handle, title, between: &mut Option<Box<List>>| {
        rebuild(this, handle, title, between);
        clear_dsv(this, handle, 3, 0.5, 9, 0, std::ptr::null());
    };
    assert_eq!(after(KEEPS_NO_CLEAR, again), (0.5, 9), "a clear behind the rebuild");
    let part = |this, handle, title, _: &mut Option<Box<List>>| {
        clear(this, handle);
        let first = super::Rect { left: 0, top: 0, right: 1, bottom: 1 };
        clear_dsv(this, handle, 3, 0.5, 9, 1, &raw const first);
        copy_resource_x(this, title, title, REBUILD);
    };
    assert_eq!(after(KEEPS_NO_CLEAR, part), (0.5, 9), "a clear of a rectangle");
    let cut = |this| {
        let id = super::host_list(this).unwrap().id();
        super::cut_with(this, super::ValueWait::for_test(0, 0, 0, None), false, |_| host.new_list().ok());
        assert_ne!(super::host_list(this).unwrap().id(), id);
    };
    for draw in [false, true] {
        let split = |this, handle, title, _: &mut Option<Box<List>>| {
            super::set_state(this, |list, state| state.set_targets(list, &[], handle));
            clear(this, handle);
            if draw {
                super::set_state(this, |list, state| state.targets_used(list));
            }
            cut(this);
            copy_resource_x(this, title, title, REBUILD);
        };
        assert_eq!(after(KEEPS_NO_CLEAR, split), (1.0, 7), "draw before cut = {draw}");
    }

    // Record B first but execute A1, B, A2. A copy in A itself must survive too.
    for early in [false, true] {
        let (from, _, _held) = depth_and_stencil(0);
        let copied = |this, handle, title, between: &mut Option<Box<List>>| {
            let b = if early {
                let back = between.insert(list_for_test(Object::new(&LIST_FUNCTIONS), Some(host.new_list().unwrap())));
                std::ptr::from_mut(&mut **back).cast_const().cast()
            } else {
                clear(this, handle);
                this
            };
            let mut source = [0u64; 16];
            let at = source.as_mut_ptr() as u64;
            crate::descriptor::create_dsv(std::ptr::null(), from, std::ptr::null(), at);
            clear_dsv(b, at, 3, 0.25, 11, 0, std::ptr::null());
            let list = super::host_list(b).unwrap();
            crate::barriers::title_transition(list, from as usize, u32::MAX, 0x10, 0x800);
            crate::barriers::title_transition(list, title as usize, u32::MAX, 0x10, 0x400);
            super::copy_resource(b, title, from);
            crate::barriers::title_transition(super::host_list(b).unwrap(), title as usize, u32::MAX, 0x400, 0x10);
            if early {
                super::close(b);
                clear(this, handle);
                cut(this);
            }
            copy_resource_x(this, title, title, REBUILD);
        };
        assert_eq!(after(KEEPS_NO_CLEAR, copied), (0.25, 11), "copy recorded first = {early}");
    }

    // Only stencil survives the trip into the twin. Check depth only in the control.
    const UNORDERED: u32 = 4;
    for shaders in [false, true] {
        let through = |this: This, handle, title: This, _: &mut Option<Box<List>>| {
            clear(this, handle);
            if shaders {
                let list = super::host_list(this).unwrap();
                crate::barriers::title_transition(list, title as usize, u32::MAX, 0x10, 0x8);
                crate::barriers::title_transition(list, title as usize, u32::MAX, 0x8, 0x10);
            }
            assert_eq!(rebuild_depth_summary(this, title), !shaders);
        };
        let (depth, stencil) = after(KEEPS_NO_CLEAR | UNORDERED, through);
        assert_eq!(stencil, if shaders { 7 } else { 0 });
        assert!(shaders || depth == 0.0);
    }
    if let Some(debug) = debug {
        // 821: a clear to another value than the texture was made for, as the title's own is.
        debug.assert_nothing_but(&[821]);
    }
}
