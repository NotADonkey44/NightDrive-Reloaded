// SPDX-License-Identifier: GPL-3.0-or-later
//! The checks on made-up PCs: a good one, a bad one and one that says nothing. Nothing
//! here is read from the PC the tests run on.

use super::*;
use crate::core::gpu::Adapter;

const GIB: u64 = 1 << 30;
/// 2026-12-26 00:00:00 UTC.
const NOW: u64 = 1_798_243_200;

fn drive(letter: u8, free_gb: Option<u64>, kind: Option<DriveKind>) -> Drive {
    Drive {
        id: format!("volume-{}", char::from(letter)),
        letter: Some(letter),
        free: free_gb.map(|gb| gb * GIB),
        kind,
    }
}

fn adapter(name: &str, vendor: Vendor, gb: u64, driver: &str) -> Adapter {
    Adapter { name: name.into(), vendor, vram: gb << 30, driver: driver.into() }
}

/// 32 GiB of memory and a page file that can grow by 28 GiB: 24 + 28 = 52 GiB left.
fn memory(used_gb: u64, limit_gb: u64, most_gb: u64, free_gb: u64) -> Reading {
    Reading {
        commit: Some(SystemCommit { used: used_gb * GIB, limit: limit_gb * GIB }),
        page_files: Some(vec![PageFile {
            drive: Some(b'C'),
            size: 4 * GIB,
            most: most_gb * GIB,
        }]),
        page_drives: vec![(b'C', free_gb * GIB)],
        ..Reading::default()
    }
}

fn good() -> Reading {
    let ssd = drive(b'D', Some(300), Some(DriveKind::Ssd));
    Reading {
        ram_speed: Some(RamSpeed::At(6000)),
        driver_date: Some(NOW - 30 * DAY),
        card_window: Some(16 * GIB),
        developer_mode: Some(false),
        power_saver: Some(false),
        drives: [Role::Game, Role::Larp, Role::Cache, Role::Saves]
            .map(|role| (role, ssd.clone()))
            .to_vec(),
        ..memory(12, 36, 32, 200)
    }
}

fn system(os: &str, ram_gb: u64) -> SystemInfo {
    SystemInfo { os: os.into(), ram_mb: ram_gb << 10, ..SystemInfo::default() }
}

struct Pc {
    reading: Reading,
    sys: SystemInfo,
    gpu: GpuInfo,
    console: ConsoleProfile,
    heap: Heap,
    cache: Option<CacheLimit>,
    os: Os,
}

impl Pc {
    fn good() -> Self {
        Pc {
            reading: good(),
            sys: system("Windows 11 Pro 24H2 (build 26100)", 32),
            gpu: GpuInfo::from_adapters(vec![adapter(
                "NVIDIA GeForce RTX 4070",
                Vendor::Nvidia,
                12,
                "32.0.16.1047",
            )]),
            console: ConsoleProfile::SeriesX,
            heap: Heap::Known { too_small: false, line: "Set to 2048 MiB for larp.exe.".into() },
            cache: Some(CacheLimit::Unlimited),
            os: Os::Windows,
        }
    }
    fn unknown() -> Self {
        Pc {
            reading: Reading::default(),
            sys: SystemInfo::default(),
            gpu: GpuInfo::default(),
            heap: Heap::Failed,
            cache: None,
            ..Pc::good()
        }
    }
    fn checks(&self) -> Vec<Check> {
        checks(&Facts {
            os: self.os,
            reading: &self.reading,
            sys: &self.sys,
            gpu: &self.gpu,
            console: self.console,
            small_card_on: false,
            heap: self.heap.clone(),
            shader_cache: self.cache,
            now: NOW,
        })
    }
    fn one(&self, id: &str) -> Check {
        let mut found = self.checks();
        found.retain(|c| c.id == id);
        assert_eq!(found.len(), 1, "{id}: {found:?}");
        found.remove(0)
    }
}

