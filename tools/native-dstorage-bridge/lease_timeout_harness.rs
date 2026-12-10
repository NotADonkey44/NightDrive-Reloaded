// Timeout and quarantine fixture for the completed-buffer lease path.
//
// Run in its own process and directory, with a bridge compiled ONLY for this
// test:
//
//   cl /std:c++17 /EHsc /LD /DVICTORY_DS_TEST_STALL /DVICTORY_DS_TIMEOUT_MS=100 bridge.cpp ...
//   rustc --edition 2024 -O -o lease_timeout_harness.exe lease_timeout_harness.rs
//   lease_timeout_harness.exe
//
// Never ship that bridge. This proves the failure behaviour the decoder relies
// on: a stalled native read yields no lease (so no fallback can race a pending
// native write into caller memory), the bridge disables itself afterwards, and
// the pending queue, file reference and staging are quarantined rather than
// freed, so the file cannot be replaced underneath the driver.
use std::fs::File;
use std::io::Write;
use std::os::windows::fs::FileExt;
use std::time::Instant;

#[path = "../../crates/victory-hle/src/modules/dstorage/native_dstorage.rs"]
mod native_dstorage;

fn main() {
    let path = std::env::temp_dir().join(format!("victory-ds-lease-fault-{}", std::process::id()));
    let data: Vec<u8> = (0..1_000_000u32).map(|x| ((x * 17 + (x >> 9)) & 255) as u8).collect();
    File::create(&path).unwrap().write_all(&data).unwrap();
    let file = File::open(&path).unwrap();
    let native = native_dstorage::NativeFile::open(&file).expect("test bridge loaded");
    assert!(native.leases(), "this bridge has no completed-buffer ABI");

    // A stalled lease must fail, within the test bridge's 100 ms deadline, and
    // hand back no buffer at all.
    let started = Instant::now();
    let result = native.read_lease(8193, 239, None);
    let elapsed = started.elapsed().as_millis();
    assert!(result.is_err(), "a stalled lease must not succeed");
    assert!((90..3000).contains(&elapsed), "stalled lease took {elapsed} ms");
    let hr = match result {
        Ok(_) => panic!("a stalled lease must not succeed"),
        Err(hr) => hr,
    };
    assert_eq!(hr as u32, 0x8007_05b4, "expected ERROR_TIMEOUT, got 0x{:08x}", hr as u32);

    // The grouped lease lane must fail the same way.
    assert!(native.read_lease(8193, 0, Some(1)).is_err(), "the grouped lease lane must fail too");

    // After a timeout the bridge refuses new native work rather than risking a
    // second pending write, so this returns at once.
    let started = Instant::now();
    assert!(native.read_lease(8193, 0, None).is_err());
    assert!(started.elapsed().as_millis() < 90, "a disabled bridge must refuse immediately");

    // The caller's own Win32 fallback still returns the right bytes.
    let mut out = vec![0xa5u8; 8193];
    assert_eq!(file.seek_read(&mut out, 239).unwrap(), out.len());
    assert_eq!(&out[..], &data[239..239 + out.len()], "fallback bytes match");

    drop(native);
    drop(file);
    // Quarantine holds the handle, so the file cannot be deleted before exit.
    let deletion = std::fs::remove_file(&path).expect_err("quarantine must hold the file until process exit");
    assert_eq!(deletion.raw_os_error(), Some(32), "expected a sharing violation");
    println!("lease timeout: no buffer handed back, native disabled, fallback bytes match, file retained until exit");
    println!("FILE={}", path.display());
}
