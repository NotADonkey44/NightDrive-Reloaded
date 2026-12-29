//! More entries of `by_hash::IDLE_LDS_READS`: programs whose lanes outside EXEC come to LDS
//! reads with an address that is not theirs. The list file is data only (not part of the
//! translator's identity), so checking it here keeps the cache entries of every other program
//! as they are.

const IDLE_LDS_READS: &[u64] = include!("../src/emit/by_hash/idle_lds_reads.rs");

/// The programs the list gained together, by their names in the title's shader archive.
const MORE: [(u64, &str); 23] = [
    (0x070a5e1b3f1bd670, "CS_AmbientMapSkyCB32"),
    (0x9b0e0aa220136c9b, "CS_AmbientMapSkyCB16"),
    (0x407d9e8a4dae72e5, "CS_AmbientMapSkyClassified64"),
    (0x1e39de85388c6540, "CS_GenerateNonPowerOfTwoAlongXMips"),
    (0xb208a056b297b48d, "CS_GenerateNonPowerOfTwoAlongXYMips"),
    (0x95efe597345a9e17, "CS_ReduceSumTechnique"),
    (0x24a83bd1f400880f, "CS_ReduceProductTechnique"),
    (0xc41ee78453b1eed8, "CS_ReduceMeanTechnique"),
    (0x6b1ec09dad51d662, "CS_ReduceStdTechnique"),
    (0x3931481a3e2ff49f, "CS_ReduceArgMaxTechnique"),
    (0x7031554d409c394f, "CS_ReduceArgMinTechnique"),
    (0x3eed5349508763fb, "CS_DotOperation"),
    (0x38a65783327c30b6, "CS_BiasedDotOperation"),
    (0x4031c6c05fa7ec48, "CS_TemporalResolveOpaque_FrameStatistics"),
    (0x0ffd3b911e35e7d0, "CS_TemporalResolve1_Opaque_FrameStatistics"),
    (0x3c9d23fa83d63d43, "CS_TemporalResolveOpaque2"),
    (0x11276d0c8bbe180a, "CS_RayPrePass_Water_SSR"),
    (0x2da4beb386509b77, "CS_AlphTransmissionPrefilterMip"),
    (0x5c6224a6bc3a4066, "CS_AlphaTransmissionDepthTileGenerationMip1"),
    (0x578751e8c1661b17, "CS_Lightning_PointSelection"),
    (0x98fef92f7a6d825e, "CS_SpawnLiquidTrail_SampleDecalRaycastTriangleTest_Nodes"),
    (0x105a79dad3c5dfbf, "CS_AccelerationVolume"),
    (0x926c46bab3b86bd6, "CS_TransmissionVolumetricsSubmerged"),
];

#[test]
fn the_programs_with_idle_lanes_at_lds_reads_are_listed() {
    for (hash, name) in MORE {
        assert!(IDLE_LDS_READS.contains(&hash), "{name} ({hash:016x})");
    }
}

#[test]
fn the_list_names_each_program_once() {
    let mut seen = std::collections::HashSet::new();
    for hash in IDLE_LDS_READS {
        assert!(seen.insert(hash), "{hash:016x} is listed twice");
    }
    let mut more = std::collections::HashSet::new();
    assert!(MORE.iter().all(|(hash, _)| more.insert(hash)));
}
