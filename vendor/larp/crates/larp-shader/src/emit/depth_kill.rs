//! `LARP_KILLS_BY_DEPTH`: pixel programs whose killed pixels are rejected by the depth test
//! and not by `dx.op.discard`.
//!
//! AMD's Windows driver hangs RX 7000 cards (`0x887A0006`) in mesh draws of some pixel
//! programs that discard: the same draw run after run in one place, with no page fault. The
//! reports are of two programs ([`REPORTED`]). What was tried on such a card: without its
//! discards the draw of the one did not hang; with `SV_Coverage` 0 in their place it did,
//! and so it did with depth and stencil writes off and with only its dithered fade left
//! out. The other's hung in a build that had every lane run on to the export and discard
//! there, as `LARP_KILLS_GO_ON` does. Neither hung with the form made here (the first was
//! tried as code written by hand to the same effect): the program has no discard left, runs
//! every lane to its end, and exports depth 0 from a pixel it killed and the depth it was
//! given from every other. Under the title's reversed depth test 0 is behind everything, so
//! the comparison rejects the killed pixel, colour, depth and all. Nor did the first hang
//! with the depth test forced ahead of the program, which changes what is drawn. Why the
//! driver hangs on the one and not on the other is not known.
//!
//! That is the same picture only where the pipeline's depth test makes it so, which the
//! pipeline decides (`larp-gpu`'s `pipeline::host`): the test is on and is `GREATER`, or
//! `GREATER_EQUAL` with depth written, which is then made `GREATER` (0 would pass
//! `GREATER_EQUAL` where nothing was drawn before); one sample a pixel, as one exported
//! depth is every sample's; and a stencil that keeps its value where a test fails, as a
//! rejected pixel takes that path and a discarded one none. Such a pipeline takes the
//! program's translation from inside [`with_kills_by_depth`]; every other keeps the
//! program's own. A program that exports depth is not depth-tested before it runs: that
//! is the cost, and why the form is for listed programs only.
//!
//! Off unless the variable asks for it: then no program is taken, no key and no pipeline is
//! another than without this file.
//!
//! Not every program has the form ([`Shader::kill_by_depth`]). One that has not keeps its
//! own in every pipeline ([`rejects_by_depth`]).

use std::cell::Cell;
use std::sync::OnceLock;

use super::bitcode::Attr;
use super::container::SigElement;
use super::shader::{Shader, flags};
use crate::dxbc::{Container, FourCC};

/// The programs the hangs were reported of, which an on word takes, by hash
/// ([`super::by_hash::hash`]) in order.
const REPORTED: &[u64] = include!("by_hash/kills_by_depth.rs");

/// What `LARP_KILLS_BY_DEPTH` says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    /// Unset, empty, an off word, or `none`: no program has the form.
    Off,
    /// An on word (no hashes) or a list of hashes: [`REPORTED`] and these, on any card.
    On(Vec<u64>),
}

impl Asked {
    /// Of the variable's value, and the entries of a list that are no program hash, as
    /// written (for the log). A value with no hash in it leaves it off.
    fn read(value: Option<&str>) -> (Self, Vec<String>) {
        let v = value.map(str::trim).unwrap_or_default();
        if v.is_empty() {
            return (Asked::Off, Vec::new());
        }
        match larp_core::switch::on_off(v) {
            Some(true) => return (Asked::On(Vec::new()), Vec::new()),
            Some(false) => return (Asked::Off, Vec::new()),
            None if v.eq_ignore_ascii_case("none") => return (Asked::Off, Vec::new()),
            None => {}
        }
        let (mut named, mut unread) = (Vec::new(), Vec::new());
        for entry in v.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let digits = entry.strip_prefix("0x").or_else(|| entry.strip_prefix("0X")).unwrap_or(entry);
            let hash = (digits.len() == 16 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| u64::from_str_radix(digits, 16).ok())
                .flatten();
            match hash {
                Some(hash) => named.push(hash),
                None => unread.push(entry.to_owned()),
            }
        }
        if named.is_empty() {
            return (Asked::Off, unread);
        }
        named.sort_unstable();
        named.dedup();
        (Asked::On(named), unread)
    }

    /// Whether the program `hash` has the form.
    fn takes(&self, hash: u64) -> bool {
        match self {
            Asked::Off => false,
            Asked::On(named) => REPORTED.contains(&hash) || named.contains(&hash),
        }
    }

    /// The programs that have the form, in order.
    fn programs(&self) -> Vec<u64> {
        let mut all: Vec<u64> = match self {
            Asked::Off => Vec::new(),
            Asked::On(named) => REPORTED.iter().chain(named).copied().collect(),
        };
        all.sort_unstable();
        all.dedup();
        all
    }
}

