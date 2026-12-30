//! Pixel programs of 32-lane console waves on a host wave of 64 lanes (`lower/wave_halves.rs`),
//! on the CPU: small console programs are lowered, and the DXIL they come out as is run by an
//! interpreter for every lane of one host wave at once, the wave operations over the lanes that
//! run. Every lane's result is compared with what the console gives it, worked out from the lanes
//! of its own 32 alone.

use std::collections::HashMap;

use super::container::SigElement;
use super::lower::int_image_load_tests::dxil_records;
use super::lower::{self, TEST_GRAPHICS_WAVE_HALVES};
use super::shader::HEAP_HANDLES;
use crate::native::{HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use crate::{io, ir, resource, structure};

const LANES: usize = 64;
const VCC: u32 = 106;
const EXEC: u32 = 126;
/// VGPR 0 as a source operand.
const V: u32 = 256;
/// The integer 0 as a source operand (`K + n` is n, up to 64), and -1.
const K: u32 = 128;
const ONES: u32 = 193;

const fn vop1(op: u32, dst: u32, src: u32) -> u32 {
    0x7E00_0000 | dst << 17 | op << 9 | src
}

const fn vop2(op: u32, dst: u32, src0: u32, src1: u32) -> u32 {
    op << 25 | dst << 17 | src1 << 9 | src0
}

const fn vop3(op: u32, dst: u32, src: [u32; 3]) -> [u32; 2] {
    [0x35 << 26 | op << 16 | dst, src[2] << 18 | src[1] << 9 | src[0]]
}

const fn sop1(op: u32, dst: u32, src: u32) -> u32 {
    0xBE80_0000 | dst << 16 | op << 8 | src
}

/// `v_mbcnt_lo_u32_b32 v<dst>, mask, 0`.
const fn mbcnt(dst: u32, mask: u32) -> [u32; 2] {
    vop3(0x365, dst, [mask, K, 0])
}

/// `s_bcnt1_i32_b32`, `s_ff1_i32_b32`, `v_mov_b32`, `v_readfirstlane_b32`.
const BCNT: u32 = 0x0F;
const FF1: u32 = 0x13;
const MOV: u32 = 0x01;
const FIRST: u32 = 0x02;

/// `v_cmp_lt_u32 vcc_lo, 64, v0`: the lanes whose own value is over 64.
const OVER_64: u32 = 0x3E << 25 | 0xC1 << 17 | (K + 64);

/// `exp mrt0 v4, v5, v6, v7 done vm; s_endpgm`.
const EXPORT: [u32; 3] = [0xF800_180F, 0x0706_0504, 0xBF81_0000];

fn element(name: &str, kind: u8, interp: u8) -> SigElement {
    SigElement {
        name: name.into(),
        index: 0,
        kind,
        comp: 9,
        interp,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 0,
        half: false,
    }
}

/// A wave32 pixel program (each lane's own value in `v0`) lowered with the halves taken apart or
/// not, and whether each view handle it makes is marked non-uniform.
fn lowered(body: &[u32], halves: bool) -> (Vec<u8>, Vec<bool>) {
    let words = [body, &EXPORT].concat();
    let native = NativeProgram {
        stage: HwStage::Ps,
        wave64: false,
        vgprs: 12,
        layout: vec![RootParam {
            root: RootType::Table,
            table_offset_dwords: 0,
            sgprs: 1,
            base_register: 0,
            user_data: 0,
            slot: 0,
        }],
        used: vec![UsedResource {
            kind: ResourceType::Srv,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 0,
            slot: 0,
        }],
        io: StageIo::Ps {
            input_addr: 1 << 8, // the position's x in v0
            inputs: Vec::new(),
            patches: Vec::new(),
            cb_shader_mask: 0xF,
            db_shader_control: 0,
        },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, &native).expect("io::raise");
    let parts = lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![element("SV_Position", 3, 4)],
        outputs: vec![element("SV_Target", 16, 0)],
        prims: Vec::new(),
        mesh_stride: 0,
    };
    HEAP_HANDLES.with(|h| h.borrow_mut().clear());
    let lowered = crate::scope::with_cell(&TEST_GRAPHICS_WAVE_HALVES, Some(halves), || lower::lower(&parts));
    let dxil = lowered.expect("lower").dxil;
    #[cfg(windows)]
    if let Ok(mut v) = super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
        v.validate(&mut dxil.clone()).expect("DXIL validation failed");
    }
    (dxil, HEAP_HANDLES.with(|h| h.borrow().iter().map(|h| h.1).collect()))
}

