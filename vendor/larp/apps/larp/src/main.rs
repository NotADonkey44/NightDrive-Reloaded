//! `larp`: the command-line front end.
//!
//! Every command reads the user's own files and writes only to stdout or to
//! the user's cache directory (outside the repository).

/// `println!` and `eprintln!` for this crate, over `larp_core::out`: the
/// standard ones panic when the write fails (a closed pipe, a full disk),
/// which from a hook the title calls ends the game. Defined before the
/// modules, so every one of them says its lines through these. (Tests
/// keep the standard ones, whose lines the test harness captures.)
#[cfg(not(test))]
macro_rules! println {
    ($($line:tt)*) => {
        ::larp_core::out::stdout(format_args!($($line)*))
    };
}
// (In some builds only the tests say a line to the standard error.)
#[cfg(not(test))]
#[allow(unused_macros)]
macro_rules! eprintln {
    ($($line:tt)*) => {
        ::larp_core::out::stderr(format_args!($($line)*))
    };
}

mod advisor;
mod agility;
mod benchsave;
mod census;
mod check_files;
mod constant_room;
mod copyback;
// Only in a Windows MSVC build with AVX. The ordinary build runs on any x86-64 processor; one
// for x86-64-v2, or with single features but no AVX, has no check.
#[cfg(all(target_os = "windows", target_env = "msvc", target_arch = "x86_64", any(test, target_feature = "avx")))]
mod cpu_guard;
mod doctor;
mod fast_defaults;
mod fgtools;
mod gpu_report;
mod header;
mod heap_events;
mod hooks;
mod lamp_reach;
mod letterbox;
mod host_name;
mod hud_virtual;
mod inspect;
mod mips;
mod level_hold;
mod mods;
#[cfg(windows)]
mod nvprofile;
mod object_room;
mod own_log;
mod phone_exposure;
mod pieces;
mod recommend;
mod instance_room;
mod record_room;
mod run;
mod safe_mode;
mod saves;
mod shader;
mod shadow_drawing;
mod job_wake;
mod stale_job;
mod startup_report;
mod subrender;
mod sunshadow;
mod table_locks;
#[cfg(windows)]
mod tdr_cmd;
mod texture_room;
mod translate;
mod wait_events;
mod ziplogs;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};

const BUILT_SHADER_REPLACEMENTS: &str =
    include_str!(concat!(env!("OUT_DIR"), "/shader-replacements.txt"));

fn open_shader_replacements() -> Result<()> {
    larp_gpu::shader_replace::open(BUILT_SHADER_REPLACEMENTS).map_err(anyhow::Error::msg)
}

// The options' numbers are the crate's own; the statistics below are laid out
// by hand, against `mimalloc/include/mimalloc-stats.h` of libmimalloc-sys 3.7.3
// (another version does not build: see the check on `MI_STAT_VERSION`).
use mimalloc::sys::{
    mi_option_arena_purge_immediate_size as MI_OPTION_ARENA_PURGE_IMMEDIATE_SIZE,
    mi_option_arena_purge_mult as MI_OPTION_ARENA_PURGE_MULT,
    mi_option_page_commit_on_demand as MI_OPTION_PAGE_COMMIT_ON_DEMAND, mi_option_purge_delay as MI_OPTION_PURGE_DELAY,
    mi_option_remap_threshold as MI_OPTION_REMAP_THRESHOLD, mi_option_set_default,
};
const PURGE_DELAY_MS: std::ffi::c_long = 200;
/// What mimalloc is told before its first allocation. The first two are ours.
/// The others hold what 3.3.2 did, which our memory figures were taken with:
/// freed memory goes back [`PURGE_DELAY_MS`] later (3.7.3 waits four times as
/// long, and not at all for 32 MiB and more; that size is in KiB), and a block
/// of 32 MiB and more grows as any other (3.7.3 moves it to a reservation
/// twice its size).
const MIMALLOC_DEFAULTS: [(std::ffi::c_int, std::ffi::c_long); 5] = [
    (MI_OPTION_PURGE_DELAY, PURGE_DELAY_MS),
    (MI_OPTION_PAGE_COMMIT_ON_DEMAND, 1),
    (MI_OPTION_ARENA_PURGE_MULT, 1),
    (MI_OPTION_ARENA_PURGE_IMMEDIATE_SIZE, std::ffi::c_long::MAX),
    (MI_OPTION_REMAP_THRESHOLD, 0),
];
const MI_STAT_VERSION: usize = 7;
const _: () = assert!(mimalloc::sys::MI_STAT_VERSION as usize == MI_STAT_VERSION);
const MI_BIN_HUGE: usize = 73;
const MI_CBIN_COUNT: usize = 6;

#[repr(transparent)]
#[derive(Clone, Copy)]
struct MiSubprocId(*mut std::ffi::c_void);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MiStatCount {
    total: i64,
    peak: i64,
    current: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MiStatCounter {
    total: i64,
}

/// Exact `mi_stats_t` layout from bundled `mimalloc/include/mimalloc-stats.h`
/// (`MI_STAT_VERSION = 7`). mimalloc checks `size == sizeof(mi_stats_t)` and
/// `version == MI_STAT_VERSION` before copying, returning `false` on any ABI mismatch.
#[repr(C)]
struct MiStats {
    size: usize,
    version: usize,
    pages: MiStatCount,
    reserved: MiStatCount,
    committed: MiStatCount,
    _rest_fields: [u8; 584],
    _stat_reserved: [MiStatCount; 4],
    _stat_counter_reserved: [MiStatCounter; 4],
    _malloc_bins: [MiStatCount; MI_BIN_HUGE + 1],
    _page_bins: [MiStatCount; MI_BIN_HUGE + 1],
    _chunk_bins: [MiStatCount; MI_CBIN_COUNT],
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<MiStats>() == 4496);
    assert!(std::mem::offset_of!(MiStats, reserved) == 40);
    assert!(std::mem::offset_of!(MiStats, committed) == 64);
};

unsafe extern "C" {
    fn mi_subproc_main() -> MiSubprocId;
    fn mi_subproc_stats_get_exclusive(subproc_id: MiSubprocId, stats: *mut MiStats) -> bool;
}

/// Reads mimalloc's subprocess-level committed and reserved bytes with a single
/// lock-free copy (`mi_subproc_stats_get_exclusive`, ~1 us, no heap walk).
pub(crate) fn mimalloc_commit() -> Option<larp_gpu::AllocatorCommit> {
    ensure_mimalloc_tuned();
    // SAFETY: `MiStats` is plain POD data where all-zero is valid; `size` and
    // `version` are set before calling mimalloc, which validates both.
    let mut stats: MiStats = unsafe { std::mem::zeroed() };
    stats.size = size_of::<MiStats>();
    stats.version = MI_STAT_VERSION;
    // SAFETY: `mi_subproc_main()` returns the main subprocess id and `stats` is
    // a writable, properly sized `MiStats` on this stack.
    let ok = unsafe { mi_subproc_stats_get_exclusive(mi_subproc_main(), &mut stats) };
    if !ok {
        return None;
    }
    Some(larp_gpu::AllocatorCommit {
        committed: stats.committed.current.max(0) as u64,
        reserved: stats.reserved.current.max(0) as u64,
    })
}

static MIMALLOC_TUNED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[inline]
fn ensure_mimalloc_tuned() {
    if MIMALLOC_TUNED.load(std::sync::atomic::Ordering::Acquire) == 2 {
        return;
    }
    init_mimalloc_tuning();
}

#[cold]
fn init_mimalloc_tuning() {
    use std::sync::atomic::Ordering::{Acquire, AcqRel, Release};
    if MIMALLOC_TUNED.compare_exchange(0, 1, AcqRel, Acquire).is_ok() {
        // SAFETY: `mi_option_set_default` does not allocate and preserves explicit `MIMALLOC_*` env overrides.
        unsafe {
            for (option, value) in MIMALLOC_DEFAULTS {
                mi_option_set_default(option, value);
            }
        }
        MIMALLOC_TUNED.store(2, Release);
    } else {
        while MIMALLOC_TUNED.load(Acquire) != 2 {
            std::hint::spin_loop();
        }
    }
}

struct TunedMiMalloc;

