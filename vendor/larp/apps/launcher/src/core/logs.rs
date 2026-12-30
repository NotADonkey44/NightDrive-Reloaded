// SPDX-License-Identifier: GPL-3.0-or-later
//! One-click report bundle: the logs and settings a bug report needs, zipped,
//! with personal paths replaced before anything is written.

#[path = "../../../../crates/larp-core/src/xess_files.rs"]
mod xess_files;

use super::endreason::{path_start, web_scheme};
use super::timefmt;
use super::ziputil::ZipBuilder;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Text files larger than this are cut to their first and last halves of it.
pub const MAX_TEXT: usize = 24 << 20;
/// A crash dump larger than this is left out even when dumps are asked for.
pub const MAX_DUMP: u64 = 256 << 20;

const SEPARATORS: [char; 2] = ['\\', '/'];

/// Replaces what identifies the player in a line of text: the home folder, the user
/// name inside other paths, the computer name and the game folder.
#[derive(Clone, Debug, Default)]
pub struct Redactor {
    /// (text to find, replacement), longest first.
    rules: Vec<(String, String)>,
    /// The user's name in every way a path spells it, as it is first.
    names: Vec<String>,
    /// The 8.3 name of the home folder where Windows gave it one: `ALEXDO~2`.
    short_home: Option<String>,
}

impl Redactor {
    pub fn new(home: &str, user: &str, computer: &str, game_dir: &str) -> Self {
        let mut rules = Vec::new();
        let mut add = |find: &str, with: &str| {
            let find = find.trim().trim_end_matches(['\\', '/']);
            if find.len() >= 3 {
                rules.push((find.to_owned(), with.to_owned()));
                // Logs written through Wine or JSON use the other separator or doubled ones.
                if find.contains('\\') {
                    rules.push((find.replace('\\', "/"), with.to_owned()));
                    rules.push((find.replace('\\', "\\\\"), with.to_owned()));
                }
            }
        };
        add(game_dir, "<game-folder>");
        add(home, "<home>");
        add(computer, "<computer>");
        let user = user.trim();
        let mut names = Vec::new();
        if !user.is_empty() {
            names.push(user.to_owned());
            // `Alex%20Doe` in an address, where not every program encodes the other letters.
            names.push(user.replace(' ', "%20"));
            names.push(percent_encoded(user));
            names.dedup();
        }
        rules.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        rules.dedup();
        Self {
            rules,
            names,
            short_home: None,
        }
    }

    /// With `short`, the home folder `home` as Windows spells it in 8.3 names. Its last name
    /// need not come from the user's: a folder keeps its name when the account gets another.
    fn with_short_home(mut self, home: &str, short: &str) -> Self {
        let last = |path: &str| path.trim_end_matches(SEPARATORS).rsplit(SEPARATORS).next().unwrap_or("").to_owned();
        let name = last(short);
        if name.contains('~') && !name.eq_ignore_ascii_case(&last(home)) {
            self.short_home = Some(name);
        }
        self
    }

    /// From this process's environment and the configured game folder.
    pub fn for_this_pc(game_dir: &str) -> Self {
        let var = |n: &str| std::env::var(n).unwrap_or_default();
        let home = if cfg!(windows) {
            var("USERPROFILE")
        } else {
            var("HOME")
        };
        let user = if cfg!(windows) {
            var("USERNAME")
        } else {
            var("USER")
        };
        let computer = if cfg!(windows) {
            var("COMPUTERNAME")
        } else {
            host_name(&var("HOSTNAME"), Path::new("/proc/sys/kernel/hostname"))
        };
        let short = short_path(Path::new(&home)).unwrap_or_default();
        Self::new(&home, &user, &computer, game_dir).with_short_home(&home, &short)
    }

    pub fn apply(&self, text: &str) -> String {
        self.replace(&self.without_encoded_names(text), false)
    }

    /// `text` without what a file address hides behind `%41` and the like: a program can
    /// encode any letter, and the separators too. Such an address is read as the path it
    /// stands for. One that says nothing of the player keeps its spelling.
    fn without_encoded_names(&self, text: &str) -> String {
        if !text.contains('%') {
            return text.to_owned();
        }
        let lower = text.to_ascii_lowercase();
        let mut out = String::with_capacity(text.len());
        let mut copied = 0;
        for (start, scheme) in lower.match_indices("file:") {
            if start < copied || text[..start].ends_with(char::is_alphanumeric) {
                continue;
            }
            let end = file_address_end(text, start);
            let address = &text[start..end];
            if !address.contains('%') {
                continue;
            }
            let path = (address.len() <= MAX_ADDRESS).then(|| percent_decoded(address)).flatten();
            let shown = match path {
                Some(path) => {
                    let shown = self.replace(&path, true);
                    if shown == path {
                        continue;
                    }
                    // Still one word in one line.
                    let mut word = String::with_capacity(shown.len());
                    for c in shown.chars() {
                        if c.is_whitespace() || c.is_control() || matches!(c, '%' | '"' | '`') {
                            word.push_str(&percent_encoded(c.encode_utf8(&mut [0; 4])));
                        } else {
                            word.push(c);
                        }
                    }
                    word
                }
                // What it says is not known.
                None => format!("{}…", &address[..scheme.len()]),
            };
            out.push_str(&text[copied..start]);
            out.push_str(&shown);
            copied = end;
        }
        out.push_str(&text[copied..]);
        out
    }