/// A value's type, as far as the interpreter tells them apart.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    Void,
    Int,
    F32,
    Other,
}

/// One value in every lane: a dword, or a result's first four.
type Row = [[u32; 4]; LANES];

/// The host wave a program runs in.
struct Wave {
    lanes: usize,
    /// The lanes that run, and those of them that are helpers.
    here: u64,
    helpers: u64,
}

/// What the console's lanes start with: each lane's own value.
fn own(lane: usize) -> u32 {
    (lane as u32 * 37 + 11) % 128
}

/// Runs the one-block program `dxil` on `wave`: the four dwords each lane exports.
fn run(dxil: &[u8], wave: &Wave) -> Row {
    let mut names: HashMap<u64, String> = HashMap::new();
    dxil_records(dxil, |block, code, ops| {
        if (block, code) == (Some(14), 1) {
            names.insert(ops[0], ops[1..].iter().map(|&c| c as u8 as char).collect());
        }
    });
    let runs = |l: usize| l < wave.lanes && wave.here >> l & 1 != 0;
    let helper = |l: usize| wave.helpers >> l & 1 != 0;
    // The lanes a wave operation is over; what it gives a helper is nothing to build on.
    let part: Vec<usize> = (0..wave.lanes).filter(|&l| runs(l) && !helper(l)).collect();
    const JUNK: u32 = 0xDEAD_BEEF;
    let over = |f: &dyn Fn(usize) -> [u32; 4]| -> Row {
        std::array::from_fn(|l| if !runs(l) || helper(l) { [JUNK; 4] } else { f(l) })
    };
    let mut types: Vec<(Ty, Vec<u64>)> = Vec::new();
    let mut constant = Ty::Other;
    let mut values: Vec<(Ty, Row)> = Vec::new();
    let mut out: Row = [[JUNK; 4]; LANES];
    dxil_records(dxil, |block, code, ops| match (block, code) {
        (Some(17), 1 | 19) => {}
        (Some(17), _) => types.push((
            match code {
                2 => Ty::Void,
                3 => Ty::F32,
                7 => Ty::Int,
                _ => Ty::Other,
            },
            ops.to_vec(),
        )),
        (Some(8), 7 | 8) => values.push((Ty::Other, [[0; 4]; LANES])),
        (Some(11), 1) => constant = types[ops[0] as usize].0,
        (Some(11), _) => {
            let x = match code {
                4 if ops[0] & 1 != 0 => ((ops[0] >> 1) as u32).wrapping_neg(),
                4 => (ops[0] >> 1) as u32,
                6 => ops[0] as u32,
                _ => 0,
            };
            values.push((constant, [[x; 4]; LANES]));
        }
        (Some(12), 1) => assert_eq!(ops, [1], "a program of one block"),
        (Some(12), 10) => {}
        (Some(12), _) => {
            let next = values.len();
            let at = |rel: u64| next - rel as usize;
            let v = |rel: u64, l: usize| values[at(rel)].1[l][0];
            let each = |f: &dyn Fn(usize) -> u32| -> Row { std::array::from_fn(|l| [f(l); 4]) };
            let (ty, row) = match code {
                2 if values[at(ops[0])].0 == Ty::F32 => {
                    assert_eq!(ops[2], 0, "a float addition");
                    (Ty::F32, each(&|l| (f32::from_bits(v(ops[0], l)) + f32::from_bits(v(ops[1], l))).to_bits()))
                }
                2 => {
                    let op = |a: u32, b: u32| match ops[2] {
                        0 => a.wrapping_add(b),
                        1 => a.wrapping_sub(b),
                        2 => a.wrapping_mul(b),
                        7 => a.wrapping_shl(b),
                        8 => a.wrapping_shr(b),
                        10 => a & b,
                        11 => a | b,
                        12 => a ^ b,
                        op => panic!("integer operation {op}"),
                    };
                    (Ty::Int, each(&|l| op(v(ops[0], l), v(ops[1], l))))
                }
                // (zero extension of an i1, and a change of type)
                3 => {
                    assert!(matches!(ops[2], 1 | 11), "cast {}", ops[2]);
                    (types[ops[1] as usize].0, each(&|l| v(ops[0], l)))
                }
                28 => {
                    let op = |a: u32, b: u32| match ops[2] {
                        32 => a == b,
                        33 => a != b,
                        34 => a > b,
                        35 => a >= b,
                        36 => a < b,
                        37 => a <= b,
                        op => panic!("comparison {op}"),
                    };
                    (Ty::Int, each(&|l| u32::from(op(v(ops[0], l), v(ops[1], l)))))
                }
                29 => {
                    let pick = |l: usize| if v(ops[2], l) & 1 != 0 { v(ops[0], l) } else { v(ops[1], l) };
                    (values[at(ops[0])].0, each(&pick))
                }
                26 => (Ty::Int, each(&|l| values[at(ops[0])].1[l][ops[1] as usize])),
                34 => {
                    let ty = types[types[ops[2] as usize].1[1] as usize].0;
                    let name = names[&(at(ops[3]) as u64)].as_str();
                    let a = |k: usize, l: usize| v(ops[4 + k], l);
                    let float = name.ends_with(".f32");
                    let sum = |lanes: &mut dyn Iterator<Item = usize>| {
                        if float {
                            lanes.map(|l| f32::from_bits(a(1, l))).sum::<f32>().to_bits()
                        } else {
                            lanes.map(|l| a(1, l)).fold(0, u32::wrapping_add)
                        }
                    };
                    let row = match a(0, 0) {
                        4 => each(&|l| own(l)),
                        5 => {
                            for (l, out) in out.iter_mut().enumerate() {
                                out[a(3, l) as usize] = a(4, l);
                            }
                            [[0; 4]; LANES]
                        }
                        31 => each(&|l| a(1, l).count_ones()),
                        32 => each(&|l| if a(1, l) == 0 { u32::MAX } else { a(1, l).trailing_zeros() }),
                        39 => each(&|l| a(1, l).max(a(2, l))),
                        40 => each(&|l| a(1, l).min(a(2, l))),
                        111 => each(&|l| l as u32),
                        116 => {
                            let bits = part.iter().filter(|&&l| a(1, l) & 1 != 0).fold(0u64, |b, &l| b | 1 << l);
                            over(&|_| [bits as u32, (bits >> 32) as u32, 0, 0])
                        }
                        117 => over(&|l| {
                            let from = a(2, l) as usize;
                            assert!(part.contains(&from), "lane {l} reads lane {from}, which does not run");
                            [a(1, from); 4]
                        }),
                        118 => over(&|_| [a(1, part[0]); 4]),
                        119 => over(&|_| {
                            let lanes = part.iter().copied();
                            [match (a(2, 0), a(3, 0)) {
                                (0, _) => sum(&mut { lanes }),
                                (2, 1) => lanes.map(|l| a(1, l)).min().expect("a lane"),
                                (3, 1) => lanes.map(|l| a(1, l)).max().expect("a lane"),
                                other => panic!("wave operation {other:?}"),
                            }; 4]
                        }),
                        120 => over(&|_| {
                            let lanes = part.iter().map(|&l| a(1, l));
                            [match a(2, 0) {
                                0 => lanes.fold(u32::MAX, |x, y| x & y),
                                1 => lanes.fold(0, |x, y| x | y),
                                _ => lanes.fold(0, |x, y| x ^ y),
                            }; 4]
                        }),
                        121 => over(&|l| [sum(&mut part.iter().copied().filter(|&m| m < l)); 4]),
                        221 => each(&|l| u32::from(helper(l))),
                        // (handles and loads: no test reads what they give)
                        57 | 59 | 68 | 139 | 160 | 216 | 217 | 218 => [[0; 4]; LANES],
                        op => panic!("{name} ({op})"),
                    };
                    (ty, row)
                }
                other => panic!("an instruction the interpreter lacks: {other}"),
            };
            if ty != Ty::Void {
                values.push((ty, row));
            }
        }
        _ => {}
    });
    out
}

