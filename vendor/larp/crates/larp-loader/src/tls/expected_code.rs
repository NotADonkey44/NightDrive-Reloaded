//! No code that a guard expects of the title has the load the loader rewrites.
//!
//! A guard compares the title's code in memory with bytes from the title's
//! file before it does anything. By then [`super::redirect`] has turned each
//! `mov r64, gs:[0x58]` into a call, so bytes with such a load, or with a part
//! of one, are never found, and the guard is off without having done anything.
//! No test of the guard itself sees that: it has the file's bytes too.
//!
//! So this looks at the source: at every list of bytes in the crates that work
//! on the title's code, whoever wrote it and whatever it is for. A new guard
//! needs no line here. A list that is caught ends in front of the load, and a
//! second one begins behind it, or it is for a comparison that knows both
//! forms, and then its file is in [`KNOW_BOTH`].

use std::path::Path;

use super::{LOAD_LEN, patch};

const SOURCES: [&str; 4] = ["crates/larp-loader/src", "crates/larp-game/src", "crates/larp-hle/src", "apps/larp/src"];

/// Files with such lists, and how many: the rewriting itself with its tests,
/// and a comparison that takes the load as it is before and after.
const KNOW_BOTH: [(&str, usize); 2] =
    [("crates/larp-loader/src/tls.rs", 5), ("crates/larp-hle/src/water_order.rs", 1)];
/// This file: its lists are there to be caught.
const OWN: &str = "crates/larp-loader/src/tls/expected_code.rs";

/// Shorter lists are no code to go by, and could be any numbers.
const SHORTEST: usize = 5;

/// Every load [`patch`] rewrites: into each register but `rsp`.
fn loads() -> impl Iterator<Item = [u8; LOAD_LEN]> {
    [0x48, 0x4c]
        .into_iter()
        .flat_map(|rex| (0..8).map(move |reg| [0x65, rex, 0x8b, reg << 3 | 4, 0x25, 0x58, 0, 0, 0]))
        .filter(|load| load[1..4] != [0x48, 0x8b, 0x24])
}

/// Whether the loader changes a byte of `code`, wherever the title has it: a
/// whole load in it, the beginning of one at its end, or the rest of one at
/// its start (from the address on; less of it is only zeros).
fn is_rewritten(code: &[u8]) -> bool {
    const AT: usize = 0x1_4000_0000;
    let whole = patch(&mut code.to_vec(), AT, AT + 0x1000).unwrap() != 0;
    whole
        || code.len() >= SHORTEST
            && loads().any(|load| {
                (1..LOAD_LEN).any(|n| code.ends_with(&load[..n]))
                    || (1..=LOAD_LEN - 4).any(|n| code.starts_with(&load[n..]))
            })
}

/// The lists of bytes in a source text, each with its line: what stands in
/// square brackets between commas, without the comments. Anything that is not
/// a number of one byte ends a list, and the next number begins another.
fn byte_lists(text: &str) -> Vec<(usize, Vec<u8>)> {
    fn byte(word: &str) -> Option<u8> {
        let word = word.trim().trim_end_matches("u8").replace('_', "");
        match word.strip_prefix("0x") {
            Some(hex) => u8::from_str_radix(hex, 16).ok(),
            None => word.parse().ok(),
        }
    }
    let text: String = text
        .split('\n')
        .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
        .collect::<Vec<_>>()
        .join("\n");
    let mut lists = Vec::new();
    let mut opened = None;
    for (at, c) in text.char_indices() {
        match (c, opened) {
            ('[', _) => opened = Some(at + 1),
            (']', Some(start)) => {
                opened = None;
                let line = 1 + text[..start].matches('\n').count();
                let words: Vec<Option<u8>> = text[start..at].split(',').map(byte).collect();
                let runs = words.split(Option::is_none).filter(|run| !run.is_empty());
                lists.extend(runs.map(|run| (line, run.iter().flatten().copied().collect())));
            }
            _ => {}
        }
    }
    lists
}

/// Every source file under `dir`, with its path from `root`.
fn sources(root: &Path, dir: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(root, &path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            found.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

#[test]
fn no_guard_expects_code_the_loader_rewrites() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
    let mut files = Vec::new();
    for dir in SOURCES {
        sources(root, &root.join(dir), &mut files);
    }
    let (mut code, mut caught) = (0, Vec::new());
    for (name, text) in files.iter().filter(|(name, _)| name != OWN) {
        let lists = byte_lists(text);
        code += lists.iter().filter(|(_, list)| list.len() >= SHORTEST).count();
        let found: Vec<_> = lists.into_iter().filter(|(_, list)| is_rewritten(list)).collect();
        let known = KNOW_BOTH.iter().find(|(file, _)| file == name).map_or(0, |&(_, n)| n);
        if found.len() != known {
            caught.extend(found.iter().map(|(line, list)| format!("{name}:{line}: {list:02x?}")));
            caught.push(format!("{name}: {} such lists, {known} known", found.len()));
        }
    }
    // The search finds the lists at all.
    assert!(code > 500, "only {code} lists of bytes in {} files", files.len());
    assert!(
        caught.is_empty(),
        "`mov r64, gs:[0x58]` is a call when a guard looks (see tls.rs); compare what is in front of it and behind it:\n{}",
        caught.join("\n")
    );
}

#[test]
fn a_load_is_caught_whole_and_in_parts() {
    // mov eax, [rip+225a527h]; mov rcx, gs:[58h]; add rax, 8; mov edx, ebx
    let code = [
        0x8b, 0x05, 0x27, 0xa5, 0x25, 0x02, 0x65, 0x48, 0x8b, 0x0c, 0x25, 0x58, 0, 0, 0, 0x48, 0x83, 0xc0, 0x08, 0x89,
        0xda,
    ];
    let load = 6..6 + LOAD_LEN;
    assert!(is_rewritten(&code));
    assert!(!is_rewritten(&code[..load.start]) && !is_rewritten(&code[load.end..]));
    // Ends inside the load, begins inside it: the bytes in front of its zeros.
    for end in load.start + 1..load.end {
        assert!(is_rewritten(&code[..end]), "{end}");
    }
    for start in load.start + 1..=load.start + 5 {
        assert!(is_rewritten(&code[start..]), "{start}");
    }
    // Into `rsp` it stays as it is, and so does another field of the block.
    assert!(!is_rewritten(&[0x65, 0x48, 0x8b, 0x24, 0x25, 0x58, 0, 0, 0]));
    assert!(!is_rewritten(&[0x65, 0x48, 0x8b, 0x04, 0x25, 0x30, 0, 0, 0]));
}

#[test]
fn the_lists_are_read_as_they_are_written() {
    let text = "const A: [u8; 3] = [1, 0x02, 3]; // [9, 9]\n\
                (0x3de_5cc6, &[\n    0x4c, 0x8b, // what [7] is\n    0x44u8,\n]),\n\
                [0xe8, FAR, 0x90, 300, 0x0f]\n";
    let lists: [(usize, &[u8]); 5] =
        [(1, &[1, 2, 3]), (2, &[0x4c, 0x8b, 0x44]), (6, &[0xe8]), (6, &[0x90]), (6, &[0x0f])];
    let read = byte_lists(text);
    assert_eq!(read.iter().map(|(line, list)| (*line, &list[..])).collect::<Vec<_>>(), lists);
}
