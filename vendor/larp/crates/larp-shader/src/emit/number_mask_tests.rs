//! A scalar register that holds a number where the wave came one way and a lane mask where it
//! came another, compared whole (`s_cmp_eq/lg_u32/u64`) to decide a branch. The number is one
//! answer for the wave: a flag `0x80` sends every lane on, not lane 7 alone (CS_RaytracingResolve
//! joins a flag it loaded with the lanes of a compare that way, and its lamp shadows came out in
//! blocks). The mask is each lane's own bit, as in every branch on a mask.
//!
//! The programs are small console compute programs of 64 threads (two waves of 32, or one of
//! 64). Root constants: `s0` picks the way, `s1` is the bound of the lane mask (`s1 > thread`),
//! `s[2:3]` hold the number. They are translated, validated and run, on a GPU and on the software
//! device where these take the wave size the translation asks for, and every lane stores what the
//! console's lane would.

use super::{HostShader, lower};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const EXEC: u32 = 126;
const VCC: u32 = 106;
const LITERAL: u32 = 255;
/// `-1` as an inline constant.
const ALL: u32 = 193;

const BRANCH: u32 = 0x02;
const SCC0: u32 = 0x04;
const SCC1: u32 = 0x05;
const VCCZ: u32 = 0x06;
const VCCNZ: u32 = 0x07;
const EXECZ: u32 = 0x08;

/// SOP2, by its 32-bit operation: the 64-bit one of a mask operation is the next.
const AND: u32 = 0x0E;
const OR: u32 = 0x10;
const XOR: u32 = 0x12;
const ANDN2: u32 = 0x14;
const ORN2: u32 = 0x16;
const NAND: u32 = 0x18;
const NOR: u32 = 0x1A;
const XNOR: u32 = 0x1C;
const CSELECT: u32 = 0x0A;
const LSHR: u32 = 0x20;
const BFE_U32: u32 = 0x27;

const fn sop1(op: u32, sdst: u32, src: u32) -> u32 {
    0xBE80_0000 | sdst << 16 | op << 8 | src
}

const fn sop2(op: u32, sdst: u32, src0: u32, src1: u32) -> u32 {
    0x8000_0000 | op << 23 | sdst << 16 | src1 << 8 | src0
}

const fn sopc(op: u32, src0: u32, src1: u32) -> u32 {
    0xBF00_0000 | op << 16 | src1 << 8 | src0
}

const fn vop1_mov(vdst: u32, src0: u32) -> u32 {
    0x7E00_0200 | vdst << 17 | src0
}

const fn vop2(op: u32, vdst: u32, src0: u32, vsrc1: u32) -> u32 {
    op << 25 | vdst << 17 | vsrc1 << 9 | src0
}

const fn vop3(op: u32, dst: u32, src0: u32, src1: u32, src2: u32) -> [u32; 2] {
    [0xD400_0000 | op << 16 | dst, src0 | src1 << 9 | src2 << 18]
}

