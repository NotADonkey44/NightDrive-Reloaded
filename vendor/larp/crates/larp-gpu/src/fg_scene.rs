//! Both of larp's generators on a drawn scene whose inputs are right by construction: a car that stands still on
//! screen over a road that streams past under it, seen from a camera that follows it in a straight line. What a
//! generated frame shows wrong there is the generator's own, not the inputs'.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::host::transition;

const W: usize = 2560;
const H: usize = 1440;
const NEAR: f32 = 0.1;
const FAR: f32 = 1000.0;
/// Half the vertical field of view: 25 degrees.
const HALF_FOV: f32 = 0.436_332_3;
const CAMERA_HEIGHT: f32 = 2.0;
/// The car's rear, in front of the camera; its front; half its width; the bumper's lower edge and the roof.
const REAR: f32 = 6.0;
const FRONT: f32 = 10.0;
const HALF_WIDTH: f32 = 0.95;
const BUMPER: f32 = 0.3;
const ROOF: f32 = 1.4;

#[derive(Clone, Copy, PartialEq)]
enum What {
    Sky,
    Car,
    Road,
    /// The player on foot, and the road by them where their shadow's edge is.
    Person,
    ShadowsEdge,
    /// A wall the camera turns past.
    Wall,
}

/// The player on foot, in front of the camera; half their width and their height.
const FOOT: f32 = 5.0;
const FOOT_HALF_WIDTH: f32 = 0.25;
const FOOT_HEIGHT: f32 = 1.75;

/// How the scene differs from the plain one.
#[derive(Clone, Copy, Default)]
struct Scene {
    /// The road's way between two of the title's frames.
    step: f32,
    /// The car's shadow on the road, which stays with the car.
    shadow: bool,
    /// The car's motion vectors are those of a thing at rest in the world (wrong on purpose).
    car_as_world: bool,
    /// The player runs there in place of the car, with a shadow of their own.
    foot: bool,
    /// The camera turns past a wall, which goes so many pixels to the left with each frame; nothing else is there.
    turn: f32,
    /// The camera's planes and field of view are other ones at each frame.
    lens_moves: bool,
}

/// What a camera's projection is made of.
#[derive(Clone, Copy)]
struct Lens {
    near: f32,
    far: f32,
    half_fov: f32,
}

const LENS: Lens = Lens { near: NEAR, far: FAR, half_fov: HALF_FOV };

impl Lens {
    fn planes(self) -> [f32; 2] {
        [self.far, self.near]
    }

    fn fov(self) -> f32 {
        2.0 * self.half_fov
    }

    /// A picture's pixels, `high` of them from top to bottom, to one of distance.
    fn focal(self, high: usize) -> f32 {
        high as f32 / 2.0 / self.half_fov.tan()
    }

    /// The depth of a place `far` along the view, 1 the nearest.
    fn depth(self, far: f32) -> f32 {
        self.near / (self.far - self.near) * (self.far / far - 1.0)
    }
}

impl Scene {
    /// The camera's at frame `frame`: at 4 the plain one, and at each frame before it the near plane twice as far, the
    /// far one a fifth nearer and the field of view a fiftieth wider.
    fn lens(self, frame: f32) -> Lens {
        if !self.lens_moves {
            return LENS;
        }
        let to_go = 4.0 - frame;
        Lens { near: NEAR * to_go.exp2(), far: FAR * 0.8f32.powf(to_go), half_fov: HALF_FOV * (1.0 + 0.02 * to_go) }
    }
}

struct Drawn {
    rgb: Vec<[f32; 3]>,
    depth: Vec<f32>,
    /// The title's stencil: 0x42 a car's body, 0x40 its other parts.
    stencil: Vec<u8>,
    vectors: Vec<[f32; 2]>,
    what: Vec<What>,
}

fn hash(x: i32, z: i32) -> f32 {
    let mut n = (x as u32).wrapping_mul(0x9E37_79B1) ^ (z as u32).wrapping_mul(0x85EB_CA77);
    n ^= n >> 15;
    n = n.wrapping_mul(0x2C1B_3C6D);
    n ^= n >> 12;
    n = n.wrapping_mul(0x297A_2D39);
    n ^= n >> 15;
    n as f32 / u32::MAX as f32
}

fn noise(x: f32, z: f32) -> f32 {
    let (xi, zi) = (x.floor(), z.floor());
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (u, v) = (smooth(x - xi), smooth(z - zi));
    let at = |dx, dz| hash(xi as i32 + dx, zi as i32 + dz);
    (at(0, 0) * (1.0 - u) + at(1, 0) * u) * (1.0 - v) + (at(0, 1) * (1.0 - u) + at(1, 1) * u) * v
}

fn road(x: f32, z: f32, ahead: f32, focal: f32) -> f32 {
    let fade = |cell: f32| (1.0 - ahead * ahead / (focal * CAMERA_HEIGHT * cell)).clamp(0.0, 1.0);
    let mut c = 0.35;
    for (cell, strength) in [(0.6, 0.14), (0.2, 0.12), (0.07, 0.08)] {
        c += strength * (noise(x / cell, z / cell) - 0.5) * 2.0 * fade(cell);
    }
    // Dashes 0.15 wide, 3 long, every 6: one under the car, one beside it.
    let dash = |at: f32| (x - at).abs() < 0.075 && z.rem_euclid(6.0) < 3.0;
    if dash(0.0) || dash(2.2) { 0.85 } else { c }
}

fn draw(s: Scene, frame: f32) -> Drawn {
    let lens = s.lens(frame);
    let f = lens.focal(H);
    // How much larger a thing was one frame earlier by the field of view alone.
    let was = s.lens(frame - 1.0).focal(H) / f;
    let n = W * H;
    let mut out = Drawn { rgb: vec![[0.0; 3]; n], depth: vec![0.0; n], stencil: vec![0; n], vectors: vec![[0.0; 2]; n], what: vec![What::Sky; n] };
    for v in 0..H {
        for u in 0..W {
            let i = v * W + u;
            if s.turn > 0.0 {
                let (x, y) = ((u as f32 + frame * s.turn) / 90.0, v as f32 / 90.0);
                let c = 0.2 + 0.4 * noise(x, y) + 0.3 * noise(x * 4.0, y * 4.0);
                out.rgb[i] = [c, c * 0.9, c * 0.8];
                out.depth[i] = lens.depth(30.0);
                out.vectors[i] = [s.turn, 0.0];
                out.what[i] = What::Wall;
                continue;
            }
            let (px, py) = (u as f32 + 0.5 - W as f32 / 2.0, v as f32 + 0.5 - H as f32 / 2.0);
            // The car's rear: a plane at REAR with two wheels under it, a little further.
            let (cx, cy) = (px * REAR / f, CAMERA_HEIGHT - py * REAR / f);
            let tread = REAR + 0.2;
            let (wx, wy) = (px * tread / f, CAMERA_HEIGHT - py * tread / f);
            let body = !s.foot && cx.abs() < HALF_WIDTH && cy > BUMPER && cy < ROOF;
            let wheel = !s.foot && (wx.abs() - 0.75).abs() < 0.12 && wy > 0.0 && wy <= BUMPER + 0.05;
            let (hx, hy) = (px * FOOT / f, CAMERA_HEIGHT - py * FOOT / f);
            if s.foot && hx.abs() < FOOT_HALF_WIDTH && (0.0..FOOT_HEIGHT).contains(&hy) {
                out.rgb[i] = [0.2, 0.25 + 0.1 * (hy * 9.0).sin(), 0.5];
                out.depth[i] = lens.depth(FOOT);
                out.stencil[i] = 0x41;
                out.what[i] = What::Person;
                continue;
            }
            if body || wheel {
                let z = if body { REAR } else { tread };
                let c = if !body {
                    [0.05, 0.05, 0.05]
                } else if cy < BUMPER + 0.25 {
                    [0.75, 0.75, 0.78]
                } else {
                    [0.55 + 0.1 * (cx * 9.0).sin(), 0.08, 0.06]
                };
                out.rgb[i] = c;
                out.depth[i] = lens.depth(z);
                out.stencil[i] = if body { 0x42 } else { 0x40 };
                out.what[i] = What::Car;
                let k = if s.car_as_world { z / (z + s.step) * was - 1.0 } else { was - 1.0 };
                out.vectors[i] = [px * k, py * k];
                continue;
            }
            if py <= 0.0 {
                let c = 0.55 + 0.3 * (v as f32 / H as f32);
                out.rgb[i] = [c * 0.8, c * 0.9, c];
                continue;
            }
            let z = CAMERA_HEIGHT * f / py;
            let x = px * z / f;
            let mut c = road(x, z + frame * s.step, z, f);
            if s.shadow {
                let inside = (HALF_WIDTH + 0.05 - x.abs()).min(z - (REAR - 0.35)).min(FRONT - z);
                c *= 1.0 - 0.8 * (inside / 0.15).clamp(0.0, 1.0);
            }
            out.what[i] = What::Road;
            if s.foot {
                // Round, to the right of the feet and behind them.
                let from = ((x - 0.5) / 0.7).hypot((z - FOOT - 0.3) / 0.5);
                c *= 1.0 - 0.8 * ((1.0 - from) / 0.15).clamp(0.0, 1.0);
                if (0.6..1.4).contains(&from) {
                    out.what[i] = What::ShadowsEdge;
                }
            }
            out.rgb[i] = [c, c, c * 1.03];
            out.depth[i] = if z < lens.far { lens.depth(z) } else { 0.0 };
            // Where this point of the road was one frame earlier: one step further away.
            let k = z / (z + s.step) * was - 1.0;
            out.vectors[i] = [px * k, py * k];
        }
    }
    out
}

