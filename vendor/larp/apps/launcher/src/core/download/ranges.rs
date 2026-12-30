// SPDX-License-Identifier: GPL-3.0-or-later
//! Build the exact release ZIP from a cached ZIP and HTTP ranges. Both directories
//! are untrusted hints. No member is unpacked or used as a path before the entire
//! result (headers, compressed data and directory) matches the release SHA-256.

use super::{ContentRange, Net, ResponseHead, ResponseSink, parse_content_range, sha256_file};
use crate::core::releases::Asset;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

// Bound work before authentication. Smaller runs cost more requests than they save.
const TAIL: u64 = 64 * 1024;
const MIN_RUN: u64 = 256 * 1024;
const MAX_RUNS: usize = 12;
const MAX_SIZE: u64 = 1 << 30;

struct Entry<'a> {
    // Central record except the local offset, which shifts when earlier files change.
    key: (&'a [u8], &'a [u8]),
    bytes: Range<u64>,
}

// Only the packer's plain, single-disk ZIP32 layout. Use successive local header
// offsets to include the local headers without a separate request for each one.
fn directory(tail: &[u8], size: u64) -> Option<Vec<Entry<'_>>> {
    let (body, end) = tail.split_at_checked(tail.len().checked_sub(22)?)?;
    if &end[..8] != b"PK\x05\x06\0\0\0\0" || end[8..10] != end[10..12] || end[20..] != [0, 0] {
        return None;
    }
    let field = |b: &[u8]| Some(u64::from(u32::from_le_bytes(b.try_into().ok()?)));
    let length = field(&end[12..16])?;
    let offset = field(&end[16..20])?;
    if offset.checked_add(length)?.checked_add(22)? != size {
        return None;
    }
    let mut data = body.get(body.len().checked_sub(usize::try_from(length).ok()?)?..)?;
    let mut entries: Vec<Entry<'_>> = Vec::new();
    for _ in 0..u16::from_le_bytes([end[10], end[11]]) {
        let (header, rest) = data.split_at_checked(46)?;
        if !header.starts_with(b"PK\x01\x02") {
            return None;
        }
        let mut extra = 0usize;
        for i in [28, 30, 32] {
            extra =
                extra.checked_add(usize::from(u16::from_le_bytes([header[i], header[i + 1]])))?;
        }
        let (fields, remaining) = rest.split_at_checked(extra)?;
        data = remaining;
        let start = field(&header[42..46])?;
        if start >= offset {
            return None;
        }
        if let Some(last) = entries.last_mut() {
            if start <= last.bytes.start {
                return None;
            }
            last.bytes.end = start;
        }
        entries.push(Entry {
            key: (&header[..42], fields),
            bytes: start..offset,
        });
    }
    data.is_empty().then_some(entries)
}

struct Run {
    target: Range<u64>,
    source: u64,
}

fn runs(old: &[Entry<'_>], new: &[Entry<'_>]) -> Option<Vec<Run>> {
    let index: BTreeMap<_, _> = old.iter().map(|e| (e.key, &e.bytes)).collect();
    let mut runs: Vec<Run> = Vec::new();
    for entry in new {
        let Some(source) = index.get(&entry.key) else {
            continue;
        };
        let target = &entry.bytes;
        if source.end - source.start != target.end - target.start {
            continue;
        }
        if let Some(last) = runs.last_mut()
            && last.target.end == target.start
            && last
                .source
                .checked_add(last.target.end - last.target.start)?
                == source.start
        {
            last.target.end = target.end;
        } else {
            runs.push(Run {
                target: target.clone(),
                source: source.start,
            });
        }
    }
    runs.retain(|r| r.target.end - r.target.start >= MIN_RUN);
    (1..=MAX_RUNS).contains(&runs.len()).then_some(runs)
}

struct Slice<'a> {
    expected: ContentRange,
    out: &'a mut dyn Write,
    progress: &'a dyn Fn(u64, u64),
    position: u64,
}

impl ResponseSink for Slice<'_> {
    fn head(&mut self, head: &ResponseHead) -> Result<(), String> {
        if head.status != 206
            || head.content_range.as_deref().and_then(parse_content_range) != Some(self.expected)
            || head
                .content_length
                .is_some_and(|n| n != self.expected.end_exclusive - self.position)
        {
            return Err("Unexpected range response.".into());
        }
        Ok(())
    }

    fn chunk(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.position = self
            .position
            .checked_add(bytes.len() as u64)
            .filter(|&n| n <= self.expected.end_exclusive)
            .ok_or("Range too long.")?;
        self.out.write_all(bytes).map_err(|e| e.to_string())?;
        (self.progress)(self.position, self.expected.total.unwrap_or(0));
        Ok(())
    }
}

struct Request<'a> {
    net: &'a Net,
    asset: &'a Asset,
    progress: &'a dyn Fn(u64, u64),
    cancel: &'a AtomicBool,
}