/// The host waves the programs run in: full; with lanes missing at the start and in the middle of
/// both halves; an upper half alone; 32 lanes.
fn waves() -> [Wave; 4] {
    let wave = |lanes, here| Wave { lanes, here, helpers: 0 };
    [
        wave(64, u64::MAX),
        wave(64, 0xF0FF_0F3C_FF0F_FFF8),
        wave(64, 0x00FF_FF00_0000_0000),
        wave(32, 0xFF0F_FFF8),
    ]
}

/// The lanes of `wave` that are in lane `l`'s console wave and run.
fn console(wave: &Wave, l: usize) -> Vec<usize> {
    (l / 32 * 32..l / 32 * 32 + 32).filter(|&m| m < wave.lanes && wave.here >> m & 1 != 0).collect()
}

/// The lanes of `wave` whose export is not what `want` gives them (the lane, its console wave's
/// lanes), with both.
fn wrong(body: &[u32], halves: bool, wave: &Wave, want: impl Fn(usize, &[usize]) -> [u32; 4]) -> Vec<(usize, [u32; 4], [u32; 4])> {
    let got = run(&lowered(body, halves).0, wave);
    (0..wave.lanes)
        .filter(|&l| wave.here >> l & 1 != 0)
        .map(|l| (l, got[l], want(l, &console(wave, l))))
        .filter(|(_, got, want)| got != want)
        .collect()
}

