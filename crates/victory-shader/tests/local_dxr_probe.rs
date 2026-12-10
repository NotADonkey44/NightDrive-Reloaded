//! Optional check with four locally supplied distant-shadow shader containers.
//! Run with VICTORY_HW_RT=1, VICTORY_SAMPLED_MARKS=1, and NIGHTDRIVE_DXR_PROBE
//! pointing to a directory containing the four named inputs (not in Git).
#![cfg(windows)]

use victory_shader::emit::{translate, validator::Validator};

#[test]
#[ignore = "requires local shader containers and Microsoft's DXIL validator"]
fn distant_shadow_probe() {
    let root = std::path::PathBuf::from(
        std::env::var_os("NIGHTDRIVE_DXR_PROBE").expect("local shader input directory"),
    );
    assert!(victory_shader::emit::hw_rt(), "enable hardware DXR translation");
    assert_eq!(std::env::var("VICTORY_SAMPLED_MARKS").as_deref(), Ok("1"));
    std::thread::scope(|scope| {
        for (hash, queries) in [
            ("17829ac71aab4e8d", 2), ("a1b20bc47e3c9597", 4),
            ("afeea48bbb9913ad", 3), ("e8c962358d862e3f", 5),
        ] {
            let path = root.join(format!("{hash}.dxbc"));
            scope.spawn(move || {
                let input = std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
                let mut shader = translate(&input).unwrap_or_else(|e| panic!("{hash}: {e}"));
                assert_eq!(shader.ray_queries.found, [0, queries], "{hash}");
                assert_eq!(shader.ray_queries.lifted, [0, queries], "{hash}");
                Validator::load(Validator::default_path().as_deref()).unwrap()
                    .validate(&mut shader.dxil).unwrap_or_else(|e| panic!("{hash}: {e}"));
            });
        }
    });
}