struct Card {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

impl Card {
    fn make(&self, desc: &D3D12_RESOURCE_DESC, kind: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let mut made = None;
        // SAFETY: plain creation into an out pointer of ours.
        unsafe { self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.expect("a resource");
        made.expect("a resource")
    }

    fn texture(&self, format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: W as u64,
            Height: H as u32,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: flags,
            ..Default::default()
        };
        self.make(&desc, D3D12_HEAP_TYPE_DEFAULT, state)
    }

    fn buffer(&self, bytes: usize, kind: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        self.make(&desc, kind, state)
    }

    /// Records with `record`, runs it and waits for it.
    fn run<T>(&self, record: impl FnOnce(&ID3D12GraphicsCommandList) -> T) -> T {
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        // SAFETY: a live device and queue; the list has run before anything it names is let go.
        unsafe {
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("an allocator");
            let list: ID3D12GraphicsCommandList =
                self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).expect("a list");
            let out = record(&list);
            list.Close().expect("the list closed");
            self.queue.ExecuteCommandLists(&[Some(list.cast().expect("a command list"))]);
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            self.queue.Signal(&fence, 1).expect("the fence signalled");
            let event = CreateEventW(None, false, false, None).expect("an event");
            fence.SetEventOnCompletion(1, event).expect("the fence's event");
            assert_eq!(WaitForSingleObject(event, 60_000).0, 0, "the card did not finish in 60 s");
            let _ = windows::Win32::Foundation::CloseHandle(event);
            out
        }
    }
}

fn placed(buffer: &ID3D12Resource, format: DXGI_FORMAT, pitch: usize) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(buffer) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: W as u32, Height: H as u32, Depth: 1, RowPitch: pitch as u32 },
            },
        },
    }
}

fn plane(texture: &ID3D12Resource, plane: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as in [`placed`].
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: plane },
    }
}

fn whole(texture: &ID3D12Resource) -> D3D12_TEXTURE_COPY_LOCATION {
    plane(texture, 0)
}

const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
/// 2560 pixels of 4 bytes: a multiple of the 256 a row must be.
const PITCH: usize = W * 4;

fn upload<const N: usize>(card: &Card, texture: &ID3D12Resource, at: u32, format: DXGI_FORMAT, texels: &[[u8; N]]) {
    assert_eq!(texels.len(), W * H);
    let buffer = card.buffer(W * N * H, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
    // SAFETY: the mapped range is the buffer's own.
    unsafe {
        let mut mapped = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut mapped)).expect("mapped");
        std::ptr::copy_nonoverlapping(texels.as_ptr(), mapped.cast(), W * H);
        buffer.Unmap(0, None);
    }
    // SAFETY: an open list and live resources, run before they go.
    card.run(|list| unsafe {
        list.ResourceBarrier(&[transition(texture, READ, D3D12_RESOURCE_STATE_COPY_DEST)]);
        list.CopyTextureRegion(&plane(texture, at), 0, 0, 0, &placed(&buffer, format, W * N), None);
        list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_COPY_DEST, READ)]);
    });
}

fn read_back(card: &Card, texture: &ID3D12Resource) -> Vec<[u8; 4]> {
    read_back_as(card, texture, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)
}

/// The texels of a texture of four bytes each that rests in `rest`.
fn read_back_as(card: &Card, texture: &ID3D12Resource, format: DXGI_FORMAT, rest: D3D12_RESOURCE_STATES) -> Vec<[u8; 4]> {
    let buffer = card.buffer(PITCH * H, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
    // SAFETY: as in [`upload`].
    card.run(|list| unsafe {
        list.ResourceBarrier(&[transition(texture, rest, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyTextureRegion(&placed(&buffer, format, PITCH), 0, 0, 0, &whole(texture), None);
        list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_COPY_SOURCE, rest)]);
    });
    let mut out = vec![[0u8; 4]; W * H];
    // SAFETY: the mapped range is the buffer's own.
    unsafe {
        let mut mapped = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut mapped)).expect("mapped");
        std::ptr::copy_nonoverlapping(mapped.cast(), out.as_mut_ptr(), W * H);
        buffer.Unmap(0, None);
    }
    out
}

fn bytes(rgb: &[[f32; 3]]) -> Vec<[u8; 4]> {
    rgb.iter().map(|c| [0, 1, 2, 3].map(|k| if k == 3 { 255 } else { (c[k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8 })).collect()
}

fn half(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let e = ((b >> 23) & 0xff) as i32 - 112;
    if e <= 0 { sign } else { sign | ((e as u16) << 10) | ((b >> 13) & 0x3ff) as u16 }
}

/// Mean difference of `got` and `want` in 8-bit units over the pixels `of` picks.
fn wrong(got: &[[u8; 4]], want: &[[u8; 4]], of: impl Fn(usize, usize) -> bool) -> f64 {
    let (mut sum, mut n) = (0u64, 0u64);
    for i in 0..W * H {
        if of(i % W, i / W) {
            sum += (0..3).map(|k| u64::from(got[i][k].abs_diff(want[i][k]))).max().unwrap_or(0);
            n += 1;
        }
    }
    sum as f64 / n.max(1) as f64
}

/// The camera of [`draw`]'s frame `frame`.
fn camera(scene: Scene, frame: f32) -> crate::dlssfg::Camera {
    let lens = scene.lens(frame);
    crate::dlssfg::Camera {
        matrix: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, CAMERA_HEIGHT, -frame * scene.step, 1.0],
        ],
        near: lens.near,
        far: lens.far,
        fov_degrees: lens.fov().to_degrees(),
        aspect: W as f32 / H as f32,
    }
}

/// How many pixels `of` picks are off from `want` by more than a fifth of the whole range.
fn far_off(got: &[[u8; 4]], want: &[[u8; 4]], of: impl Fn(usize, usize) -> bool) -> usize {
    (0..W * H).filter(|&i| of(i % W, i / W) && (0..3).any(|k| got[i][k].abs_diff(want[i][k]) > 51)).count()
}

