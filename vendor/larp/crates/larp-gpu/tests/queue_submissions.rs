//! Which submissions go to a queue past `Host::execute_command_lists`.
//!
//! That function has the queue wait for the textures still on their way into the
//! card's memory (`async_residency`). Lists sent another way read memory that
//! may not be there, which removes the device, so each is named here with the
//! reason it needs no wait.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// File, function, number of `ExecuteCommandLists` calls in it, and why none of
/// them can read a title's read-only texture.
const DIRECT: &[(&str, &str, usize, &str)] = &[
    ("direct_stream_ops.rs", "send_readback", 1, "the copy queue, which copies buffers only"),

    ("host.rs", "copy_send_runs", 2, "the copy queue, which copies buffers only"),
    ("host.rs", "execute_command_lists", 1, "the wait stands in front of it"),

    ("overlap.rs", "indirect", 1, "a test's own queue"),
    ("placedrt.rs", "submit", 1, "its own queue, for render targets, which are made resident"),
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The name in a line that begins a function.
fn function(line: &str) -> Option<&str> {
    let code = line.trim_start();
    let at = if code.starts_with("fn ") { 0 } else { code.find(" fn ")? + 1 };
    let words_before = code[..at].split_whitespace();
    let is_item = words_before.clone().all(|w| {
        w.starts_with("pub")
            || w.ends_with(')')
            || w.starts_with('"')
            || matches!(w, "const" | "unsafe" | "extern" | "async")
    });
    let name = &code[at + 3..];
    let end = name.find(|c: char| !c.is_alphanumeric() && c != '_')?;
    (is_item && end > 0).then(|| &name[..end])
}

/// The calls outside test items in `text`, by function, and the modules that
/// it declares for tests only. A test item ends at the first line that is `}`:
/// where a shader's text has such a line, the rest of the item counts as code.
fn calls(text: &str) -> (Vec<String>, Vec<String>) {
    calls_for(text, ".ExecuteCommandLists(")
}

fn calls_for(text: &str, method: &str) -> (Vec<String>, Vec<String>) {
    let (mut calls, mut test_modules) = (Vec::new(), Vec::new());
    let (mut current, mut test_next, mut in_test) = (String::new(), false, false);
    for line in text.lines() {
        if in_test {
            in_test = line != "}";
            continue;
        }
        if line.starts_with("#[cfg(test)]") || line.starts_with("#[test]") || line.starts_with("#[cfg(all(test") {
            test_next = true;
            continue;
        }
        if test_next && !line.starts_with("#[") && !line.starts_with("//") {
            test_next = false;
            if let Some(module) = line.strip_suffix(';').and_then(|l| l.rsplit_once("mod ")) {
                test_modules.push(module.1.to_owned());
            }
            in_test = !line.ends_with(';') && !line.ends_with('}');
            continue;
        }
        if let Some(name) = function(line) {
            current = name.to_owned();
        }
        let code = line.split("//").next().unwrap();
        calls.extend((0..code.matches(method).count()).map(|_| current.clone()));
    }
    (calls, test_modules)
}

#[test]
fn lists_with_textures_go_through_the_one_submission_that_waits() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let mut test_modules = Vec::new();
    let mut found = BTreeMap::<(String, String), usize>::new();
    for path in &files {
        let (calls, modules) = calls(&std::fs::read_to_string(path).unwrap());
        // `mod x;` in `a.rs` is `a/x.rs`, in `lib.rs` `x.rs`.
        let below = if path.ends_with("lib.rs") || path.ends_with("mod.rs") {
            path.parent().unwrap().to_owned()
        } else {
            path.with_extension("")
        };
        test_modules.extend(modules.iter().map(|m| below.join(m)));
        let name = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
        for function in calls {
            *found.entry((name.clone(), function)).or_default() += 1;
        }
    }
    found.retain(|(name, _), _| {
        let path = root.join(name).with_extension("");
        !test_modules.iter().any(|m| path.starts_with(m))
    });
    let allowed: BTreeMap<_, _> =
        DIRECT.iter().map(|(file, function, n, _)| ((file.to_string(), function.to_string()), *n)).collect();
    assert_eq!(
        found, allowed,
        "left: the submissions found, right: those listed here. A list that may read a title's texture goes through \
         Host::execute_command_lists; another one is listed in DIRECT with its reason"
    );
}

#[test]
fn formerly_direct_buffer_sends_share_texture_ordering() {
    // Night Drive keeps these graphics-queue sends behind the same paging
    // waits as texture-bearing lists. They are no longer direct exceptions.
    let required = [
        ("card_back", 1usize), ("card_before_logged", 2),
        ("copy_send_inline_graphics", 1), ("relay_card_back", 1), ("small_send", 1),
    ];
    let source = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs")).unwrap();
    let (wrapped, _) = calls_for(&source, ".execute_command_lists(");
    for (name, expected) in required {
        assert_eq!(wrapped.iter().filter(|found| found.as_str() == name).count(), expected,
            "{name} must use Host::execute_command_lists rather than a direct queue call");
    }
}

#[test]
fn a_call_is_found_by_its_function_and_not_in_tests() {
    let text = "\
impl Host {
    pub(crate) unsafe fn send(&self) {
        // q.ExecuteCommandLists(&none);
        let f = |q| q.ExecuteCommandLists(&[]);
        q.ExecuteCommandLists(&[]);
    }
}
#[cfg(test)]
mod other;
#[cfg(test)]
mod tests {
    fn run() {
        q.ExecuteCommandLists(&[]);
    }
}
fn last() { q.ExecuteCommandLists(&[]) }
";
    let (calls, modules) = calls(text);
    assert_eq!(calls, ["send", "send", "last"]);
    assert_eq!(modules, ["other"]);
}
