use std::sync::mpsc::{Receiver, channel};

use super::*;

/// The light a PQ code stands for and back, from the formulas of ST 2084 and
/// IEC 61966-2-1, apart from the tables under test.
fn pq_code(nits: f64) -> u32 {
    let y = (nits / 10_000.0).powf(0.159_301_757_812_5);
    let signal = ((0.835_937_5 + 18.851_562_5 * y) / (1.0 + 18.687_5 * y)).powf(78.843_75);
    (signal * 1023.0).round() as u32
}

fn srgb(light: f64) -> f64 {
    255.0 * if light <= 0.003_130_8 { 12.92 * light } else { 1.055 * light.powf(1.0 / 2.4) - 0.055 }
}

fn word([r, g, b]: [u32; 3]) -> u32 {
    r | g << 10 | b << 20 | 3 << 30
}

fn grey(sdr: &HdrToSdr, nits: f64) -> u8 {
    let [r, g, b] = sdr.rgb(word([pq_code(nits); 3]));
    assert!(r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1, "{nits} nits is not grey: {r} {g} {b}");
    g
}

/// The size and the pixels of a PNG as a viewer reads them: 8-bit RGB, one
/// `IDAT`, filters 0 and 2.
fn decoded(png: &[u8]) -> (usize, usize, Vec<[u8; 3]>) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let number = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
    assert_eq!((&png[12..16], &png[24..29]), (&b"IHDR"[..], &[8, 2, 0, 0, 0][..]));
    let (width, height) = (number(16), number(20));
    assert_eq!(&png[37..41], b"IDAT");
    let mut lines = vec![0; (width * 3 + 1) * height];
    let packed = &png[41..41 + number(33)];
    let (_, rc) = zlib_rs::decompress_slice(&mut lines, packed, zlib_rs::InflateConfig::default());
    assert_eq!(rc, zlib_rs::ReturnCode::Ok);
    let mut above = vec![0; width * 3];
    let mut pixels = Vec::new();
    for line in lines.chunks_exact(width * 3 + 1) {
        for (byte, above) in line[1..].iter().zip(&mut above) {
            *above = match line[0] {
                0 => *byte,
                2 => byte.wrapping_add(*above),
                other => panic!("filter {other}"),
            };
        }
        pixels.extend(above.chunks_exact(3).map(|p| [p[0], p[1], p[2]]));
    }
    (width, height, pixels)
}

#[test]
fn a_rows_padding_is_never_part_of_the_picture() {
    // Three pixels a row, 32 bytes between the rows; the last ends with its pixels.
    let (pitch, pixel) = (32, |x: usize, y: usize| [x as u8 + 1, y as u8 + 10, 100, 255]);
    let mut rows = vec![0xee; pitch + 12];
    for y in 0..2 {
        for x in 0..3 {
            rows[y * pitch + x * 4..][..4].copy_from_slice(&pixel(x, y));
        }
    }
    let lines = |encoding, rows: &[u8], pitch| scanlines(3, 2, pitch, encoding, 1000.0, rows);
    let rgba = lines(PixelEncoding::Rgba8, &rows, pitch).unwrap();
    assert_eq!(rgba, [0, 1, 10, 100, 2, 10, 100, 3, 10, 100, 0, 1, 11, 100, 2, 11, 100, 3, 11, 100]);
    let bgra = lines(PixelEncoding::Bgra8, &rows, pitch).unwrap();
    assert_eq!(bgra[..4], [0, 100, 10, 1]);

    let mut ten = vec![0xee; pitch + 12];
    for (y, x) in [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)] {
        // 4 steps of 10 bits are one of 8 bits, nearly.
        let word = word([x as u32 * 4, y as u32 * 4, 1023]);
        ten[y * pitch + x * 4..][..4].copy_from_slice(&word.to_le_bytes());
    }
    let sdr = lines(PixelEncoding::Rgb10A2Sdr, &ten, pitch).unwrap();
    assert_eq!(sdr, [0, 0, 0, 255, 1, 0, 255, 2, 0, 255, 0, 0, 1, 255, 1, 1, 255, 2, 1, 255]);

    for encoding in [PixelEncoding::Rgba8, PixelEncoding::Rgb10A2Sdr, PixelEncoding::Rgb10A2Pq] {
        assert!(lines(encoding, &rows, pitch).is_some(), "{encoding:?}");
        assert!(lines(encoding, &rows[..pitch + 8], pitch).is_none(), "{encoding:?}: a pixel is missing");
        assert!(lines(encoding, &rows, 8).is_none(), "{encoding:?}: rows closer than they are long");
        assert!(scanlines(0, 2, pitch, encoding, 1000.0, &rows).is_none(), "{encoding:?}: no width");
        assert!(scanlines(3, 0, pitch, encoding, 1000.0, &rows).is_none(), "{encoding:?}: no height");
    }
}