fn asked() -> &'static (Asked, Vec<String>) {
    static ASKED: OnceLock<(Asked, Vec<String>)> = OnceLock::new();
    ASKED.get_or_init(|| Asked::read(std::env::var("LARP_KILLS_BY_DEPTH").ok().as_deref()))
}

#[cfg(test)]
thread_local! {
    /// Inside [`taking`]: the one program [`kills_by_depth`] takes on this thread.
    static TAKEN: Cell<Option<u64>> = const { Cell::new(None) };
}

/// `f` with [`kills_by_depth`] taking the program `hash` alone on this thread, whatever the
/// variable says.
#[cfg(test)]
pub(super) fn taking<T>(hash: u64, f: impl FnOnce() -> T) -> T {
    crate::scope::with_cell(&TAKEN, Some(hash), f)
}

/// Whether the pixel program `hash` rejects its killed pixels by depth in the pipelines that
/// allow it (`LARP_KILLS_BY_DEPTH`). Its cache key says the same
/// ([`super::by_hash::static_rules_for`]).
pub fn kills_by_depth(hash: u64) -> bool {
    #[cfg(test)]
    if let Some(taken) = TAKEN.get() {
        return taken == hash;
    }
    asked().0.takes(hash)
}

/// The programs [`kills_by_depth`] takes, for the log; `None` when it takes none.
pub fn kills_by_depth_key() -> Option<String> {
    let programs = asked().0.programs();
    (!programs.is_empty()).then(|| programs.iter().map(|h| format!("{h:016x}")).collect::<Vec<_>>().join(","))
}

/// The entries of `LARP_KILLS_BY_DEPTH` that are no 16-digit program hash, for the log.
pub fn kills_by_depth_unread() -> &'static [String] {
    &asked().1
}

thread_local! {
    /// On inside [`with_kills_by_depth`].
    static HERE: Cell<bool> = const { Cell::new(false) };
}

/// `f` with a pixel program translated to reject its killed pixels by depth
/// ([`Shader::kill_by_depth`]), for a pipeline whose depth test makes that the same picture.
/// Every lane then runs on past its kills, as under `LARP_KILLS_GO_ON`: the form the hangs
/// stopped with has no lane leave early. The caller keeps the translation apart from the
/// program's own, and asks [`rejects_by_depth`] whether the program has the form.
pub fn with_kills_by_depth<T>(f: impl FnOnce() -> T) -> T {
    crate::scope::with_cell(&HERE, true, f)
}

/// Whether programs are translated as in [`with_kills_by_depth`].
pub(super) fn here() -> bool {
    HERE.get()
}

/// Whether `made`, a pixel program's translation from inside [`with_kills_by_depth`],
/// rejects by depth: it exports depth and `own`, the program's translation from outside it,
/// does not. False for a program that keeps its own form there
/// ([`Shader::kill_by_depth`]), and for code that is no translation of ours.
pub fn rejects_by_depth(own: &[u8], made: &[u8]) -> bool {
    let exports_depth = |dxil: &[u8]| {
        let c = Container::parse(dxil).ok()?;
        let outputs = super::signature(c.part(FourCC::OSG1)?.data).ok()?;
        Some(outputs.iter().any(|e| matches!(e.kind, 17..=19)))
    };
    exports_depth(own) == Some(false) && exports_depth(made) == Some(true)
}