/// A program under construction: labels, and the lane-wide scalar instructions of its wave size.
struct Asm {
    wave64: bool,
    words: Vec<u32>,
    labels: Vec<(&'static str, usize)>,
    jumps: Vec<(usize, &'static str)>,
}

impl Asm {
    fn new(wave64: bool) -> Self {
        Asm { wave64, words: Vec::new(), labels: Vec::new(), jumps: Vec::new() }
    }

    fn put(&mut self, words: &[u32]) -> &mut Self {
        self.words.extend_from_slice(words);
        self
    }

    /// SOPP branch `op` to `label`.
    fn jump(&mut self, op: u32, label: &'static str) -> &mut Self {
        self.jumps.push((self.words.len(), label));
        self.put(&[0xBF80_0000 | op << 16])
    }

    fn label(&mut self, label: &'static str) -> &mut Self {
        self.labels.push((label, self.words.len()));
        self
    }

    /// `s_mov_b32` or `s_mov_b64`.
    fn mov(&mut self, sdst: u32, src: u32) -> &mut Self {
        self.put(&[sop1(0x03 + u32::from(self.wave64), sdst, src)])
    }

    /// The mask operation `op` of the wave's width.
    fn mask_op(&mut self, op: u32, sdst: u32, src0: u32, src1: u32) -> &mut Self {
        self.put(&[sop2(op + u32::from(self.wave64), sdst, src0, src1)])
    }

    /// `s_cmp_lg_u32/u64` (`lg`) or `s_cmp_eq_u32/u64`.
    fn compare(&mut self, lg: bool, src0: u32, src1: u32) -> &mut Self {
        let op = if self.wave64 { 0x12 } else { 0x06 };
        self.put(&[sopc(op + u32::from(lg), src0, src1)])
    }

    /// `v_cmp_gt_u32 s[sdst], s1, v0`: the lanes below the bound.
    fn lanes(&mut self, sdst: u32) -> &mut Self {
        self.put(&vop3(0xC4, sdst, 1, 256, 0))
    }

    /// `v1 = v1 | bit` in the lanes of `s[12:13]`.
    fn mark(&mut self, bit: u32) -> &mut Self {
        self.put(&vop3(0x101, 2, 128, 128 + bit, 12)); // v_cndmask_b32 v2, 0, bit, s[12:13]
        self.put(&[vop2(0x1C, 1, 256 + 1, 2)]) // v_or_b32 v1, v1, v2
    }

    fn code(&self) -> Vec<u32> {
        let mut words = self.words.clone();
        for &(at, label) in &self.jumps {
            let to = self.labels.iter().find(|l| l.0 == label).expect("a label").1;
            words[at] |= u32::from((to as i32 - at as i32 - 1) as i16 as u16);
        }
        words
    }
}

/// The console program around `body`: the buffer's descriptor in `s[8:11]`, `v1 = 0`; then
/// `body`; then `v1` stored at the thread's dword.
fn native(body: &Asm) -> NativeProgram {
    let mut words = vec![sop1(0x03, 5, 128)];
    words.extend([0x3D << 26 | 0x02 << 18 | 8 << 6 | 4 >> 1, 125 << 25]); // s_load_dwordx4 s[8:11], s[4:5], 0
    words.push(vop1_mov(1, 128));
    words.extend(body.code());
    words.push(vop2(0x1A, 3, 130, 0)); // v_lshlrev_b32 v3, 2, v0
    words.extend([0xE000_0000 | 0x1C << 18 | 1 << 12, 0x80 << 24 | (8 >> 2) << 16 | 1 << 8 | 3]);
    words.push(0xBF81_0000);
    let param = |root, sgprs, user_data, slot| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs,
        base_register: 0,
        user_data,
        slot,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: body.wave64,
        vgprs: 8,
        layout: vec![param(RootType::Constants, 4, 0, 0), param(RootType::Table, 1, 4, 1)],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [64, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// The translation of [`native`] on a host whose waves are 32 lanes (`host_wave32`, NVIDIA) or
/// go to 64.
fn translated(body: &Asm, host_wave32: bool) -> Result<HostShader, ShaderError> {
    let native = native(body);
    let was = lower::TEST_HOST_WAVE32.replace(Some(host_wave32));
    let made = (|| {
        let p = ir::build(&native.code, native.wave64, native.vgprs)?;
        let st = structure::structure(&p)?;
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
        let io = io::raise(&p, &native)?;
        let c = crate::dxbc::Container {
            digest: [0; 16],
            version: (0, 0),
            size: 0,
            parts: Vec::new(),
            raw: &[],
        };
        super::emit(&c, &native, &p, &st, &io, &res)
    })();
    lower::TEST_HOST_WAVE32.set(was);
    made
}

/// `s0 == 0`: `mask` runs, else `number`; each leaves its value in `s[6:7]`, and in `s[12:13]`
/// the lanes the rest is for (the mask's own; every lane for a number, set here). Then `rest`.
fn two_ways(
    wave64: bool,
    mask: impl FnOnce(&mut Asm),
    number: impl FnOnce(&mut Asm),
    rest: impl FnOnce(&mut Asm),
) -> Asm {
    let mut a = Asm::new(wave64);
    a.put(&[sopc(0x06, 0, 128)]).jump(SCC1, "mask");
    number(&mut a);
    a.mov(12, ALL).jump(BRANCH, "joined").label("mask");
    mask(&mut a);
    a.mov(12, 6).label("joined");
    rest(&mut a);
    a
}

/// [`two_ways`] of the lanes below the bound and the number in `s[2:3]`.
fn lanes_or_number(wave64: bool, rest: impl FnOnce(&mut Asm)) -> Asm {
    two_ways(
        wave64,
        |a| {
            a.lanes(6);
        },
        |a| {
            a.mov(6, 2);
        },
        rest,
    )
}

/// The branch on `s[6:7] != 0` around [`Asm::mark`]: in the ways a compiler writes it.
fn on_not_zero(a: &mut Asm, form: usize) {
    let (lg, swapped, op) = [
        (true, false, SCC0),
        (true, true, SCC0),
        (false, false, SCC1),
        (false, true, SCC1),
    ][form];
    let (x, y) = if swapped { (128, 6) } else { (6, 128) };
    a.compare(lg, x, y).jump(op, "skip").mark(1).label("skip");
}

mod gpu {
    use windows::Win32::Graphics::Direct3D12::*;

    use super::super::buffer_tests::gpu::{ONE_AT_A_TIME, device, run_and_read, wave_hosts};
    use super::super::host::{GPU_TEST_LOCK, Host};
    use super::super::partial_wave_tests::wave_size_range;
    use super::super::validator::Validator;
    use super::*;

    /// Whether the waves of `host` can have `least` lanes (0: any will do).
    fn takes(host: &Host, least: u32) -> bool {
        let mut caps = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        // SAFETY: the structure the feature names, with its size.
        let asked = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS1,
                (&raw mut caps).cast(),
                size_of_val(&caps) as u32,
            )
        };
        least == 0 || asked.is_ok() && (caps.WaveLaneCountMin..=caps.WaveLaneCountMax).contains(&least)
    }

    /// Runs each program with each of its constants, on every device that takes it, and
    /// compares every thread's dword with `lane(constants, thread)`. All differences are told.
    pub(super) fn run(programs: &[(&str, &Asm)], constants: &[[u32; 4]], lane: impl Fn([u32; 4], u32) -> u32) {
        if larp_core::agility::tests_lack_shader_model_6_6() {
            eprintln!("skipped: no shader model 6.6");
            return;
        }
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let _gpu = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let hosts = [true, false].map(|host_wave32| wave_hosts(if host_wave32 { 32 } else { 64 }));
        let software = device(true).map(|h| ("the software device".to_owned(), h)).ok();
        let mut wrong = Vec::new();
        let mut runs = std::collections::BTreeMap::new();
        for (name, body) in programs {
            // (the last: with the joins no lane reads left out, `LARP_SHADER_STRUCT_LIFT=1`)
            for (host_wave32, lift) in [(true, false), (false, false), (true, true)] {
                let what = format!(
                    "{name}, wave{}, host of {}{}",
                    if body.wave64 { 64 } else { 32 },
                    if host_wave32 { 32 } else { 64 },
                    if lift { ", lifted" } else { "" }
                );
                let made = super::super::with_shader_struct_lift(lift, || translated(body, host_wave32));
                let shader = match made {
                    Ok(shader) => shader,
                    Err(e) => {
                        wrong.push(format!("{what}: {e:?}"));
                        continue;
                    }
                };
                match Validator::load(Validator::default_path().as_deref()) {
                    Ok(mut v) => v
                        .validate(&mut shader.dxil.clone())
                        .unwrap_or_else(|e| panic!("{what}: DXIL validation failed: {e}")),
                    Err(e) => assert!(std::env::var_os("LARP_DXIL").is_none(), "LARP_DXIL is set but does not load: {e}"),
                }
                let (least, _) = wave_size_range(&shader.dxil);
                let hosts = hosts[usize::from(!host_wave32)].iter().chain(&software);
                for (adapter, host) in hosts.filter(|h| takes(&h.1, least)) {
                    let got = run_and_read(host, &shader, constants, None, 64)
                        .unwrap_or_else(|e| panic!("{what}, {adapter}: {e}"));
                    *runs.entry((adapter, least)).or_insert(0) += constants.len();
                    for (&c, got) in constants.iter().zip(got.chunks(64)) {
                        let want: Vec<u32> = (0..64).map(|t| lane(c, t)).collect();
                        if got != want {
                            let off: Vec<_> = (0..64).filter(|&t| got[t] != want[t]).collect();
                            wrong.push(format!(
                                "{what}, {adapter}, constants {c:x?}: threads {off:?} stored {:?}, the console's {:?}",
                                off.iter().map(|&t| got[t]).collect::<Vec<_>>(),
                                off.iter().map(|&t| want[t]).collect::<Vec<_>>(),
                            ));
                        }
                    }
                }
            }
        }
        let all: usize = runs.values().sum();
        assert!(wrong.is_empty(), "{} of {all} runs and translations differ:\n{}", wrong.len(), wrong.join("\n"));
        if runs.is_empty() {
            eprintln!("translated only: no device takes the wave size");
        }
        for ((adapter, lanes), n) in runs {
            eprintln!("{n} dispatches as on the console ({adapter}, waves of {lanes})");
        }
    }
}

/// Bounds of the lane mask: no lane, some of the first 32, some past them, all.
const BOUNDS: [u32; 4] = [0, 5, 45, 64];

/// Root constants: every bound on the mask's way, every number (low, high) on the number's.
fn constants(numbers: &[[u32; 2]]) -> Vec<[u32; 4]> {
    let masks = BOUNDS.map(|b| [0, b, 0xDEAD_BEEF, 0xDEAD_BEEF]);
    let numbers = numbers.iter().map(|&[lo, hi]| [1, 5, lo, hi]);
    masks.into_iter().chain(numbers).collect()
}

/// What [`on_not_zero`] leaves in thread `t`: its own bit of the mask, or the number's answer.
fn not_zero(c: [u32; 4], t: u32, wave64: bool) -> u32 {
    u32::from(if c[0] == 0 { t < c[1] } else { c[2] != 0 || wave64 && c[3] != 0 })
}

/// A flag where the wave came one way, the lanes of a compare where it came the other: "is it
/// zero", written in each of the four ways, for numbers whose bits are set in one lane, in none
/// of those the program has, in every lane, and in the lanes the mask would have.
#[test]
fn a_number_joined_with_a_lane_mask_sends_the_whole_wave_one_way() {
    let forms: Vec<Asm> = (0..4).map(|f| lanes_or_number(false, |a| on_not_zero(a, f))).collect();
    let names = ["s_cmp_lg s6, 0", "s_cmp_lg 0, s6", "s_cmp_eq s6, 0", "s_cmp_eq 0, s6"];
    let programs: Vec<_> = names.into_iter().zip(&forms).collect();
    let numbers = [[0, 0], [0x80, 0], [1, 0], [0x8000_0000, 0], [u32::MAX, 0], [0x1F, 0]];
    gpu::run(&programs, &constants(&numbers), |c, t| not_zero(c, t, false));
}

/// The same in 64-lane waves, the number's bits in the low half, in the high half, in both.
#[test]
fn a_number_in_either_half_of_a_pair_sends_the_whole_wave_one_way() {
    let forms: Vec<Asm> = (0..4).map(|f| lanes_or_number(true, |a| on_not_zero(a, f))).collect();
    let names = ["s_cmp_lg s[6:7], 0", "s_cmp_lg 0, s[6:7]", "s_cmp_eq s[6:7], 0", "s_cmp_eq 0, s[6:7]"];
    let programs: Vec<_> = names.into_iter().zip(&forms).collect();
    let numbers = [
        [0, 0],
        [0x80, 0],
        [0, 0x80],
        [0x8000_0000, 1],
        [u32::MAX, u32::MAX],
        [u32::MAX, 0],
        [0x1F, 0],
    ];
    gpu::run(&programs, &constants(&numbers), |c, t| not_zero(c, t, true));
}

/// A piece of a test program, and what the console's scalar unit makes of it: a number, from
/// the root constants.
type Number = (&'static str, fn(&mut Asm), fn([u32; 4], bool) -> u64);

fn pair(c: [u32; 4], wave64: bool) -> u64 {
    u64::from(c[2]) | if wave64 { u64::from(c[3]) << 32 } else { 0 }
}

/// Numbers made in the ways a scalar unit makes them, into `s[6:7]`.
const NUMBERS: [Number; 7] = [
    (
        "a flag of a word",
        |a| {
            a.mask_op(AND, 6, 2, LITERAL).put(&[0x80]);
        },
        |c, wide| pair(c, wide) & 0x80,
    ),
    (
        "a word without some bits",
        |a| {
            a.mask_op(ANDN2, 6, 2, LITERAL).put(&[0x7F]);
        },
        |c, wide| pair(c, wide) & !0x7F,
    ),
    (
        "a bit field",
        |a| {
            a.put(&[sop2(BFE_U32, 6, 2, LITERAL), 3 << 16 | 6, sop1(0x03, 7, 128)]);
        },
        |c, _| u64::from(c[2] >> 6 & 7),
    ),
    (
        "a shifted word",
        |a| {
            a.put(&[sop1(0x03, 7, 128), sop2(LSHR, 6, 2, 135)]);
        },
        |c, _| u64::from(c[2] >> 7),
    ),
    (
        "a constant",
        |a| {
            a.mov(6, LITERAL).put(&[0x80]);
        },
        |_, _| 0x80,
    ),
    (
        "one of two constants",
        |a| {
            a.put(&[sopc(0x07, 2, 128)]).mask_op(CSELECT, 6, LITERAL, 128).put(&[0x80]);
        },
        |c, _| if c[2] != 0 { 0x80 } else { 0 },
    ),
    (
        "one lane's value",
        |a| {
            a.put(&[vop1_mov(4, 2), vop1_mov(5, 3)]);
            a.put(&[0x7E00_0400 | 6 << 17 | 256 + 4, 0x7E00_0400 | 7 << 17 | 256 + 5]); // v_readfirstlane_b32
        },
        pair,
    ),
];

/// However the number was made, in both wave sizes.
#[test]
fn a_number_is_one_whatever_scalar_code_made_it() {
    for wave64 in [false, true] {
        for (name, make, made) in NUMBERS {
            let a = two_ways(
                wave64,
                |a| {
                    a.lanes(6);
                },
                make,
                |a| on_not_zero(a, 0),
            );
            let numbers = [[0, 0], [0x80, 0], [0x7F, 0], [0, 0x80], [0x8000_0000, 0x8000_0000]];
            gpu::run(&[(name, &a)], &constants(&numbers), |c, t| {
                u32::from(if c[0] == 0 { t < c[1] } else { made(c, wave64) != 0 })
            });
        }
    }
}

/// However the mask was made, each lane goes by its own bit of it, and the number that joins it
/// is still a number. The rest runs in the mask's own lanes: what the console's does, whether or
/// not the others come along.
#[test]
fn a_mask_is_one_whatever_made_it() {
    type Mask = (&'static str, fn(&mut Asm), fn([u32; 4], u32) -> bool);
    let masks: [Mask; 5] = [
        (
            "EXEC",
            |a| {
                a.mov(6, EXEC);
            },
            |_, _| true,
        ),
        (
            "a compare in EXEC",
            |a| {
                a.lanes(14).mask_op(AND, 6, 14, EXEC);
            },
            |c, t| t < c[1],
        ),
        (
            "the other lanes",
            |a| {
                let not = 0x07 + u32::from(a.wave64);
                a.lanes(14).put(&[sop1(not, 6, 14)]);
            },
            |c, t| t >= c[1],
        ),
        (
            "a compare or no lane",
            |a| {
                a.lanes(14).put(&[sopc(0x07, 1, 133)]).mask_op(CSELECT, 6, 14, 128); // s1 != 5
            },
            |c, t| c[1] != 5 && t < c[1],
        ),
        (
            "the lanes a word picks",
            |a| {
                a.mask_op(AND, 6, 2, EXEC);
            },
            |c, t| c[2 + (t / 32) as usize] >> (t % 32) & 1 != 0,
        ),
    ];
    for wave64 in [false, true] {
        for (name, make, lanes) in masks {
            let a = two_ways(
                wave64,
                make,
                |a| {
                    a.mask_op(AND, 6, 2, LITERAL).put(&[0x80]);
                },
                |a| on_not_zero(a, 2),
            );
            gpu::run(&[(name, &a)], &constants(&[[0, 0], [0x80, 0], [0x7F, 0]]), |mut c, t| {
                if c[0] != 0 {
                    return u32::from(c[2] & 0x80 != 0);
                }
                if !wave64 {
                    c[3] = c[2]; // (both waves of 32 read the low word)
                }
                u32::from(lanes(c, t))
            });
        }
    }
}

/// A lane whose bit is clear does not take the mask's side of the branch: neither where a number
/// may come too, nor where two masks meet.
#[test]
fn a_joined_lane_mask_still_parts_the_lanes() {
    let rest = |a: &mut Asm| {
        a.compare(true, 6, 128).jump(SCC0, "skip").put(&[vop1_mov(1, 129)]).label("skip");
    };
    for wave64 in [false, true] {
        let mixed = lanes_or_number(wave64, rest);
        gpu::run(&[("with a number", &mixed)], &constants(&[[0, 0], [0x80, 0]]), |c, t| not_zero(c, t, wave64));
        let masks = two_ways(
            wave64,
            |a| {
                a.lanes(6);
            },
            |a| {
                a.lanes(14).mask_op(ANDN2, 6, EXEC, 14);
            },
            rest,
        );
        gpu::run(&[("two masks", &masks)], &constants(&[[0, 0]]), |c, t| u32::from((c[0] == 0) == (t < c[1])));
    }
}

/// The number compared with another one: a constant, and a word in a register whose bits agree
/// with it in some lanes only.
#[test]
fn a_joined_number_is_compared_whole_with_another_number() {
    for wave64 in [false, true] {
        for swapped in [false, true] {
            let sides = |other| if swapped { (other, 6) } else { (6, other) };
            let a = lanes_or_number(wave64, |a| {
                let (x, y) = sides(LITERAL);
                a.compare(false, x, y).put(&[0x81]).jump(SCC0, "skip").mark(1).label("skip");
            });
            let masks = [[0, 0, 0, 0]];
            let numbers = [[1, 0, 0x81, 0], [1, 0, 0x80, 0], [1, 0, 1, 0], [1, 0, 0, 0], [1, 0, 0x81, 1], [1, 0, u32::MAX, 0]];
            gpu::run(&[("a constant", &a)], &[&masks[..], &numbers].concat(), |c, _| {
                u32::from(c[0] != 0 && pair(c, wave64) == 0x81)
            });

            let a = lanes_or_number(wave64, |a| {
                a.put(&[sop1(0x03, 14, 3), sop1(0x03, 15, 2)]);
                let (x, y) = sides(14);
                a.compare(true, x, y).jump(SCC0, "skip").mark(1).label("skip");
            });
            let masks = BOUNDS.map(|b| [0, b, 0, 0]);
            let numbers = [[1, 0, 0x81, 0x81], [1, 0, 0x81, 0x80], [1, 0, u32::MAX, 0x7FFF_FFFF], [1, 0, 0, 0]];
            gpu::run(&[("a register", &a)], &[&masks[..], &numbers].concat(), |c, t| {
                u32::from(if c[0] == 0 { t < c[1] } else { c[2] != c[3] })
            });
        }
    }
}

/// `-1` as an inline constant is every lane (and the whole number); as a literal it is the low
/// 32 bits, which in a 64-lane wave are no mask of every lane.
#[test]
fn a_joined_number_is_compared_with_every_bit_set() {
    for wave64 in [false, true] {
        let inline = lanes_or_number(wave64, |a| {
            a.compare(false, 6, ALL).jump(SCC0, "skip").mark(1).label("skip");
        });
        let constants: Vec<_> = [[0, 0], [0x80, 0], [u32::MAX, 0], [u32::MAX, u32::MAX], [0, u32::MAX]]
            .map(|[lo, hi]| [1, 0, lo, hi])
            .into_iter()
            .chain([[0, 0, 0, 0], [0, 64, 0, 0]])
            .collect();
        gpu::run(&[("inline", &inline)], &constants, |c, _| {
            let all = if wave64 { u64::MAX } else { u64::from(u32::MAX) };
            u32::from(if c[0] == 0 { c[1] == 64 } else { pair(c, wave64) == all })
        });
        let literal = lanes_or_number(wave64, |a| {
            a.compare(false, 6, LITERAL).put(&[u32::MAX]).jump(SCC0, "skip").mark(1).label("skip");
        });
        let numbers: Vec<_> = constants.into_iter().filter(|c| c[0] != 0).collect();
        gpu::run(&[("literal", &literal)], &numbers, |c, _| {
            u32::from(pair(c, wave64) == u64::from(u32::MAX))
        });
    }
}

/// The joined register moved, or put through mask operations, before the wave goes by it: by a
/// comparison, by the SCC of the operation itself, and from VCC.
#[test]
fn what_is_made_of_a_joined_number_is_a_number() {
    type After = (&'static str, fn(&mut Asm), fn([u32; 4], u64) -> u64);
    let after: [After; 8] = [
        (
            "moved",
            |a| {
                a.mov(14, 6);
            },
            |_, n| n,
        ),
        (
            "a flag of it",
            |a| {
                a.mask_op(AND, 14, 6, LITERAL).put(&[0x80]);
            },
            |_, n| n & 0x80,
        ),
        (
            "the bits of a word in it",
            |a| {
                a.put(&[sop1(0x03, 16, 1), sop1(0x03, 17, 1)]).mask_op(AND, 14, 16, 6);
            },
            |c, n| n & (u64::from(c[1]) | u64::from(c[1]) << 32),
        ),
        (
            "it without a flag",
            |a| {
                a.mask_op(ANDN2, 14, 6, LITERAL).put(&[0x80]);
            },
            |_, n| n & !0x80,
        ),
        (
            "its complement's complement",
            |a| {
                let not = 0x07 + u32::from(a.wave64);
                a.put(&[sop1(not, 14, 6), sop1(not, 14, 14)]);
            },
            |_, n| n,
        ),
        (
            "it through every other operation, unchanged",
            |a| {
                a.mask_op(NAND, 14, 6, ALL).mask_op(NOR, 14, 14, 128).mask_op(XNOR, 14, 14, ALL);
                a.mask_op(ORN2, 14, 14, ALL).mask_op(XOR, 14, 14, 128);
            },
            |_, n| n,
        ),
        (
            "it or nothing",
            |a| {
                a.put(&[sopc(0x07, 2, LITERAL), 0x41]).mask_op(CSELECT, 14, 6, 128); // s2 != 0x41
            },
            |c, n| if c[2] != 0x41 { n } else { 0 },
        ),
        (
            "it and nothing more",
            |a| {
                a.mask_op(OR, 14, 6, 128);
            },
            |_, n| n,
        ),
    ];
    for wave64 in [false, true] {
        for (name, op, made) in after {
            // (a move and a choice write no SCC)
            for by_scc in [false, true].into_iter().filter(|&s| !s || !matches!(name, "moved" | "it or nothing")) {
                let a = lanes_or_number(wave64, |a| {
                    op(a);
                    if !by_scc {
                        a.compare(true, 14, 128);
                    }
                    a.jump(SCC0, "skip").mark(1).label("skip");
                });
                let numbers = [[0, 0], [0x80, 0], [0x41, 0], [0x8000_0000, 0], [0, 0x80], [u32::MAX, u32::MAX]];
                // (the empty mask: what no lane has, no operation here makes a lane have)
                let constants: Vec<_> = numbers.map(|[lo, hi]| [1, 0xC0, lo, hi]).into_iter().chain([[0; 4]]).collect();
                gpu::run(&[(name, &a)], &constants, |c, _| u32::from(c[0] != 0 && made(c, pair(c, wave64)) != 0));
            }
        }
        for (op, taken) in [(VCCZ, false), (VCCNZ, true)] {
            let a = lanes_or_number(wave64, |a| {
                a.mov(VCC, 6);
                if taken {
                    a.jump(op, "go").jump(BRANCH, "skip").label("go");
                } else {
                    a.jump(op, "skip");
                }
                a.mark(1).label("skip");
            });
            let numbers = [[0, 0], [0x80, 0], [0, 0x80], [u32::MAX, 0]];
            gpu::run(&[("VCC", &a)], &constants(&numbers), |c, t| not_zero(c, t, wave64));
        }
    }
}

/// The SCC of an operation on the joined register, read as a number after a join: "some bit is
/// left" of a flag 0x80, where lane 7 is not among the lanes that are there. (The branch before it
/// is what gives the program the console's lanes.)
#[test]
fn the_scc_of_a_joined_number_is_the_whole_numbers() {
    let a = lanes_or_number(false, |a| {
        a.compare(true, 6, 128).jump(SCC0, "zero").mark(2).label("zero");
        a.put(&vop3(0xC4, 14, 133, 256, 0)); // v_cmp_gt_u32 s14, 5, v0
        a.put(&[sop1(0x3C, 18, 14)]).jump(EXECZ, "end"); // s_and_saveexec_b32 s18, s14
        a.put(&[sopc(0x07, 1, 135)]).jump(SCC0, "over"); // s1 != 7
        a.mask_op(AND, 14, 6, LITERAL).put(&[0x80]).label("over");
        a.put(&[sop2(CSELECT, 16, 129, 128), vop2(0x1C, 1, 16, 1)]); // s_cselect_b32 s16, 1, 0; v1 |= s16
        a.label("end").mov(EXEC, 18);
    });
    // (these masks do not have lane 7)
    let constants = [[1, 5, 0x80, 0], [1, 5, 0x7F, 0], [1, 7, 0x80, 0], [0, 0, 0x80, 0], [0, 5, 0x80, 0]];
    gpu::run(&[("as data", &a)], &constants, |c, t| {
        let flag = t < 5 && c[0] == 1 && c[1] != 7 && c[2] & 0x80 != 0;
        not_zero(c, t, false) << 1 | u32::from(flag)
    });
}

/// Three ways and two joins: the inner one of a number and EXEC, the outer one of that and the
/// lanes of a compare.
#[test]
fn a_number_goes_through_two_joins() {
    for wave64 in [false, true] {
        for form in 0..4 {
            let a = two_ways(
                wave64,
                |a| {
                    a.lanes(6);
                },
                |a| {
                    a.put(&[sopc(0x06, 0, 129)]).jump(SCC1, "number");
                    a.mov(6, EXEC).jump(BRANCH, "inner").label("number");
                    a.mask_op(AND, 6, 2, LITERAL).put(&[0x8000_0080]).label("inner");
                },
                |a| on_not_zero(a, form),
            );
            let mut constants = constants(&[[0, 0], [0x80, 0], [0x7F, 0], [0x8000_0000, 0]]);
            constants.push([2, 0, 0, 0]);
            gpu::run(&[("two joins", &a)], &constants, |c, t| {
                u32::from(match c[0] {
                    0 => t < c[1],
                    1 => c[2] & 0x8000_0080 != 0,
                    _ => true,
                })
            });
        }
    }
}

/// A loop that begins with the one and goes round with the other. Each round shifts `v1` and
/// puts the answer below.
#[test]
fn a_number_comes_round_a_loop() {
    for wave64 in [false, true] {
        for number_first in [false, true] {
            let lanes = |a: &mut Asm| {
                a.lanes(6).mov(12, 6);
            };
            let number = |a: &mut Asm| {
                a.mask_op(AND, 6, 2, LITERAL).put(&[0x80]).mov(12, ALL);
            };
            let mut a = Asm::new(wave64);
            a.put(&[sop1(0x03, 16, 128)]);
            if number_first { number(&mut a) } else { lanes(&mut a) }
            a.label("round").put(&[vop2(0x1A, 1, 129, 1)]); // v_lshlrev_b32 v1, 1, v1
            on_not_zero(&mut a, 0);
            if number_first { lanes(&mut a) } else { number(&mut a) }
            a.put(&[sop2(0x00, 16, 16, 129), sopc(0x0A, 16, 131)]).jump(SCC1, "round"); // s16 += 1; s16 < 3
            let constants: Vec<_> = BOUNDS.iter().flat_map(|&b| [0, 0x80, 0x7F].map(|n| [0, b, n, 0])).collect();
            gpu::run(&[("a loop", &a)], &constants, |c, t| {
                let (lane, number) = (u32::from(t < c[1]), u32::from(c[2] & 0x80 != 0));
                if number_first { number << 2 | lane << 1 | lane } else { lane << 2 | number << 1 | number }
            });
        }
    }
}

/// A loop that goes round while the register joined in it is not zero. Each round adds one in
/// the lanes still in the mask.
fn round_by_round(wave64: bool) -> Asm {
    let mut a = Asm::new(wave64);
    a.mov(12, ALL).put(&[sop1(0x03, 16, 128), vop2(0x1B, 4, 131, 0)]); // v4 = thread & 3
    a.label("round").put(&[sop2(0x00, 16, 16, 129)]); // s16 += 1
    a.put(&[sopc(0x09, 16, 168)]).jump(SCC1, "end"); // (a wrong answer must not hold the card)
    a.put(&vop3(0x101, 2, 128, 129, 12)); // v_cndmask_b32 v2, 0, 1, s[12:13]
    a.put(&[vop2(0x25, 1, 256 + 1, 2), sopc(0x06, 0, 128)]).jump(SCC1, "mask"); // v1 += v2
    a.put(&[sop2(LSHR, 6, 2, 16), sop1(0x03, 7, 128)]).mov(12, ALL).jump(BRANCH, "joined");
    a.label("mask").put(&vop3(0xC4, 6, 256 + 4, 16, 0)).mov(12, 6); // v_cmp_gt_u32 s[6:7], v4, s16
    a.label("joined").compare(true, 6, 128).jump(SCC1, "round").label("end");
    a
}

/// What one round found says nothing of the next one's register.
#[test]
fn a_loop_goes_on_by_a_joined_number() {
    for wave64 in [false, true] {
        let a = round_by_round(wave64);
        assert!(asks_for_a_number(&a), "wave64 {wave64}: the round's own register");
        let constants = [[0, 0, 0, 0], [1, 0, 0, 0], [1, 0, 1, 0], [1, 0, 2, 0], [1, 0, 0x80, 0], [1, 0, 0x100, 0]];
        gpu::run(&[("a loop's test", &a)], &constants, |c, t| {
            if c[0] == 0 { (t & 3).max(1) } else { (1..32).find(|n| c[2] >> n == 0).expect("a last round") }
        });
    }
}

/// At the head of a loop nothing is left of a round's answer: neither of a register the round
/// joined, nor of one joined before the loop and compared with a number the round made.
#[test]
fn a_rounds_answer_is_forgotten_at_the_loops_head() {
    for wave64 in [false, true] {
        let joined = round_by_round(wave64);
        let mut word = lanes_or_number(wave64, |_| ());
        word.put(&[sop1(0x04, 16, 128)]); // s_mov_b64 s[16:17], 0
        word.label("round").put(&[sop2(0x00, 16, 16, 129)]); // s16 += 1
        word.compare(true, 6, 16).jump(SCC1, "round");
        for (what, a) in [("the register", joined), ("the number it is compared with", word)] {
            let (p, mut st) = structured(&a);
            let order = ir::reverse_postorder(&p.blocks);
            let index = |b: usize| order.iter().position(|&o| o == b).expect("a block that is reached");
            // (an edge back may go through a block of its own)
            let goal = |st: &structure::Structured, b: usize| match st.exits[b] {
                structure::LaneExit::Jump(on) if p.blocks[b].insts.is_empty() => index(on),
                _ => index(b),
            };
            let mut found = 0;
            for (at, &b) in order.iter().enumerate() {
                let structure::LaneExit::Branch { when, taken, not_taken } = st.exits[b] else { continue };
                let head = goal(&st, taken).min(goal(&st, not_taken));
                if head > at || !asks(&st, when) {
                    continue;
                }
                found += 1;
                // (either way out: of "equal" the lane's own bit going leaves the whole answer)
                for way in [when, st.bools.not(when)] {
                    let after = st.bools.forget_from(way, at + 1);
                    assert!(asks(&st, after), "wave64 {wave64}, {what}: known behind the branch");
                    let again = st.bools.forget_from(way, head);
                    assert!(!asks(&st, again), "wave64 {wave64}, {what}: not known in the next round");
                }
            }
            assert_eq!(found, 1, "wave64 {wave64}, {what}: the branch back");
        }
    }
}

fn structured(body: &Asm) -> (ir::Program, structure::Structured) {
    let native = native(body);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    (p, st)
}

/// Whether `when` asks a register for the number it holds ([`structure::Atom::Same`]).
fn asks(st: &structure::Structured, when: structure::Bool) -> bool {
    st.bools.support(when).iter().any(|a| matches!(a, structure::Atom::Same(..)))
}

/// Whether one of the branches of `body`'s program does ([`asks`]).
fn asks_for_a_number(body: &Asm) -> bool {
    let (_, st) = structured(body);
    let asks = st.exits.iter().any(|e| match *e {
        structure::LaneExit::Branch { when, .. } => asks(&st, when),
        _ => false,
    });
    assert_eq!(asks, !st.mixed.is_empty(), "the registers are told where a branch asks, and only there");
    asks
}

/// The names of the wave operations and barriers `dxil` calls.
fn wave_ops(dxil: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = lower::int_image_load_tests::dxil_names(dxil)
        .into_iter()
        .filter(|n| n.starts_with("dx.op.wave") || n.starts_with("dx.op.barrier"))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Which registers are taken for a number on one way and a mask on the other, by what is joined:
/// a program where only masks meet, or only numbers, keeps the branch it had. A load, which the
/// other tests have no memory for, is a number.
#[test]
fn only_a_number_that_meets_a_mask_changes_a_branch() {
    type Make = fn(&mut Asm);
    let lanes: Make = |a| {
        a.lanes(6);
    };
    let exec: Make = |a| {
        a.mov(6, EXEC);
    };
    let none: Make = |a| {
        a.mov(6, 128);
    };
    let every: Make = |a| {
        a.mov(6, ALL);
    };
    let picked: Make = |a| {
        a.mask_op(AND, 6, EXEC, 2);
    };
    let word: Make = |a| {
        a.mov(6, 2);
    };
    let literal: Make = |a| {
        a.mov(6, LITERAL).put(&[u32::MAX]);
    };
    // s_load_dword(x2) s[6:7], s[4:5], 0
    let load: Make = |a| {
        a.put(&[0x3D << 26 | u32::from(a.wave64) << 18 | 6 << 6 | 4 >> 1, 125 << 25]);
    };
    for wave64 in [false, true] {
        let asks = |x: Make, y: Make| asks_for_a_number(&two_ways(wave64, x, y, |a| on_not_zero(a, 0)));
        for mask in [lanes, exec, picked] {
            for other in [lanes, exec, none, every, picked] {
                assert!(!asks(mask, other) && !asks(other, mask), "wave64 {wave64}: masks alone");
            }
            for number in [word, load] {
                assert!(asks(mask, number) && asks(number, mask), "wave64 {wave64}: a mask and a number");
            }
            // (32 lanes are every lane of a wave of 32, and half of one of 64)
            assert_eq!(asks(mask, literal), wave64);
        }
        assert!(!asks(word, load) && !asks(none, word), "wave64 {wave64}: numbers alone");
    }
}

/// The question put to a joined number adds no wave operation: what is asked of the other lanes
/// is what the program asks where both ways bring a lane mask (the buffer's descriptor is the
/// first lane's), on either host. Only the lane's index may come in, for the lane's own bit. A
/// ballot would need every lane to be there, and the two halves of a 64-lane wave to meet.
#[test]
fn a_joined_number_needs_no_ballot() {
    for wave64 in [false, true] {
        let masks = |bound: u32| {
            move |a: &mut Asm| {
                a.put(&vop3(0xC4, 6, bound, 256, 0)); // v_cmp_gt_u32 s[6:7], bound, v0
            }
        };
        let both_masks = two_ways(wave64, masks(133), masks(140), |a| on_not_zero(a, 0));
        assert!(!asks_for_a_number(&both_masks), "wave64 {wave64}: no number");
        let number = lanes_or_number(wave64, |a| on_not_zero(a, 0));
        assert!(asks_for_a_number(&number), "wave64 {wave64}: a number and a mask");
        for host_wave32 in [true, false] {
            let ops = |a: &Asm| wave_ops(&translated(a, host_wave32).expect("translated").dxil);
            let mut allowed = ops(&both_masks);
            allowed.push("dx.op.waveGetLaneIndex".to_owned());
            let more: Vec<_> = ops(&number).into_iter().filter(|n| !allowed.contains(n)).collect();
            assert!(more.is_empty(), "wave64 {wave64}, host_wave32 {host_wave32}: {more:?} besides {allowed:?}");
        }
    }
}
