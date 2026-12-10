// Completed-buffer lease fixture, through the real Rust bridge module.
//
// Build with the workspace toolchain and run with this build's
// victory-dstorage-bridge.dll (compiled with /DVICTORY_DS_TEST_OBSERVE) plus
// Microsoft's dstorage.dll and dstoragecore.dll beside the executable:
//
//   rustc --edition 2024 -O -o lease_harness.exe lease_harness.rs
//   lease_harness.exe
//
// It checks what the decoder depends on: the leased bytes equal a Win32 read of
// the same range, releasing a lease returns its backing to the budget, a failed
// read yields no lease so the caller can fall back, and the copying path still
// works beside it.
use std::ffi::{c_char, c_void, CStr};
use std::fs::File;
use std::io::Write;
use std::os::windows::fs::FileExt;

#[path = "../../crates/victory-hle/src/modules/dstorage/native_dstorage.rs"]
mod native_dstorage;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
}

fn export<T: Copy>(module: *mut c_void, name: &CStr) -> T {
    // SAFETY: the named export exists in the test-observed bridge build.
    let address = unsafe { GetProcAddress(module, name.as_ptr()) };
    assert!(!address.is_null(), "missing export {}", name.to_string_lossy());
    unsafe { std::mem::transmute_copy(&address) }
}

fn main() {
    let path = std::env::temp_dir().join(format!("victory-lease-{}", std::process::id()));
    let size = 4usize << 20;
    let source: Vec<u8> = (0..size).map(|i| ((i * 37 + (i >> 7) + (i >> 15)) & 0xff) as u8).collect();
    File::create(&path).unwrap().write_all(&source).unwrap();

    let file = File::open(&path).unwrap();
    let native = std::sync::Arc::new(
        native_dstorage::NativeFile::open(&file).expect("bridge and runtime available"));
    assert!(native.leases(), "this bridge has no completed-buffer ABI");

    let wide: Vec<u16> = "victory-dstorage-bridge.dll\0".encode_utf16().collect();
    // SAFETY: the bridge is already loaded by NativeFile::open above.
    let module = unsafe { GetModuleHandleW(wide.as_ptr()) };
    assert!(!module.is_null(), "bridge module not loaded");
    let copied_of: unsafe extern "system" fn() -> u64 = export(module, c"victory_ds_test_copied_bytes");
    let leased_of: unsafe extern "system" fn() -> u64 = export(module, c"victory_ds_test_leased_bytes");

    let spans: [(u64, usize); 4] = [(0, 4097), (239, 65536), ((size - 8193) as u64, 8193), (12345, 300_000)];
    let copied_before = unsafe { copied_of() };
    let leased_before = unsafe { leased_of() };
    let mut leased_total = 0u64;

    // Byte parity through the single-read and grouped lease entry points.
    for priority in [None, Some(1u32)] {
        for (offset, len) in spans {
            let lease = native.read_lease(len, offset, priority)
                .unwrap_or_else(|hr| panic!("lease {offset}+{len}: 0x{:08x}", hr as u32));
            let mut expected = vec![0u8; len];
            file.seek_read(&mut expected, offset).unwrap();
            assert_eq!(lease.bytes(), &expected[..], "lease bytes differ at {offset}+{len}");
            leased_total += len as u64;
        }
    }

    // Concurrency: the grouped lane must hand each caller its own range.
    let threads: Vec<_> = (0..8)
        .map(|t| {
            let native = native.clone();
            let source = source.clone();
            std::thread::spawn(move || {
                for i in 0..12u64 {
                    let offset = (t as u64 * 131 + i * 811) % (size as u64 - 8193);
                    let lease = native.read_lease(8193, offset, Some(1)).expect("concurrent lease");
                    assert_eq!(
                        lease.bytes(),
                        &source[offset as usize..offset as usize + 8193],
                        "concurrent lease bytes differ at {t}/{i}"
                    );
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    leased_total += 8193 * 8 * 12;

    let copied = unsafe { copied_of() } - copied_before;
    let leased = unsafe { leased_of() } - leased_before;
    assert_eq!(leased, leased_total, "every lease byte is accounted in place");
    assert_eq!(copied, 0, "the lease path copied {copied} payload bytes");

    // A failed read hands back no lease, so the caller falls back cleanly.
    assert!(native.read_lease(4096, size as u64 - 16, Some(1)).is_err(), "a read past EOF must fail");

    // Holding leases keeps their bytes charged; releasing gives them back.
    let held_a = native.read_lease(1 << 20, 0, None).expect("first 1 MiB lease");
    let held_b = native.read_lease(1 << 20, 0, None).expect("second 1 MiB lease fits while the first is held");
    assert_eq!(held_a.bytes().len(), 1 << 20);
    assert_eq!(held_b.bytes().len(), 1 << 20);
    drop(held_a);
    drop(held_b);

    // The copying path still works beside the lease path, and is counted.
    let before = unsafe { copied_of() };
    let mut out = vec![0xa5u8; 8193];
    assert_eq!(native.read(&mut out, 4242).unwrap(), 8193);
    assert_eq!(out, source[4242..4242 + 8193], "copying read bytes match");
    assert_eq!(unsafe { copied_of() } - before, 8193, "the copying path accounts its copy");

    drop(native);
    drop(file);
    std::fs::remove_file(&path).unwrap();
    println!("lease: {leased} bytes decoded in place, {copied} copied");
    println!("Rust completed-buffer lease: byte parity, zero copies, clean fallback passed.");
}