/// `want` holds in every lane of [`waves`] with the halves taken apart; without, the upper half
/// of a host wave of 64 gets something else, and the lower half and a wave of 32 do not.
fn check(body: &[u32], want: impl Fn(usize, &[usize]) -> [u32; 4]) {
    for (k, wave) in waves().iter().enumerate() {
        let bad = wrong(body, true, wave, &want);
        assert!(bad.is_empty(), "wave {k}: (lane, got, want) {bad:?}");
    }
    let whole = &waves()[0];
    let without = wrong(body, false, whole, &want);
    assert!(without.iter().any(|w| w.0 >= 32), "the upper half is right without");
    assert!(wrong(body, false, &waves()[3], &want).is_empty(), "a wave of 32 without");
}

/// The masks as numbers: the count below the lane, the count, the first lane and its value.
fn mask_reads() -> Vec<u32> {
    let mut w = vec![OVER_64];
    w.extend(mbcnt(4, VCC));
    w.extend([sop1(BCNT, 2, VCC), sop1(FF1, 3, VCC)]);
    w.extend(vop3(0x360, 4, [V, 3, 0])); // v_readlane_b32 s4, v0, s3
    w.extend([vop1(MOV, 5, 2), vop1(MOV, 6, 3), vop1(MOV, 7, 4)]);
    w
}

/// What [`mask_reads`] exports on the console.
fn mask_reads_there(l: usize, lanes: &[usize]) -> [u32; 4] {
    let set: Vec<usize> = lanes.iter().copied().filter(|&m| own(m) > 64).collect();
    [
        set.iter().filter(|&&m| m < l).count() as u32,
        set.len() as u32,
        set[0] as u32 % 32,
        own(set[0]),
    ]
}

#[test]
fn a_lane_mask_read_as_a_number_is_the_console_waves() {
    check(&mask_reads(), mask_reads_there);
}

/// `s_or_saveexec_b32 s10, -1; s_and_b32 s11, s10, vcc_lo`, `v2` = the `v<src>` of the lanes in
/// `s11` and `ident` in the others.
fn section(src: u32, ident: u32) -> Vec<u32> {
    let mut w = vec![sop1(0x3D, 10, ONES), 0x870B_6A0A];
    w.extend(vop3(0x101, 2, [ident, V + src, 11]));
    w
}

/// `op v<dst>, v<a>, v<b>` with `v<a>` through a DPP control, in the rows of `rows`.
fn dpp(op: u32, dst: u32, a: u32, b: u32, control: u32, rows: u32) -> [u32; 2] {
    [vop2(op, dst, 250, b), rows << 28 | 0xF << 24 | control << 8 | a]
}

/// `op` over the 32 lanes, `v2` to `s6`, as the console's compiler writes it: neighbours, pairs,
/// fours, eights, the two rows.
fn reduced(op: u32, src: u32, ident: u32) -> Vec<u32> {
    let mut w = section(src, ident);
    for (control, rows) in [(0xB1, 0xF), (0x4E, 0xF), (0x124, 0xF), (0x128, 0xF)] {
        w.extend(dpp(op, 2, 2, 2, control, rows));
    }
    w.extend(vop3(0x378, 3, [V + 2, K, K])); // v_permlanex16_b32 v3, v2, 0, 0
    w.push(vop2(op, 2, V + 3, 2));
    w.extend(vop3(0x360, 6, [V + 2, K, 0])); // v_readlane_b32 s6, v2, 0
    w.push(sop1(0x03, EXEC, 10));
    w
}