    /// `text` with the words for the player's own. With `address` it is one file address, where
    /// every word belongs to the path.
    fn replace(&self, text: &str, address: bool) -> String {
        let mut out = text.to_owned();
        for (find, with) in &self.rules {
            out = replace_ignore_case(&out, find, with, |_, _| true);
        }
        if let Some(name) = &self.short_home {
            out = replace_ignore_case(&out, name, "<user>", stands_alone);
        }
        // Before the name itself, which can be the beginning of one: `ALEX~1`.
        if let Some(user) = self.names.first() {
            out = hide_short_names(&out, user);
        }
        for name in &self.names {
            // The name as a word of its own in any path: `E:\Users\<name>`,
            // `/run/media/<name>/disk`, `D:\old <name>.zip`. One of one or two letters
            // only where a folder or file begins with it. Other words stay as they are.
            let tiny = name.chars().count() < 3;
            // `Alex Doe` and `alex99` are no words of a message: a path before them is enough.
            let word = name.chars().all(char::is_alphabetic);
            out = replace_ignore_case(&out, name, "<user>", |before, after| {
                let line = before.rsplit('\n').next().unwrap_or("");
                stands_alone(before, after)
                    && if tiny {
                        line.ends_with(SEPARATORS)
                    } else {
                        address || in_path(line, after) || (!word && line.contains(SEPARATORS))
                    }
            });
        }
        out
    }

    /// `name`, the last name of a path and what follows it, for the screen: the user's name
    /// is also taken out of the middle of a word in it (`alexbackup.zip`). Not behind the
    /// first space, where the message can go on.
    pub(super) fn hide_user(&self, name: &str) -> String {
        let mut out = name.to_owned();
        for user in self.names.iter().filter(|user| user.chars().count() >= 3) {
            out = replace_ignore_case(&out, user, "<user>", |before, _| {
                !before.contains(char::is_whitespace)
            });
        }
        out
    }
}

/// Whether what is between `before` and `after` is not a part of a longer word.
fn stands_alone(before: &str, after: &str) -> bool {
    !before.ends_with(char::is_alphanumeric) && !after.starts_with(char::is_alphanumeric)
}

/// Whether the word between `line`, the line up to it, and `after` belongs to a path. A
/// folder can have spaces in its name, so a path goes on until something ends it: a quote,
/// `: ` or `; `, and behind a file name (`a.ini, `) other punctuation too. Where that leaves
/// it open, the word counts as a part of the path.
fn in_path(line: &str, after: &str) -> bool {
    let ends = |c: char| c.is_whitespace() || matches!(c, '"' | '`');
    // `/mnt/max`, and `max/Larp` without a root.
    let own = line.rsplit(ends).next().unwrap_or("");
    let own_end = after.find(|c| ends(c) || "=:,;(".contains(c)).unwrap_or(after.len());
    if own.contains(SEPARATORS) || after[..own_end].contains(SEPARATORS) {
        return true;
    }
    // In quotes that are still open it goes on, whatever is in it: `"D:\old; max"`.
    let open = line.char_indices().rev().find(|&(i, c)| {
        matches!(c, '"' | '`' | '\'') && !line[..i].ends_with(char::is_alphanumeric)
    });
    if let Some((i, quote)) = open {
        let quoted = &line[i + 1..];
        let first = quoted.split(char::is_whitespace).next().unwrap_or("");
        if first.contains(SEPARATORS) && !quoted.contains(quote) {
            return true;
        }
    }
    let (mut path, mut file) = (false, false);
    for word in line.split_whitespace() {
        // Not the `/` of `5 / 6`.
        if word.contains(SEPARATORS) && word.contains(char::is_alphanumeric) {
            path = match path_start(word, 0) {
                // A web address has no spaces.
                Some(at) => web_scheme(&word.as_bytes()[at..]).is_none(),
                // `50 MB/s` and `and/or` begin no path, `~/old` and `..\old` do.
                None => path || word.contains('\\') || word.starts_with(['~', '.', '$']),
            };
            file = false;
        }
        let bare = word.trim_end_matches([',', '.', ')', ']', '}', ':', ';', '\'', '"', '`']);
        file |= is_file_name(bare);
        let end = &word[bare.len()..];
        if end.contains([':', ';', '"', '`']) || (file && !end.is_empty()) {
            (path, file) = (false, false);
        }
    }
    path
}