/// Run alone, with `LARP_FSR_PATH` naming the runtime's folder and `FG_SCENE_OUT` one for the pictures.
///
/// With the depth the camera before saw ([`crate::fsrfg::earlier`], "fsr-depth") AMD's generator draws no second
/// back of the car on the road that comes out from under it. A faint lower part of the wheels stays, less far from the
/// true picture than is counted here: the road there lay hardly farther away than the wheels that stand on it.
#[test]
#[ignore = "requires a hardware D3D12 device and AMD's FidelityFX runtime; run alone"]
fn generators_on_a_drawn_drive() {
    // The passes can be swapped only on a device made with a fix asked for (`crate::fgcar::device_made`).
    // SAFETY: set before the host is made, on the one test thread that uses it.
    unsafe { std::env::set_var("LARP_FG_CAR_FIX", "1") };
    let Some(host) = crate::host::host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    let device = host.device.clone();
    // SAFETY: a live device.
    let queue = unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }) }.expect("a queue");
    let card = Card { device, queue };
    let runtime = crate::ffx::prepare(crate::ffx::Library::Amd);
    println!("runtime: {runtime:?}");
    let folder = std::env::var("FG_SCENE_OUT").ok();
    let picture_format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let none = D3D12_RESOURCE_FLAG_NONE;
    let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    let size = [W as u32, H as u32];
    // On the plain road, and there with a lens that changes: places of it behind the bumper that are far from the true
    // picture, from AMD's generator with the frames' own depth and with the earlier one.
    let mut second_back = [[None; 2]; 2];
    for (name, scene) in [
        ("slow", Scene { step: 0.1, shadow: true, ..Default::default() }),
        ("plain", Scene { step: 1.0, ..Default::default() }),
        ("shadow", Scene { step: 1.0, shadow: true, ..Default::default() }),
        ("carworld", Scene { step: 1.0, shadow: true, car_as_world: true, ..Default::default() }),
        ("lens", Scene { step: 1.0, lens_moves: true, ..Default::default() }),
        // Six metres a second at thirty frames.
        ("foot", Scene { step: 0.2, foot: true, ..Default::default() }),
        ("turn", Scene { turn: 60.0, ..Default::default() }),
    ] {
        let truth = draw(scene, 3.5);
        let want = bytes(&truth.rgb);
        let last = bytes(&draw(scene, 4.0).rgb);
        let depth = card.texture(DXGI_FORMAT_R32G8X24_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, READ);
        let vectors = card.texture(DXGI_FORMAT_R16G16_FLOAT, none, READ);
        let picture = card.texture(picture_format, none, READ);
        let output = card.texture(picture_format, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, uav);
        // Behind the bumper with the car's mark ("fsr-car"), for "fsr-lost" to be told from.
        let mut marked = None;
        // FSR without a fix, for the fixes to be told from: the shadow on foot, and the sides in a turn.
        let mut unfixed = None;
        for (generator, car, edge, earlier) in [
            ("mvfg", false, false, false),
            ("fsr", false, false, false),
            ("fsr-depth", false, false, true),
            ("fsr-car", true, false, false),
            ("fsr-both", true, false, true),
            ("fsr-lost", true, false, false),
            ("fsr-edge", false, true, false),
        ] {
            let mvfg = (generator == "mvfg").then(|| crate::mvfg::Context::make(size, picture_format, size).expect("MVFG"));
            let fsr = (generator != "mvfg").then(|| {
                let flags = crate::fsrfg::flags(true, false, false, picture_format);
                let fixes = crate::fgcar::swap::Wanted { car, edge };
                crate::fsrfg::Context::make_fixed(crate::ffx::Library::Amd, size, picture_format, size, flags, fixes)
            });
            let fsr = match fsr {
                Some(Err(why)) => {
                    assert!(runtime.is_err(), "{name} {generator}: could not create FSR context: {why}");
                    println!("{name}: no FSR: {why}");
                    continue;
                }
                Some(Ok(c)) => Some(c),
                None => None,
            };
            if let Some(c) = &fsr {
                println!("{name} {generator}: provider {}, swapped {:?}", c.provider, c.patched);
                assert_eq!((c.patched.disocclusion, c.patched.interpolation), (car, car || edge), "AMD's passes were not known");
            }
            let mut mask = car.then(|| crate::fgcar::mask::Mask::new(size).expect("a mask"));
            let mut before = earlier.then(|| crate::fsrfg::earlier::Earlier::like(&depth).expect("an earlier depth"));
            for frame in 0..=4 {
                let d = draw(scene, frame as f32);
                let lens = scene.lens(frame as f32);
                upload(&card, &picture, 0, picture_format, &bytes(&d.rgb));
                upload(&card, &depth, 0, DXGI_FORMAT_R32_FLOAT, &d.depth.iter().map(|v| v.to_ne_bytes()).collect::<Vec<_>>());
                upload(&card, &depth, 1, DXGI_FORMAT_R8_UINT, &d.stencil.iter().map(|v| [*v]).collect::<Vec<_>>());
                let packed: Vec<[u8; 4]> = d
                    .vectors
                    .iter()
                    .map(|v| (u32::from(half(v[0])) | u32::from(half(v[1])) << 16).to_ne_bytes())
                    .collect();
                upload(&card, &vectors, 0, DXGI_FORMAT_R16G16_FLOAT, &packed);
                let mut mask_table = None;
                let result = card.run(|list| {
                    if let Some(c) = &mvfg {
                        let f = crate::mvfg::Frame {
                            depth: &depth, vectors: &vectors, picture: &picture, outputs: std::slice::from_ref(&output), size,
                            format: picture_format, render: size, depth_size: size, vectors_scale: [1.0; 2],
                            planes: lens.planes(), depth_inverted: true, reset: frame == 0, bare: false,
                        };
                        c.generate(list, &f).map(|_| ())
                    } else {
                        // "fsr-lost" has marks at first and none for the last two frames.
                        let given = generator != "fsr-lost" || frame < 3;
                        let distortion = mask.as_mut().filter(|_| given).map(|m| {
                            let from = crate::fgcar::mask::Inputs {
                                depth: &depth, vectors: &vectors, render: size, vectors_size: size, vectors_scale: [1.0; 2],
                                depth_inverted: true, reset: frame == 0, shadow: true, fov: lens.fov(),
                            };
                            let (field, table) = m.record(list, &from).expect("the car's marks");
                            mask_table = Some(table);
                            field
                        });
                        let depth = before.as_mut().filter(|_| frame > 0).map_or(&depth, |before| {
                            let from = crate::fsrfg::earlier::Inputs {
                                depth: &depth, vectors: &vectors, render: size, vectors_size: size, vectors_scale: [1.0; 2],
                                to_before: crate::dlssfg::clip_to_before(
                                    &camera(scene, frame as f32),
                                    &camera(scene, frame as f32 - 1.0),
                                ),
                            };
                            before.record(list, &from, u64::MAX).expect("the earlier depth")
                        });
                        let f = crate::fsrfg::Frame {
                            swap_chain: std::ptr::null_mut(), depth, vectors: &vectors, picture: &picture,
                            output: Some(&output), size, format: picture_format, render: size, jitter: [0.0; 2],
                            vectors_scale: [1.0; 2], planes: lens.planes(), fov: lens.fov(), frame_ms: 33.3,
                            reset: frame == 0, position: [0.0, CAMERA_HEIGHT, -(frame as f32) * scene.step],
                            up: [0.0, 1.0, 0.0], right: [1.0, 0.0, 0.0], forward: [0.0, 0.0, -1.0], hudless: None, distortion,
                        };
                        fsr.as_ref().expect("a context").generate(list, &f)
                    }
                });
                drop(mask_table);
                // (The list has run.)
                before.iter_mut().for_each(|b| b.sent(0));
                result.expect("generated");
            }
            let got = read_back(&card, &output);
            let near_car = |u: usize| u.abs_diff(W / 2) < 260;
            let what = |u: usize, v: usize| truth.what[v * W + u];
            let areas: [(&str, Box<dyn Fn(usize, usize) -> bool>); 7] = [
                ("car", Box::new(|u, v| what(u, v) == What::Car)),
                ("behind the bumper", Box::new(|u, v| what(u, v) == What::Road && near_car(u) && (1150..1320).contains(&v))),
                ("bottom 60 rows", Box::new(|_, v| v >= H - 60)),
                ("road beside", Box::new(|u, v| what(u, v) == What::Road && u.abs_diff(W / 2) > 400 && (900..1200).contains(&v))),
                ("person", Box::new(|u, v| what(u, v) == What::Person)),
                ("their shadow", Box::new(|u, v| what(u, v) == What::ShadowsEdge)),
                ("sides of the wall", Box::new(|u, v| what(u, v) == What::Wall && !(200..W - 200).contains(&u))),
            ];
            for (area, of) in &areas {
                if !(0..W * H).any(|i| of(i % W, i / W)) {
                    continue;
                }
                println!(
                    "{name:9} {generator:9} {area:18} off by {:6.2}, {:6} places far off; the title's next frame in its place {:6.2}",
                    wrong(&got, &want, of),
                    far_off(&got, &want, of),
                    wrong(&last, &want, of)
                );
            }
            if let Some(at) = ["plain", "lens"].iter().position(|n| *n == name) {
                let there = Some(far_off(&got, &want, &areas[1].1));
                match generator {
                    "fsr" => second_back[at][0] = there,
                    "fsr-depth" => second_back[at][1] = there,
                    _ => {}
                }
            }
            let place = match name {
                "foot" => Some(5),
                "turn" => Some(6),
                _ => None,
            };
            if let Some(place) = place {
                let off = wrong(&got, &want, &areas[place].1);
                match (name, generator) {
                    (_, "fsr") => unfixed = Some(off),
                    ("foot", "fsr-car") => assert!(unfixed.is_some_and(|u| off < u), "the shadow on foot: {off}, {unfixed:?} without the fix"),
                    // In a turn the fade would put the newer picture over the right one.
                    ("turn", "fsr-edge") => assert!(unfixed.is_some_and(|u| off <= u + 0.5), "the sides in a turn: {off}, {unfixed:?} without the fix"),
                    _ => {}
                }
            }
            if name == "shadow" {
                let behind = wrong(&got, &want, &areas[1].1);
                match generator {
                    "fsr-car" => marked = Some(behind),
                    // The generator must not go on with the mark of an earlier frame.
                    "fsr-lost" => {
                        assert!(marked.is_some_and(|m| behind > m * 1.3), "a mark no longer given is still used: {behind} {marked:?}")
                    }
                    _ => {}
                }
            }
            if let Some(folder) = &folder {
                std::fs::write(format!("{folder}/{name}-{generator}.rgba"), got.as_flattened()).expect("written");
            }
        }
        if let Some(folder) = &folder {
            std::fs::write(format!("{folder}/{name}-truth.rgba"), want.as_flattened()).expect("written");
        }
    }
    for (name, places) in ["plain", "lens"].into_iter().zip(second_back) {
        if runtime.is_ok() {
            let [own, earlier] = places.map(|count| count.expect("both depth runs must produce a picture"));
            assert!(own > 3_000, "{name}: AMD's generator draws no second back by itself: {own} places");
            assert!(earlier < own / 10, "{name}: the second back is there: {earlier} places, {own} with the frames' own depth");
        }
    }
}