#[test]
fn a_good_pc_has_nothing_to_look_at() {
    let found = Pc::good().checks();
    let wrong: Vec<_> = found.iter().filter(|c| c.state != State::Fine).collect();
    assert!(wrong.is_empty(), "{wrong:?}");
    let ids: Vec<&str> = found.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "memory-left", "ram", "card", "ram-speed", "driver", "resizable-bar", "shader-heap",
            "shader-cache", "drive-D", "windows", "power"
        ]
    );
    assert_eq!(summary(&found), "Nothing was found that gets in the game's way.");
    assert_eq!(
        Pc::good().one("drive-D").value,
        "D: for the game, LARP, the cache and your saves. SSD, 300 GB free."
    );
    assert_eq!(
        Pc::good().one("memory-left").value,
        "About 52 GB left. The game needs about 24 GB."
    );
    assert_eq!(Pc::good().one("driver").value, "Version 610.47, from 2026-11-26");
}

/// Not known is not a fault: it is shown apart, without advice, and nothing is asked.
#[test]
fn a_pc_that_says_nothing_is_not_known_and_never_blamed() {
    let pc = Pc::unknown();
    let found = pc.checks();
    assert_eq!(found.len(), 10, "{found:?}");
    for c in &found {
        assert_eq!(c.state, State::Unknown, "{c:?}");
        assert!(c.advice.is_empty() && c.help.is_none() && !c.value.is_empty(), "{c:?}");
    }
    assert_eq!(summary(&found), "Nothing was found that gets in the game's way.");
    assert_eq!(dangers(&Reading::default()), []);
}

#[test]
fn a_bad_pc_gets_an_advice_for_everything_worst_first() {
    let pc = Pc {
        reading: Reading {
            ram_speed: Some(RamSpeed::Below { configured: 2133, rated: 3200 }),
            driver_date: Some(NOW - 900 * DAY),
            card_window: Some(GIB / 4),
            power_saver: Some(true),
            drives: vec![
                (Role::Game, drive(b'E', Some(40), Some(DriveKind::HardDisk))),
                (Role::Larp, drive(b'E', Some(40), Some(DriveKind::HardDisk))),
                (Role::Cache, drive(b'F', Some(6), Some(DriveKind::Ssd))),
                (Role::Saves, drive(b'C', Some(0), Some(DriveKind::Ssd))),
            ],
            ..memory(14, 20, 4, 0)
        },
        sys: system("Windows 10 Home 1809 (build 17763)", 16),
        gpu: GpuInfo::from_adapters(vec![adapter("NVIDIA GeForce RTX 3070", Vendor::Nvidia, 8, "")]),
        heap: Heap::Known { too_small: true, line: "Not set.".into() },
        cache: Some(CacheLimit::Mb(5120)),
        ..Pc::good()
    };
    let found = pc.checks();
    assert_eq!(found.len(), 13, "{found:?}");
    for c in &found {
        assert!(matches!(c.state, State::Danger | State::Look), "{c:?}");
        assert!(!c.advice.is_empty(), "{c:?}");
    }
    let dangerous: Vec<&str> =
        found.iter().take_while(|c| c.state == State::Danger).map(|c| c.id.as_str()).collect();
    assert_eq!(dangerous, ["memory-left", "drive-C"]);
    assert_eq!(summary(&found), "2 things can end the game, and 11 more are worth a look.");
    // PLAY asks about exactly these.
    let asked: Vec<String> = dangers(&pc.reading).into_iter().map(|c| c.id).collect();
    assert_eq!(asked, ["memory-left", "drive-C"]);
    // Home has lines of its own for some.
    let on_home: Vec<&str> =
        found.iter().filter(|c| c.on_home).map(|c| c.id.as_str()).collect();
    assert_eq!(on_home, ["card", "shader-heap", "power"]);
}

/// 24 GiB is what a run is given, and under 20 GiB not even the smallest one fits.
#[test]
fn the_memory_left_is_a_danger_only_below_the_smallest_run() {
    let state = |used, limit| {
        let mut pc = Pc::good();
        // A page file of a fixed size: what is left is limit less used.
        pc.reading = memory(used, limit, 4, 200);
        pc.one("memory-left").state
    };
    assert_eq!(state(10, 34), State::Fine);
    assert_eq!(state(11, 34), State::Look);
    assert_eq!(state(14, 34), State::Look);
    assert_eq!(state(15, 34), State::Danger);
    // No page file at all is no fault where there is memory enough.
    let mut pc = Pc::good();
    pc.reading.page_files = Some(Vec::new());
    pc.reading.commit = Some(SystemCommit { used: 10 * GIB, limit: 64 * GIB });
    assert_eq!(pc.one("memory-left").state, State::Fine);
    // Without the list of page files it is not known how much they can grow.
    pc.reading.page_files = None;
    pc.reading.commit = Some(SystemCommit { used: 10 * GIB, limit: 16 * GIB });
    assert_eq!(pc.one("memory-left").state, State::Unknown);
    assert_eq!(dangers(&pc.reading), []);
}

