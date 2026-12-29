use super::*;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_STATE_COMMON,
    D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12CreateDevice,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_BC3_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_ADAPTER_FLAG_REMOTE, DXGI_ADAPTER_FLAG_SOFTWARE,
    DXGI_CREATE_FACTORY_FLAGS, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    IDXGIAdapter, IDXGIAdapter3, IDXGIFactory4,
};

const CHILD: &str = "LARP_TEST_TEXHEAP_BLOCK_MIB";
const NAME: &str = "texheap::pressure_test::mixed_stream_heap_sizes";

/// Compare bounded waves of real BC3 textures, with an explicit no-grow
/// attempt before the allocator's necessary growth fallback. The mixed stream
/// includes 64–256 pixel textures and 4096 pixel textures larger than 16 MiB.
/// No GPU work references these resources, so dropping them immediately is safe.
///
/// `cargo test -p larp-gpu --lib texheap::pressure_test::mixed_stream_heap_sizes -- --exact --ignored --nocapture`
#[test]
#[ignore = "requires a hardware D3D12 adapter with 1 GiB of local budget headroom"]
fn mixed_stream_heap_sizes() {
    let Some(block_mib) = std::env::var(CHILD)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    else {
        for block in [16, 32, 64] {
            let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    NAME,
                    "--ignored",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(CHILD, block.to_string())
                .output()
                .expect("child test process");
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            print!("{said}");
            assert!(out.status.success() && said.contains("1 passed;"), "{said}");
        }
        return;
    };
    assert!([16, 32, 64].contains(&block_mib));
    // SAFETY: all COM calls use live objects; the shim owns its allocator
    // for the child process, and each returned resource is released once.
    unsafe {
        let factory = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            .expect("DXGI factory");
        let mut selected: Option<(IDXGIAdapter, String)> = None;
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else {
                break;
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32 != 0
            {
                continue;
            }
            let end = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..end]);
            if selected.is_none() || name.contains("RTX 5070") {
                selected = Some((adapter.into(), name.clone()));
            }
            if name.contains("RTX 5070") {
                break;
            }
        }
        let Some((adapter, name)) = selected else {
            println!("skipped: no hardware adapter");
            return;
        };
        let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() else {
            println!("skipped: adapter has no video-memory budget");
            return;
        };
        let mut budget = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        if adapter3
            .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut budget)
            .is_err()
            || budget.Budget.saturating_sub(budget.CurrentUsage) < 1 << 30
        {
            println!("skipped: insufficient local budget headroom on {name}");
            return;
        }
        let mut device: Option<windows::Win32::Graphics::Direct3D12::ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).expect("hardware device");
        let device = device.expect("hardware device");
        let mut raw = std::ptr::null_mut();
        larp_d3d12ma_create(device.as_raw(), adapter.as_raw(), block_mib << 20, &mut raw)
            .ok()
            .expect("allocator");
        assert!(!raw.is_null());
        larp_d3d12ma_set_keep_empty(raw, 1);
        let mut live: Vec<(ID3D12Resource, u64, usize)> = Vec::new();
        let (mut peak_heap, mut peak_waste, mut growth_fallback, mut own, mut failed) =
            (0u64, 0u64, 0u64, 0u64, 0u64);
        let (mut create_time, mut release_time) =
            (std::time::Duration::ZERO, std::time::Duration::ZERO);
        let mut peak_live = 0u64;
        let mut boundary_size = 0;
        for wave in 0..4 {
            // Four waves reach roughly 280 MiB of live allocations. The
            // 4096² chain exceeds 16 MiB and exercises the own-heap path.
            for (index, side) in [64u64, 128, 256, 1024, 2048, 1024, 2048, 4096]
                .into_iter()
                .cycle()
                .take(48)
                .enumerate()
            {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: side,
                    Height: side as u32,
                    DepthOrArraySize: 1,
                    MipLevels: side.ilog2() as u16 + 1,
                    Format: DXGI_FORMAT_BC3_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    ..Default::default()
                };
                if side == 4096 {
                    boundary_size = device.GetResourceAllocationInfo(0, &[desc]).SizeInBytes;
                    assert!(
                        boundary_size > 16 << 20 && boundary_size <= 64 << 20,
                        "{boundary_size}"
                    );
                }
                let (mut tex, mut bytes, mut how, mut saved) = (std::ptr::null_mut(), 0, 0, 0);
                let start = std::time::Instant::now();
                let hr = larp_d3d12ma_texture(
                    raw,
                    device.as_raw(),
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON.0,
                    0,
                    &mut tex,
                    &mut bytes,
                    &mut how,
                    &mut saved,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                create_time += start.elapsed();
                if hr.is_err() || tex.is_null() {
                    failed += 1;
                    continue;
                }
                match how & 3 {
                    // The initial NEVER_ALLOCATE attempt did not fit;
                    // a subsequent allocation succeeded. This includes
                    // ordinary first allocations in an empty pool.
                    1 => growth_fallback += 1,
                    2 => own += 1,
                    _ => {}
                }
                live.push((ID3D12Resource::from_raw(tex), bytes, wave * 48 + index));
                let (mut all, mut taken) = (0, 0);
                larp_d3d12ma_bytes(raw, &mut all, &mut taken);
                peak_heap = peak_heap.max(all);
                peak_waste = peak_waste.max(all.saturating_sub(taken));
                peak_live = peak_live.max(live.iter().map(|(_, b, _)| *b).sum());
            }
            // Keep a rotating third of the previous wave, including larger
            // textures, so holes and surviving allocations coexist.
            let start = std::time::Instant::now();
            live.retain(|(_, _, id)| (id + wave) % 3 == 0 && *id / 48 + 2 > wave);
            release_time += start.elapsed();
            let (mut all, mut taken) = (0, 0);
            larp_d3d12ma_bytes(raw, &mut all, &mut taken);
            peak_heap = peak_heap.max(all);
            peak_waste = peak_waste.max(all.saturating_sub(taken));
            println!(
                "wave={wave} block_mib={block_mib} heap_bytes={all} taken_bytes={taken} waste_bytes={}",
                all.saturating_sub(taken)
            );
        }
        let start = std::time::Instant::now();
        drop(live);
        larp_d3d12ma_keep_empty(raw, 0, 0);
        release_time += start.elapsed();
        let (mut all, mut taken) = (0, 0);
        larp_d3d12ma_bytes(raw, &mut all, &mut taken);
        peak_heap = peak_heap.max(all);
        peak_waste = peak_waste.max(all.saturating_sub(taken));
        device
            .GetDeviceRemovedReason()
            .expect("device remains available");
        println!(
            "adapter={name} block_mib={block_mib} boundary_bytes={boundary_size} peak_heap_bytes={peak_heap} peak_unused_bytes={peak_waste} peak_live_bytes={peak_live} growth_fallback={growth_fallback} own={own} failed={failed} final_heap_bytes={all} final_taken_bytes={taken}"
        );
        println!(
            "block_mib={block_mib} create_ms={:.3} release_ms={:.3}",
            create_time.as_secs_f64() * 1000.0,
            release_time.as_secs_f64() * 1000.0
        );
        assert_eq!(failed, 0, "texture placement failures");
        assert_eq!(taken, 0, "all texture pieces released");
        if block_mib == 16 {
            assert!(own > 0, "large textures must use their own allocation");
        }
    }
}