/// The card's milliseconds of what `record` puts into a list.
fn timed(card: &Card, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> f64 {
    let back = card.buffer(16, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
    let mut heap: Option<ID3D12QueryHeap> = None;
    let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
    // SAFETY: a live device and an out pointer of ours; `run` waits for the list, so the two stamps are written before
    // the buffer that holds them is read.
    unsafe {
        card.device.CreateQueryHeap(&desc, &mut heap).expect("a query heap");
        let heap = heap.expect("a query heap");
        card.run(|list| {
            list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            record(list);
            list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &back, 0);
        });
        let mut mapped = std::ptr::null_mut();
        back.Map(0, None, Some(&mut mapped)).expect("mapped");
        let [from, to] = mapped.cast::<[u64; 2]>().read();
        back.Unmap(0, None);
        (to - from) as f64 * 1000.0 / card.queue.GetTimestampFrequency().expect("the queue's clock") as f64
    }
}

/// What the car's mark costs the card for each of the title's frames, beside the generation it is made for, with a
/// car in the picture, with none, and with the player on foot. Run alone, as [`generators_on_a_drawn_drive`].
#[test]
#[ignore = "requires a hardware D3D12 device and AMD's FidelityFX runtime; run alone"]
fn the_cars_mark_on_the_cards_clock() {
    // SAFETY: as in `generators_on_a_drawn_drive`.
    unsafe { std::env::set_var("LARP_FG_CAR_FIX", "1") };
    let Some(host) = crate::host::host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    let device = host.device.clone();
    // SAFETY: a live device.
    let queue = unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }) }.expect("a queue");
    let card = Card { device, queue };
    println!("runtime: {:?}", crate::ffx::prepare(crate::ffx::Library::Amd));
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let size = [W as u32, H as u32];
    let depth = card.texture(DXGI_FORMAT_R32G8X24_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, READ);
    let vectors = card.texture(DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE, READ);
    let picture = card.texture(format, D3D12_RESOURCE_FLAG_NONE, READ);
    let output = card.texture(format, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    let drive = draw(Scene { step: 1.0, shadow: true, ..Default::default() }, 0.0);
    let run = draw(Scene { step: 0.2, foot: true, ..Default::default() }, 0.0);
    let context = |car| {
        let flags = crate::fsrfg::flags(true, false, false, format);
        let fixes = crate::fgcar::swap::Wanted { car, edge: false };
        crate::fsrfg::Context::make_fixed(crate::ffx::Library::Amd, size, format, size, flags, fixes).expect("FSR")
    };
    let (plain, fixed) = (context(false), context(true));
    for (name, d, car) in [("a car", &drive, true), ("no car", &drive, false), ("on foot", &run, true)] {
        upload(&card, &picture, 0, format, &bytes(&d.rgb));
        upload(&card, &depth, 0, DXGI_FORMAT_R32_FLOAT, &d.depth.iter().map(|v| v.to_ne_bytes()).collect::<Vec<_>>());
        let packed: Vec<[u8; 4]> =
            d.vectors.iter().map(|v| (u32::from(half(v[0])) | u32::from(half(v[1])) << 16).to_ne_bytes()).collect();
        upload(&card, &vectors, 0, DXGI_FORMAT_R16G16_FLOAT, &packed);
        let stencil: Vec<[u8; 1]> = d.stencil.iter().map(|v| [if car { *v } else { 0 }]).collect();
        upload(&card, &depth, 1, DXGI_FORMAT_R8_UINT, &stencil);
        let mut mask = crate::fgcar::mask::Mask::new(size).expect("a mask");
        let mut took = [const { Vec::new() }; 4];
        for frame in 0..80 {
            let first = frame == 0;
            let generate = |context: &crate::fsrfg::Context, distortion| {
                let f = crate::fsrfg::Frame {
                    swap_chain: std::ptr::null_mut(), depth: &depth, vectors: &vectors, picture: &picture,
                    output: Some(&output), size, format, render: size, jitter: [0.0; 2],
                    vectors_scale: [1.0; 2], planes: [FAR, NEAR], fov: 2.0 * HALF_FOV, frame_ms: 33.3,
                    reset: first, position: [0.0, CAMERA_HEIGHT, -(frame as f32)],
                    up: [0.0, 1.0, 0.0], right: [1.0, 0.0, 0.0], forward: [0.0, 0.0, -1.0], hudless: None, distortion,
                };
                timed(&card, |list| context.generate(list, &f).expect("generated"))
            };
            let mut field = None;
            let mark = timed(&card, |list| {
                let from = crate::fgcar::mask::Inputs {
                    depth: &depth, vectors: &vectors, render: size, vectors_size: size, vectors_scale: [1.0; 2],
                    depth_inverted: true, reset: first, shadow: true, fov: 2.0 * HALF_FOV,
                };
                let (texture, table) = mask.record(list, &from).expect("the car's marks");
                field = Some((texture.clone(), table));
            });
            let (field, _table) = field.expect("a recorded field");
            let (theirs, ours) = (generate(&plain, None), generate(&fixed, Some(&field)));
            let each = [mark, theirs, ours, mark + ours - theirs];
            // The first ones warm the card up.
            if frame >= 20 {
                took.iter_mut().zip(each).for_each(|(all, ms)| all.push(ms));
            }
        }
        for (what, mut ms) in ["the mark", "AMD's passes", "ours in their place", "the fix in all"].into_iter().zip(took) {
            ms.sort_by(f64::total_cmp);
            println!(
                "{name:7} {what:18} {:.3} ms (middle of {}; {:.3} to {:.3} between the tenths)",
                ms[ms.len() / 2], ms.len(), ms[ms.len() / 10], ms[ms.len() * 9 / 10]
            );
        }
    }
}