#[test]
fn the_advice_for_the_memory_names_the_drive_that_is_too_full_or_the_page_file() {
    let mut pc = Pc::good();
    // 6 GiB left, and a page file that could grow by 28 GiB on a drive with 1 GiB free:
    // 18 GiB are missing, and one more until the 2 GiB that stay free are there.
    pc.reading = memory(14, 20, 32, 1);
    let full = pc.one("memory-left");
    assert!(full.advice.contains("drive C: is too full"), "{}", full.advice);
    assert!(full.advice.contains("Free about 19 GB there"), "{}", full.advice);
    assert_eq!(full.help, Some(Help::Windows(WindowsPage::Storage)));
    // The same with a page file that is as large as it may be: its size is the cause.
    pc.reading = memory(14, 20, 4, 1);
    let fixed = pc.one("memory-left");
    assert!(fixed.advice.contains("Automatically manage paging file size"), "{}", fixed.advice);
    assert_eq!(fixed.help, Some(Help::Windows(WindowsPage::About)));
    // Enough now, with no room for the page file.
    pc.reading = memory(4, 36, 32, 1);
    let later = pc.one("memory-left");
    assert_eq!(later.state, State::Look);
    assert!(later.advice.contains("drive C: has only 1.0 GB free"), "{}", later.advice);
}

#[test]
fn a_drive_is_judged_by_what_is_on_it() {
    let of = |roles: &[Role], free, kind| {
        let mut pc = Pc::good();
        pc.reading.drives = roles.iter().map(|r| (*r, drive(b'D', free, kind))).collect();
        pc.one("drive-D")
    };
    use DriveKind::{HardDisk, Ssd};
    for (roles, free, kind, want) in [
        (&[Role::Game][..], Some(100), Some(HardDisk), State::Look),
        (&[Role::Cache], Some(100), Some(HardDisk), State::Look),
        // Only the saves: a hard disk is good enough for them.
        (&[Role::Saves], Some(100), Some(HardDisk), State::Fine),
        (&[Role::Saves], Some(1), Some(Ssd), State::Fine),
        (&[Role::Saves], Some(0), Some(Ssd), State::Danger),
        // The game itself needs no more room; the cache takes nothing in below 10 GiB.
        (&[Role::Game], Some(0), Some(Ssd), State::Fine),
        (&[Role::Cache], Some(9), Some(Ssd), State::Look),
        (&[Role::Cache], Some(10), Some(Ssd), State::Fine),
        // What is not known is not held against it.
        (&[Role::Game], Some(100), None, State::Unknown),
        (&[Role::Game], None, Some(Ssd), State::Unknown),
        (&[Role::Saves], Some(100), None, State::Fine),
        (&[Role::Cache], Some(9), None, State::Look),
    ] {
        assert_eq!(of(roles, free, kind).state, want, "{roles:?} {free:?} {kind:?}");
    }
    let both = of(&[Role::Cache, Role::Saves], Some(0), Some(HardDisk));
    assert_eq!(both.state, State::Danger);
    assert!(both.advice.contains("next save") && both.advice.contains("hard disk"));
    // Two folders on one volume are one drive, whatever letters say.
    let mut pc = Pc::good();
    pc.reading.drives[3].1.id = "another".into();
    assert_eq!(pc.checks().iter().filter(|c| c.id == "drive-D").count(), 2);
}