// SAFETY: `ensure_mimalloc_tuned` completes before delegating to `mimalloc::MiMalloc`, whose `GlobalAlloc` contract is preserved.
unsafe impl std::alloc::GlobalAlloc for TunedMiMalloc {
    #[inline]
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        ensure_mimalloc_tuned();
        unsafe { mimalloc::MiMalloc.alloc(layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        ensure_mimalloc_tuned();
        unsafe { mimalloc::MiMalloc.alloc_zeroed(layout) }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { mimalloc::MiMalloc.dealloc(ptr, layout) }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        ensure_mimalloc_tuned();
        unsafe { mimalloc::MiMalloc.realloc(ptr, layout, new_size) }
    }
}

/// The process's allocator: mimalloc v3 (3.7.3, as the `mimalloc` crate
/// bundles it with its default features; 3.3.0 to 3.3.2 crash in a thread that
/// is given the address of one that ended before `main`), whose per-thread
/// heaps keep the translation workers and the recording threads from queueing
/// on the system heap's locks. It replaces no `malloc`: only what goes through
/// Rust's global allocator comes from mimalloc (ours, and the blocks
/// `XMemAllocDefault` takes with `std::alloc::alloc`), while the title's
/// CRT `malloc`, `XMemVirtualAlloc`, the graphics runtime and the driver
/// keep the system's heaps and `VirtualAlloc`, and no block is freed by an
/// allocator other than its own. Its memory comes from `VirtualAlloc` with
/// no fixed address, only a hint from 2 TiB up that falls back to an
/// address the OS picks when that range is taken, so its blocks normally
/// lie above 2^40 as the system heap's do: the same exposure, not a
/// guarantee. `TunedMiMalloc` sets [`MIMALLOC_DEFAULTS`], among them
/// `MI_OPTION_PURGE_DELAY = 200` ms and `MI_OPTION_PAGE_COMMIT_ON_DEMAND = 1`,
/// before the first allocation (while preserving explicit `MIMALLOC_*`
/// environment overrides).
#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static HEAP: TunedMiMalloc = TunedMiMalloc;

/// With deep checks enabled, counting starts with the first allocation through
/// mimalloc (`larp_gpu` `copystat`'s memory lines). Only this binary's own
/// `diagnostics` feature selects it: other binaries and the tests, and a
/// build that turns on just `larp-gpu/diagnostics` (feature unification
/// included), leave their allocator uncounted and those counters at zero.
#[cfg(feature = "diagnostics")]
#[global_allocator]
static HEAP: larp_gpu::Counting<TunedMiMalloc> = larp_gpu::Counting(TunedMiMalloc);

#[derive(Parser)]
#[command(
    name = "larp",
    version,
    about = "Run an Xbox Series title natively on Windows"
)]
struct Cli {
    /// Display language (e.g. en, de, fr, es, pl, pt-BR, ru, tr, zh-CN, zh-TW, auto).
    #[arg(long, global = true, value_name = "TAG")]
    lang: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, ValueEnum)]
enum BenchRoute {
    Downtown,
}

