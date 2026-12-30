// SPDX-License-Identifier: GPL-3.0-or-later
//! Resumable downloads that are only accepted when their SHA-256 matches.
//! Streaming verification follows Hi_Voltag3's launcher; resuming is new.
//! Large downloads use WinHTTP on Windows; resumed ranges are validated exactly.

use super::net::{Net, ResponseHead, ResponseSink, parse_decimal};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

mod ranges;

pub const CANCELLED: &str = "Cancelled.";

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hex(&hasher.finalize()));
        }
        hasher.update(&buf[..n]);
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The partial file of a download. The expected hash is part of the name, so a
/// leftover from another file is never continued.
pub fn part_path(dest: &Path, sha256: &str) -> PathBuf {
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    dest.with_file_name(format!("{name}.{}.part", &sha256[..sha256.len().min(12)]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ContentRange {
    first: u64,
    end_exclusive: u64,
    total: Option<u64>,
}

fn parse_content_range(raw: &str) -> Option<ContentRange> {
    let (unit, value) = raw.trim().split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = value.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let first = parse_decimal(first)?;
    let last = parse_decimal(last)?;
    let end_exclusive = last.checked_add(1)?;
    if end_exclusive <= first {
        return None;
    }
    let total = if total == "*" {
        None
    } else {
        let total = parse_decimal(total)?;
        if end_exclusive > total {
            return None;
        }
        Some(total)
    };
    Some(ContentRange {
        first,
        end_exclusive,
        total,
    })
}

/// The server must return exactly the open-ended range we requested. A partial
/// 206 response is not enough: accepting it would make the next retry ambiguous.
fn resume_end(
    content_range: Option<&str>,
    content_length: Option<u64>,
    offset: u64,
    size_hint: u64,
) -> Option<u64> {
    let range = parse_content_range(content_range?)?;
    if range.first != offset
        || range
            .total
            .is_some_and(|total| total != range.end_exclusive)
        || (size_hint > 0 && range.end_exclusive != size_hint)
    {
        return None;
    }
    let expected = range.end_exclusive.checked_sub(offset)?;
    if content_length.is_some_and(|length| length != expected) {
        return None;
    }
    Some(range.end_exclusive)
}

struct DownloadSink<'a> {
    part: &'a Path,
    file: Option<File>,
    hasher: Sha256,
    have: u64,
    size_hint: u64,
    total: Option<u64>,
    expected_end: Option<u64>,
    range_rejected: bool,
    cancel: &'a AtomicBool,
    progress: &'a dyn Fn(u64, u64),
}

impl<'a> DownloadSink<'a> {
    fn new(
        part: &'a Path,
        hasher: Sha256,
        have: u64,
        size_hint: u64,
        progress: &'a dyn Fn(u64, u64),
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            part,
            file: None,
            hasher,
            have,
            size_hint,
            total: None,
            expected_end: None,
            range_rejected: false,
            cancel,
            progress,
        }
    }

    fn into_hasher(self) -> Sha256 {
        self.hasher
    }

    fn finish(mut self) -> Result<Sha256, String> {
        if let Some(mut file) = self.file.take() {
            file.flush()
                .map_err(|error| format!("Could not write the download: {error}"))?;
        }
        if self.total.is_some_and(|expected| self.have != expected) {
            return Err(
                "The download stopped early. Start it again to continue where it stopped.".into(),
            );
        }
        Ok(self.hasher)
    }
}

impl ResponseSink for DownloadSink<'_> {
    fn head(&mut self, head: &ResponseHead) -> Result<(), String> {
        if head.status == 416 && self.have > 0 {
            return Err("HTTP 416".into());
        }
        let resumed = self.have > 0 && head.status == 206;
        let expected_end = if resumed {
            match resume_end(
                head.content_range.as_deref(),
                head.content_length,
                self.have,
                self.size_hint,
            ) {
                Some(end) => Some(end),
                None => {
                    self.range_rejected = true;
                    return Err("The server returned a mismatched Content-Range.".into());
                }
            }
        } else {
            if head.status != 200 {
                return Err(format!(
                    "The server returned HTTP {} without a valid byte range.",
                    head.status
                ));
            }
            self.hasher = Sha256::new();
            self.have = 0;
            None
        };
        self.expected_end = expected_end;
        let content_length = head
            .content_length
            .filter(|length| *length > 0 || self.size_hint == 0);
        self.total = expected_end
            .or(content_length)
            .or((self.size_hint > 0).then_some(self.size_hint));
        self.file = Some(
            OpenOptions::new()
                .create(true)
                .write(true)
                .append(resumed)
                .truncate(!resumed)
                .open(self.part)
                .map_err(|error| format!("Could not write the download: {error}"))?,
        );
        (self.progress)(self.have, self.total.unwrap_or(0));
        Ok(())
    }

    fn chunk(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let next = self
            .have
            .checked_add(bytes.len() as u64)
            .ok_or("The download size overflowed.")?;
        if self.expected_end.is_some_and(|end| next > end)
            || self.total.is_some_and(|end| next > end)
        {
            return Err("The server sent more bytes than the requested download contains.".into());
        }
        self.file
            .as_mut()
            .ok_or("The response body arrived before its headers.")?
            .write_all(bytes)
            .map_err(|error| format!("Could not write the download: {error}"))?;
        self.hasher.update(bytes);
        self.have = next;
        (self.progress)(self.have, self.total.unwrap_or(0));
        Ok(())
    }
}