#[test]
fn hdr_keeps_the_light_below_white_and_the_detail_above_it() {
    for peak in [600.0, 1000.0, 4000.0] {
        let sdr = HdrToSdr::new(peak);
        assert_eq!(sdr.rgb(word([0; 3])), [0; 3]);
        // Up to 0.6 of diffuse white (203 nits) as an SDR screen shows it.
        for part in [0.01, 0.1, 0.18, 0.4, 0.58] {
            let (got, want) = (f64::from(grey(&sdr, part * 203.0)), srgb(part));
            assert!((got - want).abs() <= 1.0, "{part} of white at a peak of {peak}: {got}, not {want}");
        }
        // White is bright, twice as much is brighter, half the peak is not yet white.
        let steps = [203.0, 406.0, f64::from(peak) * 0.5, f64::from(peak)].map(|nits| grey(&sdr, nits));
        assert!(steps[0] >= 215 && steps[1] > steps[0] && steps[2] < 255, "{peak}: {steps:?}");
        assert!(steps[3] >= 254, "{peak}: {steps:?}");
        assert_eq!(sdr.rgb(word([1023; 3])), [255; 3], "past the peak");
        let mut before = 0;
        for code in 0..1024 {
            let now = sdr.rgb(word([code; 3]))[1];
            assert!(now >= before, "code {code} at a peak of {peak} is darker than the one before");
            before = now;
        }
    }
    // A display no brighter than diffuse white: nothing is pressed together.
    assert!(grey(&HdrToSdr::new(200.0), 203.0) >= 254);
}

#[test]
fn hdr_colours_come_out_in_the_primaries_of_an_sdr_picture() {
    let sdr = HdrToSdr::new(1000.0);
    // BT.709's red, green and blue at half of white, in BT.2020 (BT.2087).
    let columns = [[0.6274, 0.0691, 0.0164], [0.3293, 0.9195, 0.0880], [0.0433, 0.0114, 0.8956]];
    for (i, column) in columns.iter().enumerate() {
        let got = sdr.rgb(word(column.map(|c| pq_code(c * 0.5 * 203.0))));
        assert!((f64::from(got[i]) - srgb(0.5)).abs() <= 2.0, "primary {i}: {got:?}");
        assert!((0..3).all(|j| j == i || got[j] <= 16), "primary {i}: {got:?}");
    }
    // A bright orange keeps the order of its channels.
    let [r, g, b] = sdr.rgb(word([1000.0, 500.0, 100.0].map(pq_code)));
    assert!(r > g && g > b, "{r} {g} {b}");
}

#[test]
fn a_picture_with_bars_is_spread_over_the_whole_file() {
    // Eight by four, black but for columns 2 to 5, which hold 40, 80, 120 and 160.
    let (width, height) = (8, 4);
    let mut lines = Vec::new();
    for _ in 0..height {
        lines.push(0);
        lines.extend([0, 0, 40, 80, 120, 160, 0, 0].iter().flat_map(|&v| [v; 3]));
    }
    let out = filled(&lines, width, height, [2.0, 0.0, 4.0, 4.0]);
    assert_eq!(out.len(), lines.len());
    for line in out.chunks_exact(width * 3 + 1) {
        assert_eq!(line[0], 0);
        let row: Vec<_> = line[1..].chunks_exact(3).map(|p| p[1]).collect();
        assert_eq!(row, [40, 50, 70, 90, 110, 130, 150, 160]);
    }
    // Rows likewise: only the second and the third hold anything.
    let mut lines = vec![0; (3 + 1) * 4];
    (lines[5], lines[9]) = (100, 200);
    let out = filled(&lines, 1, 4, [0.0, 1.0, 1.0, 2.0]);
    assert_eq!([out[1], out[5], out[9], out[13]], [100, 125, 175, 200]);
    // The whole picture stays as it is.
    assert_eq!(filled(&lines, 1, 4, [0.0, 0.0, 1.0, 4.0]), lines);
}

/// A shot in a folder of its own, and what is told of it.
struct Asked {
    dir: PathBuf,
    part: PathBuf,
    path: PathBuf,
    told: Receiver<Result<(), Why>>,
}