#[test]
fn the_age_of_the_driver_counts_only_when_it_can_be_right() {
    let of = |date| {
        let mut pc = Pc::good();
        pc.reading.driver_date = date;
        pc.one("driver")
    };
    assert_eq!(of(Some(NOW - 365 * DAY)).state, State::Fine);
    let old = of(Some(NOW - 366 * DAY));
    assert_eq!(old.state, State::Look);
    assert_eq!(old.help, Some(Help::Driver("https://www.nvidia.com/en-us/drivers/")));
    // A day ahead can be the time zone; a year ahead or a filler is no date.
    assert_eq!(of(Some(NOW + DAY)).state, State::Fine);
    assert_eq!(of(Some(NOW + 365 * DAY)).state, State::Unknown);
    assert_eq!(of(Some(0)).state, State::Unknown);
    assert_eq!(of(None).value, "Version 610.47. How old it is, is not known.");
}

/// Resizable BAR, and on a Windows before 11 24H2 Developer Mode with it.
#[test]
fn an_older_windows_needs_developer_mode_for_resizable_bar() {
    let of = |os: &str, window, developer_mode| {
        let mut pc = Pc::good();
        pc.gpu = GpuInfo::from_adapters(vec![adapter("AMD Radeon RX 6650 XT", Vendor::Amd, 8, "")]);
        pc.sys.os = os.into();
        (pc.reading.card_window, pc.reading.developer_mode) = (window, developer_mode);
        pc.one("resizable-bar")
    };
    const TEN: &str = "Windows 10 Pro 22H2 (build 19045)";
    const BEFORE: &str = "Windows 11 Pro 23H2 (build 26099)";
    const NEW: &str = "Windows 11 Pro 24H2 (build 26100)";
    let (large, plain) = (Some(8 * GIB), Some(GIB / 4));
    for os in [TEN, BEFORE] {
        let off = of(os, large, Some(false));
        assert_eq!((off.state, off.help), (State::Look, Some(Help::Windows(WindowsPage::Developers))), "{os}");
        assert!(off.advice.contains("Developer Mode"), "{}", off.advice);
        assert_eq!(of(os, large, Some(true)).state, State::Fine);
        assert_eq!(of(os, large, None).state, State::Unknown);
    }
    for mode in [None, Some(false), Some(true)] {
        assert_eq!(of(NEW, large, mode).state, State::Fine);
        // Resizable BAR comes first, whatever Windows it is.
        let bar = of(TEN, plain, mode);
        assert_eq!((bar.state, bar.value.as_str()), (State::Look, "Resizable BAR is off"));
        assert_eq!(of(NEW, plain, mode).state, State::Look);
    }
    assert_eq!(of("Windows", large, Some(false)).state, State::Unknown);
    assert_eq!(of(TEN, None, Some(false)).state, State::Unknown);
    // Graphics in the processor use the PC's memory: no such row.
    let mut pc = Pc::good();
    pc.gpu = GpuInfo::from_adapters(vec![adapter("Intel(R) UHD Graphics 770", Vendor::Intel, 0, "")]);
    assert!(!pc.checks().iter().any(|c| c.id == "resizable-bar"));
}

#[test]
fn driver_dates_and_versions_are_read_as_windows_writes_them() {
    use super::read::parse_date;
    assert_eq!(parse_date("12-26-2026"), Some(NOW));
    assert_eq!(parse_date(" 1-2-1970 "), Some(DAY));
    for wrong in ["", "26-12-2026", "2026-12-26", "12-26", "12-26-2026-1", "12-xx-2026", "0-1-2026"] {
        assert_eq!(parse_date(wrong), None, "{wrong}");
    }
    let nvidia = |v| driver_version(Vendor::Nvidia, v);
    assert_eq!(nvidia("32.0.15.6094"), "560.94");
    assert_eq!(nvidia("32.0.16.59"), "600.59");
    assert_eq!(nvidia("32.0.16.7"), "600.07");
    assert_eq!(nvidia("1.0"), "1.0");
    assert_eq!(driver_version(Vendor::Amd, "32.0.21025.1024"), "32.0.21025.1024");
}