const ADD: u32 = 0x25;
const ADD_F: u32 = 0x03;
const MIN_U: u32 = 0x13;
const XOR: u32 = 0x1D;

#[test]
fn a_sum_over_the_wave_is_the_console_waves() {
    // Each beside the count of the same lanes: a mean needs both of one wave.
    let program = |op: u32, own_value: &[u32], src: u32| {
        let mut w = vec![OVER_64];
        w.extend(own_value);
        w.extend(reduced(op, src, K));
        w.extend([sop1(BCNT, 2, VCC), vop1(MOV, 4, 6), vop1(MOV, 5, 2), vop1(MOV, 6, K), vop1(MOV, 7, K)]);
        w
    };
    let set = |lanes: &[usize]| lanes.iter().copied().filter(|&m| own(m) > 64).collect::<Vec<_>>();
    check(&program(ADD, &[], 0), |_, lanes| {
        let set = set(lanes);
        [set.iter().map(|&m| own(m)).sum(), set.len() as u32, 0, 0]
    });
    check(&program(XOR, &[], 0), |_, lanes| {
        let set = set(lanes);
        [set.iter().fold(0, |x, &m| x ^ own(m)), set.len() as u32, 0, 0]
    });
    // v_mov_b32 v1, 1.0: whole numbers, so that the order of the additions does not tell
    check(&program(ADD_F, &[vop1(MOV, 1, 242)], 1), |_, lanes| {
        let set = set(lanes);
        [(set.len() as f32).to_bits(), set.len() as u32, 0, 0]
    });
}

#[test]
fn a_sum_over_the_lanes_up_to_this_one_begins_with_the_console_wave() {
    let mut w = vec![OVER_64];
    w.extend(section(0, K));
    for by in [1, 2, 4, 8] {
        w.extend(dpp(ADD, 2, 2, 2, 0x110 + by, 0xF)); // row_shr
    }
    w.extend(vop3(0x378, 3, [V + 2, ONES, ONES])); // lane 15 of the other row
    w.extend(dpp(ADD, 2, 3, 2, 0xE4, 0b1010)); // to the upper row alone
    w.push(sop1(0x03, EXEC, 10));
    w.extend([vop1(MOV, 4, V + 2), vop1(MOV, 5, K), vop1(MOV, 6, K), vop1(MOV, 7, K)]);
    check(&w, |l, lanes| {
        [lanes.iter().filter(|&&m| m <= l && own(m) > 64).map(|&m| own(m)).sum(), 0, 0, 0]
    });
}

/// `v1` = the lane's own value plus the count of its wave.
fn with_the_count() -> Vec<u32> {
    vec![OVER_64, sop1(BCNT, 2, VCC), vop2(ADD, 1, 2, 0)]
}

#[test]
fn the_first_lanes_value_and_the_least_come_from_the_console_wave_where_they_hold_its_count() {
    let mut w = with_the_count();
    w.push(vop1(FIRST, 5, V + 1));
    w.extend(reduced(MIN_U, 1, ONES));
    w.extend([vop1(MOV, 4, 5), vop1(MOV, 5, 6), vop1(MOV, 6, K), vop1(MOV, 7, K)]);
    check(&w, |_, lanes| {
        let set: Vec<usize> = lanes.iter().copied().filter(|&m| own(m) > 64).collect();
        let count = set.len() as u32;
        [own(lanes[0]) + count, set.iter().map(|&m| own(m) + count).min().expect("a lane"), 0, 0]
    });
}

/// `v_cmp_lt_u32 vcc_lo, s2, v0` compares the count with the lane's own value.
const OVER_COUNT: u32 = 0x3E << 25 | 0xC1 << 17 | 2;