impl Shader {
    /// Makes a finished pixel program reject its killed pixels by depth: every
    /// `dx.op.discard` goes, and each return stores to an `SV_Depth` output of ours 0.0
    /// from a lane a discard would have killed and the depth of `SV_Position` from every
    /// other (`super::bitcode::Module::kills_as_flags`). Whether it did.
    ///
    /// Not, and the program stays as it is: one that kills nowhere; one that is
    /// depth-tested before it runs, whose kills do not keep depth from being written; one
    /// that exports depth, coverage or a stencil reference of its own; and one that may
    /// write memory after a kill.
    pub(super) fn kill_by_depth(&mut self) -> bool {
        if !self.pixel
            || self.flags & flags::EARLY_DEPTH != 0
            || self.outputs.iter().any(|o| matches!(o.kind, 14 | 17..=20))
        {
            return false;
        }
        let declared = self.inputs.iter().position(|e| e.kind == 3);
        if declared.is_some_and(|p| self.inputs[p].col != 0 || self.inputs[p].cols < 3) {
            return false;
        }
        let Some(ends) = self.m.kills_as_flags() else {
            return false;
        };
        let position = declared.unwrap_or_else(|| {
            // (in a row of its own after the program's, as the quad mask variant has it)
            let row = self.inputs.iter().filter_map(|e| e.row).map(|r| r + 1).max().unwrap_or(0);
            self.inputs.push(SigElement {
                name: "SV_Position".into(),
                index: 0,
                kind: 3,
                comp: 9,
                interp: 4,
                row: Some(row),
                col: 0,
                cols: 4,
                usage: 0,
                half: false,
            });
            self.inputs.len() - 1
        });
        self.inputs[position].usage |= 1 << 2;
        let entry = self.entry;
        let args = [self.m.i32(position as u32), self.m.i32(0), self.m.i8(2), self.m.undef(self.t.i32)];
        let given = self.op(entry, "loadInput.f32", Attr::ReadNone, self.t.f32, 4, &args);
        let depth = self.outputs.len();
        self.outputs.push(SigElement {
            name: "SV_Depth".into(),
            index: 0,
            kind: 17,
            comp: 9,
            interp: 0,
            row: None,
            col: 0,
            cols: 1,
            usage: 1,
            half: false,
        });
        let behind = self.m.f32(0.0f32.to_bits());
        for (block, killed) in ends {
            let value = match self.m.int_value(killed) {
                Some(0) => given,
                Some(_) => behind,
                None => self.m.select(block, killed, behind, given),
            };
            let args = [self.m.i32(depth as u32), self.m.i32(0), self.m.i8(0), value];
            self.op(block, "storeOutput.f32", Attr::NoUnwind, self.t.void, 5, &args);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::bitcode::{Op, Term, V, pred};
    use super::*;

    const ROPES: u64 = 0xa565_0efa_ef27_41c6;
    const DIVING: u64 = 0x47ec_4323_5084_505f;
    const OTHER: u64 = 0x1111_2222_3333_4444;

    #[test]
    fn an_on_word_is_for_the_two_reported_programs() {
        assert_eq!(REPORTED, [DIVING, ROPES]);
    }

    #[test]
    fn the_variable_is_read_as_documented() {
        let read = |v: &str| Asked::read(Some(v));
        let none = Vec::<String>::new();
        assert_eq!(Asked::read(None), (Asked::Off, none.clone()));
        for unset in ["", "  "] {
            assert_eq!(read(unset), (Asked::Off, none.clone()), "{unset:?}");
        }
        for off in ["0", "off", "FALSE", " no ", "none", "None"] {
            assert_eq!(read(off), (Asked::Off, none.clone()), "{off:?}");
        }
        for on in ["1", "on", "True", " yes "] {
            assert_eq!(read(on), (Asked::On(Vec::new()), none.clone()), "{on:?}");
        }
        assert_eq!(read("1111222233334444"), (Asked::On(vec![OTHER]), none.clone()));
        // In order and once each, with or without `0x`, in either case.
        assert_eq!(
            read(" 0xFFFF000000000001 ,1111222233334444,, 0Xffff000000000001"),
            (Asked::On(vec![OTHER, 0xffff_0000_0000_0001]), none.clone())
        );
        // An entry that is no hash is named and the others stay.
        assert_eq!(
            read("1111222233334444,all,111122223333444,+111222233334444"),
            (Asked::On(vec![OTHER]), vec!["all".to_owned(), "111122223333444".to_owned(), "+111222233334444".to_owned()])
        );
        // With no hash at all it stays off.
        assert_eq!(read("depth"), (Asked::Off, vec!["depth".to_owned()]));
    }

    #[test]
    fn the_programs_taken_follow_the_variable() {
        let listed = Asked::On(vec![OTHER]);
        let cases = [
            // (asked, program, taken)
            (Asked::Off, ROPES, false),
            (Asked::Off, DIVING, false),
            (Asked::On(Vec::new()), ROPES, true),
            (Asked::On(Vec::new()), DIVING, true),
            (Asked::On(Vec::new()), OTHER, false),
            (listed.clone(), OTHER, true),
            (listed.clone(), DIVING, true),
            (listed.clone(), 0x5555_6666_7777_8888, false),
        ];
        for (asked, hash, taken) in cases {
            assert_eq!(asked.takes(hash), taken, "{asked:?} {hash:016x}");
            assert_eq!(asked.programs().contains(&hash), taken, "{asked:?} {hash:016x}");
        }
        assert_eq!(Asked::On(Vec::new()).programs(), [DIVING, ROPES]);
        assert_eq!(listed.programs(), [OTHER, DIVING, ROPES]);
        assert!(Asked::Off.programs().is_empty());
    }

    #[test]
    fn taking_is_this_threads_alone_and_ends_with_it() {
        assert!(!kills_by_depth(OTHER));
        taking(OTHER, || {
            assert!(kills_by_depth(OTHER));
            assert!(!kills_by_depth(ROPES));
            assert!(!std::thread::spawn(|| kills_by_depth(OTHER)).join().unwrap());
        });
        assert!(!kills_by_depth(OTHER));
        assert!(!here());
        with_kills_by_depth(|| assert!(here()));
        assert!(!here());
    }

    fn position() -> SigElement {
        SigElement {
            name: "SV_Position".into(),
            index: 0,
            kind: 3,
            comp: 9,
            interp: 4,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 0,
            half: false,
        }
    }

    fn output(name: &str, kind: u8, row: Option<u32>, cols: u8) -> SigElement {
        SigElement { name: name.into(), index: 0, kind, comp: 9, interp: 0, row, col: 0, cols, usage: 0, half: false }
    }

    /// The first dword of the user data, which no constant stands for.
    fn word(s: &mut Shader) -> V {
        let b = s.entry;
        let h = s.user_data_handle();
        s.user_data = 1;
        let row = s.m.i32(0);
        let r = s.op(b, "cbufferLoadLegacy.i32", Attr::ReadOnly, s.t.cbuf_ret, 59, &[h, row]);
        s.m.extract(b, r, 0)
    }

    /// A pixel program with one target that kills by the quad sample mask at its entry and
    /// returns, as the quad mask variant of a program without kills of its own does.
    fn masked() -> Shader {
        let mut s = Shader::new(true);
        s.inputs = vec![position()];
        s.outputs = vec![output("SV_Target", 16, Some(0), 4)];
        let b = s.entry;
        let mask = word(&mut s);
        s.kill_by_quad_mask(b, 0, mask);
        s.m.terminate(b, Term::Ret);
        s
    }

    /// A pixel program without a position that kills where its user data says so, on one of
    /// two ways to its end.
    fn branching() -> (Shader, V, [usize; 2]) {
        let mut s = Shader::new(true);
        s.inputs = vec![output("TEXCOORD", 0, Some(0), 4), output("TEXCOORD", 0, Some(3), 2)];
        s.outputs = vec![output("SV_Target", 16, Some(0), 4)];
        let b = s.entry;
        let word = word(&mut s);
        let zero = s.m.i32(0);
        let kill = s.m.cmp(b, pred::EQ, word, zero);
        let (killing, plain) = (s.m.new_block(), s.m.new_block());
        s.m.terminate(b, Term::CondBr(kill, killing, plain));
        let always = s.m.bool(true);
        s.op(killing, "discard", Attr::NoUnwind, s.t.void, 82, &[always]);
        s.m.terminate(killing, Term::Ret);
        s.m.terminate(plain, Term::Ret);
        (s, kill, [killing, plain])
    }

    /// The `dx.op` codes of a block's calls, in order.
    fn codes(s: &Shader, block: usize) -> Vec<i64> {
        s.m.block_body(block).iter().filter_map(|&i| s.m.dx_op_code(i)).collect()
    }

    fn arguments(s: &Shader, i: u32) -> Vec<V> {
        let Op::Call(_, args) = s.m.inst_op(i) else { panic!("a call") };
        args.clone()
    }

    /// Validates `dxil` where a validator loads; one that `LARP_DXIL` names has to.
    #[cfg(windows)]
    fn validate(dxil: &[u8], what: &str) {
        use super::super::validator::Validator;
        match Validator::load(Validator::default_path().as_deref()) {
            Ok(mut v) => {
                let mut copy = dxil.to_vec();
                if let Err(e) = v.validate(&mut copy) {
                    panic!("{what}: DXIL validation failed: {e}");
                }
            }
            Err(e) => assert!(
                std::env::var_os("LARP_DXIL").is_none(),
                "{what}: LARP_DXIL is set but its validator does not load: {e}"
            ),
        }
    }

    /// The host takes the finished form: with the program's own position and with one of
    /// ours, with the kill at the return, on one path to it, and in a lane that leaves.
    #[cfg(windows)]
    #[test]
    fn the_finished_form_passes_the_validator() {
        let draw = |s: &mut Shader, block: usize| {
            for col in 0..4 {
                let args = [s.m.i32(0), s.m.i32(0), s.m.i8(col), s.m.f32(1.0f32.to_bits())];
                s.op(block, "storeOutput.f32", Attr::NoUnwind, s.t.void, 5, &args);
            }
            s.m.terminate(block, Term::Ret);
        };
        let program = |own_position: bool, shape: &str| {
            let mut s = Shader::new(true);
            s.inputs = vec![if own_position { position() } else { output("TEXCOORD", 0, Some(0), 4) }];
            if !own_position {
                s.inputs[0].interp = 2;
            }
            s.outputs = vec![output("SV_Target", 16, Some(0), 4)];
            let b = s.entry;
            let word = word(&mut s);
            let zero = s.m.i32(0);
            let kill = s.m.cmp(b, pred::EQ, word, zero);
            if shape == "straight" {
                s.op(b, "discard", Attr::NoUnwind, s.t.void, 82, &[kill]);
                draw(&mut s, b);
                return s;
            }
            let (killing, plain) = (s.m.new_block(), s.m.new_block());
            s.m.terminate(b, Term::CondBr(kill, killing, plain));
            let always = s.m.bool(true);
            s.op(killing, "discard", Attr::NoUnwind, s.t.void, 82, &[always]);
            if shape == "joined" {
                s.m.terminate(killing, Term::Br(plain));
            } else {
                draw(&mut s, killing);
            }
            draw(&mut s, plain);
            s
        };
        for own_position in [true, false] {
            for shape in ["straight", "joined", "leaving"] {
                let what = format!("{shape}, own position {own_position}");
                let own = program(own_position, shape).finish();
                validate(&own, &format!("{what}, as it was"));
                let made = with_kills_by_depth(|| program(own_position, shape).finish());
                assert!(rejects_by_depth(&own, &made), "{what}");
                validate(&made, &what);
            }
        }
    }

    #[test]
    fn a_kill_becomes_depth_zero_at_the_return() {
        let mut s = masked();
        let b = s.entry;
        let before = codes(&s, b);
        assert_eq!(before.iter().filter(|&&c| c == 82).count(), 1);
        assert!(s.kill_by_depth());
        // The discard is gone, and the block ends: the given depth read, the choice, the store.
        let after = codes(&s, b);
        assert_eq!(after.iter().filter(|&&c| c == 82).count(), 0);
        assert_eq!(after.len(), before.len() + 1);
        let &[.., load, choice, store] = s.m.block_body(b) else { panic!("three instructions") };
        assert_eq!(s.m.dx_op_code(load), Some(4));
        let read = arguments(&s, load);
        // (element 0 is the position; its third component)
        assert_eq!((s.m.int_value(read[1]), s.m.int_value(read[3])), (Some(0), Some(2)));
        let Op::Select(killed, behind, given) = *s.m.inst_op(choice) else { panic!("a select") };
        assert_eq!(s.m.float_k(behind), Some(0.0));
        assert_eq!(given, V::Inst(load));
        assert!(matches!(s.m.inst_op(match killed { V::Inst(i) => i, _ => panic!("computed") }), Op::Cmp(..)));
        assert_eq!(s.m.dx_op_code(store), Some(5));
        let stored = arguments(&s, store);
        // (output 1 is the depth, after the target)
        assert_eq!((s.m.int_value(stored[1]), s.m.int_value(stored[3])), (Some(1), Some(0)));
        assert_eq!(stored[4], V::Inst(choice));
        assert_eq!(s.outputs.len(), 2);
        assert_eq!(
            s.outputs[1],
            SigElement { name: "SV_Depth".into(), usage: 1, ..output("", 17, None, 1) }
        );
        // The position was there: its x and y for the mask, now its z too.
        assert_eq!(s.inputs.len(), 1);
        assert_eq!(s.inputs[0].usage, 0b111);
    }

    #[test]
    fn a_lane_that_left_at_its_kill_stores_zero_and_the_others_what_they_were_given() {
        let (mut s, _, [killing, plain]) = branching();
        assert!(s.kill_by_depth());
        // A position of ours, in the row after the program's last.
        assert_eq!(s.inputs.len(), 3);
        assert_eq!(s.inputs[2], SigElement { usage: 0b100, ..SigElement { row: Some(4), ..position() } });
        let entry = s.entry;
        let &[.., load] = s.m.block_body(entry) else { panic!("the read") };
        assert_eq!(s.m.dx_op_code(load), Some(4));
        assert_eq!(s.m.int_value(arguments(&s, load)[1]), Some(2));
        for (block, zero) in [(killing, true), (plain, false)] {
            let &[store] = s.m.block_body(block) else { panic!("the store alone: no discard, no select") };
            assert_eq!(s.m.dx_op_code(store), Some(5), "{block}");
            let value = arguments(&s, store)[4];
            if zero {
                assert_eq!(s.m.float_k(value), Some(0.0));
            } else {
                assert_eq!(value, V::Inst(load));
            }
        }
    }

    #[test]
    fn programs_the_form_is_not_for_stay_as_they_are() {
        let early = |s: &mut Shader| s.flags |= flags::EARLY_DEPTH;
        let depth = |s: &mut Shader| s.outputs.push(output("SV_Depth", 17, None, 1));
        let less = |s: &mut Shader| s.outputs.push(output("SV_DepthLessEqual", 19, None, 1));
        let coverage = |s: &mut Shader| s.outputs.push(output("SV_Coverage", 14, None, 1));
        let stencil = |s: &mut Shader| s.outputs.push(output("SV_StencilRef", 20, None, 1));
        let no_pixel = |s: &mut Shader| s.pixel = false;
        let narrow = |s: &mut Shader| s.inputs[0].cols = 2;
        let changes: [(&str, &dyn Fn(&mut Shader)); 7] = [
            ("early depth", &early),
            ("depth", &depth),
            ("conservative depth", &less),
            ("coverage", &coverage),
            ("stencil reference", &stencil),
            ("no pixel program", &no_pixel),
            ("a position without z", &narrow),
        ];
        for (what, change) in changes {
            let mut s = masked();
            change(&mut s);
            let (inputs, outputs, body) = (s.inputs.clone(), s.outputs.clone(), s.m.block_body(s.entry).to_vec());
            assert!(!s.kill_by_depth(), "{what}");
            assert_eq!((&s.inputs, &s.outputs), (&inputs, &outputs), "{what}");
            assert_eq!(s.m.block_body(s.entry), body, "{what}");
        }
        // One that kills nowhere.
        let mut s = Shader::new(true);
        s.inputs = vec![position()];
        let b = s.entry;
        s.m.terminate(b, Term::Ret);
        assert!(!s.kill_by_depth());
        assert!(s.outputs.is_empty() && s.inputs[0].usage == 0);
    }

    /// The elements of a finished program's signature part.
    fn signature(dxil: &[u8], part: FourCC) -> Vec<SigElement> {
        let c = Container::parse(dxil).expect("a container");
        super::super::signature(c.part(part).expect("the part").data).expect("a signature")
    }

    #[test]
    fn a_program_is_finished_so_only_inside_the_scope() {
        let listing = || super::super::shader::LISTING.with(|l| l.borrow().clone());
        let own = masked().finish();
        // (a call's first argument is its `dx.op` code: 82 the discard, 5 a store to an output)
        let own_listing = listing();
        assert_eq!(own_listing.matches("[Int(82), ").count(), 1, "{own_listing}");
        assert_eq!(own_listing.matches("[Int(5), ").count(), 0, "{own_listing}");
        let again = masked().finish();
        let made = with_kills_by_depth(|| masked().finish());
        let made_listing = listing();
        assert_eq!(made_listing.matches("[Int(82), ").count(), 0, "{made_listing}");
        assert_eq!(made_listing.matches("[Int(5), ").count(), 1, "{made_listing}");
        assert_eq!(own, again);
        assert_ne!(own, made);
        let kinds = |dxil: &[u8]| signature(dxil, FourCC::OSG1).iter().map(|e| e.kind).collect::<Vec<_>>();
        assert_eq!(kinds(&own), [16]);
        assert_eq!(kinds(&made), [16, 17]);
        assert!(rejects_by_depth(&own, &made));
        assert!(!rejects_by_depth(&own, &own));
        assert!(!rejects_by_depth(&made, &made));
        assert!(!rejects_by_depth(&made, &own));
        assert!(!rejects_by_depth(&own, b"no container"));
        // A program that keeps its own form is the same inside the scope, and is told apart.
        let early = || {
            let mut s = masked();
            s.flags |= flags::EARLY_DEPTH;
            s
        };
        let kept = with_kills_by_depth(|| early().finish());
        assert_eq!(kept, early().finish());
        assert!(!rejects_by_depth(&kept, &kept));
    }
}
