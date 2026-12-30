//! Detect the bridge's successful CopyResource fallback before pacing any
//! generated images. Use the presenter's existing fence and row-copy code.
use super::{AtomicBool, AtomicU32, Evaluation, ID3D12GraphicsCommandList, Relaxed};
use crate::fgseen::{ROWS, copy_rows, pitch, readback, texel_bytes};
use crate::host::transition;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_R10G10B10A2_UNORM};

const LIMIT: u32 = 120;
const REQUIRED: u32 = 2;

pub(super) struct Probe {
    buffers: [ID3D12Resource; 2],
    size: [u32; 2],
    format: DXGI_FORMAT,
    // Serialized by the host presenter. Interior mutation because the
    // presenter also holds Arc references on behalf of submitted lists.
    attempts: AtomicU32,
    sample: AtomicBool,
    distinct: AtomicU32,
}

fn decision(attempts: u32, distinct: u32) -> Option<bool> {
    if distinct >= REQUIRED { Some(true) } else if attempts >= LIMIT { Some(false) } else { None }
}

impl Probe {
    pub(super) fn new(device: &ID3D12Device, (w, h, format): (u32, u32, i32)) -> Option<Self> {
        // Bound all row sizes and offsets by D3D12's maximum 2D extent.
        if w == 0 || h == 0 || w > 16_384 || h > 16_384 {
            return None;
        }
        let size = [w, h];
        let format = DXGI_FORMAT(format);
        let bytes = u64::from(pitch(size, format)) * u64::from(ROWS);
        Some(Self {
            buffers: [readback(device, bytes).ok()?, readback(device, bytes).ok()?],
            size, format, attempts: AtomicU32::new(0), sample: AtomicBool::new(false), distinct: AtomicU32::new(0),
        })
    }

    pub(super) fn record(&self, list: &ID3D12GraphicsCommandList, e: &Evaluation) {
        self.attempts.fetch_add(1, Relaxed);
        if e.reset.0 { return }
        let pictures = [
            (&e.pictures.kept, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE),
            (&e.pictures.generated[0], D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
        ];
        for ((picture, rest), buffer) in pictures.into_iter().zip(&self.buffers) {
            // SAFETY: same dimensions and format as the feature. Both pictures
            // and both readbacks are retained with this list through p.sent.
            unsafe {
                list.ResourceBarrier(&[transition(picture, rest, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                copy_rows(list, picture, buffer, self.size, self.format);
                list.ResourceBarrier(&[transition(picture, D3D12_RESOURCE_STATE_COPY_SOURCE, rest)]);
            }
        }
        self.sample.store(true, Relaxed);
    }

    /// Called only after a successful drain. A reset counts against the
    /// bound but cannot pass the comparison. Never read footprint padding.
    pub(super) fn check(&self) -> Option<bool> {
        if self.sample.swap(false, Relaxed) {
            let stride = pitch(self.size, self.format) as usize;
            let len = stride * ROWS as usize;
            let [real, generated] = &self.buffers;
            let different = mapped(real, len, |a| mapped(generated, len, |b| {
                differs(a, b, self.format, stride, self.size[0] as usize)
            })).flatten();
            match different {
                Some(true) => { self.distinct.fetch_add(1, Relaxed); }
                Some(false) => {}
                None => return Some(false),
            }
        }
        decision(self.attempts.load(Relaxed), self.distinct.load(Relaxed))
    }
}

fn mapped<T>(buffer: &ID3D12Resource, bytes: usize, read: impl FnOnce(&[u8]) -> T) -> Option<T> {
    let mut data = std::ptr::null_mut();
    // SAFETY: bytes is the allocated readback length. The preceding graphics
    // fence completed and the slice does not escape the mapping.
    unsafe {
        buffer.Map(0, Some(&D3D12_RANGE { Begin: 0, End: bytes }), Some(&mut data)).ok()?;
        let result = (!data.is_null()).then(|| read(std::slice::from_raw_parts(data.cast(), bytes)));
        buffer.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        result
    }
}

fn differs(a: &[u8], b: &[u8], format: DXGI_FORMAT, stride: usize, width: usize) -> bool {
    let pixel = texel_bytes(format) as usize;
    let rgb = if pixel == 8 { 6 } else { 3 };
    let mut rows = 0;
    for (left, right) in a.chunks_exact(stride).zip(b.chunks_exact(stride)) {
        let changes = left.chunks_exact(pixel).zip(right.chunks_exact(pixel)).take(width)
            .filter(|(x, y)| x[..rgb] != y[..rgb]
                || (format == DXGI_FORMAT_R10G10B10A2_UNORM && (x[3] ^ y[3]) & 0x3f != 0))
            .take(8).count();
        if changes >= 8 {
            rows += 1;
            if rows >= 2 { return true }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;

    #[test]
    fn ignore_copies_padding_alpha_and_one_off_differences() {
        let real = [0; 128];
        let mut other = [0; 128];
        let fmt = DXGI_FORMAT_R8G8B8A8_UNORM;
        assert!(!differs(&real, &other, fmt, 64, 8));
        for row in other.chunks_exact_mut(64) {
            row[32..].fill(1);
            for pixel in row[..32].chunks_exact_mut(4) { pixel[3] = 255; }
        }
        assert!(!differs(&real, &other, fmt, 64, 8));
        assert!(differs(&real, &other, DXGI_FORMAT_R10G10B10A2_UNORM, 64, 8));
        assert_eq!(decision(119, 1), None);
        assert_eq!(decision(120, 1), Some(false));
        assert_eq!(decision(120, 2), Some(true));
    }
}