impl Request<'_> {
    fn fetch(
        &self,
        range: Range<u64>,
        out: &mut dyn Write,
        progress: &dyn Fn(u64, u64),
    ) -> Option<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return None;
        }
        if range.is_empty() {
            return Some(());
        }
        let mut sink = Slice {
            expected: ContentRange {
                first: range.start,
                end_exclusive: range.end,
                total: Some(self.asset.size),
            },
            position: range.start,
            out,
            progress,
        };
        let value = format!("bytes={}-{}", range.start, range.end.checked_sub(1)?);
        self.net
            .stream(
                &self.asset.url,
                &[("Range", &value), ("Accept-Encoding", "identity")],
                &mut sink,
                self.cancel,
            )
            .ok()?;
        (sink.position == range.end).then_some(())
    }

    fn assemble(&self, mut old: File, old_size: u64, out: &mut File) -> Option<()> {
        let mut cached = vec![0; usize::try_from(TAIL).ok()?];
        old.seek(SeekFrom::Start(old_size.checked_sub(TAIL)?))
            .ok()?;
        old.read_exact(&mut cached).ok()?;
        let before = directory(&cached, old_size)?;
        let size = self.asset.size;
        let start = size.checked_sub(TAIL)?;
        let mut tail = Vec::new();
        self.fetch(start..size, &mut tail, &|_, _| {})?;
        let after = directory(&tail, size)?;
        let mut at = 0;
        let mut buffer = vec![0; cached.len()];
        for run in runs(&before, &after)? {
            self.fetch(at..run.target.start, out, self.progress)?;
            old.seek(SeekFrom::Start(run.source)).ok()?;
            at = run.target.start;
            while at < run.target.end {
                if self.cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let n = usize::try_from((run.target.end - at).min(TAIL)).ok()?;
                old.read_exact(&mut buffer[..n]).ok()?;
                out.write_all(&buffer[..n]).ok()?;
                at = at.checked_add(n as u64)?;
                (self.progress)(at, size);
            }
        }
        // The first part of the tail can overlap the last reused member.
        self.fetch(at..start, out, self.progress)?;
        let overlap = usize::try_from(at.max(start).checked_sub(start)?).ok()?;
        out.write_all(tail.get(overlap..)?).ok()?;
        out.flush().ok()
    }
}

/// A failed guess never becomes a resumable prefix. Leave ordinary downloads alone.
pub(super) fn rebuild(
    net: &Net,
    asset: &Asset,
    previous: &Path,
    dest: &Path,
    sha256: &str,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> bool {
    let Ok(meta) = fs::symlink_metadata(previous) else {
        return false;
    };
    let eligible = MIN_RUN..=MAX_SIZE;
    if !meta.is_file() || !eligible.contains(&meta.len()) || !eligible.contains(&asset.size) {
        return false;
    }
    let Ok(old) = File::open(previous) else {
        return false;
    };
    let temp = dest.with_extension("zip.ranges");
    let Ok(mut file) = File::create_new(&temp) else {
        return false;
    };
    let request = Request {
        net,
        asset,
        progress,
        cancel,
    };
    let complete = request.assemble(old, meta.len(), &mut file).is_some();
    drop(file);
    if complete
        && !cancel.load(Ordering::Relaxed)
        && sha256_file(&temp).is_ok_and(|hash| hash == sha256)
        && !cancel.load(Ordering::Relaxed)
        && fs::rename(&temp, dest).is_ok()
    {
        progress(asset.size, asset.size);
        return true;
    }
    let _ = fs::remove_file(temp);
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_range_requires_exact_headers_and_limits_the_body() {
        let mut bytes = Vec::new();
        let mut sink = Slice {
            expected: ContentRange {
                first: 2,
                end_exclusive: 5,
                total: Some(10),
            },
            out: &mut bytes,
            progress: &|_, _| {},
            position: 2,
        };
        let mut head = ResponseHead {
            status: 206,
            content_range: Some("bytes 2-4/10".into()),
            content_length: Some(3),
        };
        sink.head(&head).unwrap();
        for wrong in [
            "bytes 1-4/10",
            "bytes 2-5/10",
            "bytes 2-4/*",
            "bytes 2-4/11",
        ] {
            head.content_range = Some(wrong.into());
            assert!(sink.head(&head).is_err(), "{wrong}");
        }
        head.content_range = Some("bytes 2-4/10".into());
        head.content_length = Some(4);
        assert!(sink.head(&head).is_err());
        head.content_length = None;
        head.status = 200;
        assert!(sink.head(&head).is_err());
        head.status = 206;
        sink.head(&head).unwrap();
        sink.chunk(b"abc").unwrap();
        assert!(sink.chunk(b"d").is_err());
        assert_eq!(bytes, b"abc");
    }

    #[test]
    fn truncated_or_overlapping_directory_is_not_a_plan() {
        // Two 30-byte local headers and two 46-byte central records, without names.
        let mut tail = [0; 114];
        tail[..4].copy_from_slice(b"PK\x01\x02");
        tail[46..50].copy_from_slice(b"PK\x01\x02");
        tail[88] = 30;
        tail[92..96].copy_from_slice(b"PK\x05\x06");
        tail[100] = 2;
        tail[102] = 2;
        tail[104] = 92;
        tail[108] = 60;
        let entries = directory(&tail, 174).expect("two records");
        assert_eq!(entries[0].bytes, 0..30);
        assert_eq!(entries[1].bytes, 30..60);
        for i in 1..=tail.len() {
            assert!(directory(&tail[i..], 174).is_none(), "missing {i} bytes");
        }
        tail[88] = 0;
        assert!(directory(&tail, 174).is_none());
        tail[88] = 60;
        assert!(directory(&tail, 174).is_none());
    }
}