/// Whether the last name in `path` ends like a file's: `.ini`, not the `.4` of a version.
fn is_file_name(path: &str) -> bool {
    let name = path.rsplit(SEPARATORS).next().unwrap_or("");
    name.rsplit_once('.').is_some_and(|(stem, kind)| {
        !stem.is_empty()
            && (2..=5).contains(&kind.len())
            && kind.starts_with(|c: char| c.is_ascii_alphabetic())
            && kind.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// `text` without the 8.3 names Windows can make of `user` in a path. The number counts the
/// folders with the same beginning (`ALEXDO~1`, `ALEXDO~2`, `ALEXD~10`); from the fifth on, and
/// for a very short name, two letters and a checksum stand before it (`AL9320~1`).
fn hide_short_names(text: &str, user: &str) -> String {
    let (stem, kind) = match user.rsplit_once('.') {
        Some((stem, kind)) if !stem.is_empty() => (stem, kind),
        _ => (user, ""),
    };
    let letters = |of: &str, count: usize, ascii: bool| -> String {
        let kept = of.chars().filter(|&c| !matches!(c, ' ' | '.') && (!ascii || c.is_ascii()));
        kept.take(count).collect::<String>().to_lowercase()
    };
    // Windows leaves out letters its code page does not have: `JRGENG~1`.
    let spellings = [false, true].map(|ascii| (letters(stem, 6, ascii), letters(kind, 3, ascii)));
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, _) in text.match_indices('~') {
        let digits = text[at + 1..].bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=6).contains(&digits) {
            continue;
        }
        // Where the `count` characters before the `~` begin.
        let back = |count: usize| {
            let (start, _) = text[..at].char_indices().rev().nth(count.checked_sub(1)?)?;
            Some(start)
        };
        let end = at + 1 + digits;
        let found = spellings.iter().find_map(|(stem, kind)| {
            let first = |count: usize| stem.chars().take(count).collect::<String>();
            let plain = first(7 - digits);
            let plain = back(plain.chars().count()).filter(|&i| text[i..at].to_lowercase() == plain);
            let two = first(2);
            let hashed = back(two.chars().count() + 4).filter(|&i| {
                let name = text[i..at].to_lowercase();
                name.strip_prefix(&two)
                    .is_some_and(|sum| sum.bytes().all(|b| b.is_ascii_hexdigit()))
            });
            let start = plain.or(hashed)?;
            // `FIRSTN~1.LAS` of `firstname.lastname`.
            let end = text[end..]
                .strip_prefix('.')
                .and_then(|rest| rest.get(..kind.len()))
                .filter(|rest| !kind.is_empty() && rest.to_lowercase() == *kind)
                .map_or(end, |rest| end + 1 + rest.len());
            let line = text[..start].rsplit('\n').next().unwrap_or("");
            let in_path = if stem.chars().count() < 3 {
                line.ends_with(SEPARATORS)
            } else {
                in_path(line, &text[end..])
            };
            (start >= copied && in_path && stands_alone(&text[..start], &text[end..]))
                .then_some((start, end))
        });
        if let Some((start, end)) = found {
            out.push_str(&text[copied..start]);
            out.push_str("<user>");
            copied = end;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// `path` with the 8.3 names Windows has for its folders; one without such a name stays.
#[cfg(windows)]
fn short_path(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut short = [0u16; 1024];
    // SAFETY: `wide` ends in a zero, `short` is as long as said; both outlive the call.
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) };
    // No such folder, or a longer path than fits.
    (1..short.len())
        .contains(&(len as usize))
        .then(|| String::from_utf16_lossy(&short[..len as usize]))
}

#[cfg(not(windows))]
fn short_path(_: &Path) -> Option<String> {
    None
}

/// `text` as an address spells it.
fn percent_encoded(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The longest file address that is decoded; a longer one is left out as a whole.
const MAX_ADDRESS: usize = 128 << 10;

/// Where the file address at `start` ends. It has no space in it, and a single quote can be
/// a letter of it (`O'Brien`).
fn file_address_end(text: &str, start: usize) -> usize {
    text[start..]
        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '`' | '<' | '>'))
        .map_or(text.len(), |at| start + at)
}

/// `text` with its `%41` read as the characters they stand for; `None` where they are no text.
fn percent_decoded(text: &str) -> Option<String> {
    let hex = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        if let (b'%', [high, low, after @ ..]) = (first, after)
            && let (Some(high), Some(low)) = (hex(*high), hex(*low))
        {
            out.push(high << 4 | low);
            rest = after;
        } else {
            out.push(*first);
            rest = after;
        }
    }
    String::from_utf8(out).ok()
}