impl Asked {
    fn new(name: &str) -> (Shot, Self) {
        let dir = std::env::temp_dir().join(format!("larp-photo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (part, path) = (dir.join("a.png.part"), dir.join("a.png"));
        let (tell, told) = channel();
        let file = File::options().write(true).create_new(true).open(&part).unwrap();
        let shot = Shot::new(file, part.clone(), path.clone(), move |how| drop(tell.send(how)));
        (shot, Self { dir, part, path, told })
    }

    /// Whether the unfinished file and the picture are there.
    fn files(&self) -> (bool, bool) {
        (self.part.exists(), self.path.exists())
    }

    /// All that was told, the shot being gone.
    fn all(&self) -> Vec<Result<(), Why>> {
        self.told.try_iter().collect()
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_shot_tells_once_and_leaves_a_file_only_with_a_picture_in_it() {
    // Until the picture is whole there is no file of its name.
    let (shot, asked) = Asked::new("saved");
    assert_eq!(asked.files(), (true, false));
    shot.write(b"picture");
    assert_eq!((asked.all(), std::fs::read(&asked.path).unwrap()), (vec![Ok(())], b"picture".to_vec()));
    assert_eq!(asked.files(), (false, true));

    let (shot, asked) = Asked::new("failed");
    shot.fail(Why::Picture);
    assert_eq!((asked.all(), asked.files()), (vec![Err(Why::Picture)], (false, false)));

    let (shot, asked) = Asked::new("lost");
    drop(shot);
    assert_eq!((asked.all(), asked.files()), (vec![Err(Why::Lost)], (false, false)));

    let (shot, asked) = Asked::new("withdrawn");
    shot.withdraw();
    assert_eq!((asked.all(), asked.files()), (vec![], (false, false)));

    // Another program made a file of that name meanwhile: it stays.
    let (shot, asked) = Asked::new("taken");
    std::fs::write(&asked.path, b"another").unwrap();
    shot.write(b"picture");
    assert!(matches!(asked.all()[..], [Err(Why::Write(std::io::ErrorKind::AlreadyExists))]));
    assert_eq!((asked.files(), std::fs::read(&asked.path).unwrap()), ((false, true), b"another".to_vec()));

    // A file that cannot be written: opened for reading only.
    let (shot, asked) = Asked::new("unwritable");
    shot.withdraw();
    std::fs::write(&asked.part, b"").unwrap();
    let (tell, told) = channel();
    let file = File::open(&asked.part).unwrap();
    Shot::new(file, asked.part.clone(), asked.path.clone(), move |how| drop(tell.send(how))).write(b"p");
    assert!(matches!(told.recv().unwrap(), Err(Why::Write(_))));
    assert_eq!(asked.files(), (false, false));
}

#[test]
fn a_full_disk_is_told_apart_from_other_failures() {
    use std::io::{Error, ErrorKind};
    for full in [Error::from_raw_os_error(112), Error::from_raw_os_error(39), ErrorKind::StorageFull.into()] {
        assert_eq!(Why::of(&full), Why::DiskFull, "{full}");
    }
    // ERROR_ACCESS_DENIED.
    assert_eq!(Why::of(&Error::from_raw_os_error(5)), Why::Write(ErrorKind::PermissionDenied));
}

#[test]
fn one_shot_waits_for_a_present_and_not_for_ever() {
    static PLACES: AtomicUsize = AtomicUsize::new(0);
    let queue = Queue::new(&PLACES);
    let start = Instant::now();
    assert!(!queue.busy(start) && !queue.wanted.load(Ordering::Relaxed) && queue.take().is_none());

    let (first, first_asked) = Asked::new("first");
    let (second, second_asked) = Asked::new("second");
    assert!(queue.ask(first, start).is_ok());
    assert!(queue.busy(start) && queue.wanted.load(Ordering::Relaxed));
    let second = queue.ask(second, start).expect_err("one is waiting");
    assert_eq!((first_asked.all(), second_asked.all()), (vec![], vec![]), "nobody is told yet");

    // The present takes the first; the next may be asked for.
    let taken = queue.take().expect("the shot that waited");
    assert_eq!(taken.path, first_asked.path);
    assert!(!queue.busy(start) && !queue.wanted.load(Ordering::Relaxed) && queue.take().is_none());
    assert!(queue.ask(second, start).is_ok());

    // No present comes.
    assert!(queue.busy(start + STALE - Duration::from_millis(1)));
    // The first is still being written, the second's place is free again.
    assert!(!queue.busy(start + STALE));
    assert_eq!(PLACES.load(Ordering::Relaxed), 1);
    assert_eq!((second_asked.all(), second_asked.files()), (vec![Err(Why::Lost)], (false, false)));
}

/// A request that is accepted has its place, before the present comes and
/// before its writing begins: two under way are the most, however they fall.
#[test]
fn a_third_photo_is_refused_until_one_of_two_is_done() {
    static PLACES: AtomicUsize = AtomicUsize::new(0);
    let queue = Queue::new(&PLACES);
    let now = Instant::now();
    let mut taken = Vec::new();
    let mut asked = Vec::new();
    for name in ["two-1", "two-2"] {
        let (shot, told) = Asked::new(name);
        assert!(!queue.busy(now) && queue.ask(shot, now).is_ok(), "{name}");
        taken.push(queue.take().expect("it waits"));
        asked.push(told);
    }
    // Neither has begun to be written, and none waits.
    let (third, third_asked) = Asked::new("two-3");
    assert!(queue.busy(now));
    let third = queue.ask(third, now).expect_err("two are under way");
    assert!(!queue.wanted.load(Ordering::Relaxed) && queue.take().is_none());
    assert_eq!((third_asked.all(), PLACES.load(Ordering::Relaxed)), (vec![], MOST_SAVING));

    taken.pop().unwrap().write(b"picture");
    assert_eq!(asked[1].all(), [Ok(())]);
    assert!(!queue.busy(now) && queue.ask(third, now).is_ok());
    // One that waits counts like one that is written.
    drop(queue.take());
    drop(taken);
    assert_eq!(PLACES.load(Ordering::Relaxed), 0);
}

/// Windows' software adapter: every PC with Windows has it.
fn device() -> Option<windows::Win32::Graphics::Direct3D12::ID3D12Device> {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::D3D12CreateDevice;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
    let mut device = None;
    // SAFETY: plain creation; the out-pointer lives through the call.
    unsafe {
        let warp: IDXGIAdapter = CreateDXGIFactory1::<IDXGIFactory4>().ok()?.EnumWarpAdapter().ok()?;
        D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut device).ok()?;
    }
    device
}

#[test]
fn a_photo_is_what_the_card_copied_once_it_has() {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
    let Some(device) = device() else {
        eprintln!("SKIPPED: no D3D12 device");
        return;
    };
    // 300 pixels are 1200 bytes, in rows of 1280.
    let (width, height) = (300u32, 5u32);
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: width.into(),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let (shot, asked) = Asked::new("card");
    // SAFETY: objects of one device, alive until its queue has run (the shot is told of only then).
    unsafe {
        let mut texture: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                None,
                &mut texture,
            )
            .unwrap();
        let texture = texture.unwrap();
        let views: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                ..Default::default()
            })
            .unwrap();
        let view = views.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&texture, None, view);
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        list.ClearRenderTargetView(view, &[1.0, 0.0, 0.0, 1.0], None);
        // The last column and the last row are green.
        let edges = [
            windows::Win32::Foundation::RECT { left: 299, top: 0, right: 300, bottom: 5 },
            windows::Win32::Foundation::RECT { left: 0, top: 4, right: 300, bottom: 5 },
        ];
        list.ClearRenderTargetView(view, &[0.0, 1.0, 0.0, 1.0], Some(&edges));
        list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::transmute_copy(&texture),
                    Subresource: 0,
                    StateBefore: D3D12_RESOURCE_STATE_RENDER_TARGET,
                    StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                }),
            },
            ..Default::default()
        }]);
        let (buffer, placed) = crate::capture::read_back(&device, &list, &texture).unwrap();
        assert_eq!(placed.Footprint.RowPitch, 1280);
        list.Close().unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        // Asked to be saved before the card has it, as at a present.
        save(
            shot,
            Taken {
                buffer,
                footprint: placed.Footprint,
                encoding: PixelEncoding::from_dxgi(placed.Footprint.Format, false),
                part: None,
                fence: fence.clone(),
                value: 1,
            },
        );
        assert!(asked.told.recv_timeout(Duration::from_millis(200)).is_err(), "saved before the card had copied");
        queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&list).unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        assert_eq!(asked.told.recv_timeout(Duration::from_secs(60)), Ok(Ok(())));
    }
    let (w, h, pixels) = decoded(&std::fs::read(&asked.path).unwrap());
    assert_eq!((w, h), (300, 5));
    for (i, pixel) in pixels.iter().enumerate() {
        let green = i % 300 == 299 || i / 300 == 4;
        assert_eq!(*pixel, if green { [0, 255, 0] } else { [255, 0, 0] }, "pixel {i}");
    }
}

/// The present's own code, as there is no window here: the picture's copy is
/// recorded behind the title's planes and before the layer's panels.
#[test]
fn the_picture_is_copied_before_the_layer_draws_over_it() {
    let source = include_str!("host.rs").replace("\r\n", "\n");
    let present = source.split("\n    fn present_frame(").nth(1).unwrap().split("\n    }").next().unwrap();
    let at = |what: &str| {
        assert_eq!(present.matches(what).count(), 1, "{what}");
        present.find(what).unwrap()
    };
    let photo = at("photo_wanted.then(crate::photo::take)");
    assert!(at("[width, height], format, &plane.0.texture, plane.1, true);\n                }") < photo);
    assert!(photo < at("crate::overlay::record(self"));
    // The buffer is held for the card before the photo's thread has it.
    assert!(at("retire(buffer.clone());") < at("crate::photo::save("));
}