/// What the earlier depth costs the card for each of the title's frames, at 2560x1440 and at half of each. Run
/// alone; needs no library.
#[test]
#[ignore = "requires a hardware D3D12 device; run alone"]
fn the_earlier_depth_on_the_cards_clock() {
    let Some(host) = crate::host::host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    let device = host.device.clone();
    // SAFETY: a live device.
    let queue = unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }) }.expect("a queue");
    let card = Card { device, queue };
    let depth = card.texture(DXGI_FORMAT_R32G8X24_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, READ);
    let vectors = card.texture(DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE, READ);
    let scene = Scene { step: 1.0, ..Default::default() };
    let d = draw(scene, 0.0);
    upload(&card, &depth, 0, DXGI_FORMAT_R32_FLOAT, &d.depth.iter().map(|v| v.to_ne_bytes()).collect::<Vec<_>>());
    let packed: Vec<[u8; 4]> =
        d.vectors.iter().map(|v| (u32::from(half(v[0])) | u32::from(half(v[1])) << 16).to_ne_bytes()).collect();
    upload(&card, &vectors, 0, DXGI_FORMAT_R16G16_FLOAT, &packed);
    let mut before = crate::fsrfg::earlier::Earlier::like(&depth).expect("an earlier depth");
    for size in [[W as u32, H as u32], [W as u32 / 2, H as u32 / 2]] {
        let from = crate::fsrfg::earlier::Inputs {
            depth: &depth, vectors: &vectors, render: size, vectors_size: size, vectors_scale: [1.0; 2],
            to_before: crate::dlssfg::clip_to_before(&camera(scene, 1.0), &camera(scene, 0.0)),
        };
        // (Many in one list: a card with little to do lowers its clock between two lists.)
        const TIMES: u32 = 32;
        let mut took: Vec<f64> = (0..80)
            .map(|_| {
                let ms = timed(&card, |list| {
                    for _ in 0..TIMES {
                        before.record(list, &from, 0).expect("the earlier depth");
                    }
                });
                // (The list has run: its tables are free.)
                before.sent(0);
                ms / f64::from(TIMES)
            })
            .skip(20)
            .collect();
        took.sort_by(f64::total_cmp);
        println!(
            "the earlier depth at {}x{}: {:.3} ms (middle of {}; {:.3} to {:.3} between the tenths)",
            size[0], size[1], took[took.len() / 2], took.len(), took[took.len() / 10], took[took.len() * 9 / 10]
        );
    }
}

/// What a camera that drives and turns sees at a pixel, and what the one a frame before it saw of the same place.
#[derive(Clone, Copy)]
struct Seen {
    what: What,
    /// Its distance along the camera's view, now and before.
    far: [f32; 2],
    /// Its motion vector, and the one of a place that stands still there, in pixels.
    vector: [f32; 2],
    stands: [f32; 2],
}

/// Two cameras a frame apart, the later one first: it has driven on, come down a little and turned. Each has its own
/// of `lenses`.
fn two_cameras(lenses: [Lens; 2]) -> [crate::dlssfg::Camera; 2] {
    let [now, before] = lenses;
    [([0.1, 1.9, -1.2], 0.02f32, 0.045f32, now), ([0.0, 2.0, 0.0], 0.0, 0.05, before)].map(|(at, turned, down, lens)| {
        let back = [turned.sin() * down.cos(), down.sin(), turned.cos() * down.cos()];
        let right = [turned.cos(), 0.0, -turned.sin()];
        let up = [
            back[1] * right[2] - back[2] * right[1],
            back[2] * right[0] - back[0] * right[2],
            back[0] * right[1] - back[1] * right[0],
        ];
        let row = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
        crate::dlssfg::Camera {
            matrix: [row(right, 0.0), row(up, 0.0), row(back, 0.0), row(at, 1.0)],
            near: lens.near,
            far: lens.far,
            fov_degrees: lens.fov().to_degrees(),
            aspect: W as f32 / H as f32,
        }
    })
}

/// A plane with a box on it, both still in the world, and a car that keeps its place before the camera ([`What::Car`]),
/// at the pixels of a picture `wide` by `high` of [`two_cameras`] with `lenses`.
fn seen_while_turning(lenses: [Lens; 2], wide: usize, high: usize) -> Vec<Seen> {
    let [now, before] = two_cameras(lenses).map(|c| c.matrix);
    let of = |m: &[[f32; 4]; 4], i: usize| [m[i][0], m[i][1], m[i][2]];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let ([focal, focal_before], at) = (lenses.map(|l| l.focal(high)), of(&now, 3));
    let mut out = Vec::with_capacity(wide * high);
    for i in 0..wide * high {
        let x = ((i % wide) as f32 + 0.5 - wide as f32 / 2.0) / focal;
        let y = (high as f32 / 2.0 - (i / wide) as f32 - 0.5) / focal;
        let ray: [f32; 3] = std::array::from_fn(|k| x * now[0][k] + y * now[1][k] - now[2][k]);
        let (mut what, mut far) = (What::Sky, lenses[0].far);
        if ray[1] < 0.0 && -at[1] / ray[1] < far {
            (what, far) = (What::Road, -at[1] / ray[1]);
        }
        // The box: between two corners in the world, entered where the last of the three pairs of planes is.
        let (from, to) = ([-5.0, 0.0, -14.0], [-2.0, 3.0, -10.0]);
        let side = |k: usize| [(from[k] - at[k]) / ray[k], (to[k] - at[k]) / ray[k]];
        let enters = (0..3).map(|k| side(k)[0].min(side(k)[1])).fold(f32::MIN, f32::max);
        let leaves = (0..3).map(|k| side(k)[0].max(side(k)[1])).fold(f32::MAX, f32::min);
        if enters > 0.0 && enters < leaves && enters < far {
            (what, far) = (What::Road, enters);
        }
        if (x * REAR).abs() < HALF_WIDTH && (-1.7..-0.6).contains(&(y * REAR)) && REAR < far {
            (what, far) = (What::Car, REAR);
        }
        let place: [f32; 3] = std::array::from_fn(|k| at[k] + far * ray[k] - before[3][k]);
        let was = -dot(place, of(&before, 2));
        let stands = [
            dot(place, of(&before, 0)) / was * focal_before - x * focal,
            y * focal - dot(place, of(&before, 1)) / was * focal_before,
        ];
        let car = what == What::Car;
        out.push(Seen {
            what,
            far: [far, if car { far } else { was }],
            vector: if car { [x * (focal_before - focal), y * (focal - focal_before)] } else { stands },
            stands,
        });
    }
    out
}

/// The pass alone, against the distances worked out from the scene: what stands still has the depth the camera before
/// saw, what keeps its place before the camera its own. With the vectors at the picture's size, and with a picture that
/// is a part of its texture and vectors twice as fine. And with another near plane, far plane or field of view than the
/// frame before had: the place is where that camera's own lens showed it, and its distance a depth between the planes
/// of this frame, the ones the generator is told and reads it by.
#[test]
fn the_earlier_depth_is_what_the_camera_before_saw() {
    let Some(host) = crate::host::host() else {
        eprintln!("skipped: no host GPU here");
        return;
    };
    let device = host.device.clone();
    // SAFETY: a live device.
    let queue = unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }) }.expect("a queue");
    let card = Card { device, queue };
    let depth = card.texture(DXGI_FORMAT_R32G8X24_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, READ);
    let vectors = card.texture(DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE, READ);
    // This frame's lens, that of the frame before, and the parts of the texture the picture takes.
    let near = Lens { near: 0.25, ..LENS };
    let far = Lens { far: 300.0, ..LENS };
    let wide = Lens { half_fov: HALF_FOV * 1.1, ..LENS };
    let all = Lens { near: near.near, far: far.far, half_fov: wide.half_fov };
    let runs: [(&str, [Lens; 2], &[usize]); 6] = [
        ("one lens", [LENS, LENS], &[1, 2]),
        ("near plane", [near, LENS], &[1]),
        ("far plane", [far, LENS], &[1]),
        ("field of view", [wide, LENS], &[1]),
        ("all three", [all, LENS], &[1]),
        ("all three back", [LENS, all], &[1]),
    ];
    for (name, lenses, part) in runs.iter().flat_map(|&(name, lenses, parts)| parts.iter().map(move |&p| (name, lenses, p))) {
        let [now, earlier] = two_cameras(lenses);
        let packed: Vec<[u8; 4]> = seen_while_turning(lenses, W, H)
            .iter()
            // (The title's vectors are parts of the picture here, and the scale makes pixels of them.)
            .map(|s| (u32::from(half(s.vector[0] / W as f32)) | u32::from(half(s.vector[1] / H as f32)) << 16).to_ne_bytes())
            .collect();
        upload(&card, &vectors, 0, DXGI_FORMAT_R16G16_FLOAT, &packed);
        // Both depths by this frame's planes.
        let depth_of = |far: f32| lenses[0].depth(far).max(0.0);
        let (wide, high) = (W / part, H / part);
        let seen = seen_while_turning(lenses, wide, high);
        let mut own = vec![[0u8; 4]; W * H];
        for (i, s) in seen.iter().enumerate() {
            own[i / wide * W + i % wide] = depth_of(s.far[0]).to_ne_bytes();
        }
        upload(&card, &depth, 0, DXGI_FORMAT_R32_FLOAT, &own);
        let mut before = crate::fsrfg::earlier::Earlier::like(&depth).expect("an earlier depth");
        let given = card.run(|list| {
            let from = crate::fsrfg::earlier::Inputs {
                depth: &depth, vectors: &vectors, render: [wide as u32, high as u32], vectors_size: [W as u32, H as u32],
                vectors_scale: [W as f32, H as f32], to_before: crate::dlssfg::clip_to_before(&now, &earlier),
            };
            before.record(list, &from, 0).expect("the earlier depth").clone()
        });
        let got = read_back_as(&card, &given, DXGI_FORMAT_R32_FLOAT, READ);
        let (mut changed, mut kept) = (0, 0);
        for (i, s) in seen.iter().enumerate() {
            let (u, v) = (i % wide, i / wide);
            // At an edge the vectors' texel can be of the thing beside it.
            let edge = [i.wrapping_sub(1), i + 1, i.wrapping_sub(wide), i + wide]
                .iter()
                .any(|&n| seen.get(n).is_none_or(|n| n.what != s.what || (n.far[0] / s.far[0] - 1.0).abs() > 0.05));
            let way = s.stands[0].hypot(s.stands[1]);
            // Up to a pixel nothing moves, over the next one the earlier depth comes in.
            if edge || (1.0..2.0).contains(&way) {
                continue;
            }
            let [own, was] = s.far.map(depth_of);
            let want = if way < 1.0 { own } else { was };
            let got = f32::from_ne_bytes(got[v * W + u]);
            let close = |a: f32, b: f32| (a - b).abs() <= 2e-3 * b + 1e-6;
            assert!(close(got, want), "{name}: {u}, {v} of {wide}x{high}: {got}, not {want} (its own {own}, moved {way} pixels)");
            changed += usize::from(s.what == What::Road && !close(got, own));
            kept += usize::from(s.what == What::Car);
        }
        println!("{name}, {wide}x{high}: {changed} places with an earlier depth, {kept} of the car");
        assert!(changed > wide * high / 4 && kept > wide * high / 100, "{name}: {changed} {kept}");
    }
}