/// Windows paths differ in case from one tool to the next; match them all, where `fits`
/// says so to what stands before and after.
fn replace_ignore_case(
    text: &str,
    find: &str,
    with: &str,
    fits: impl Fn(&str, &str) -> bool,
) -> String {
    // Other letters in the text keep their place either way.
    let (lower, needle) = if find.is_ascii() {
        (text.to_ascii_lowercase(), find.to_ascii_lowercase())
    } else {
        (lower_in_place(text), lower_in_place(find))
    };
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut at) = (0, 0);
    while let Some(i) = lower[at..].find(&needle) {
        let start = at + i;
        at = start + needle.len();
        if !in_placeholder(text, start) && fits(&text[..start], &text[at..]) {
            out.push_str(&text[copied..start]);
            out.push_str(with);
            copied = at;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Whether `at` is inside a word a redactor has put into `text`: a user can be called
/// `home`, and a PC `game`.
fn in_placeholder(text: &str, at: usize) -> bool {
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    text[line..at].rfind('<').is_some_and(|i| {
        ["<game-folder>", "<computer>", "<home>", "<user>"]
            .iter()
            .any(|word| text[line + i..].starts_with(word) && at < line + i + word.len())
    })
}

/// `text` in lower case with every letter where it was: one whose lower case takes more
/// or fewer bytes stays as it is.
fn lower_in_place(text: &str) -> String {
    let lower = |c: char| {
        let mut lower = c.to_lowercase();
        match (lower.next(), lower.next()) {
            (Some(one), None) if one.len_utf8() == c.len_utf8() => one,
            _ => c,
        }
    };
    text.chars().map(lower).collect()
}

fn read_trimmed<R: Read + Seek>(mut input: R, limit: usize) -> io::Result<String> {
    debug_assert!(limit >= 2);
    let len = input.seek(SeekFrom::End(0))?;
    let half = limit / 2;
    if len <= limit as u64 {
        input.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::with_capacity(len as usize);
        input
            .by_ref()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() <= limit {
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
        // The log grew after its length was read. Keep only the head before seeking to its tail.
        bytes.truncate(half);
        return format_trimmed(input, bytes, limit);
    }
    input.seek(SeekFrom::Start(0))?;
    let mut head = Vec::with_capacity(half);
    input.by_ref().take(half as u64).read_to_end(&mut head)?;
    format_trimmed(input, head, limit)
}

fn format_trimmed<R: Read + Seek>(
    mut input: R,
    mut head: Vec<u8>,
    limit: usize,
) -> io::Result<String> {
    let half = limit / 2;
    let end = input.seek(SeekFrom::End(0))?;
    if end <= limit as u64 {
        input.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::with_capacity(end as usize);
        input
            .by_ref()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() <= limit {
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
        bytes.truncate(half);
        head = bytes;
    }
    let end = input.seek(SeekFrom::End(0))?;
    input.seek(SeekFrom::Start(end.saturating_sub(half as u64)))?;
    let mut tail = Vec::with_capacity(half);
    input.take(half as u64).read_to_end(&mut tail)?;
    let omitted = end
        .saturating_sub(head.len() as u64)
        .saturating_sub(tail.len() as u64);
    Ok(format!(
        "{}\n\n[... {} bytes left out by the launcher ...]\n\n{}",
        String::from_utf8_lossy(&head),
        omitted,
        String::from_utf8_lossy(&tail)
    ))
}

fn read_trimmed_text(path: &Path) -> io::Result<String> {
    read_trimmed(std::fs::File::open(path)?, MAX_TEXT)
}

pub struct BundleRequest<'a> {
    pub larp_root: &'a Path,
    pub data_dir: &'a Path,
    /// Text files kept outside the Larp folder (on Linux the play log, `launch.ini`
    /// and `linux.env`): the name each gets in the zip, and where it is.
    pub extra_files: &'a [(String, PathBuf)],
    pub out_dir: &'a Path,
    /// Already-formatted system information (see `sysinfo::report`).
    pub system_info: &'a str,
    pub console_lines: &'a [String],
    pub include_dumps: bool,
    pub redactor: &'a Redactor,
    pub now: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Bundle {
    pub path: PathBuf,
    pub files: Vec<String>,
}

fn text_files_in(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)))
        })
        .collect();
    out.sort();
    out
}

/// The PC's name on Linux. `HOSTNAME` is a variable of the shell that is seldom
/// passed on to programs, so when it is empty the kernel's own record is read.
pub fn host_name(from_env: &str, kernel_file: &Path) -> String {
    let name = from_env.trim();
    if !name.is_empty() {
        return name.to_owned();
    }
    std::fs::read_to_string(kernel_file)
        .map(|text| text.trim().to_owned())
        .unwrap_or_default()
}