#[test]
fn a_half_can_choose_by_its_count_even_when_neither_choice_holds_it() {
    let mut w = vec![OVER_64, sop1(BCNT, 2, VCC), OVER_COUNT];
    // v_cndmask_b32 v1, 0, v0, vcc_lo and the first lane's choice in s5.
    w.extend([vop2(0x01, 1, K, 0), vop1(FIRST, 5, V + 1)]);
    w.extend(reduced(MIN_U, 0, ONES));
    w.extend([vop1(MOV, 4, 5), vop1(MOV, 5, 6), vop1(MOV, 6, K), vop1(MOV, 7, K)]);
    check(&w, |_, lanes| {
        let count = lanes.iter().filter(|&&m| own(m) > 64).count() as u32;
        let first = own(lanes[0]);
        let least = lanes.iter().map(|&m| own(m)).filter(|&v| v > count).min().unwrap_or(u32::MAX);
        [if first > count { first } else { 0 }, least, 0, 0]
    });
}

/// A helper lane takes no part in the wave operations. The lane read at the first lane of a mask
/// gives it its own value, with which it leaves the loop that asks.
#[test]
fn a_helper_lane_reads_its_own_value() {
    let wave = Wave { lanes: 64, here: u64::MAX, helpers: 0xF << 40 };
    let got = run(&lowered(&mask_reads(), true).0, &wave);
    for l in 40..44 {
        assert_eq!(got[l][3], own(l), "lane {l}");
    }
    let lanes: Vec<usize> = console(&wave, 32).into_iter().filter(|m| !(40..44).contains(m)).collect();
    assert_eq!(got[63], mask_reads_there(63, &lanes));
}

/// A descriptor that the wave's count picks is another one in each half, so its handle is
/// non-uniform; one the code picks is not.
#[test]
fn a_view_that_the_count_picks_is_not_the_same_in_both_halves() {
    // s_load_dwordx4 s[12:15], s[0:1], s5 (or the byte 32)
    let load = |soffset: u32, byte: u32| [0x3D << 26 | 0x02 << 18 | 12 << 6, soffset << 25 | byte];
    // buffer_load_dword v4, off, s[12:15], 0
    let read = [0x38 << 26 | 0x0C << 18, K << 24 | (12 >> 2) << 16 | 4 << 8];
    let rest = [vop1(MOV, 5, K), vop1(MOV, 6, K), vop1(MOV, 7, K)];
    let start = [sop1(0x03, 1, K), OVER_64, sop1(BCNT, 2, VCC)];
    // s_lshl_b32 s5, s2, 5
    let counted = [&start[..], &[0x8F05_8502], &load(5, 0), &read, &rest].concat();
    let fixed = [&start[..], &load(125, 32), &read, &rest].concat();
    // Only the mask depends on the count. The minimum in s6 picks the entry.
    let masked = [&start[..], &[OVER_COUNT], &reduced(MIN_U, 0, ONES), &[0x8F05_8506], &load(5, 0), &read, &rest].concat();
    // s_cmp_gt_u32 s2, 4; s_cselect_b32 s5, 32, 0
    let chosen = [&start[..], &[0xBF08_8402, 0x8505_80A0], &load(5, 0), &read, &rest].concat();
    // s_mov_b32 s5, 0; s_cmp_gt_u32 s2, 4; s_cbranch_scc0 +1; s_mov_b32 s5, 32
    let joined =
        [&start[..], &[sop1(0x03, 5, K), 0xBF08_8402, 0xBF84_0001, sop1(0x03, 5, K + 32)], &load(5, 0), &read, &rest].concat();
    let marks = |body: &[u32], halves| {
        let marks = lowered(body, halves).1;
        assert!(!marks.is_empty());
        marks
    };
    for body in [&counted, &chosen, &joined, &masked] {
        assert!(marks(body, true).iter().all(|&m| m), "{:?}", marks(body, true));
        assert!(marks(body, false).iter().all(|&m| !m));
    }
    assert!(marks(&fixed, true).iter().all(|&m| !m));
}

/// A program that reads no number of its wave has nothing to take apart.
#[test]
fn programs_that_ask_nothing_of_their_wave_are_translated_as_before() {
    let plain = [vop1(MOV, 4, V), vop1(FIRST, 5, V), vop1(MOV, 5, 5), vop1(MOV, 6, K), vop1(MOV, 7, K)];
    assert_eq!(lowered(&plain, true).0, lowered(&plain, false).0);
    assert_ne!(lowered(&mask_reads(), true).0, lowered(&mask_reads(), false).0);
}
