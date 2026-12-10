// Legacy-bridge fixture: a bridge without the completed-buffer ABI must keep
// working through the original copying path, and must not be offered a lease.
//
// Run beside a pre-existing victory-dstorage-bridge.dll that predates the lease
// exports (plus Microsoft's runtime), then beside the new bridge to see the
// difference:
//
//   rustc --edition 2024 -O -o legacy_harness.exe legacy_harness.rs
//   legacy_harness.exe
use std::fs::File;
use std::io::Write;
use std::os::windows::fs::FileExt;

#[path = "../../crates/victory-hle/src/modules/dstorage/native_dstorage.rs"]
mod native_dstorage;

fn main() {
    let path = std::env::temp_dir().join(format!("victory-legacy-{}", std::process::id()));
    let data: Vec<u8> = (0..1_000_000u32).map(|x| ((x * 17 + (x >> 9)) & 255) as u8).collect();
    File::create(&path).unwrap().write_all(&data).unwrap();

    let file = File::open(&path).unwrap();
    let native = native_dstorage::NativeFile::open(&file).expect("bridge and runtime available");

    // The copying path must work whatever the bridge offers.
    let mut out = vec![0xa5u8; 8193];
    assert_eq!(native.read(&mut out, 239).unwrap(), out.len());
    assert_eq!(&out[..], &data[239..239 + out.len()], "copying read bytes match");

    let mut grouped = vec![0xa5u8; 8193];
    assert_eq!(native.read_with_priority(&mut grouped, 4242, Some(1)).unwrap(), grouped.len());
    assert_eq!(&grouped[..], &data[4242..4242 + grouped.len()], "grouped copying read bytes match");

    if native.leases() {
        // A bridge that offers leases must honour them, and they must agree.
        let lease = native.read_lease(8193, 239, Some(1)).expect("lease read");
        assert_eq!(lease.bytes(), &data[239..239 + 8193], "lease bytes match");
        println!("bridge offers completed-buffer leases: used one");
    } else {
        // A bridge without them must report so, so the decoder keeps copying.
        assert!(
            native.read_lease(8193, 239, Some(1)).is_err(),
            "a bridge without the lease ABI must not appear to lease"
        );
        println!("bridge predates the lease ABI: copying path used, no lease offered");
    }

    drop(native);
    drop(file);
    std::fs::remove_file(&path).unwrap();
    println!("Legacy/new bridge compatibility passed.");
}