fn is_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Reuse the previous package when possible. A repair, a cache hit or an ordinary
/// download already in progress takes the original path.
pub(crate) fn package(
    net: &Net,
    asset: &super::releases::Asset,
    downloads: &Path,
    previous: Option<&super::install::InstallRecord>,
    sha256: &str,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let dest = downloads.join(&asset.name);
    if let Some(old) = previous
        && is_sha256(sha256)
        && super::releases::classify_asset(&old.asset).is_some()
        && !old.asset.contains(['/', '\\', ':'])
        && !dest.exists()
        && !part_path(&dest, sha256).exists()
        && ranges::rebuild(
            net,
            asset,
            &downloads.join(&old.asset),
            &dest,
            sha256,
            progress,
            cancel,
        )
    {
        return Ok(dest);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    download(net, &asset.url, &dest, sha256, asset.size, progress, cancel)?;
    Ok(dest)
}

/// Downloads `url` to `dest`, continuing a partial file only when the server returns
/// the exact requested byte range. `dest` appears only after the whole file matches
/// `sha256`; a mismatch deletes the partial. `progress(done, total)` is called as bytes arrive.
pub fn download(
    net: &Net,
    url: &str,
    dest: &Path,
    sha256: &str,
    size_hint: u64,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), String> {
    let sha256 = sha256.to_ascii_lowercase();
    if !is_sha256(&sha256) {
        return Err(
            "No valid SHA-256 checksum is known for this file, so it will not be downloaded."
                .into(),
        );
    }
    let io = |e: std::io::Error| format!("Could not write the download: {e}");
    if dest.is_file() && sha256_file(dest).map_err(io)? == sha256 {
        return Ok(()); // Already here and intact: nothing to fetch.
    }
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(io)?;
    }
    let part = part_path(dest, &sha256);
    let mut hasher = Sha256::new();
    let mut have = 0u64;
    if let Ok(mut existing) = File::open(&part) {
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = existing.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            have += n as u64;
        }
        // A previous attempt can have received every byte but stopped before
        // final promotion. Hash the bytes already on disk, never trust length
        // or the partial filename alone. Only use this shortcut for a regular
        // partial file and a missing final name (normal download ownership).
        if (size_hint == 0 || size_hint == have)
            && fs::symlink_metadata(&part).is_ok_and(|m| m.is_file() && m.len() == have)
            && matches!(fs::symlink_metadata(dest), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            && hex(&hasher.clone().finalize()) == sha256
        {
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            // Drop the input handle before renaming on Windows. Use the same
            // atomic final-name promotion as the streaming path below.
            drop(existing);
            fs::rename(&part, dest).map_err(io)?;
            progress(have, have);
            return Ok(());
        }
    }
    let range = format!("bytes={have}-");
    let mut headers = vec![("Accept", "application/octet-stream")];
    if have > 0 {
        headers.push(("Range", range.as_str()));
    }
    let mut retried_full = false;
    loop {
        let mut sink = DownloadSink::new(&part, hasher, have, size_hint, progress, cancel);
        match net.stream(url, &headers, &mut sink, cancel) {
            Ok(()) => {
                hasher = sink.finish()?;
                break;
            }
            Err(_error) if sink.range_rejected && !retried_full => {
                drop(sink);
                if let Err(error) = fs::remove_file(&part)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(io(error));
                }
                hasher = Sha256::new();
                have = 0;
                headers.retain(|(name, _)| !name.eq_ignore_ascii_case("Range"));
                retried_full = true;
            }
            Err(error) if have > 0 && error.contains("HTTP 416") => {
                hasher = sink.into_hasher();
                break;
            }
            Err(error) => return Err(error),
        }
    }
    let actual = hex(&hasher.finalize());
    if actual != sha256 {
        let _ = fs::remove_file(&part);
        return Err(format!(
            "The downloaded file does not match its published SHA-256 checksum and was deleted.\nExpected {sha256}\nGot      {actual}"
        ));
    }
    // The rename replaces a package of the same name in one step.
    fs::rename(&part, dest).map_err(io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_well_formed_content_ranges() {
        assert_eq!(
            parse_content_range("bytes 5-9/10"),
            Some(ContentRange {
                first: 5,
                end_exclusive: 10,
                total: Some(10),
            })
        );
        assert_eq!(
            parse_content_range(" BYTES 5-9/* "),
            Some(ContentRange {
                first: 5,
                end_exclusive: 10,
                total: None,
            })
        );
        for invalid in [
            "bytes */10",
            "bytes 9-5/10",
            "bytes 5-10/10",
            "bytes 5-/10",
            "bytes +5-9/10",
            "bytes 5-9/",
            "items 5-9/10",
            "bytes5-9/10",
            "bytes 5-18446744073709551615/*",
            "bytes 5-9/18446744073709551616",
        ] {
            assert_eq!(parse_content_range(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn resumed_range_must_match_the_offset_length_and_end_of_file() {
        assert_eq!(
            resume_end(Some("bytes 50-99/100"), Some(50), 50, 100),
            Some(100)
        );
        assert_eq!(
            resume_end(Some("bytes 50-99/100"), None, 50, 100),
            Some(100)
        );
        assert_eq!(
            resume_end(Some("bytes 50-99/*"), Some(50), 50, 100),
            Some(100)
        );
        assert_eq!(resume_end(Some("bytes 50-99/*"), None, 50, 0), Some(100));
        for (range, length, offset, size) in [
            (Some("bytes 49-99/100"), Some(51), 50, 100),
            (Some("bytes 50-99/100"), Some(49), 50, 100),
            (Some("bytes 50-98/100"), Some(49), 50, 100),
            (Some("bytes 50-99/101"), Some(50), 50, 100),
            (Some("bytes 50-99/100"), Some(50), 50, 101),
            (None, Some(50), 50, 100),
        ] {
            assert_eq!(resume_end(range, length, offset, size), None);
        }
    }

    #[test]
    fn a_bad_resumed_range_is_discarded_before_a_full_retry() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};

        fn request(stream: &mut TcpStream) -> String {
            let mut bytes = Vec::new();
            let mut byte = [0];
            while !bytes.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                bytes.push(byte[0]);
            }
            String::from_utf8(bytes).unwrap()
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let request = request(&mut stream);
                if attempt == 0 {
                    assert!(
                        request
                            .to_ascii_lowercase()
                            .contains("\r\nrange: bytes=1-\r\n")
                    );
                    stream
                        .write_all(
                            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/3\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc",
                        )
                        .unwrap();
                } else {
                    assert!(!request.to_ascii_lowercase().contains("\r\nrange:"));
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc",
                        )
                        .unwrap();
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("lcl-dl-range-retry-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("package.zip");
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        fs::write(part_path(&dest, hash), b"a").unwrap();
        download(
            &Net::new(true),
            &format!("http://{address}/package.zip"),
            &dest,
            hash,
            3,
            &|_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_valid_resumed_range_appends_only_the_requested_bytes() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
            assert!(request.contains("\r\nrange: bytes=1-\r\n"));
            stream
                .write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1-2/3\r\nContent-Length: 2\r\nConnection: close\r\n\r\nbc",
                )
                .unwrap();
        });

        let dir = std::env::temp_dir().join(format!("lcl-dl-range-valid-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("package.zip");
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        fs::write(part_path(&dest, hash), b"a").unwrap();
        download(
            &Net::new(true),
            &format!("http://{address}/package.zip"),
            &dest,
            hash,
            3,
            &|_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn complete_verified_partial_needs_no_network_and_reports_exact_progress() {
        let dir = std::env::temp_dir().join(format!("lcl-dl-complete-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("package.zip");
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let part = part_path(&dest, hash);
        fs::write(&part, b"abc").unwrap();
        let progress = std::cell::Cell::new(None);
        download(
            &Net::new(false),
            "not a permitted URL", // A real GET would fail before reaching a server.
            &dest,
            hash,
            3,
            &|done, total| progress.set(Some((done, total))),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
        assert!(!part.exists());
        assert_eq!(progress.get(), Some((3, 3)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn complete_partial_shortcut_preserves_unverified_or_cancelled_files() {
        let dir = std::env::temp_dir().join(format!("lcl-dl-incomplete-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for (name, bytes, size, cancel, existing) in [
            ("wrong-hash", b"abd", 3, false, false),
            ("wrong-size", b"abc", 4, false, false),
            ("cancelled", b"abc", 3, true, false),
            ("existing", b"abc", 3, false, true),
        ] {
            let dest = dir.join(name);
            let part = part_path(&dest, hash);
            fs::write(&part, bytes).unwrap();
            if existing {
                fs::write(&dest, b"unrelated").unwrap();
            }
            let err = download(
                &Net::new(false),
                "not a permitted URL",
                &dest,
                hash,
                size,
                &|_, _| panic!("unverified download progress"),
                &AtomicBool::new(cancel),
            )
            .unwrap_err();
            if cancel {
                assert_eq!(err, CANCELLED);
            } else {
                assert!(
                    err.contains("addresses") || err.contains("address"),
                    "{err}"
                );
            }
            assert_eq!(fs::read(&part).unwrap(), bytes);
            if existing {
                assert_eq!(fs::read(&dest).unwrap(), b"unrelated");
            } else {
                assert!(!dest.exists());
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hashes_files() {
        let dir = std::env::temp_dir().join(format!("lcl-dl-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("abc.bin");
        fs::write(&f, b"abc").unwrap();
        assert_eq!(
            sha256_file(&f).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            part_path(&f, "ba7816bf8f01cfea")
                .file_name()
                .unwrap()
                .to_str()
                .unwrap(),
            "abc.bin.ba7816bf8f01.part"
        );
        // A file that is already present and intact needs no network at all.
        let net = Net::new(false);
        let cancel = AtomicBool::new(false);
        download(
            &net,
            "https://unreachable.invalid/abc.bin",
            &f,
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD",
            3,
            &|_, _| {},
            &cancel,
        )
        .unwrap();
        // No checksum, no download.
        let err = download(
            &net,
            "https://unreachable.invalid/x",
            &dir.join("x"),
            "",
            0,
            &|_, _| {},
            &cancel,
        )
        .unwrap_err();
        assert!(err.contains("SHA-256"), "{err}");
        fs::remove_dir_all(dir).unwrap();
    }
}