#[derive(Subcommand)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        /// List every imported function.
        #[arg(long)]
        imports: bool,
        /// List every exported function.
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths and
    /// show which ones our runtime covers. Defaults to the game directory
    /// (`LARP_GAME_DIR`).
    Census {
        paths: Vec<PathBuf>,
        /// Do not count host pass-through as covered.
        #[arg(long)]
        strict: bool,
        /// List every missing `dll!function`, most used first.
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        /// List every export, not just per-DLL counts.
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories (also inside engine
    /// archives, if uncompressed) and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        /// Print one line per container found.
        #[arg(long)]
        verbose: bool,
        /// Also list the decoded native instructions (implies --verbose).
        #[arg(long)]
        disasm: bool,
    },
    /// Run every shader found (containers, SGD5 files) through the
    /// translator and report what it cannot handle yet.
    Translate {
        paths: Vec<PathBuf>,
        /// Check emitted DXIL with dxil.dll's validator (`LARP_DXIL`,
        /// else the newest Windows SDK's).
        #[arg(long)]
        validate: bool,
        /// Also create a host D3D12 pipeline for each emitted shader.
        #[arg(long)]
        pipelines: bool,
        /// Print one line per program and outcome.
        #[arg(long)]
        list: bool,
        /// Worker threads (default: every logical core).
        #[arg(long)]
        jobs: Option<std::num::NonZeroUsize>,
    },
    /// Prepare local shader translations in the gameplay shader cache.
    PrepareShaders {
        /// Search only these explicit files and directories.
        #[arg(required = true, num_args = 1..)]
        paths: Vec<PathBuf>,
        /// Discover and report candidates without writing any cache entries.
        #[arg(long)]
        dry_run: bool,
        /// Title manifest directory; required for a cache-writing run.
        #[arg(long, required_unless_present = "dry_run")]
        title: Option<PathBuf>,
        /// Match a gameplay --console override; otherwise use the title setting.
        #[arg(long, value_enum)]
        console: Option<Console>,
    },
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        /// What unimplemented imports do when called.
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        /// Disable host pass-through (everything must be implemented by us).
        #[arg(long)]
        strict: bool,
        /// Actually start the title. Without it, stop after binding.
        #[arg(long)]
        execute: bool,
        /// The console model the title sees (device type, memory). Without
        /// it, the one chosen in the settings menu, else Series X.
        #[arg(long, value_enum)]
        console: Option<Console>,
        /// The title's budget for streamed memory (texture levels and
        /// geometry) in MB, in place of the one it sets for the console it
        /// sees: for a card with less memory than that console. Lower
        /// only; the title drops levels to fit.
        #[arg(long, value_name = "MB", value_parser = parse_budget_mb)]
        stream_budget: Option<u64>,
        /// The budget of the card's memory the layer goes by, in MB, in
        /// place of the system's where it is lower: for a card other
        /// programs share, or to run as a smaller card.
        #[arg(long, value_name = "MB", value_parser = parse_budget_mb)]
        card_budget: Option<u64>,
        /// Crash recovery: no mods, no MFG Unlocker, no frame generation,
        /// windowed, a separate pipeline cache, and conservative budgets.
        /// Also `LARP_SAFE_MODE=1`.
        #[arg(long)]
        safe: bool,
        /// `--safe` and no upscaler and no replacement shaders. Also
        /// `LARP_SAFE_STRICT=1`.
        #[arg(long)]
        safe_strict: bool,
        /// Run the built-in benchmark route on an isolated copy of the save
        /// (requires `--execute`).
        #[arg(long, value_enum, value_name = "ROUTE")]
        bench_route: Option<BenchRoute>,
        /// Arguments for the title, after `--` (it reads the whole command
        /// line; a title that relaunches itself passes some).
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Show the paths the environment gives (`LARP_GAME_DIR`,
    /// `LARP_CACHE_DIR`, `LARP_DATA_DIR`), resolved without creating
    /// directories.
    Config {
        /// Print only this resolved path, alone on one line, for scripts.
        #[arg(long, value_enum, value_name = "KEY")]
        get: Option<ConfigKey>,
    },
    /// Show the settings that work best on this PC (card, memory, processor,
    /// display) beside what is set now, each with its reason. Changes nothing
    /// unless `--apply` is given.
    Recommend {
        /// The title's executable or folder (default: `LARP_GAME_DIR`).
        exe: Option<PathBuf>,
        /// Write the recommended lines to `settings.ini` and the menu's file.
        #[arg(long)]
        apply: bool,
    },
    /// Look for damaged .rpf files in the game folder: missing, cut off or
    /// partly zeros after an interrupted copy. Changes nothing and does not
    /// start the game. Exits 1 when a file has a problem, 2 when the folder
    /// could not be checked.
    CheckFiles {
        /// The game folder (default: `LARP_GAME_DIR`, else game-dir.txt).
        folder: Option<PathBuf>,
        /// Read every byte instead of samples; takes minutes.
        #[arg(long)]
        full: bool,
    },
    /// Check that larp.exe can resolve its replacement shader folder.
    /// Supports packaged bin/ and Cargo target/ layouts; prints PASS/WARN/FAIL with fixes.
    Doctor {
        /// Print the checks as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Bundle the latest logs and settings into a ZIP. Review it for personal information before sharing.
    ZipLogs {
        /// The active play log when the launcher writes it outside the package.
        #[arg(long)]
        play_log: Option<PathBuf>,
    },
    /// Report startup timings from the latest play.log without starting the game.
    StartupReport {
        /// Use a specific log instead of looking in the usual logs folders.
        #[arg(long, value_name = "FILE")]
        log: Option<PathBuf>,
    },
    /// Print a hardware and capability report for support issues.
    GpuReport {
        /// Print one JSON object instead of Markdown.
        #[arg(long)]
        json: bool,
        /// Write the report to this file instead of stdout.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Show or set Windows' GPU timeout (`TdrDelay`, `TdrDdiDelay`) so slow
    /// frames are not reset as a hung GPU. Setting needs Administrator and a
    /// restart of Windows.
    #[cfg(windows)]
    Tdr {
        /// Seconds the GPU may take before Windows resets it (5 to 60). Only
        /// raises: a value already at or above it is kept.
        #[arg(long, value_name = "SECONDS")]
        delay: Option<u32>,
        /// Delete both values, back to Windows' defaults.
        #[arg(long, conflicts_with = "delay")]
        reset: bool,
    },
    /// Find, check and back up the game's save folders without starting it.
    Saves {
        #[command(subcommand)]
        command: saves::SavesCommand,
    },
    /// Inspect or configure NVIDIA's driver profile for larp: shader heap
    /// (`0x001ABC0F`), isolated DXCache directory (`0x00199FFF`), and shader
    /// disk-cache size cap (`0x00AC8497`).
    #[cfg(windows)]
    NvProfile {
        /// Set the shader heap to 1024 or 2048 MiB (requires Administrator).
        #[arg(long, value_name = "MB")]
        mb: Option<u32>,
        /// Isolate NVIDIA's DXCache (`0x00199FFF`) into `<cache_dir>/nv-dxcache` (requires Administrator).
        #[arg(long, conflicts_with = "dxcache_dir")]
        isolate_dxcache: bool,
        /// Isolate NVIDIA's DXCache (`0x00199FFF`) into a specific local directory (requires Administrator).
        #[arg(long, value_name = "DIR", conflicts_with = "isolate_dxcache")]
        dxcache_dir: Option<PathBuf>,
        /// Set per-profile NVIDIA shader disk-cache cap (`0x00AC8497`): 4096..=1048576 MiB or `unlimited` (requires Administrator).
        #[arg(long, value_name = "MB|unlimited", value_parser = nvprofile::parse_dxcache_mb)]
        dxcache_mb: Option<u32>,
        /// Also apply settings to an existing non-LARP NVIDIA profile if an executable already belongs to one.
        #[arg(long)]
        allow_existing_profile: bool,
        /// Remove the "Larp (shader heap)" profile (requires Administrator).
        #[arg(long, conflicts_with_all = ["mb", "isolate_dxcache", "dxcache_dir", "dxcache_mb", "allow_existing_profile", "exes"])]
        remove: bool,
        /// Extra executables to check by name or full path; write options install by basename.
        #[arg(long = "exe", value_name = "EXE")]
        exes: Vec<String>,
    },
    /// Hidden: started by a crashing larp to write its memory dump from
    /// outside it (`larp_loader::crash_dump_helper`, which reads the words).
    #[cfg(windows)]
    #[command(hide = true)]
    CrashDump {
        #[arg(num_args = 0.., allow_hyphen_values = true)]
        words: Vec<std::ffi::OsString>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Console {
    SeriesX,
    SeriesS,
}

const MAX_BUDGET_MB: u64 = 1_048_576;

// The packaged launcher starts bin/larp.exe. Linux can also use the
// cross build under target/x86_64-pc-windows-msvc/<profile>.
fn options_path(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    let root = if bin.file_name()?.to_str()?.eq_ignore_ascii_case("bin") {
        bin.parent()?
    } else {
        let triple = bin.parent()?;
        if triple.file_name()? != "x86_64-pc-windows-msvc" || triple.parent()?.file_name()? != "target" {
            return None;
        }
        triple.parent()?.parent()?
    };
    Some(root.join("options.ini"))
}

// Both start scripts already use these defaults without a file. Give the
// player an editable copy, even when another budget won on the command line.
fn create_options(path: &Path) -> std::io::Result<()> {
    use std::io::{ErrorKind, Write};

    if path.try_exists()? {
        return Ok(());
    }
    let defaults = match std::fs::read(path.with_file_name("options.example.ini")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()), // Source tree or older package.
        Err(e) => return Err(e),
    };
    // The launcher or another start may have created it since the check.
    match std::fs::File::create_new(path) {
        Ok(mut file) => file.write_all(&defaults),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

// Match the launcher's INI reader. A later default cancels an earlier
// number and leaves the F10 choice in force.
fn options_card_budget(text: &str) -> Option<u64> {
    let value = text.trim_start_matches('\u{feff}').lines().rev().find_map(|line| {
        let (key, value) = line.split([';', '#']).next()?.split_once('=')?;
        key.trim().eq_ignore_ascii_case("card_budget").then(|| value.trim())
    })?;
    let value = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\''))
        .unwrap_or_else(|| larp_core::switch::unquoted(value));
    parse_budget_mb(value.trim()).ok()
}

fn parse_budget_mb(value: &str) -> Result<u64, String> {
    let mb = value
        .parse::<u64>()
        .map_err(|_| format!("budget must be a positive integer in MB (1..={MAX_BUDGET_MB})"))?;
    if (1..=MAX_BUDGET_MB).contains(&mb) {
        Ok(mb)
    } else {
        Err(format!(
            "budget must be a positive integer in MB (1..={MAX_BUDGET_MB})"
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RelaunchState {
    Ready,
    Abort { disabled_zone_trace: bool },
}

fn prepare_relaunch(
    is_run: bool,
    wait_previous: impl FnOnce() -> bool,
    disable_zone_trace: impl FnOnce() -> bool,
) -> RelaunchState {
    if !is_run || wait_previous() {
        return RelaunchState::Ready;
    }
    let disabled_zone_trace = disable_zone_trace();
    RelaunchState::Abort {
        disabled_zone_trace,
    }
}

fn require_relaunch_ready(state: RelaunchState) -> Result<()> {
    match state {
        RelaunchState::Ready => Ok(()),
        RelaunchState::Abort {
            disabled_zone_trace,
        } => {
            let message = if disabled_zone_trace {
                "relaunch predecessor exit was not confirmed; refusing to start to protect shared caches (LARP_ZONE_TRACE disabled)"
            } else {
                "relaunch predecessor exit was not confirmed; refusing to start to protect shared caches"
            };
            Err(anyhow::anyhow!("{}", message))
        }
    }
}

fn main() -> Result<()> {
    // Night Drive's offline shader recovery, before clap: it is not a
    // `Command` variant and needs no CLI parse, logging, or title state.
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "nightdrive-resolve-recipes") {
        anyhow::ensure!(args.len() == 5, "expected game folder, shader references and output file");
        return shader::nightdrive_resolve(args[2].as_os_str().as_ref(), args[3].as_os_str().as_ref(), args[4].as_os_str().as_ref());
    }
    let cli = Cli::parse();
    if let Command::PrepareShaders { paths, dry_run: true, .. } = &cli.command {
        return translate::discover_preparable_shaders(paths);
    }
    // Only reads files: no log, no Direct3D 12 choice.
    if let Command::CheckFiles { folder, full } = cli.command {
        std::process::exit(check_files::run(folder, full));
    }
    // The crash dump's helper loads nothing else: no log, no Direct3D 12
    // choice, no profiler wait. The crashed process waits for its exit code.
    #[cfg(windows)]
    if let Command::CrashDump { words } = &cli.command {
        std::process::exit(larp_loader::crash_dump_helper(words));
    }
    let is_run = matches!(cli.command, Command::Run { .. });
    if matches!(
        cli.command,
        Command::Run {
            execute: false,
            bench_route: Some(_),
            ..
        }
    ) {
        anyhow::bail!("--bench-route requires --execute");
    }
    let bench_route_cli = matches!(
        cli.command,
        Command::Run {
            bench_route: Some(BenchRoute::Downtown),
            ..
        }
    );
    if bench_route_cli {
        larp_hle::benchroute::request_cli_downtown();
    }
    let bench_route_active = bench_route_cli
        || (is_run
            && larp_hle::benchroute::env_requests_supported_route(
                std::env::var_os("LARP_BENCH_ROUTE").as_deref(),
            ));
    // Before anything can make a window or ask for a key.
    let input_method = is_run.then(larp_hle::input_method::settle);
    // Wait for any relaunched predecessor before `own_log::keep()` or trace/log
    // startup so the child cannot race on `logs\play.log` or truncate a shared
    // `LARP_ZONE_TRACE` file; if exit is not confirmed, drop `LARP_ZONE_TRACE`.
    let relaunch_state = prepare_relaunch(
        is_run,
        larp_hle::modules::lifecycle::wait_for_previous,
        || {
            let had_trace = std::env::var_os("LARP_ZONE_TRACE").is_some();
            // SAFETY: single-threaded startup before logging, Tracy, or title threads read the env.
            unsafe { std::env::remove_var("LARP_ZONE_TRACE") };
            had_trace
        },
    );
    // An unconfirmed handoff must not proceed into shared cache initialization.
    require_relaunch_ready(relaunch_state)?;
    // Read first (it loads no Direct3D 12): a run started by itself (as Steam
    // starts it), with no launcher to keep the log, keeps it in the package's
    // logs\play.log as the launchers do, from its first line on.
    if is_run {
        own_log::keep();
    }
    agility::choose();
    larp_core::logging::init_with_bench_route(bench_route_active);
    if let Some(settled) = input_method {
        settled.log();
    }
    #[cfg(feature = "diagnostics")]
    let _trace = {
        struct Flush;
        impl Drop for Flush {
            fn drop(&mut self) {
                larp_tracy::flush();
            }
        }
        Flush
    };
    larp_tracy::thread_name("larp-main");
    larp_tracy::wait_for_profiler();
    larp_core::i18n::initialize(cli.lang.as_deref());
    match cli.command {
        Command::Inspect {
            file,
            imports,
            exports,
        } => inspect::run(&file, imports, exports),
        Command::Census {
            paths,
            strict,
            missing,
        } => census::run(paths, strict, missing),
        Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
        Command::ShaderInfo {
            paths,
            verbose,
            disasm,
        } => shader::run(paths, verbose || disasm, disasm),
        Command::Translate {
            paths,
            validate,
            pipelines,
            list,
            jobs,
        } => {
            // `LARP_VIEW_LIMIT=<null slot>`: translate as on a host whose view heap is capped
            // there, with the end of the title's slots that follows from it.
            if let Some(n) = view_limit_from_env(std::env::var("LARP_VIEW_LIMIT").ok().as_deref()) {
                larp_hle::translate_as_host(n);
            }
            translate::run(paths, validate, pipelines, list, jobs.map(std::num::NonZeroUsize::get))
        }
        Command::PrepareShaders { paths, title, console, .. } => {
            fast_defaults::apply(fast_defaults::Part::All);
            let title = title.context("pass --title with the directory containing MicrosoftGame.config")?;
            translate::prepare_shaders(&paths, &title, console)
        }
        Command::Run {
            exe,
            unimplemented,
            strict,
            execute,
            console,
            stream_budget,
            card_budget,
            safe,
            safe_strict,
            bench_route,
            title_args,
        } => {
            // The log's first lines: which larp this is and what it runs on.
            header::print(&run_options(unimplemented, strict, execute, console, stream_budget, card_budget, bench_route, title_args.len()));
            // Safe Mode first: its environment overrides must be in place
            // before the settings menu's choices (which read and write the
            // environment), the advisor, the mods, or the title. Budgets
            // and a console given on the command line are kept; the plan
            // carries the values in effect either way.
            //
            // The crash marker from an unclean previous run is checked here,
            // under a sidecar lock taken without waiting and held for this
            // whole run. A matching marker asks the player before the title
            // starts; the old marker remains until the choice is resolved. A
            // marker from another build or a truncated/corrupt one does not
            // prompt. If another live run holds the lock, this start skips
            // recovery: no prompt, and no marker written or removed.
            let cache_dir = larp_core::Config::load()?.effective_cache_dir().to_path_buf();
            // Night Drive's background pipeline preparation (`LARP_NIGHTDRIVE_BACKGROUND_PREP`)
            // is not a play: it neither reads nor arms the Play crash marker, so a preparation
            // job that exits from a worker cannot consume the recovery the next play should get.
            let marker = safe_mode::CrashMarker::for_execution(
                &cache_dir, &exe, execute, larp_core::switch::background_preparation(),
            );
            let last_run = marker
                .as_ref()
                .map_or(safe_mode::LastRun::Ended, safe_mode::CrashMarker::previous);
            let marker_asked = last_run.crashed();
            let (env_safe, env_strict) = safe_mode::from_env();
            // `LARP_SAFE_MODE=0` refuses the automatic recovery prompt; explicit
            // command-line and environment requests for Safe Mode still apply.
            let auto_refused = safe_mode::refuses_auto_from_env();
            let explicit_safe = safe || safe_strict || env_safe || env_strict;
            // The choice is offered at most once, and only for an incident
            // that neither of those has already decided. What became of it
            // goes to the log, whether or not a dialog was shown.
            let recovery = safe_mode::Recovery::decide(
                marker_asked,
                auto_refused,
                explicit_safe,
                safe_mode::prompt_recovery,
            );
            recovery.log();
            let previous_crash = recovery.safe_mode();
            // The performance options and this run's marker go by what the last
            // run did, not by the answer: a normal start after a crash is a
            // start after a crash all the same.
            let last_run = last_run.counted(auto_refused);
            let marker = marker.map(|marker| marker.after(last_run.crashed()));
            // Keep the old marker while the choice is on screen. Once it is
            // resolved, this run's marker replaces it in one step, still under
            // the lock, so no other launch can write a record in between. It is
            // armed before the mods load: a crash while loading them offers
            // the choice (and Safe Mode, which loads none) on the next start.
            //
            // Armed only for an executing run; `run` returning (Ok or Err)
            // is a clean exit, so the marker goes. A killed process leaves
            // it for the next start. An orderly title close ends the process
            // through `TerminateProcess`, which skips the cleanup after `run`
            // returns, so the clear is also registered to run when the
            // shutdown begins: a normal window close must not offer the
            // recovery choice on the next launch.
            if let Some(marker) = &marker {
                marker.arm_for_run();
            }
            let safe_mode::Requests {
                safe_requested,
                strict_requested,
                safe_asked,
            } = safe_mode::requests(safe, safe_strict, env_safe, env_strict, previous_crash);
            let (console, stream_budget, card_budget) = if safe_requested {
                let mut plan = safe_mode::plan(
                    safe_requested,
                    strict_requested,
                    &cache_dir,
                    safe_mode::Given { console, stream_budget, card_budget },
                )
                .with_rt_positions(std::env::var("LARP_RT_POSITIONS_MB").ok().as_deref());
                if previous_crash {
                    plan = plan.from_previous_crash(safe_asked);
                }
                let optiscaler = fgtools::found()
                    .optiscaler
                    .as_ref()
                    .and_then(|(dll, ini)| safe_mode::OptiScalerBeside::of(dll, ini.as_ref()));
                plan = plan.with_optiscaler(optiscaler);
                safe_mode::apply(&plan);
                (plan.console, plan.stream_budget, plan.card_budget)
            } else {
                (console, stream_budget, card_budget)
            };
            fast_defaults::apply(fast_defaults::Part::of(last_run, safe_asked));
            // Save the real executable path, then apply the mod alias before
            // querying the driver. Loading `nvapi64.dll` can pull in a
            // `winmm.dll` proxy beside larp.exe as its own dependency.
            // A proxy or mod reads the process' name once, in its
            // `DllMain`, so `LARP_HOST_NAME` (see `host_name::apply`) has to
            // be in place by then, or a patch gated on that name stays off.
            #[cfg(windows)]
            let own = nvprofile::own_path();
            #[cfg(windows)]
            let own_exe = own
                .as_ref()
                .ok()
                .map(std::path::PathBuf::from)
                .or_else(|| std::env::current_exe().ok());
            #[cfg(not(windows))]
            let own_exe: Option<std::path::PathBuf> = None;
            if execute {
                let marker = marker.clone();
                larp_gpu::dlssfg::configure_xefg(
                    own_exe.as_deref(),
                    safe_requested,
                    marker.as_ref().is_some_and(safe_mode::CrashMarker::previous_xefg),
                    move || marker.as_ref().is_some_and(safe_mode::CrashMarker::mark_xefg),
                    |file| header::hash_reader(file),
                );
            }
            // Before a mod can change the executable name. CLI and recovery
            // budgets win. The small-card profile still decides in menu_choices.
            let options = std::env::current_exe().ok().as_deref().and_then(options_path);
            if execute
                && let Some(path) = &options
                && let Err(error) = create_options(path)
            {
                tracing::warn!(
                    "options: could not create options.ini ({error}). Check the folder permissions or \
                     copy options.example.ini to options.ini if missing (said once)"
                );
            }
            let card_budget = card_budget.or_else(|| {
                let mb = options_card_budget(&std::fs::read_to_string(options?).ok()?)?;
                larp_hle::settings::set_options_card_budget(mb);
                Some(mb)
            });
            let host = execute.then(host_name::apply);
            #[cfg(windows)]
            let read = nvprofile::startup_heap(own);
            #[cfg(not(windows))]
            let read: Option<larp_hle::settings::HeapRead> = None;
            larp_hle::settings::shader_heap_is(read.clone(), own_exe.as_deref());
            // The start options chosen in the settings menu, where the
            // environment and the command line leave them.
            let (stream_budget, card_budget) = run::menu_choices(&exe, stream_budget, card_budget);
            if let Some(host) = host {
                advisor::check(read.as_ref(), own_exe.as_deref());
                mods::load_all(host);
            }
            #[cfg(feature = "diagnostics")]
            larp_hle::modules::lifecycle::on_orderly_shutdown(Box::new(larp_tracy::flush));
            #[cfg(larp_pgo_generate)]
            if execute {
                larp_hle::modules::lifecycle::on_orderly_shutdown(Box::new(|| {
                    unsafe extern "C" {
                        fn __llvm_profile_write_file() -> i32;
                    }
                    // SAFETY: build.rs emits this cfg only if Cargo passes
                    // -Cprofile-generate, which links this LLVM runtime symbol.
                    let status = unsafe { __llvm_profile_write_file() };
                    if status != 0 {
                        tracing::warn!(status, "PGO: could not write the training profile");
                    }
                }));
            }
            if execute {
                larp_hle::modules::lifecycle::on_orderly_shutdown(Box::new(
                    larp_hle::modules::xgamesave::drain_pending_commits,
                ));
            }
            let result = run::run(
                &exe,
                unimplemented,
                strict,
                execute,
                console,
                stream_budget,
                card_budget,
                &title_args,
            );
            if execute {
                larp_hle::modules::xgamesave::drain_pending_commits();
            }
            if let Some(marker) = &marker {
                marker.clear();
            }
            result
        }
        Command::Recommend { exe, apply } => {
            #[cfg(windows)]
            // The effective profile of this larp.exe by its full path, as at start (#4313).
            let heap = nvprofile::startup_heap(nvprofile::own_path());
            #[cfg(not(windows))]
            let heap = None;
            recommend::run(exe.as_deref(), apply, heap)
        }
        // Ended above, before the log is set up.
        Command::CheckFiles { .. } => Ok(()),
        Command::Doctor { json } => {
            let code = doctor::run(json)?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::Config { get } => show_config(get),
        Command::ZipLogs { play_log } => ziplogs::run(play_log.as_deref()),
        Command::StartupReport { log } => startup_report::run(log),
        Command::Saves { command } => saves::run(command),
        #[cfg(windows)]
        Command::Tdr { delay, reset } => tdr_cmd::command(delay, reset),
        // Ended above, before the log is set up.
        #[cfg(windows)]
        Command::CrashDump { .. } => Ok(()),
        #[cfg(windows)]
        Command::NvProfile {
            mb,
            isolate_dxcache,
            dxcache_dir,
            dxcache_mb,
            allow_existing_profile,
            remove,
            exes,
        } => {
            if remove {
                nvprofile::remove()
            } else if mb.is_some()
                || isolate_dxcache
                || dxcache_dir.is_some()
                || dxcache_mb.is_some()
                || allow_existing_profile
            {
                let dxcache_dir = if isolate_dxcache {
                    Some(nvprofile::prepare_dxcache_dir(
                        &nvprofile::default_dxcache_dir()?,
                    )?)
                } else if let Some(dir) = dxcache_dir {
                    Some(nvprofile::prepare_dxcache_dir(&dir)?)
                } else {
                    None
                };
                let opts = nvprofile::InstallOptions {
                    heap_mb: mb,
                    dxcache_dir,
                    dxcache_mb,
                    allow_existing_profile,
                };
                let names = nvprofile::exe_names(Some(&nvprofile::own_name()), &exes);
                let installed = nvprofile::install(&opts, &names);
                if let Err(error) = &installed
                    && error.downcast_ref::<nvprofile::ExistingProfileRefused>().is_some()
                {
                    // Its own exit code, for the settings menu, which runs
                    // this hidden and cannot read the message.
                    eprintln!("Error: {error:?}");
                    std::process::exit(larp_hle::settings::NV_PROFILE_EXISTING_PROFILE_EXIT as i32);
                }
                installed
            } else {
                nvprofile::status(&exes)
            }
        }
        Command::GpuReport { json, out } => gpu_report::run(json, out),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::{
        Cli, Command, ConfigKey, RelaunchState, config_get_path, describe_game_dir,
        parse_budget_mb, prepare_relaunch, require_relaunch_ready, resolved_pipelines,
        title_profile_paths,
    };
    use clap::{CommandFactory, Parser};

    #[test]
    fn gpu_report_takes_json_and_an_output_file() {
        let plain = Cli::try_parse_from(["larp", "gpu-report"]).unwrap();
        assert!(matches!(
            plain.command,
            Command::GpuReport { json: false, out: None }
        ));
        let full = Cli::try_parse_from(["larp", "gpu-report", "--json", "--out", "report.json"]).unwrap();
        match full.command {
            Command::GpuReport { json, out } => {
                assert!(json);
                assert_eq!(out.as_deref(), Some(std::path::Path::new("report.json")));
            }
            _ => panic!("gpu-report should parse as Command::GpuReport"),
        }
    }

    #[test]
    fn relaunch_wait_aborts_only_when_run_predecessor_is_unconfirmed() {
        let mut waited = false;
        let mut disabled = false;
        assert_eq!(
            prepare_relaunch(
                false,
                || {
                    waited = true;
                    false
                },
                || {
                    disabled = true;
                    true
                },
            ),
            RelaunchState::Ready
        );
        assert!(!waited);
        assert!(!disabled);

        let mut disabled = false;
        assert_eq!(
            prepare_relaunch(
                true,
                || true,
                || {
                    disabled = true;
                    true
                },
            ),
            RelaunchState::Ready
        );
        assert!(!disabled);

        assert_eq!(
            prepare_relaunch(true, || false, || true),
            RelaunchState::Abort {
                disabled_zone_trace: true
            }
        );
        assert_eq!(
            prepare_relaunch(true, || false, || false),
            RelaunchState::Abort {
                disabled_zone_trace: false
            }
        );
    }

    #[test]
    fn unconfirmed_relaunch_cannot_continue_startup() {
        assert!(require_relaunch_ready(RelaunchState::Ready).is_ok());
        for disabled_zone_trace in [false, true] {
            assert!(
                require_relaunch_ready(RelaunchState::Abort {
                    disabled_zone_trace
                })
                .is_err()
            );
        }
    }

    #[test]
    fn first_start_copies_only_missing_options() {
        use std::fs;

        let root = std::env::temp_dir().join(format!("larp-first-options-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = super::options_path(&root.join("bin/larp.exe")).unwrap();
        super::create_options(&path).unwrap();
        assert!(!path.exists(), "no template in a source build");

        let defaults = b"; defaults\r\nframe_rate = 60\r\nfsr_fg_version = default\r\n";
        fs::write(root.join("options.example.ini"), defaults).unwrap();
        super::create_options(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), defaults.as_slice());
        for own in [b"".as_slice(), b"; mine\nframe_rate = 40\n", b"\xff\xfe"] {
            fs::write(&path, own).unwrap();
            super::create_options(&path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), own);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_package_card_budget_reaches_run_independently_of_streaming() {
        use std::path::Path;
        for exe in ["pkg/bin/larp.exe", "pkg/target/x86_64-pc-windows-msvc/release/larp.exe"] {
            assert_eq!(super::options_path(Path::new(exe)).as_deref(), Some(Path::new("pkg/options.ini")));
        }
        assert_eq!(super::options_path(Path::new("pkg/other/larp.exe")), None);
        let read = super::options_card_budget;
        assert_eq!(read("\u{feff}Card_Budget = \"12288\" ; spare\r\nstream_budget = 4000"), Some(12288));
        assert_eq!(read("stream_budget=12288\n# card_budget=9000"), None);
        assert_eq!(read("card_budget=4096\ncard_budget='8192'"), Some(8192));
        assert_eq!(read("card_budget=' 8192 '"), Some(8192));
        for last in ["default", "0", "12 GB", "1048577", ""] {
            assert_eq!(read(&format!("card_budget=4096\ncard_budget={last}")), None);
        }
    }

    #[test]
    fn budget_parser_accepts_positive_values_without_shift_overflow() {
        assert_eq!(parse_budget_mb("1").unwrap(), 1);
        assert_eq!(parse_budget_mb("1048576").unwrap(), 1_048_576);
        assert!(parse_budget_mb("0").is_err());
        assert!(parse_budget_mb("1048577").is_err());
        assert!(parse_budget_mb("18446744073709551615").is_err());
    }

    #[test]
    fn run_accepts_the_safe_mode_flags() {
        for flags in [["--safe"], ["--safe-strict"]] {
            assert!(Cli::try_parse_from(["larp", "run", "game.exe", flags[0]]).is_ok(), "{flags:?}");
        }
    }

    #[test]
    fn run_budgets_reject_zero_and_values_above_one_tib() {
        for option in ["--stream-budget", "--card-budget"] {
            for value in ["0", "1048577"] {
                let parsed = Cli::try_parse_from(["larp", "run", "game.exe", option, value]);
                assert!(parsed.is_err(), "{option} {value} should be rejected");
            }
        }
        assert!(Cli::try_parse_from([
            "larp",
            "run",
            "game.exe",
            "--stream-budget",
            "1048576",
            "--card-budget",
            "1"
        ])
        .is_ok());
    }

    /// The crash dump's helper takes the words a crashing larp gives it,
    /// and is not listed in the help.
    #[cfg(windows)]
    #[test]
    fn crash_dump_is_hidden_and_takes_its_words() {
        let argv = ["larp", "crash-dump", "kind=small", "pid=4892", "thread=7", "pointers=0x1f0", "process=0x2a4", "file=0x2b0"];
        let Command::CrashDump { words } = Cli::try_parse_from(argv).unwrap().command else {
            panic!("not crash-dump");
        };
        assert_eq!(words, argv[2..].iter().map(std::ffi::OsString::from).collect::<Vec<_>>());
        let help = <Cli as clap::CommandFactory>::command().render_help().to_string();
        assert!(help.contains("nv-profile") && !help.contains("crash-dump"), "{help}");
    }

    #[cfg(windows)]
    #[test]
    fn nv_profile_remove_rejects_install_and_executable_arguments() {
        for extra in [
            vec!["--mb", "1024"],
            vec!["--isolate-dxcache"],
            vec!["--dxcache-dir", r"C:\cache\nv"],
            vec!["--dxcache-mb", "unlimited"],
            vec!["--allow-existing-profile"],
            vec!["--exe", "other.exe"],
        ] {
            let mut argv = vec!["larp", "nv-profile", "--remove"];
            argv.extend(extra);
            let parsed = Cli::try_parse_from(argv);
            assert_eq!(
                parsed.err().unwrap().kind(),
                clap::error::ErrorKind::ArgumentConflict
            );
        }
        assert!(Cli::try_parse_from(["larp", "nv-profile", "--remove"]).is_ok());
        assert!(
            Cli::try_parse_from(["larp", "nv-profile", "--mb", "1024", "--exe", "other.exe"])
                .is_ok()
        );
    }

    #[cfg(windows)]
    #[test]
    fn nv_profile_dxcache_flags_validate_combinations_and_caps() {
        let conflict = Cli::try_parse_from([
            "larp",
            "nv-profile",
            "--isolate-dxcache",
            "--dxcache-dir",
            r"C:\cache\nv",
        ]);
        assert_eq!(
            conflict.err().unwrap().kind(),
            clap::error::ErrorKind::ArgumentConflict
        );

        for bad_cap in ["0", "1024", "4095", "1048577"] {
            let parsed = Cli::try_parse_from(["larp", "nv-profile", "--dxcache-mb", bad_cap]);
            assert_eq!(
                parsed.err().unwrap().kind(),
                clap::error::ErrorKind::ValueValidation,
                "cap {bad_cap} should be rejected"
            );
        }

        for ok_argv in [
            vec!["larp", "nv-profile", "--isolate-dxcache"],
            vec!["larp", "nv-profile", "--dxcache-dir", r"C:\cache\nv"],
            vec!["larp", "nv-profile", "--dxcache-mb", "unlimited"],
            vec!["larp", "nv-profile", "--dxcache-mb", "16384"],
            vec![
                "larp",
                "nv-profile",
                "--mb",
                "2048",
                "--isolate-dxcache",
                "--dxcache-mb",
                "unlimited",
            ],
            vec![
                "larp",
                "nv-profile",
                "--isolate-dxcache",
                "--allow-existing-profile",
            ],
            vec![
                "larp",
                "nv-profile",
                "--mb",
                "2048",
                "--allow-existing-profile",
            ],
        ] {
            assert!(Cli::try_parse_from(ok_argv.clone()).is_ok(), "{ok_argv:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn nv_profile_allow_existing_profile_flag_defaults_false_and_parses_opt_in() {
        let default_cli = Cli::try_parse_from(["larp", "nv-profile", "--isolate-dxcache"]).unwrap();
        match default_cli.command {
            super::Command::NvProfile {
                isolate_dxcache,
                allow_existing_profile,
                ..
            } => {
                assert!(isolate_dxcache);
                assert!(!allow_existing_profile);
            }
            _ => panic!("expected NvProfile command"),
        }

        let opted_in = Cli::try_parse_from([
            "larp",
            "nv-profile",
            "--mb",
            "2048",
            "--isolate-dxcache",
            "--allow-existing-profile",
        ])
        .unwrap();
        match opted_in.command {
            super::Command::NvProfile {
                mb,
                isolate_dxcache,
                allow_existing_profile,
                ..
            } => {
                assert_eq!(mb, Some(2048));
                assert!(isolate_dxcache);
                assert!(allow_existing_profile);
            }
            _ => panic!("expected NvProfile command"),
        }

        let conflict = Cli::try_parse_from([
            "larp",
            "nv-profile",
            "--remove",
            "--allow-existing-profile",
        ]);
        assert_eq!(
            conflict.err().unwrap().kind(),
            clap::error::ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn config_get_parses_all_keys_and_resolves_effective_fallback_paths() {
        for (arg, expected) in [
            ("cache_dir", ConfigKey::CacheDir),
            ("data_dir", ConfigKey::DataDir),
            ("pipelines", ConfigKey::Pipelines),
        ] {
            let parsed = Cli::try_parse_from(["larp", "config", "--get", arg]).unwrap();
            assert!(matches!(parsed.command, Command::Config { get: Some(k) } if k == expected));
        }
        assert!(Cli::try_parse_from(["larp", "config", "--get", "cache"]).is_err());

        let root = std::env::temp_dir().join(format!("larp-main-config-get-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let blocked = root.join("Game.larp-cache");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let fallback = root.join("user-cache");
        let data_dir = root.join("data");
        let cfg = larp_core::Config {
            cache_dir: blocked.clone(),
            cache_fallback: Some(fallback.clone()),
            data_dir: data_dir.clone(),
            ..Default::default()
        };

        assert_eq!(
            config_get_path(&cfg, ConfigKey::CacheDir, None, None, None),
            fallback
        );
        assert_eq!(
            config_get_path(&cfg, ConfigKey::DataDir, None, None, None),
            data_dir
        );
        assert_eq!(
            config_get_path(&cfg, ConfigKey::Pipelines, None, None, None),
            fallback.join("pipelines")
        );

        let override_dir = root.join("custom-pso");
        let override_str = override_dir.to_string_lossy().into_owned();
        let ini_path = root.join("7952987A").join("settings.ini");
        assert_eq!(
            config_get_path(
                &cfg,
                ConfigKey::Pipelines,
                None,
                Some(override_str.as_str()),
                Some(&ini_path),
            ),
            override_dir
        );
        assert!(!override_dir.exists(), "config --get must not create override dir");

        let blocked_str = blocked.to_string_lossy().into_owned();
        let (dir, _, rejected) = resolved_pipelines(
            &cfg,
            Some(OsStr::new(&blocked_str)),
            None,
            None,
        );
        assert_eq!(dir, fallback.join("pipelines"));
        assert_eq!(rejected, Some(blocked));
        assert!(!fallback.exists(), "config --get must not create fallback dir");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn config_distinguishes_a_game_file_from_its_directory() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(describe_game_dir(Some(dir)), dir.display().to_string());
        assert!(describe_game_dir(Some(&dir.join("Cargo.toml"))).contains("expected a directory"));
    }

    #[test]
    fn config_resolves_title_specific_save_and_storage_paths() {
        let data_dir = std::path::PathBuf::from("data");
        let manifest = "<Game><TitleId>7952987A</TitleId></Game>";
        let (title_id, profile, saves, storage) =
            title_profile_paths(&data_dir, manifest).expect("manifest has a title id");
        assert_eq!(title_id, 0x7952_987A);
        assert_eq!(profile, data_dir.join("7952987A"));
        assert_eq!(saves, profile.join("saves"));
        assert_eq!(storage, profile.join("storage"));
    }

    #[test]
    fn config_does_not_guess_save_paths_without_a_title_id() {
        assert!(title_profile_paths(std::path::Path::new("data"), "<Game/>").is_none());
    }

    #[test]
    fn saves_subcommands_parse() {
        for args in [
            vec!["larp", "saves", "locate"],
            vec!["larp", "saves", "locate", "--json"],
            vec!["larp", "saves", "verify", r"C:\Larp\data\7952987A"],
            vec!["larp", "saves", "verify", "profile", "--json"],
            vec![
                "larp",
                "saves",
                "backup",
                "--root",
                r"C:\Larp\data\7952987A",
                "--out",
                r"C:\backups\saves.zip",
                "--json",
            ],
            vec!["larp", "saves", "backup"],
        ] {
            assert!(Cli::try_parse_from(args.clone()).is_ok(), "{args:?}");
        }
        assert!(Cli::try_parse_from(["larp", "saves"]).is_err());
        assert!(Cli::try_parse_from(["larp", "saves", "verify"]).is_err());
        assert!(Cli::try_parse_from(["larp", "saves", "backup", "--root"]).is_err());
    }

    #[test]
    fn generated_help_has_no_control_bytes() {
        // The doc comments become clap's help text: a stray control byte
        // there (0x08 once did, inside the doctor's folder name) renders
        // as garbage in `--help`. Render every help text, top level and
        // each subcommand, and require printable text plus the line
        // breaks clap emits.
        fn check(cmd: &mut clap::Command, path: &str) {
            let help = cmd.render_help().to_string();
            for (i, c) in help.chars().enumerate() {
                assert!(
                    c == '\n' || c == '\t' || (c as u32) >= 0x20,
                    "{path}: help contains control byte U+{:04X} at char {i}",
                    c as u32
                );
            }
            for sub in cmd.get_subcommands_mut() {
                check(sub, &format!("{path} {}", sub.get_name()));
            }
        }
        check(&mut Cli::command(), "larp");
    }
}

/// `larp run`'s options in words, for the log's `launch` line: the ones
/// given, without the title's path or its arguments' text.
fn run_options(
    unimplemented: Unimplemented,
    strict: bool,
    execute: bool,
    console: Option<Console>,
    stream_budget: Option<u64>,
    card_budget: Option<u64>,
    bench_route: Option<BenchRoute>,
    title_args: usize,
) -> String {
    let mut options = Vec::new();
    match console {
        Some(Console::SeriesX) => options.push("--console series-x".to_owned()),
        Some(Console::SeriesS) => options.push("--console series-s".to_owned()),
        None => options.push("no --console (the settings menu's choice, else Series X)".to_owned()),
    }
    if execute {
        options.push("--execute".to_owned());
    }
    if strict {
        options.push("--strict".to_owned());
    }
    if matches!(unimplemented, Unimplemented::Zero) {
        options.push("--unimplemented zero".to_owned());
    }
    if let Some(mb) = stream_budget {
        options.push(format!("--stream-budget {mb}"));
    }
    if let Some(mb) = card_budget {
        options.push(format!("--card-budget {mb}"));
    }
    if let Some(BenchRoute::Downtown) = bench_route {
        options.push("--bench-route downtown".to_owned());
    }
    if title_args > 0 {
        options.push(format!("{title_args} arguments for the title"));
    }
    options.join(" ")
}

#[cfg(test)]
#[test]
fn run_options_are_said_without_the_titles_path() {
    assert_eq!(
        run_options(Unimplemented::Trap, false, true, Some(Console::SeriesS), None, Some(6144), None, 0),
        "--console series-s --execute --card-budget 6144"
    );
    assert_eq!(
        run_options(Unimplemented::Zero, true, false, None, Some(2500), None, Some(BenchRoute::Downtown), 2),
        "no --console (the settings menu's choice, else Series X) --strict --unimplemented zero --stream-budget 2500 --bench-route downtown 2 arguments for the title"
    );
}

fn describe_game_dir(path: Option<&std::path::Path>) -> String {
    match path {
        Some(p) if p.is_dir() => p.display().to_string(),
        Some(p) if p.is_file() => format!("{}  (expected a directory, got a file)", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    }
}

/// A path `larp config --get` prints on its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug, ValueEnum)]
enum ConfigKey {
    #[value(name = "cache_dir")]
    CacheDir,
    #[value(name = "data_dir")]
    DataDir,
    #[value(name = "pipelines")]
    Pipelines,
}

fn config_get_path(
    cfg: &larp_core::Config,
    key: ConfigKey,
    env: Option<&std::ffi::OsStr>,
    setting: Option<&str>,
    settings: Option<&Path>,
) -> PathBuf {
    match key {
        ConfigKey::CacheDir => cfg.effective_cache_dir().to_path_buf(),
        ConfigKey::DataDir => cfg.data_dir.clone(),
        ConfigKey::Pipelines => resolved_pipelines(cfg, env, setting, settings).0,
    }
}

pub(crate) fn title_settings_file(cfg: &larp_core::Config) -> Option<PathBuf> {
    let game = cfg.game_dir.as_deref()?;
    let manifest = std::fs::read_to_string(game.join("MicrosoftGame.config")).ok()?;
    let title = larp_hle::runtime::Title::from_manifest(&manifest);
    Some(cfg.data_dir.join(format!("{:08X}", title.id)).join("settings.ini"))
}

fn title_profile_paths(
    data_dir: &Path,
    manifest: &str,
) -> Option<(u32, PathBuf, PathBuf, PathBuf)> {
    let title_id = larp_hle::runtime::Title::from_manifest(manifest).id;
    (title_id != 0).then(|| {
        let profile = data_dir.join(format!("{title_id:08X}"));
        (
            title_id,
            profile.clone(),
            profile.join("saves"),
            profile.join("storage"),
        )
    })
}

fn show_config(get: Option<ConfigKey>) -> Result<()> {
    let cfg = larp_core::Config::load()?;
    if let Some(key) = get {
        let path = match key {
            ConfigKey::Pipelines => {
                let settings = title_settings_file(&cfg);
                let setting = settings
                    .as_deref()
                    .and_then(|s| larp_hle::settings::layer_value(s, "pipeline_cache_dir"));
                let env = std::env::var_os("LARP_PIPELINE_CACHE_DIR");
                config_get_path(&cfg, key, env.as_deref(), setting.as_deref(), settings.as_deref())
            }
            _ => config_get_path(&cfg, key, None, None, None),
        };
        println!("{}", path.display());
        return Ok(());
    }

    let effective_cache = cfg.effective_cache_dir();
    let game = describe_game_dir(cfg.game_dir.as_deref());
    let tag = larp_core::i18n::language();
    let lang_name = larp_core::i18n::language_name(tag).unwrap_or(tag);
    println!("language    : {tag} ({lang_name})");
    println!("game_dir    : {game}");
    println!("cache_dir   : {}", effective_cache.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    let title_paths = cfg
        .game_dir
        .as_deref()
        .and_then(|dir| std::fs::read_to_string(dir.join("MicrosoftGame.config")).ok())
        .and_then(|manifest| title_profile_paths(&cfg.data_dir, &manifest));
    if let Some((title_id, profile, saves, storage)) = title_paths {
        println!("title_id    : {title_id:08X}");
        println!("profile_dir : {}", profile.display());
        println!("saves_dir   : {}", saves.display());
        println!("storage_dir : {}", storage.display());
    } else {
        println!(
            "save_paths  : (unresolved; LARP_GAME_DIR must contain MicrosoftGame.config with Game/TitleId)"
        );
    }
    // The pipeline folder as `larp run` picks it (`run::pipelines_dir`),
    // shown without making it. Its settings file is the title's, named by
    // the game folder's manifest.
    let settings = title_settings_file(&cfg);
    let setting = settings
        .as_deref()
        .and_then(|s| larp_hle::settings::layer_value(s, "pipeline_cache_dir"));
    let env = std::env::var_os("LARP_PIPELINE_CACHE_DIR");
    let (pipelines, from, rejected_override) =
        resolved_pipelines(&cfg, env.as_deref(), setting.as_deref(), settings.as_deref());
    println!("pipelines   : {}  ({from})", pipelines.display());
    for p in cfg
        .game_dir
        .as_deref()
        .into_iter()
        .chain([effective_cache, cfg.data_dir.as_path(), pipelines.as_path()])
        .chain(rejected_override.as_deref())
    {
        if let Err(e) = larp_core::ensure_outside_repo(p) {
            println!("POLICY VIOLATION: {e}");
        }
    }
    Ok(())
}

/// Resolves the effective pipeline folder (`larp run`'s `pipelines_dir`),
/// probing without creating directories and falling back to the effective
/// cache's `pipelines` when an override is unusable.
pub(crate) fn resolved_pipelines(
    cfg: &larp_core::Config,
    env: Option<&std::ffi::OsStr>,
    setting: Option<&str>,
    settings: Option<&std::path::Path>,
) -> (PathBuf, String, Option<PathBuf>) {
    let default_pipelines = cfg.effective_cache_subdir("pipelines");
    let (_, from) = pipelines_shown(&default_pipelines, env, setting, settings);
    match larp_core::config::pipelines_override(env, setting) {
        Some((override_dir, _)) => match larp_core::config::cache_dir_usable(&override_dir) {
            Ok(usable) => (usable, from, None),
            Err(err) => (
                default_pipelines,
                format!(
                    "the cache's pipelines folder, fallback because {} is unusable ({err:#})",
                    override_dir.display()
                ),
                Some(override_dir),
            ),
        },
        None => (default_pipelines, from, None),
    }
}

/// The pipeline folder `larp run` uses and what chose it
/// (`larp_core::config::pipelines_override`: the environment's, then the
/// title's settings file `settings`, else `default_pipelines`).
fn pipelines_shown(
    default_pipelines: &std::path::Path,
    env: Option<&std::ffi::OsStr>,
    setting: Option<&str>,
    settings: Option<&std::path::Path>,
) -> (std::path::PathBuf, String) {
    use larp_core::config::{PipelinesFrom, pipelines_override};
    match pipelines_override(env, setting) {
        Some((dir, PipelinesFrom::Env)) => (dir, "from LARP_PIPELINE_CACHE_DIR".to_owned()),
        Some((dir, PipelinesFrom::Settings)) => (
            dir,
            format!("from pipeline_cache_dir in {}", settings.map_or("settings.ini".into(), |s| s.display().to_string())),
        ),
        None => (default_pipelines.to_path_buf(), "the cache's pipelines folder, the default".to_owned()),
    }
}

#[cfg(test)]
#[test]
fn config_shows_the_pipeline_folder_run_uses() {
    use std::ffi::OsStr;
    use std::path::Path;
    let default_pipelines = Path::new(r"D:\cache\pipelines");
    let ini = Path::new(r"D:\data\7952987A\settings.ini");
    let (dir, from) = pipelines_shown(default_pipelines, Some(OsStr::new(r"D:\pc")), Some(r"F:\pc"), Some(ini));
    assert_eq!((dir.as_path(), from.as_str()), (Path::new(r"D:\pc"), "from LARP_PIPELINE_CACHE_DIR"));
    let (dir, from) = pipelines_shown(default_pipelines, Some(OsStr::new("")), Some(r"F:\pc"), Some(ini));
    assert_eq!(dir, Path::new(r"F:\pc"));
    assert_eq!(from, r"from pipeline_cache_dir in D:\data\7952987A\settings.ini");
    let (dir, from) = pipelines_shown(default_pipelines, None, None, Some(ini));
    assert_eq!((dir, from.as_str()), (default_pipelines.to_path_buf(), "the cache's pipelines folder, the default"));
}

#[cfg(test)]
#[test]
fn translate_requires_a_positive_worker_count() {
    let zero = Cli::try_parse_from(["larp", "translate", "--jobs", "0"]);
    assert_eq!(zero.err().unwrap().kind(), clap::error::ErrorKind::ValueValidation);
    assert!(Cli::try_parse_from(["larp", "translate", "--jobs", "1"]).is_ok());
    assert!(Cli::try_parse_from(["larp", "translate"]).is_ok());
}

/// Wine's driver reads the setting once, when the process first uses a
/// window, so anything of ours that could do so comes later.
#[cfg(test)]
#[test]
fn the_input_method_is_settled_before_anything_else_of_a_run() {
    let main = include_str!("main.rs").split_once("\nfn main() ").expect("main").1;
    let at = |call: &str| main.find(call).unwrap_or_else(|| panic!("{call} in main"));
    let settled = at("input_method::settle)");
    for later in ["prepare_relaunch(", "own_log::keep(", "agility::choose(", "logging::init(", "header::print("] {
        assert!(settled < at(later), "{later}");
    }
}

/// Under Wine a DLL that `larp.exe` imports and that needs `wined3d.dll`
/// loads the driver before `main`. (`dxgi.dll` does so too, but Proton puts
/// its own in the place of Wine's, and mods go by that name.)
#[cfg(all(test, target_env = "msvc"))]
#[test]
fn no_import_loads_wines_driver_before_the_input_method_is_settled() {
    let this = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let image = larp_pe::ImageInfo::parse(&this).unwrap();
    let has = |modules: &[larp_pe::ImportModule]| {
        modules.iter().any(|module| module.dll.eq_ignore_ascii_case("d3dcompiler_47.dll"))
    };
    assert!(!has(&image.imports), "loaded with the program");
    assert!(has(&image.delay_imports), "loaded at its first use");
}

/// Paths given on the command line, or the game directory (`LARP_GAME_DIR`).
pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    use anyhow::Context;

    let paths = if paths.is_empty() {
        vec![larp_core::Config::load()?.game_dir.context("no paths given and LARP_GAME_DIR is not set")?]
    } else {
        paths
    };
    for root in &paths {
        std::fs::metadata(root).with_context(|| format!("opening scan root {}", root.display()))?;
    }
    Ok(paths)
}

#[cfg(test)]
#[test]
fn scans_report_a_missing_root_even_when_another_exists() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let missing = file.join("missing");
    assert!(default_paths(vec![file.clone()]).is_ok());
    let err = default_paths(vec![file, missing.clone()]).unwrap_err();
    assert!(err.to_string().contains(&*missing.to_string_lossy()));
}

/// Parses the diagnostic null-slot override. Trim shell-added whitespace, as other LARP switches do.
fn view_limit_from_env(value: Option<&str>) -> Option<u32> {
    value.and_then(|value| value.trim().parse().ok())
}

#[cfg(test)]
mod view_limit_tests {
    use super::view_limit_from_env;

    #[test]
    fn view_limit_accepts_shell_whitespace() {
        assert_eq!(view_limit_from_env(Some(" 1024 ")), Some(1024));
        assert_eq!(view_limit_from_env(Some("1024 ")), Some(1024));
        assert_eq!(view_limit_from_env(Some("\t1024\n")), Some(1024));
    }

    #[test]
    fn view_limit_ignores_missing_or_invalid_values() {
        for value in [None, Some(""), Some("   "), Some("abc"), Some("4294967296")] {
            assert_eq!(view_limit_from_env(value), None, "{value:?}");
        }
    }
}

#[cfg(test)]
mod mimalloc_tuning_tests {
    use std::alloc::{GlobalAlloc, Layout};

    use mimalloc::sys::{_mi_option_last, mi_option_get};

    use super::{MIMALLOC_DEFAULTS, MIMALLOC_TUNED, TunedMiMalloc, ensure_mimalloc_tuned, mimalloc_commit};

    #[test]
    fn mimalloc_defaults_are_tuned_when_env_unset() {
        ensure_mimalloc_tuned();
        assert_eq!(MIMALLOC_TUNED.load(std::sync::atomic::Ordering::Acquire), 2);
        if std::env::vars_os().any(|(name, _)| name.to_string_lossy().starts_with("MIMALLOC_")) {
            return;
        }
        for (option, value) in MIMALLOC_DEFAULTS {
            assert!(option < _mi_option_last);
            assert_eq!(unsafe { mi_option_get(option) }, value, "option {option}");
        }
    }

    // Keep every worker's prepared state live until all have arrived. Each
    // release sender is dropped on an early spawn/readiness error, waking
    // waiting workers before the thread scope joins them.
    fn run_live_workers<P: Send, T: Send>(
        count: usize,
        fail_spawn_at: Option<usize>,
        prepare: impl Fn(usize) -> P + Sync,
        finish: impl Fn(usize, P) -> T + Sync,
    ) -> std::io::Result<Vec<T>> {
        use std::{io, sync::mpsc, thread, time::Duration};

        thread::scope(|scope| {
            let (ready_tx, ready_rx) = mpsc::channel();
            let mut releases = Vec::with_capacity(count);
            let mut workers = Vec::with_capacity(count);
            for n in 0..count {
                if fail_spawn_at == Some(n) {
                    // Those before it wait for their release by then.
                    for _ in 0..n {
                        ready_rx.recv().map_err(io::Error::other)?;
                    }
                    return Err(io::Error::other("injected worker spawn failure"));
                }
                let (release_tx, release_rx) = mpsc::channel::<()>();
                let ready_tx = ready_tx.clone();
                let prepare = &prepare;
                let finish = &finish;
                workers.push(thread::Builder::new().spawn_scoped(scope, move || {
                    let prepared = prepare(n);
                    ready_tx.send(()).ok()?;
                    drop(ready_tx);
                    release_rx.recv().ok()?;
                    Some(finish(n, prepared))
                })?);
                releases.push(release_tx);
            }
            drop(ready_tx);
            for _ in 0..count {
                ready_rx.recv_timeout(Duration::from_secs(60)).map_err(io::Error::other)?;
            }
            for release in releases {
                release.send(()).map_err(io::Error::other)?;
            }
            workers
                .into_iter()
                .map(|worker| {
                    worker.join().expect("allocator test worker panicked").ok_or_else(|| io::Error::other("worker canceled"))
                })
                .collect()
        })
    }

    #[test]
    fn allocator_worker_group_drains_after_partial_start() {
        let finished = std::sync::atomic::AtomicUsize::new(0);
        let prepared = std::sync::atomic::AtomicUsize::new(0);
        let workers = run_live_workers(
            2,
            Some(1),
            |n| {
                prepared.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                n
            },
            |_, _| {
                finished.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            },
        );
        assert!(workers.is_err());
        assert_eq!(prepared.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(finished.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(run_live_workers(2, None, |n| n, |_, n| n).unwrap(), [0, 1]);
    }

    /// This thread's address (its TEB), by which mimalloc tells threads apart.
    #[cfg(windows)]
    fn thread_address() -> usize {
        let at: usize;
        // SAFETY: the TEB's own address, at a fixed place in it.
        unsafe { std::arch::asm!("mov {}, gs:[0x30]", out(reg) at, options(nostack, readonly, preserves_flags)) };
        at
    }

    /// An overlay or a scanner may run a short thread in the game before its
    /// `main`. mimalloc 3.3.2 took that one for the main thread, freed its heap
    /// at its end and gave the freed heap to the next thread at the same
    /// address, which crashed. So the test binary is started again, stopped
    /// before it runs, given such a thread, and told its address.
    #[cfg(windows)]
    #[test]
    fn a_thread_may_get_the_address_of_one_that_ended_before_main() {
        use std::io::{Read, Write};
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use windows_sys::Win32::Foundation::{FARPROC, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        };
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        use windows_sys::Win32::System::Threading::{
            CREATE_SUSPENDED, CreateRemoteThread, LPTHREAD_START_ROUTINE, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
            WaitForSingleObject,
        };

        // Wine gives threads their addresses in an order of its own.
        if larp_core::wine::on_wine() {
            eprintln!("skipped: Wine need not give a thread the address of one that ended");
            return;
        }
        const ALONE: &str = "TEST_MIMALLOC_THREAD_BEFORE_MAIN";
        if std::env::var_os(ALONE).is_some() {
            let mut told = String::new();
            std::io::stdin().read_to_string(&mut told).unwrap();
            let gone: usize = told.trim().parse().unwrap();
            // Windows gives threads addresses in turn, in pieces of 2 MiB with
            // room for 256: more threads than that at once take every one.
            const THREADS: usize = 320;
            let addresses = run_live_workers(
                THREADS,
                None,
                |n| (1..64).map(|i| vec![n as u8; i * 40]).collect::<Vec<_>>(),
                |n, blocks| {
                    assert!(blocks.iter().flatten().all(|&b| b == n as u8));
                    thread_address()
                },
            )
            .expect("all allocator test workers must start and meet");
            assert!(addresses.contains(&gone), "no thread got the address {gone:#x}: {addresses:x?}");
            return;
        }

        let name = format!(
            "{}::a_thread_may_get_the_address_of_one_that_ended_before_main",
            module_path!().split_once("::").unwrap().1
        );
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--test-threads=1", "--nocapture"])
            .env(ALONE, "1")
            .creation_flags(CREATE_SUSPENDED)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // SAFETY: plain calls with places of the sizes given; each handle is
        // checked, and closed by its owner.
        let gone = unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            assert_ne!(all, INVALID_HANDLE_VALUE);
            let all = OwnedHandle::from_raw_handle(all);
            let mut entry = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
            let mut more = Thread32First(all.as_raw_handle(), &mut entry);
            while more != 0 && entry.th32OwnerProcessID != child.id() {
                more = Thread32Next(all.as_raw_handle(), &mut entry);
            }
            assert_ne!(more, 0, "the child has no thread");
            let main = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
            assert!(!main.is_null());
            let main = OwnedHandle::from_raw_handle(main);

            // A system function that only ends the thread: at the same
            // address in every process.
            let end = GetProcAddress(GetModuleHandleA(c"ntdll.dll".as_ptr().cast()), c"RtlExitUserThread".as_ptr().cast());
            let end = std::mem::transmute::<FARPROC, LPTHREAD_START_ROUTINE>(end);
            assert!(end.is_some());
            let short = CreateRemoteThread(
                child.as_raw_handle(),
                std::ptr::null(),
                0,
                end,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
            assert!(!short.is_null(), "{}", std::io::Error::last_os_error());
            let short = OwnedHandle::from_raw_handle(short);

            // `THREAD_BASIC_INFORMATION`: the TEB's address is its second word.
            type Query = unsafe extern "system" fn(*mut std::ffi::c_void, i32, *mut [usize; 6], u32, *mut u32) -> i32;
            let query =
                GetProcAddress(GetModuleHandleA(c"ntdll.dll".as_ptr().cast()), c"NtQueryInformationThread".as_ptr().cast());
            let query = std::mem::transmute::<FARPROC, Option<Query>>(query).unwrap();
            let mut told = [0usize; 6];
            assert_eq!(query(short.as_raw_handle(), 0, &mut told, size_of_val(&told) as u32, std::ptr::null_mut()), 0);
            assert_ne!(told[1], 0);

            assert_eq!(WaitForSingleObject(short.as_raw_handle(), 60_000), WAIT_OBJECT_0);
            assert_eq!(ResumeThread(main.as_raw_handle()), 1);
            told[1]
        };
        write!(child.stdin.take().unwrap(), "{gone}").unwrap();
        let child = child.wait_with_output().unwrap();
        let out = String::from_utf8_lossy(&child.stdout);
        let err = String::from_utf8_lossy(&child.stderr);
        assert!(child.status.success() && out.contains("1 passed;"), "{}\n{out}\n{err}", child.status);
    }

    #[test]
    fn tuned_mimalloc_alloc_realloc_dealloc_roundtrip() {
        let initial = Layout::from_size_align(64, 16).unwrap();
        let grown = Layout::from_size_align(256, 16).unwrap();
        unsafe {
            let p = TunedMiMalloc.alloc_zeroed(initial);
            assert!(!p.is_null());
            assert!(std::slice::from_raw_parts(p, initial.size()).iter().all(|&b| b == 0));
            let p2 = TunedMiMalloc.realloc(p, initial, grown.size());
            assert!(!p2.is_null());
            TunedMiMalloc.dealloc(p2, grown);
        }
    }

    #[test]
    fn mimalloc_commit_reports_committed_and_reserved_bytes() {
        let before = mimalloc_commit().expect("mi_subproc_stats_get_exclusive accepts MiStats v7");
        let buf = vec![0x5Au8; 16 << 20];
        std::hint::black_box(&buf);
        let during = mimalloc_commit().expect("mimalloc stats stay readable");
        assert!(during.committed >= before.committed, "{before:?} -> {during:?}");
        assert!(during.committed >= 16 << 20, "{during:?}");
        assert!(during.reserved >= during.committed, "{during:?}");
        drop(buf);
    }
}