/// Writes `larp-report-<time>.zip` into `out_dir`: play logs, LARP's settings files,
/// each profile's crash list and settings, system information and the launcher's
/// console. Saves are never included; crash dumps only when asked for.
pub fn bundle(req: &BundleRequest) -> Result<Bundle, String> {
    let io = |e: std::io::Error| format!("Could not write the report: {e}");
    let dest = req
        .out_dir
        .join(format!("larp-report-{}.zip", timefmt::stamp(req.now)));
    let mut zip = ZipBuilder::create(&dest).map_err(io)?;
    let mut files = Vec::new();
    let mut add_text = |zip: &mut ZipBuilder, name: String, path: &Path| -> Result<(), String> {
        if let Ok(text) = read_trimmed_text(path) {
            let redacted = req.redactor.apply(&text);
            zip.add_bytes(&name, redacted.as_bytes()).map_err(io)?;
            files.push(name);
        }
        Ok(())
    };
    for (folder, dir) in [
        ("logs", req.larp_root.join("logs")),
        ("bin-logs", req.larp_root.join("bin").join("logs")),
    ] {
        for path in text_files_in(&dir, &["log", "txt"]) {
            add_text(
                &mut zip,
                format!(
                    "{folder}/{}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ),
                &path,
            )?;
        }
        // The Windows launch script keeps stderr separate if the append fails.
        let stderr = dir.join("play.log.err");
        if stderr.is_file() {
            add_text(&mut zip, format!("{folder}/play.log.err"), &stderr)?;
        }
    }
    for name in ["BUILD.txt", "options.ini", "controls.ini", "user.env"] {
        add_text(&mut zip, name.to_owned(), &req.larp_root.join(name))?;
    }
    for (name, path) in req.extra_files {
        add_text(&mut zip, name.clone(), path)?;
    }
    let mut dumps: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    let mut profiles: Vec<PathBuf> = std::fs::read_dir(req.data_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    profiles.sort();
    for profile in profiles {
        let id = profile
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        for name in ["crashes.log", "settings.ini", "stalls.log"] {
            add_text(
                &mut zip,
                format!("profile-{id}/{name}"),
                &profile.join(name),
            )?;
        }
        for dump in text_files_in(&profile, &["dmp"]) {
            if let Ok(meta) = dump.metadata() {
                if meta.len() <= MAX_DUMP {
                    dumps.push((
                        meta.modified().unwrap_or(std::time::UNIX_EPOCH),
                        format!(
                            "profile-{id}/{}",
                            dump.file_name().unwrap_or_default().to_string_lossy()
                        ),
                        dump,
                    ));
                }
            }
        }
    }
    drop(add_text);
    if req.include_dumps {
        // Only the newest dump: they are large and hold a copy of the game's memory.
        if let Some((_, name, path)) = dumps.into_iter().max_by_key(|d| d.0) {
            zip.add_file(&name, &path).map_err(io)?;
            files.push(name);
        }
    }
    zip.add_bytes(
        "xess-files.txt",
        xess_files::report(&req.larp_root.join("bin")).as_bytes(),
    )
    .map_err(io)?;
    files.push("xess-files.txt".into());
    zip.add_bytes(
        "system-info.txt",
        req.redactor.apply(req.system_info).as_bytes(),
    )
    .map_err(io)?;
    files.push("system-info.txt".into());
    if !req.console_lines.is_empty() {
        zip.add_bytes(
            "launcher-console.txt",
            req.redactor
                .apply(&req.console_lines.join("\r\n"))
                .as_bytes(),
        )
        .map_err(io)?;
        files.push("launcher-console.txt".into());
    }
    let path = zip.finish().map_err(io)?;
    Ok(Bundle { path, files })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ziputil::{extract, temp_dir};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn bounded_text_read_keeps_small_files_whole_and_large_files_edges_only() {
        let small = read_trimmed(std::io::Cursor::new(b"small"), 10).unwrap();
        assert_eq!(small, "small");

        let large = read_trimmed(std::io::Cursor::new(b"0123456789abcdefghij"), 10).unwrap();
        assert!(large.starts_with("01234"), "{large}");
        assert!(large.ends_with("fghij"), "{large}");
        assert!(
            large.contains("[... 10 bytes left out by the launcher ...]"),
            "{large}"
        );
    }

    #[test]
    fn redacts_personal_paths_in_every_spelling() {
        let r = Redactor::new(
            "C:\\Users\\Alex Doe",
            "Alex Doe",
            "ALEX-PC",
            "D:\\Games\\My Game\\",
        );
        let text = "game: D:\\Games\\My Game\\title.exe\nlog: c:\\users\\alex doe\\AppData\\x.log\njson: \"C:\\\\Users\\\\Alex Doe\\\\a\"\nwine: C:/Users/Alex Doe/b and /home/Alex Doe/c\nhost ALEX-PC, other user E:\\Users\\Alex Doe\\d\nunrelated: Alexander";
        let out = r.apply(text);
        assert!(!out.to_lowercase().contains("alex doe"), "{out}");
        assert!(
            !out.contains("ALEX-PC") && !out.contains("My Game"),
            "{out}"
        );
        assert!(out.contains("game: <game-folder>\\title.exe"));
        assert!(out.contains("log: <home>\\AppData\\x.log"));
        assert!(out.contains("E:\\Users\\<user>\\d"));
        assert!(
            out.contains("unrelated: Alexander"),
            "plain words are left alone"
        );
        // The user's name in a path outside the home folder, in every spelling, also in a text
        // with letters of other alphabets.
        for (text, want) in [
            (r"é E:\Backup\ALEX DOE\x.ini", r"é E:\Backup\<user>\x.ini"),
            (r"é c:\users\alex doe\x.ini", r"é <home>\x.ini"),
            (r"D:\old Alex Doe.zip", r"D:\old <user>.zip"),
            ("file:///C:/Users/Alex%20Doe/x.ini", "file:///<home>/x.ini"),
            (r"C:\Users\ALEXDO~1\AppData\Local\Temp", r"C:\Users\<user>\AppData\Local\Temp"),
            (r"E:\Alex Doeberman\x.ini", r"E:\Alex Doeberman\x.ini"),
        ] {
            assert_eq!(r.apply(text), want);
        }
        let r = Redactor::new("/home/jürgen", "jürgen", "", "");
        assert_eq!(r.apply("/run/media/JÜRGEN/SSD/Larp"), "/run/media/<user>/SSD/Larp");
        // A name that is a word too is only taken out of paths.
        let r = Redactor::new("/home/max", "max", "", "");
        assert_eq!(
            r.apply("max 5 ms\n/run/media/max/Larp\nmaximum 5/maximum\nmax 6 ms"),
            "max 5 ms\n/run/media/<user>/Larp\nmaximum 5/maximum\nmax 6 ms"
        );
        assert_eq!(Redactor::new("", "ab", "", "").apply("/mnt/ab/ab x ab"), "/mnt/<user>/<user> x ab");
        // Empty or tiny inputs make no rules (nothing like replacing every "a").
        assert_eq!(
            Redactor::new("", "ab", "", "").apply("ab C:\\x"),
            "ab C:\\x"
        );
    }

    #[test]
    fn file_uri_percent_encoded_names_are_hidden_without_rewriting_the_address() {
        let r = Redactor::new("", "alex", "", "");
        for (text, want) in [
            ("open file:///D:/al%65x/a.ini: denied", "open file:///D:/<user>/a.ini: denied"),
            ("FILE:/mnt/%41lex/a.ini", "FILE:/mnt/<user>/a.ini"),
            ("file:///mnt/al%65x/%41LEX/a%20b", "file:///mnt/<user>/<user>/a%20b"),
            ("file:///mnt/al%65xander/a.ini", "file:///mnt/al%65xander/a.ini"),
            ("see https://example.invalid/al%65x/a.ini", "see https://example.invalid/al%65x/a.ini"),
            ("file:///mnt/other/a%20b; alex is wrong", "file:///mnt/other/a%20b; alex is wrong"),
            ("file:///mnt/%FF/al%65x/a.ini access denied", "file:… access denied"),
        ] {
            assert_eq!(r.apply(text), want, "{text}");
        }
        let long = format!("file:///{}%41lex/a.ini: denied", "a".repeat(128 * 1024));
        assert_eq!(r.apply(&long), "file:… denied");
        let obrien = Redactor::new("", "Zoë O'Brien", "", "");
        assert_eq!(
            obrien.apply("file:///D:/Zo%C3%AB%20O'Brien/a.ini"),
            "file:///D:/<user>/a.ini"
        );
    }

    /// What an encoded address says is the path it stands for, with all that a path can hold.
    #[test]
    fn an_encoded_file_address_hides_what_a_path_hides() {
        // The home folder of an account that has another name now, the PC and the game folder.
        let r = Redactor::new(r"C:\Users\old name", "alex", "ALEX-PC", r"D:\My Games\Title");
        for (text, want) in [
            ("file:///C:/Users/old%20name/a%20b.ini", "file:///<home>/a%20b.ini"),
            ("file:///C%3A%5CUsers%5Cold%20name%5Ca.ini", r"file:///<home>\a.ini"),
            ("file:///D%3A%5CBackup%5Calex%5Ca.ini", r"file:///D:\Backup\<user>\a.ini"),
            ("file://alex%2Dpc/share/a.ini", "file://<computer>/share/a.ini"),
            ("file:///D:/My%20Games/Title/a.ini", "file:///<game-folder>/a.ini"),
            ("file:///D:/ALEX%7E1/a.ini", "file:///D:/<user>/a.ini"),
            ("file:///D:/a.txt,%20alex", "file:///D:/a.txt,%20<user>"),
            ("{file:///D:/al%65x}", "{file:///D:/<user>}"),
            ("file:%2F%2F%2FD:%2Falex%2Fa.ini", "file:///D:/<user>/a.ini"),
            // One line stays one line, and the text around the address stays.
            ("a file:///D:/al%65x/%0Ab%25/c d%41", "a file:///D:/<user>/%0Ab%25/c d%41"),
            ("profile:/al%65x", "profile:/al%65x"),
            ("file:///D:/a%20b/c%2Fd.ini", "file:///D:/a%20b/c%2Fd.ini"),
        ] {
            assert_eq!(r.apply(text), want, "{text}");
        }
        // A name of two letters only where a folder or file begins with it.
        let r = Redactor::new("", "ab", "", "");
        assert_eq!(r.apply("file:///D:/%61b/x%20ab"), "file:///D:/<user>/x%20ab");
    }

    /// The user's name can be a word of a message: it goes only where it is in a path.
    #[test]
    fn a_word_like_the_users_name_stays_beside_a_path() {
        let max = Redactor::new(r"C:\Users\max", "max", "", "");
        for text in [
            r"max is not a valid value; see C:\temp\settings.ini",
            r"see C:\temp\settings.ini; max is not a valid value",
            r"C:\temp: Max is not a valid value",
            r"cannot read C:\My Files\settings.ini, max is not a valid value",
            r"cannot read (C:\temp\settings.ini) max is not a valid value",
            r#"cannot read "C:\My Files" max is not a valid value"#,
            r"cannot read 'C:\temp\settings.ini' max is not a valid value",
            r#"{"path": "C:\\temp", "max": 5}"#,
            "/mnt/disk/a.log: 5 MB/s, max 60 MB/s",
            "read 5 / 6 at 50 MB/s max",
            "see https://example.org/help max is not a valid value",
            r"max=C:\temp",
            r"maximum C:\maximum\climax.ini",
        ] {
            assert_eq!(max.apply(text), text);
        }
    }

    #[test]
    fn a_name_in_a_path_is_hidden_wherever_it_stands_in_it() {
        let max = Redactor::new(r"C:\Users\max", "max", "", "");
        for (text, want) in [
            (r"max is wrong; see E:\Backup\MAX\a.ini", r"max is wrong; see E:\Backup\<user>\a.ini"),
            (r"see C:\temp\a.ini; max is in /mnt/old Max", r"see C:\temp\a.ini; max is in /mnt/old <user>"),
            (r"D:\old max.zip", r"D:\old <user>.zip"),
            (r"D:\Photos, Max", r"D:\Photos, <user>"),
            (r"D:\Larp v1.4, max", r"D:\Larp v1.4, <user>"),
            (r"LARP.exe opened D:\Photos, max", r"LARP.exe opened D:\Photos, <user>"),
            (r#"cannot read "D:\old; max": gone"#, r#"cannot read "D:\old; <user>": gone"#),
            ("cannot read '/mnt/old: max'", "cannot read '/mnt/old: <user>'"),
            (r"saves of max\Larp\a.ini", r"saves of <user>\Larp\a.ini"),
            ("~/disk one/of max", "~/disk one/of <user>"),
            (r"/mnt/a.ini, /mnt/max", r"/mnt/a.ini, /mnt/<user>"),
        ] {
            assert_eq!(max.apply(text), want);
        }
        // A name that is no word of a message needs no more than a path before it.
        let alex = Redactor::new("", "Alex Doe", "", "");
        assert_eq!(alex.apply(r"D:\a.ini; ALEX DOE"), r"D:\a.ini; <user>");
        assert_eq!(alex.apply("Alex Doe is not a valid value; see D:\\a.ini"), "Alex Doe is not a valid value; see D:\\a.ini");
        let jurgen = Redactor::new("", "Jürgen", "", "");
        assert_eq!(jurgen.apply(r"D:\a.ini; jürgen in D:\old JÜRGEN"), r"D:\a.ini; jürgen in D:\old <user>");
        // An address with nothing encoded but the space.
        let obrien = Redactor::new("", "Zoë O'Brien", "", "");
        assert_eq!(obrien.apply("file:///D:/Zoë%20O'Brien/a.ini"), "file:///D:/<user>/a.ini");
    }

    /// The forms are those Windows 11 gives to folders, and `~10` as other systems count on.
    #[test]
    fn every_short_name_of_the_user_is_hidden() {
        for (user, short) in [
            ("Alex Doe", "ALEXDO~1"),
            ("Alex Doe", "alexdo~2"),
            ("Alex Doe", "ALEXD~10"),
            ("Alex Doe", "AL9320~1"),
            ("alexander", "ALEXAN~3"),
            ("alex", "ALEX~1"),
            ("mary-ann smith", "MARY-A~2"),
            ("firstname.lastname", "FIRSTN~2.LAS"),
            ("a.b.longer", "ABE23C~1.LON"),
            ("Jürgen Groß", "JRGENG~2"),
            ("Jürgen Groß", "JÜRGEN~2"),
            ("алексей петров", "CE81~1"),
        ] {
            let r = Redactor::new("", user, "", "");
            assert_eq!(r.apply(&format!(r"E:\Users\{short}\Temp")), r"E:\Users\<user>\Temp", "{user}");
        }
        let alex = Redactor::new("", "Alex Doe", "", "");
        for text in [
            r"C:\PROGRA~1\x",
            r"C:\ALEXDO~\x",
            r"C:\XALEXDO~1\x",
            r"C:\ALEXDO~1x\x",
            r"C:\ALTONA~1\x",
            r"see C:\a.ini; ALEXDO~1",
        ] {
            assert_eq!(alex.apply(text), text);
        }
    }

    /// The folder of an account that has another name now, in the spelling Windows gives.
    #[test]
    fn the_short_name_of_the_home_folder_is_the_one_windows_gives() {
        let home = r"C:\Users\old name";
        let r = Redactor::new(home, "alex", "", "").with_short_home(home, r"C:\Users\OLDNAM~2");
        assert_eq!(r.apply(r"c:\users\oldnam~2\AppData"), r"c:\users\<user>\AppData");
        assert_eq!(r.apply(r"C:\Users\OLDNAM~21"), r"C:\Users\OLDNAM~21");
        // A drive without such names gives the path back as it is.
        let r = Redactor::new(home, "alex", "", "").with_short_home(home, home);
        assert_eq!(r.short_home, None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_is_asked_for_the_short_path() {
        let dir = temp_dir("short-path").join("a folder with a long name");
        std::fs::create_dir_all(&dir).unwrap();
        // With or without an 8.3 name on this drive it is the same folder.
        let short = short_path(&dir).unwrap();
        assert_eq!(Path::new(&short).canonicalize().unwrap(), dir.canonicalize().unwrap());
        assert_eq!(short_path(&dir.join("absent")), None);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn bundles_logs_settings_and_system_info_without_saves() {
        let dir = temp_dir("logs");
        let (root, data) = (dir.join("Larp"), dir.join("Larp").join("data"));
        std::fs::create_dir_all(root.join("logs")).unwrap();
        std::fs::create_dir_all(data.join("P1/saves")).unwrap();
        std::fs::write(
            root.join("logs/play.log"),
            "game: D:\\Games\\My Game\\title.exe\r\nuser C:\\Users\\Alex Doe\\x\r\n",
        )
        .unwrap();
        std::fs::write(root.join("logs/old.txt"), "old").unwrap();
        std::fs::write(root.join("logs/skip.bin"), "bin").unwrap();
        std::fs::write(root.join("logs/play.log.err"), "failure C:\\Users\\Alex Doe\\x").unwrap();
        std::fs::write(root.join("logs/private.err"), "not a play log").unwrap();
        std::fs::write(root.join("BUILD.txt"), "LarpCity v1").unwrap();
        std::fs::create_dir_all(root.join("bin/xess")).unwrap();
        std::fs::create_dir_all(root.join("bin/xefg")).unwrap();
        std::fs::write(root.join("bin/xess/libxess.dll"), "private bytes").unwrap();
        std::fs::write(root.join("bin/xefg/libxess_fg.dll"), b"").unwrap();
        std::fs::write(root.join("bin/dlssg_to_xefg_intel_is_better.dll"), "mod").unwrap();
        std::fs::write(
            root.join("user.env"),
            "LARP_DLSS_PATH=C:\\Users\\Alex Doe\\dlss\r\n",
        )
        .unwrap();
        std::fs::write(data.join("P1/crashes.log"), "unix time 1, process 2").unwrap();
        std::fs::write(data.join("P1/saves/slot.bin"), "SAVE").unwrap();
        std::fs::write(data.join("P1/crash-1.dmp"), "old dump").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(data.join("P1/crash-2.dmp"), "new dump").unwrap();
        let redactor = Redactor::new(
            "C:\\Users\\Alex Doe",
            "Alex Doe",
            "ALEX-PC",
            "D:\\Games\\My Game",
        );
        let console = vec![
            "exit 1".to_owned(),
            "path C:\\Users\\Alex Doe\\y".to_owned(),
        ];
        // What Linux keeps outside the Larp folder is named by the caller.
        let outside = dir.join("home/.local/share/larp");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            outside.join("play.log"),
            "prefix C:\\Users\\Alex Doe\\pfx on ALEX-PC\nfile:///mnt/%41lex%20Doe/a.ini: denied\n",
        )
        .unwrap();
        let extra = vec![
            ("linux/play.log".to_owned(), outside.join("play.log")),
            ("linux/launch.ini".to_owned(), outside.join("not-there.ini")),
        ];
        let mut req = BundleRequest {
            larp_root: &root,
            data_dir: &data,
            extra_files: &extra,
            out_dir: &dir.join("out"),
            system_info: "PC ALEX-PC\r\nGPU x",
            console_lines: &console,
            include_dumps: false,
            redactor: &redactor,
            now: 1_797_225_583,
        };
        let b = bundle(&req).unwrap();
        assert_eq!(
            b.path.file_name().unwrap(),
            "larp-report-20261214-051943.zip"
        );
        assert_eq!(
            b.files,
            [
                "logs/old.txt",
                "logs/play.log",
                "logs/play.log.err",
                "BUILD.txt",
                "user.env",
                "linux/play.log",
                "profile-P1/crashes.log",
                "xess-files.txt",
                "system-info.txt",
                "launcher-console.txt"
            ]
        );

        let out = dir.join("unzipped");
        extract(&b.path, &out, None, &|_, _| {}, &AtomicBool::new(false)).unwrap();
        let mut all = String::new();
        for f in &b.files {
            all.push_str(&std::fs::read_to_string(out.join(f)).unwrap());
        }
        assert!(
            !all.contains("Alex Doe") && !all.contains("ALEX-PC") && !all.contains("My Game"),
            "{all}"
        );
        assert!(
            all.contains("<game-folder>\\title.exe") && all.contains("LARP_DLSS_PATH=<home>\\dlss")
        );
        assert_eq!(
            std::fs::read_to_string(out.join("logs/play.log.err")).unwrap(),
            "failure <home>\\x"
        );
        let files = std::fs::read_to_string(out.join("xess-files.txt")).unwrap();
        assert!(files.contains("bin/xess/libxess.dll (present)"), "{files}");
        assert!(files.contains("bin/xefg/libxess_fg.dll (empty or not a file)"), "{files}");
        assert!(files.contains("bin/xefg/dlssg_to_xefg_intel_is_better.dll (missing)"), "{files}");
        assert!(!all.contains("private bytes"));
        assert!(!all.contains("SAVE"));
        assert!(all.contains("prefix <home>\\pfx on <computer>"), "{all}");
        assert!(all.contains("file:///mnt/<user>/a.ini: denied"), "{all}");
        assert!(!all.contains("%41lex%20Doe"), "{all}");

        // The PC's name on Linux: the variable when it is passed on, else the kernel's.
        let kernel = dir.join("hostname");
        std::fs::write(&kernel, "alex-desktop\n").unwrap();
        assert_eq!(host_name("", &kernel), "alex-desktop");
        assert_eq!(host_name(" from-shell ", &kernel), "from-shell");
        assert_eq!(host_name("", &dir.join("absent")), "");

        req.include_dumps = true;
        req.now += 1;
        let with_dump = bundle(&req).unwrap();
        assert!(
            with_dump
                .files
                .contains(&"profile-P1/crash-2.dmp".to_owned()),
            "{:?}",
            with_dump.files
        );
        assert!(
            !with_dump
                .files
                .contains(&"profile-P1/crash-1.dmp".to_owned()),
            "only the newest dump"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