/// The car's marks as `fgcar/mask.hlsl` should make them of a picture where nothing moves, pixel by pixel: the body
/// near where the camera holds the car, spread over the vehicle's pixels in four rounds of rows and columns, and what
/// is under the car at its distance. `near` is the depth, 1 the nearest.
fn marks_of(stencil: &[u8], near: &[f32]) -> Vec<bool> {
    let vehicle = |i: usize| stencil[i] & 0x40 != 0;
    let within = |a: f32, b: f32, ratio: f32| a.max(b) <= a.min(b) * ratio;
    let from_anchor = |i: usize| {
        let (x, y) = ((i % W) as f32 + 0.5 - 0.5 * W as f32, (i / W) as f32 + 0.5 - 0.75 * H as f32);
        (x * x + y * y).sqrt()
    };
    let candidates: Vec<usize> =
        (0..W * H).filter(|&i| stencil[i] & 0x43 == 0x42 && from_anchor(i) <= 0.15 * H as f32).collect();
    let mut marks = vec![false; W * H];
    let Some(&nearest) = candidates.iter().min_by_key(|&&i| (from_anchor(i).round() as u32, near[i].to_bits() >> 11)) else {
        return marks;
    };
    let car = f32::from_bits(near[nearest].to_bits() >> 11 << 11);
    candidates.iter().filter(|&&i| within(near[i], car, 1.25)).for_each(|&i| marks[i] = true);
    let spread = |marks: &mut Vec<bool>, line: &mut dyn Iterator<Item = usize>| {
        let mut run: Vec<usize> = Vec::new();
        for i in line.map(Some).chain([None]) {
            let joined = i.is_some_and(|i| vehicle(i) && run.last().is_none_or(|&l| within(near[i], near[l], 1.04)));
            if !joined {
                if run.iter().any(|&i| marks[i]) {
                    run.iter().for_each(|&i| marks[i] = true);
                }
                run.clear();
            }
            run.extend(i.filter(|&i| vehicle(i)));
        }
    };
    for _ in 0..4 {
        (0..H).for_each(|y| spread(&mut marks, &mut (y * W..(y + 1) * W)));
        (0..W).for_each(|x| spread(&mut marks, &mut (x..W * H).step_by(W)));
    }
    let of = |i: usize| [i % W, i / W];
    let on = || (0..W * H).filter(|&i| marks[i]).map(of);
    let [x0, x1] = [on().map(|p| p[0]).min().unwrap(), on().map(|p| p[0]).max().unwrap()];
    let [y0, y1] = [on().map(|p| p[1]).min().unwrap(), on().map(|p| p[1]).max().unwrap()];
    // (A fortieth of the height below the box, nothing being in motion.)
    for i in ((y0 + y1) / 2..=(y1 + H / 40).min(H - 1)).flat_map(|y| (x0..=x1).map(move |x| y * W + x)) {
        marks[i] |= vehicle(i) && within(near[i], car, 1.25);
    }
    marks
}

/// The marks of pictures where nothing moves, made on the card one after another with one set of textures.
struct Marks {
    card: Card,
    depth: ID3D12Resource,
    vectors: ID3D12Resource,
    mask: crate::fgcar::mask::Mask,
}

impl Marks {
    fn new() -> Option<Marks> {
        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no host GPU here");
            return None;
        };
        let device = host.device.clone();
        // SAFETY: a live device.
        let queue = unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }) }.expect("a queue");
        let card = Card { device, queue };
        let depth = card.texture(DXGI_FORMAT_R32G8X24_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, READ);
        let vectors = card.texture(DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE, READ);
        let mask = crate::fgcar::mask::Mask::new([W as u32, H as u32]).expect("a mask");
        Some(Marks { card, depth, vectors, mask })
    }

    /// Which pixels of the next picture are marked, and which are the car's in the field: now and a frame before.
    fn of(&mut self, picture: &Parts) -> (Vec<bool>, Vec<[bool; 2]>) {
        let (marks, field) = self.moving(picture, |_, _| 0.0);
        // The strip under the car and the shadow's zone have at most 0.94 of the car's value.
        let car = 0.97 * crate::fgcar::field_unit([W as u32, H as u32]);
        (marks.into_iter().map(|m| m == 1).collect(), field.into_iter().map(|f| f.map(|v| v > car)).collect())
    }

    /// The marks and the field of the next picture, whose pixels went down by so many since the one before.
    fn moving(&mut self, picture: &Parts, down: impl Fn(usize, usize) -> f32) -> (Vec<u32>, Vec<[f32; 2]>) {
        let went: Vec<_> = (0..W * H).map(|i| (u32::from(half(-down(i % W, i / W))) << 16).to_ne_bytes()).collect();
        upload(&self.card, &self.vectors, 0, DXGI_FORMAT_R16G16_FLOAT, &went);
        let near: Vec<_> = picture.near.iter().map(|v| v.to_ne_bytes()).collect();
        let stencil: Vec<_> = picture.stencil.iter().map(|v| [*v]).collect();
        upload(&self.card, &self.depth, 0, DXGI_FORMAT_R32_FLOAT, &near);
        upload(&self.card, &self.depth, 1, DXGI_FORMAT_R8_UINT, &stencil);
        let size = [W as u32, H as u32];
        let (field, table) = self.card.run(|list| {
            let from = crate::fgcar::mask::Inputs {
                depth: &self.depth, vectors: &self.vectors, render: size, vectors_size: size, vectors_scale: [1.0; 2],
                depth_inverted: true, reset: false, shadow: true, fov: 2.0 * HALF_FOV,
            };
            let (texture, table) = self.mask.record(list, &from).expect("the car's marks");
            (texture.clone(), table)
        });
        self.mask.finish_frame(Some(&table));
        let marks = read_back_as(&self.card, self.mask.last(), DXGI_FORMAT_R32_UINT, READ);
        let field = read_back_as(&self.card, &field, DXGI_FORMAT_R16G16_FLOAT, READ);
        (
            marks.into_iter().map(u32::from_ne_bytes).collect(),
            field.into_iter().map(|[a, b, c, d]| [[a, b], [c, d]].map(|v| whole_of(u16::from_ne_bytes(v)))).collect(),
        )
    }
}