#[test]
fn the_card_is_judged_by_what_larp_knows_of_it() {
    let of = |cards: Vec<Adapter>, console| {
        let mut pc = Pc::good();
        (pc.gpu, pc.console) = (GpuInfo::from_adapters(cards), console);
        pc.one("card")
    };
    let rtx = |gb| adapter("NVIDIA GeForce RTX 4060", Vendor::Nvidia, gb, "");
    use ConsoleProfile::{SeriesS, SeriesX};
    assert_eq!(of(vec![rtx(8)], SeriesS).state, State::Fine);
    let small = of(vec![rtx(8)], SeriesX);
    assert_eq!((small.state, small.help), (State::Look, Some(Help::Recommended)));
    assert!(small.advice.starts_with("Series S is recommended"), "{}", small.advice);
    assert!(of(vec![rtx(6)], SeriesS).advice.contains("fills 6 GB"));
    // Its memory is not known: not a small card.
    assert_eq!(of(vec![rtx(0)], SeriesX).state, State::Unknown);
    // Without ray tracing LARP does not start.
    let old = of(vec![adapter("NVIDIA GeForce GTX 1080 Ti", Vendor::Nvidia, 11, "")], SeriesX);
    assert_eq!(old.state, State::Look);
    assert!(old.advice.contains("no ray tracing"), "{}", old.advice);
}

/// With more than one the player reads which of them the checks speak of.
#[test]
fn of_two_cards_the_one_used_is_named_first() {
    let mut pc = Pc::good();
    pc.gpu = GpuInfo::from_adapters(vec![
        adapter("Intel(R) UHD Graphics 770", Vendor::Intel, 0, ""),
        adapter("NVIDIA GeForce RTX 4070", Vendor::Nvidia, 12, ""),
    ]);
    assert_eq!(
        pc.one("card").value,
        "NVIDIA GeForce RTX 4070 (12 GB). This PC also has Intel(R) UHD Graphics 770; the game should run on the first"
    );
    assert_eq!(Pc::good().one("card").value, "NVIDIA GeForce RTX 4070 (12 GB)");
}

#[test]
fn the_shader_cache_follows_nvidias_limit_and_other_cards_have_no_such_row() {
    let of = |cache| {
        let mut pc = Pc::good();
        pc.cache = cache;
        pc.one("shader-cache").state
    };
    assert_eq!(of(Some(CacheLimit::Mb(10_239))), State::Look);
    assert_eq!(of(Some(CacheLimit::Mb(10_240))), State::Fine);
    assert_eq!(of(Some(CacheLimit::Mb(0))), State::Look);
    assert_eq!(of(Some(CacheLimit::Driver)), State::Fine);
    let mut amd = Pc::good();
    amd.heap = Heap::NotForThisCard;
    assert!(!amd.checks().iter().any(|c| c.id.starts_with("shader-")));
    let mut none = Pc::good();
    none.heap = Heap::NotInstalled;
    assert_eq!(none.one("shader-heap").state, State::Unknown);
}

#[test]
fn the_windows_version_is_read_from_the_system_line() {
    let of = |os: &str| {
        let mut pc = Pc::good();
        pc.sys.os = os.into();
        pc.one("windows").state
    };
    assert_eq!(of("Windows 10 Pro 22H2 (build 19045)"), State::Fine);
    assert_eq!(of("Windows 10 Pro 1909 (build 18363)"), State::Fine);
    assert_eq!(of("Windows 10 Pro 1903 (build 18362)"), State::Look);
    // A registry that gave no build.
    assert_eq!(of(" (build 0)"), State::Unknown);
    assert_eq!(of("Windows"), State::Unknown);
}

#[test]
fn linux_gets_only_the_checks_that_are_read_there() {
    let mut pc = Pc::good();
    pc.os = Os::Linux;
    let ids: Vec<String> = pc.checks().into_iter().map(|c| c.id).collect();
    assert_eq!(ids, ["ram", "card"]);
}

/// Whatever this machine answers, it is an answer, and the question before Play asks for
/// no more than its two things.
#[test]
fn reading_the_pc_gives_back_every_folder_it_finds() {
    let here = std::env::temp_dir();
    let all = read("no such card", &[(Role::Game, here.clone()), (Role::Saves, here.clone())]);
    assert_eq!(all.driver_date, None);
    let roles: Vec<Role> = all.drives.iter().map(|(role, _)| *role).collect();
    if cfg!(windows) {
        assert_eq!(roles, [Role::Game, Role::Saves]);
        assert!(all.commit.is_some());
    } else {
        assert!(roles.is_empty());
    }
    let quick = read_dangers(&here);
    assert!(quick.ram_speed.is_none() && quick.power_saver.is_none());
    assert!(quick.drives.iter().all(|(role, _)| *role == Role::Saves));
}
