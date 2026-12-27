//! The trace of the lamps' shadows over whole tiles keeps a tile's flags in one texel from one
//! picture to the next. Its group is one console wave and two host waves: a store before both
//! have read the texel gives the later one's half of the tile other flags.

const TRACE: &str = include_str!("../../../shaders/replace/07c93bfb77fecebb.compute.hlsl");

/// The slot of the flags' view, as the source finds it from the table's dword at `_254`.
const VIEW: &str = "min(asuint(asfloat(_54.Load<uint>((_254 >> 2u) * 4 + 0))), NULL_SLOT)";

#[test]
fn a_tiles_flags_are_stored_once_after_both_waves_have_read_them() {
    let code: Vec<&str> = TRACE.lines().map(str::trim).filter(|line| !line.starts_with("//")).collect();
    // the names of the view's slot, and the slot written out
    let mut slots = vec![VIEW.to_owned()];
    slots.extend(code.iter().filter_map(|line| {
        let (name, value) = line.strip_prefix("uint ")?.split_once(" = ")?;
        (value == format!("{VIEW};")).then(|| name.to_owned())
    }));
    let texel = |line: &str| {
        let at = |slot: &String| {
            ["heap_rwtex2d", "heap_rwtex2d_float"].iter().find_map(|view| line.find(&format!("{view}({slot})[")))
        };
        slots.iter().find_map(at)
    };
    let (mut reads, mut stores) = (Vec::new(), Vec::new());
    for (n, line) in code.iter().enumerate() {
        match texel(line) {
            Some(0) => stores.push(n),
            Some(_) => reads.push(n),
            None => {}
        }
        // (a store whose value reads the texel again)
        assert!(texel(line) != Some(0) || line.matches("[uint2(_274, _275)]").count() == 1, "{line}");
    }
    let ([read], [store]) = (&reads[..], &stores[..]) else {
        panic!("{} reads and {} stores of the flags", reads.len(), stores.len());
    };
    let between = &code[*read..*store];
    assert!(between.contains(&"AllMemoryBarrierWithGroupSync();"), "no barrier of the views between the two");
    // by one thread of the group
    let barrier = between.iter().rposition(|line| line.contains("WithGroupSync();")).unwrap();
    assert_eq!(between[barrier + 1], "if (0u == ((_115 << 3u) + _110))");
}