/// A half float that [`half`] can make, and not below nought.
fn whole_of(v: u16) -> f32 {
    if v & 0x7fff == 0 { 0.0 } else { f32::from_bits((u32::from(v & 0x7fff) << 13) + (112 << 23)) }
}

/// A picture put together from boxes on a far ground.
struct Parts {
    stencil: Vec<u8>,
    near: Vec<f32>,
}

impl Parts {
    fn none() -> Parts {
        Parts { stencil: vec![0; W * H], near: vec![0.001; W * H] }
    }

    fn fill(&mut self, x: std::ops::Range<usize>, y: std::ops::Range<usize>, what: u8, z: f32) {
        for i in y.flat_map(|y| x.clone().map(move |x| y * W + x)) {
            (self.stencil[i], self.near[i]) = (what, z);
        }
    }

    /// A body wider than the seeds reach.
    fn car(middle: usize) -> Parts {
        let mut parts = Parts::none();
        parts.fill(middle - 350..middle + 350, 1000..1160, 0x42, 0.02);
        parts
    }
}

/// The first pixel where two pictures differ.
fn first_off<T: PartialEq + Copy>(got: &[T], want: &[T]) -> Option<(usize, usize, T)> {
    (0..W * H).find(|&i| got[i] != want[i]).map(|i| (i % W, i / W, want[i]))
}

/// Every pixel within two of a marked one, but for the corner that holds the zoom.
fn grown(marks: &[bool]) -> Vec<bool> {
    let mut out = vec![false; W * H];
    for i in (0..W * H).filter(|&i| marks[i]) {
        let (x, y) = (i % W, i / W);
        for y in y.saturating_sub(2)..=(y + 2).min(H - 1) {
            out[y * W + x.saturating_sub(2)..=y * W + (x + 2).min(W - 1)].fill(true);
        }
    }
    out[..16].fill(false);
    out
}

fn of_the_car(field: &[[bool; 2]], which: usize) -> Vec<bool> {
    field.iter().enumerate().map(|(i, v)| i >= 16 && v[which]).collect()
}

/// The marks are looked for inside their own box only. Parts that hang on the car by a stair of thin bars make the box
/// grow by one bar in each round; the marks have to come out as if every row and column had been looked at.
#[test]
fn the_cars_mark_reaches_what_hangs_on_the_car_and_nothing_else() {
    let Some(mut card) = Marks::new() else { return };
    // The car left and right of the middle, then gone.
    for middle in [Some(W / 2 + 90), Some(W / 2 - 120), None, Some(W / 2)] {
        let mut picture = middle.map_or_else(Parts::none, Parts::car);
        let mut stairs = Vec::new();
        if let Some(middle) = middle {
            // Six steps up from its right end and six from its left, each a bar out and a bar up.
            for n in 0..6 {
                let y = 1010 - 60 * n;
                picture.fill(middle + 350 + 60 * n..middle + 420 + 60 * n, y..y + 10, 0x40, 0.02);
                picture.fill(middle + 410 + 60 * n..middle + 420 + 60 * n, y - 60..y, 0x40, 0.02);
                picture.fill(middle - 420 - 60 * n..middle - 350 - 60 * n, y..y + 10, 0x40, 0.02);
                picture.fill(middle - 420 - 60 * n..middle - 410 - 60 * n, y - 60..y, 0x40, 0.02);
                stairs.push((y - 30) * W + middle + 415 + 60 * n);
                stairs.push((y - 30) * W + middle - 415 - 60 * n);
            }
            // Another car right behind its roof, and one apart from it.
            picture.fill(middle - 100..middle + 100, 900..1000, 0x42, 0.012);
            picture.fill(100..300, 700..800, 0x42, 0.02);
        }
        let want = marks_of(&picture.stencil, &picture.near);
        // Four steps of each stair are reached, the last two are not.
        assert!(stairs.iter().enumerate().all(|(n, &i)| want[i] == (n < 8)), "{middle:?}");
        assert_eq!(want.contains(&true), middle.is_some());
        let (got, _) = card.of(&picture);
        assert_eq!(first_off(&got, &want), None, "{middle:?}: the first pixel that is wrong");
    }
}

/// The spread ends when a pass adds nothing, but not before the columns were looked at too: the rows of a car that is
/// all seeds add nothing, and its aerial stands on it.
#[test]
fn the_cars_mark_goes_up_an_aerial_when_the_rows_add_nothing() {
    let Some(mut card) = Marks::new() else { return };
    let middle = W / 2;
    let mut picture = Parts::none();
    picture.fill(middle - 100..middle + 100, 1040..1140, 0x42, 0.02);
    picture.fill(middle - 5..middle + 5, 700..1040, 0x40, 0.02);
    let want = marks_of(&picture.stencil, &picture.near);
    assert!(want[710 * W + middle] && want[1050 * W + middle + 99]);
    assert_eq!(first_off(&card.of(&picture).0, &want), None, "the first pixel that is wrong");
}

/// The seeds are looked for in a square around the anchor only: a car anywhere in their reach is found.
#[test]
fn the_cars_mark_is_found_at_the_end_of_the_seeds_reach() {
    let Some(mut card) = Marks::new() else { return };
    let (x, y) = (W / 2, 3 * H / 4);
    // A reach of 216 pixels, and one row or column of each body in it.
    for [left, top] in [[x + 215, y], [x - 225, y], [x, y + 215], [x, y - 225]] {
        let mut picture = Parts::none();
        picture.fill(left..left + 10, top..top + 10, 0x42, 0.02);
        let want = marks_of(&picture.stencil, &picture.near);
        assert!(want.contains(&true));
        assert_eq!(first_off(&card.of(&picture).0, &want), None, "{left}, {top}: the first pixel that is wrong");
    }
}

/// The field looks for this frame's marks near their box only, and what hangs under the car lies below the box.
#[test]
fn the_field_holds_the_car_with_what_hangs_under_it() {
    let Some(mut card) = Marks::new() else { return };
    let middle = W / 2;
    let mut picture = Parts::car(middle);
    picture.fill(middle - 20..middle + 20, 1165..1190, 0x40, 0.02);
    let (marks, field) = card.of(&picture);
    assert!(marks[1185 * W + middle] && !marks[1162 * W + middle]);
    assert_eq!(first_off(&marks, &marks_of(&picture.stencil, &picture.near)), None, "the first mark that is wrong");
    assert_eq!(first_off(&of_the_car(&field, 0), &grown(&marks)), None, "the first pixel that is wrong");
}

/// The field looks for the previous frame's marks near the previous frame's box, wherever the car is by now.
#[test]
fn the_field_holds_the_car_of_the_frame_before() {
    let Some(mut card) = Marks::new() else { return };
    let mut before: Option<Vec<bool>> = None;
    for middle in [Some(W / 2 + 90), Some(W / 2 - 120), None, None, Some(W / 2)] {
        let (marks, field) = card.of(&middle.map_or_else(Parts::none, Parts::car));
        assert_eq!(marks.contains(&true), middle.is_some());
        // With no frame before it the first one stands for both.
        let want = grown(before.as_ref().unwrap_or(&marks));
        assert_eq!(first_off(&of_the_car(&field, 1), &want), None, "{middle:?}: the first pixel that is wrong");
        before = Some(marks);
    }
}

/// Where a car is found: its body, and in the field its middle.
fn car_found(card: &mut Marks, picture: &Parts, down: impl Fn(usize, usize) -> f32) -> bool {
    let (marks, field) = card.moving(picture, down);
    let unit = crate::fgcar::field_unit([W as u32, H as u32]);
    let middle = 1080 * W + W / 2;
    let found = marks[middle] == 1;
    assert_eq!(field[middle][0] > 0.97 * unit, found);
    assert_eq!(marks.iter().filter(|&&m| m == 1).count(), if found { 700 * 160 } else { 0 }, "all of it or nothing");
    found
}

/// At speed the road goes many times as far as the car that the camera follows, so it is known without a frame before; a
/// car that goes with the road is not it.
#[test]
fn the_cars_mark_is_found_at_speed_without_a_frame_before() {
    let car = Parts::car(W / 2);
    for (body, road, found) in [
        (3.0, 0.0, true),
        (10.0, 0.0, false),
        (10.0, 64.0, true),
        (20.0, 64.0, false),
        (64.0, 64.0, false),
        (20.0, 256.0, true),
        (32.0, 256.0, false),
    ] {
        let Some(mut card) = Marks::new() else { return };
        let on_car = |u: usize, v: usize| u.abs_diff(W / 2) <= 350 && (1000..1160).contains(&v);
        let got = car_found(&mut card, &car, |u, v| if on_car(u, v) { body } else { road });
        assert_eq!(got, found, "the car went {body} pixels, the road {road}");
    }
}

/// Over a kerb the whole picture jumps: what was the car stays it, up to a point, and is found again after it was lost.
#[test]
fn the_cars_mark_is_kept_while_the_car_jumps() {
    let Some(mut card) = Marks::new() else { return };
    let car = Parts::car(W / 2);
    for (went, found) in [(20.0, false), (0.0, true), (20.0, true), (23.0, true), (30.0, false), (20.0, false), (2.0, true)] {
        assert_eq!(car_found(&mut card, &car, |_, _| went), found, "{went}");
    }

    // A frame without a stencil cannot supply a mark. Its successor must not
    // inherit the last good car just because the mask size is unchanged.
    let size = [W as u32, H as u32];
    card.card.run(|list| {
        let from = crate::fgcar::mask::Inputs {
            depth: &card.vectors, vectors: &card.vectors, render: size, vectors_size: size, vectors_scale: [1.0; 2],
            depth_inverted: true, reset: false, shadow: true, fov: 2.0 * HALF_FOV,
        };
        assert!(card.mask.record(list, &from).is_err());
    });
    assert!(!car_found(&mut card, &car, |_, _| 20.0), "a stale mark followed the car across a missing frame");
}

#[test]
fn a_proxy_frame_breaks_the_car_history_between_manual_frames() {
    let Some(mut card) = Marks::new() else { return };
    let car = Parts::car(W / 2);
    assert!(car_found(&mut card, &car, |_, _| 0.0));
    assert_eq!(card.mask.history(), (true, Some(2.0 * HALF_FOV)));
    let mark = card.mask.last().as_raw();

    // The proxy submits its frame without recording a mask or taking a table.
    card.mask.finish_frame(None);
    assert_eq!(card.mask.history(), (false, None));
    assert_eq!(card.mask.last().as_raw(), mark, "a skipped mask keeps the texture and its slot");
    assert!(!car_found(&mut card, &car, |_, _| 20.0), "the old mark crossed the proxy frame");

    // Without a gap the same jump keeps the car.
    assert!(car_found(&mut card, &car, |_, _| 0.0));
    assert!(car_found(&mut card, &car, |_, _| 20.0));
}

/// The ground alone, as near at the bottom as the feet of a runner.
fn ground() -> Parts {
    let mut parts = Parts::none();
    for v in H / 2..H {
        let near = 0.02 * (v - H / 2) as f32 / 620.0;
        parts.near[v * W..(v + 1) * W].fill(near.max(0.001));
    }
    parts
}

/// Someone who runs in front of the camera: their legs swing.
fn runner(what: u8) -> Parts {
    let mut parts = ground();
    parts.fill(W / 2 - 70..W / 2 + 70, 800..1200, what, 0.02);
    parts.fill(W / 2 - 60..W / 2 - 20, 1200..1330, what, 0.02);
    parts.fill(W / 2 + 20..W / 2 + 60, 1200..1330, what, 0.02);
    parts
}

/// The shadow's zone of the player on foot lies on the ground about them, and only while they run.
#[test]
fn the_shadow_of_the_player_on_foot_has_a_zone_while_the_ground_goes_by() {
    let size = [W as u32, H as u32];
    let zone = |v: f32| v > 0.25 * crate::fgcar::zone_unit(size) && v < 0.39 * crate::fgcar::zone_unit(size);
    let ground = (W / 2 + 300, 1340);
    let body = (W / 2, 1000);
    let on = |u: usize, v: usize| u.abs_diff(W / 2) < 70 && (800..1330).contains(&v);
    let swings = |u: usize, v: usize| on(u, v) && v >= 1200;
    for (name, what, runs, goes, found) in [
        ("runs", 0x41, 6.0, 48.0, true),
        ("stands", 0x41, 0.0, 0.0, false),
        ("is run past", 0x41, 40.0, 48.0, false),
        ("is no person", 0x40, 6.0, 48.0, false),
    ] {
        let Some(mut card) = Marks::new() else { return };
        let picture = runner(what);
        // (The legs go as fast as the ground.)
        let down = |u: usize, v: usize| if swings(u, v) { 48.0 } else if on(u, v) { runs } else { goes };
        let (marks, field) = card.moving(&picture, down);
        let at = |(u, v): (usize, usize)| v * W + u;
        assert_eq!(marks[at(body)], if found { 2 } else { 0 }, "{name}");
        assert_eq!(marks[at((W / 2 - 40, 1250))], if found { 2 } else { 0 }, "{name}: a leg");
        assert_eq!(zone(field[at(ground)][0]), found, "{name}: the ground beside the feet, {}", field[at(ground)][0]);
        // The body has none, nor what is far from it, and nothing is held as a car's body is.
        assert!([body, (W / 2 - 40, 1250), (100, 1340), (W / 2 + 300, 740)].iter().all(|&p| field[at(p)][0] == 0.0), "{name}");
        assert!(marks.iter().all(|&m| m != 1), "{name}");
    }
}

/// With the player's car there nobody is looked for, and in the frame after it nothing of a person is taken for the car.
#[test]
fn a_person_and_the_car_are_not_mistaken_for_each_other() {
    let Some(mut card) = Marks::new() else { return };
    // The same person is found without the car.
    for car in [false, true] {
        let mut picture = ground();
        picture.fill(W / 2 - 500..W / 2 - 420, 800..1200, 0x41, 0.02);
        if car {
            picture.fill(W / 2 - 350..W / 2 + 350, 1000..1160, 0x42, 0.02);
        }
        let (marks, _) = card.moving(&picture, |_, v| if v >= 1300 { 48.0 } else { 0.0 });
        assert_eq!([1, 2].map(|m| marks.contains(&m)), [car, !car]);
    }
    let on = |u: usize, v: usize| u.abs_diff(W / 2) < 70 && (800..1330).contains(&v);
    for frame in 0..2 {
        let (marks, field) = card.moving(&runner(0x41), |u, v| if on(u, v) { 6.0 } else { 48.0 });
        assert!(marks.contains(&2) && !marks.contains(&1));
        let unit = crate::fgcar::field_unit([W as u32, H as u32]);
        let [now, before] = field[1000 * W + W / 2];
        assert!(now <= 0.8 * unit);
        // The car of the frame before, and after that the person, whom nothing is held for.
        assert_eq!(before > 0.97 * unit, frame == 0);
        assert!(frame == 0 || before == 0.0, "{before}");
    }
}

/// Where a person was marked in the frame before no car was: one that moves as far as the road is not taken for the
/// player's there, and the field has nothing of a car in that frame, the strip under it included.
#[test]
fn a_person_of_the_frame_before_was_no_car() {
    let Some(mut card) = Marks::new() else { return };
    let on = |u: usize, v: usize| u.abs_diff(W / 2) < 70 && (800..1330).contains(&v);
    for (went, found) in [(20.0, false), (0.0, true)] {
        let (marks, _) = card.moving(&runner(0x41), |u, v| if on(u, v) { 6.0 } else { 48.0 });
        assert_eq!(marks[1080 * W + W / 2], 2);
        let (marks, field) = card.moving(&Parts::car(W / 2), |_, _| went);
        assert_eq!(marks.contains(&1), found, "{went}");
        // (The first pixels hold the zoom.)
        assert_eq!(field.iter().skip(16).position(|f| f[1] != 0.0), None, "{went}: something of the frame before");
    }
}

/// In a straight drive at a steady speed the depth and motion vectors of one frame are those of the frame before
/// it: a generator given the wrong frame's would show nothing wrong there.
#[test]
fn a_steady_drive_has_the_same_depth_and_vectors_in_every_frame() {
    let scene = Scene { step: 1.0, shadow: true, ..Default::default() };
    let (a, b) = (draw(scene, 0.0), draw(scene, 1.0));
    assert!(a.depth == b.depth && a.vectors == b.vectors);
    assert!(a.rgb != b.rgb, "the road moved");
}
