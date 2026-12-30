// SPDX-License-Identifier: GPL-3.0-or-later
//! What on this PC can make the game crash or stutter, in plain words, and what the
//! player can do about it. The page that names such things to the player was the idea of
//! the Coroq contributors; the checks and the code are LARP's own.
//!
//! [`checks`] is made from what was read ([`Reading`]) and from what the launcher knows
//! anyway, so every answer can be tested without the PC it is about. Something that could
//! not be read is said to be not known, and never held against the PC.

mod read;
#[cfg(test)]
mod tests;

pub use read::{read, read_dangers};

use super::Os;
use super::config::ConsoleProfile;
use super::gpu::{GpuInfo, Vendor};
use super::links::WindowsPage;
use super::shaderheap::CacheLimit;
use super::sysinfo::SystemInfo;
use super::{recommend, timefmt};
use larp_pccheck::{
    Drive, DriveKind, PageFile, RUN_COMMIT_LEAST_MIB, RUN_COMMIT_MIB, RamSpeed, SystemCommit,
    commit_room_mib, page_file_advice,
};

/// How a check came out, the worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    /// It can end the game, or its saves: asked about before Play.
    Danger,
    /// It can make the game crash or stutter on some PCs.
    Look,
    /// Not known: no sign of a problem.
    Unknown,
    Fine,
}

/// What the button beside an advice does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Help {
    /// Opens a page of Windows' own settings, where the player changes it.
    Windows(WindowsPage),
    /// The driver page of the card's maker.
    Driver(&'static str),
    /// The row with the command, in the launcher's settings.
    ShaderHeap,
    /// The review of the recommended settings.
    Recommended,
}

/// One thing looked at, in words for the player. No path is ever in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Its fixed name, for remembering what the player has seen.
    pub id: String,
    pub state: State,
    pub name: &'static str,
    /// What was found.
    pub value: String,
    /// What it does and what to do about it; empty unless it is a [`State::Danger`] or
    /// [`State::Look`].
    pub advice: String,
    pub help: Option<Help>,
    /// Home says this in a line of its own.
    pub on_home: bool,
}

/// What a folder on a drive is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Game,
    Larp,
    Cache,
    Saves,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Role::Game => "the game",
            Role::Larp => "LARP",
            Role::Cache => "the cache",
            Role::Saves => "your saves",
        }
    }
}

/// What was asked of the system. Everything left out is not known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub commit: Option<SystemCommit>,
    pub page_files: Option<Vec<PageFile>>,
    /// Free bytes of the drives the page files are on, by letter.
    pub page_drives: Vec<(u8, u64)>,
    pub ram_speed: Option<RamSpeed>,
    /// The day the card's driver is from, in Unix seconds.
    pub driver_date: Option<u64>,
    /// Bytes of the card's memory that the processor reaches at once.
    pub card_window: Option<u64>,
    /// Windows' Developer Mode.
    pub developer_mode: Option<bool>,
    pub power_saver: Option<bool>,
    /// The drive each folder is on.
    pub drives: Vec<(Role, Drive)>,
}

impl Reading {
    /// The PC of `--demo` and of the pictures: one that has something worth a look.
    pub fn example() -> Self {
        const GB: u64 = 1 << 30;
        let drive = |letter: char, free, kind| Drive {
            id: letter.to_string(),
            letter: Some(letter as u8),
            free: Some(free * GB),
            kind: Some(kind),
        };
        let (games, system) = (drive('D', 212, DriveKind::HardDisk), drive('C', 86, DriveKind::Ssd));
        Reading {
            commit: Some(SystemCommit { used: 12 * GB, limit: 36 * GB }),
            page_files: Some(vec![PageFile { drive: Some(b'C'), size: 4 * GB, most: 32 * GB }]),
            page_drives: vec![(b'C', 86 * GB)],
            ram_speed: Some(RamSpeed::Below { configured: 2133, rated: 3200 }),
            driver_date: None,
            card_window: Some(8 * GB),
            developer_mode: Some(false),
            power_saver: Some(false),
            drives: vec![
                (Role::Game, games.clone()),
                (Role::Larp, games.clone()),
                (Role::Cache, games),
                (Role::Saves, system),
            ],
        }
    }

    fn page_drive_free(&self, letter: u8) -> Option<u64> {
        self.page_drives
            .iter()
            .find(|(l, _)| *l == letter)
            .map(|(_, free)| *free)
    }
}

/// NVIDIA's shader heap for larp.exe, as far as the launcher knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heap {
    /// Another maker's card, or another system.
    NotForThisCard,
    NotInstalled,
    Asking,
    Failed,
    /// Whether it is too small, and how it is set.
    Known { too_small: bool, line: String },
}

/// Everything the checks are made from.
pub struct Facts<'a> {
    pub os: Os,
    pub reading: &'a Reading,
    pub sys: &'a SystemInfo,
    pub gpu: &'a GpuInfo,
    pub console: ConsoleProfile,
    pub small_card_on: bool,
    pub heap: Heap,
    /// NVIDIA's limit for the shaders it keeps on the drive.
    pub shader_cache: Option<CacheLimit>,
    /// Unix seconds.
    pub now: u64,
}

const DAY: u64 = 86_400;
/// A driver older than this is worth a look.
const OLD_DRIVER_DAYS: u64 = 365;
/// Before this a card that can run LARP had no driver: such a date is a filler.
const FIRST_DRIVER: u64 = 1_514_764_800;
/// LARP's texture cache takes nothing more in while less than this is free on its drive
/// (`docs/faq.md`, question 12).
const CACHE_KEEPS_FREE: u64 = 10 << 30;
/// Less than this on the drive of the saves, and one more save may not fit.
const SAVES_NEED: u64 = 1 << 30;
/// NVIDIA's limit under which `larp.exe nv-profile` advises a larger one, in MiB.
const SHADER_CACHE_ENOUGH_MB: u32 = 10_240;
/// Windows 10 1909, the oldest that the DirectX parts beside larp.exe run on.
const OLDEST_WINDOWS: u32 = 18_363;

/// All checks there are for this system, the worst first.
pub fn checks(facts: &Facts) -> Vec<Check> {
    let mut all = Vec::new();
    if facts.os == Os::Windows {
        all.push(memory_left(facts.reading));
    }
    all.push(ram(facts.sys));
    all.push(card(facts));
    if facts.os == Os::Windows {
        all.push(ram_speed(facts.reading));
        all.push(driver(facts));
        all.extend(card_reach(facts));
        all.extend(shader_heap(&facts.heap));
        all.extend(shader_cache(facts));
        all.extend(drives(facts.reading));
        all.push(windows(facts.sys));
        all.push(power(facts.reading));
    }
    all.sort_by_key(|c| c.state);
    all
}

/// The checks that end in a question before Play, from a fresh reading of the memory
/// and of the drive with the saves.
pub fn dangers(reading: &Reading) -> Vec<Check> {
    let mut found = vec![memory_left(reading)];
    found.extend(drives(reading));
    found.retain(|c| c.state == State::Danger);
    found
}

/// One line for the whole page.
pub fn summary(checks: &[Check]) -> String {
    let count = |state| checks.iter().filter(|c| c.state == state).count();
    let things = |n: usize| match n {
        1 => "1 thing".to_owned(),
        n => format!("{n} things"),
    };
    match (count(State::Danger), count(State::Look)) {
        (0, 0) => "Nothing was found that gets in the game's way.".to_owned(),
        (0, look) => format!("{} worth a look.", things(look)),
        (danger, 0) => format!("{} can end the game.", things(danger)),
        (danger, look) => format!(
            "{} can end the game, and {} worth a look.",
            things(danger),
            if look == 1 { "1 more is".to_owned() } else { format!("{look} more are") }
        ),
    }
}

fn check(id: &str, name: &'static str, state: State, value: impl Into<String>) -> Check {
    Check {
        id: id.to_owned(),
        state,
        name,
        value: value.into(),
        advice: String::new(),
        help: None,
        on_home: false,
    }
}

impl Check {
    fn advise(mut self, advice: impl Into<String>, help: impl Into<Option<Help>>) -> Self {
        self.advice = advice.into();
        self.help = help.into();
        self
    }
    fn said_on_home(mut self) -> Self {
        self.on_home = true;
        self
    }
}

/// Whole gigabytes, rounded down: what is left is not to sound like more.
fn gb(bytes: u64) -> String {
    match bytes >> 30 {
        0 => "less than 1 GB".to_owned(),
        n => format!("{n} GB"),
    }
}

const PAGE_FILE_STEPS: &str = "Close large programs before you play. To solve it for good, let Windows choose the size of its page file, the file for what does not fit into memory: on the page that opens choose \"Advanced system settings\", then under Performance \"Settings\", \"Advanced\", under Virtual memory \"Change\", tick \"Automatically manage paging file size for all drives\", and restart the PC.";

/// What Windows can still hand out: the commit limit, with what the page files can grow
/// by. A run that reaches it crashes, however much memory looks free.
fn memory_left(reading: &Reading) -> Check {
    const ID: &str = "memory-left";
    const NAME: &str = "Memory left for the game";
    let (Some(commit), Some(files)) = (reading.commit, reading.page_files.as_deref()) else {
        return check(ID, NAME, State::Unknown, "Windows did not say.");
    };
    let free_for = |letter| reading.page_drive_free(letter);
    let room = commit_room_mib(commit, files, free_for);
    let found = page_file_advice(Some(commit), Some(files), None, free_for);
    let left = match room >> 10 {
        0 => "Less than 1 GB".to_owned(),
        n => format!("About {n} GB"),
    };
    let value = format!("{left} left. The game needs about {} GB.", RUN_COMMIT_MIB >> 10);
    if let Some(tight) = found.tight {
        let state = if room < RUN_COMMIT_LEAST_MIB { State::Danger } else { State::Look };
        let check = check(ID, NAME, state, value);
        return match found.disk_fix {
            Some(drive) => {
                // The page file leaves a part of the drive free: that has to be there too.
                let missing = (larp_pccheck::PAGE_FILE_DRIVE_RESERVE)
                    .saturating_sub(free_for(drive).unwrap_or(0))
                    .div_ceil(1 << 30);
                check.advise(
                    format!(
                        "When it runs out, the game crashes. Windows cannot make more, because drive {}: is too full for its page file, the file for what does not fit into memory. Free about {} GB there, or close large programs before you play.",
                        char::from(drive),
                        tight.short_gib + missing
                    ),
                    Help::Windows(WindowsPage::Storage),
                )
            }
            None => check.advise(
                format!("When it runs out, the game crashes. {PAGE_FILE_STEPS}"),
                Help::Windows(WindowsPage::About),
            ),
        };
    }
    if let Some(low) = found.low_disk {
        return check(ID, NAME, State::Look, value).advise(
            format!(
                "That is enough now. When you open more programs, Windows cannot make more, because drive {}: has only {} free. Free some space there.",
                char::from(low.drive),
                timefmt::size(low.free_mib << 20)
            ),
            Help::Windows(WindowsPage::Storage),
        );
    }
    check(ID, NAME, State::Fine, value)
}

fn ram(sys: &SystemInfo) -> Check {
    const NAME: &str = "Memory of the PC (RAM)";
    let sold = (sys.ram_mb + 512) >> 10;
    match sold {
        0 => check("ram", NAME, State::Unknown, "The system did not say."),
        1..=16 => check("ram", NAME, State::Look, format!("{sold} GB")).advise(
            "Players with 16 GB report crashes after an hour or two when other programs take a part of it. Close browsers and overlays before you play.",
            None,
        ),
        _ => check("ram", NAME, State::Fine, format!("{sold} GB")),
    }
}

fn ram_speed(reading: &Reading) -> Check {
    const ID: &str = "ram-speed";
    const NAME: &str = "Speed of the memory";
    match reading.ram_speed {
        None => check(ID, NAME, State::Unknown, "The PC did not say."),
        Some(RamSpeed::At(speed)) => check(ID, NAME, State::Fine, format!("{speed} MT/s")),
        Some(RamSpeed::Below { configured, rated }) => check(
            ID,
            NAME,
            State::Look,
            format!("{configured} MT/s, and it is made for {rated} MT/s"),
        )
        .advise(
            "Slow memory costs frames. Switch on its profile, called XMP or EXPO, in the BIOS of the PC; the manual of the mainboard says where. Many laptops do not offer it.",
            None,
        ),
    }
}

/// The card the checks are for. Where the PC has another one the player is told which:
/// LARP takes the one that Windows calls the fastest, and this is the launcher's guess at it.
fn card_line(gpu: &GpuInfo) -> String {
    let used = gpu.summary();
    let others: Vec<String> = gpu
        .adapters
        .iter()
        .skip(1)
        .map(|a| match (a.vram + (1 << 29)) >> 30 {
            0 => a.name.clone(),
            gb => format!("{} ({gb} GB)", a.name),
        })
        .collect();
    if others.is_empty() {
        return used;
    }
    format!("{used}. This PC also has {}; the game should run on the first", others.join(" and "))
}

fn card(facts: &Facts) -> Check {
    const ID: &str = "card";
    const NAME: &str = "Graphics card";
    let value = card_line(facts.gpu);
    let Some(card) = facts.gpu.primary() else {
        return check(ID, NAME, State::Unknown, format!("{value}."));
    };
    let Some(hardware) = recommend::hardware(card, facts.sys, None, facts.os) else {
        return check(ID, NAME, State::Unknown, format!("{value}. How much memory it has is not known."));
    };
    let unsupported = recommend::no_settings(&larp_recommend::propose(&hardware, None).advice);
    if !unsupported.is_empty() {
        return check(ID, NAME, State::Look, value).advise(unsupported, None);
    }
    if !facts.small_card_on
        && let Some(gb) = facts.gpu.small_card_profile_gb()
    {
        return check(ID, NAME, State::Look, value)
            .advise(
                format!("The game fills {gb} GB quickly and then gets very slow. The recommended settings keep it within that."),
                Help::Recommended,
            )
            .said_on_home();
    }
    if let Some(advice) = facts.gpu.console_advice(facts.console) {
        return check(ID, NAME, State::Look, value)
            .advise(advice.trim_start_matches("Note: "), Help::Recommended)
            .said_on_home();
    }
    check(ID, NAME, State::Fine, value)
}

/// The version as the maker counts it: NVIDIA's `610.47` is the end of Windows'
/// `32.0.16.1047`.
fn driver_version(vendor: Vendor, version: &str) -> String {
    if vendor == Vendor::Nvidia {
        let mut parts = version.rsplit('.').map(|p| p.parse::<u32>().ok());
        if let (Some(Some(last @ 0..10_000)), Some(Some(before)), Some(Some(_))) =
            (parts.next(), parts.next(), parts.next())
        {
            let number = before % 10 * 10_000 + last;
            return format!("{}.{:02}", number / 100, number % 100);
        }
    }
    version.to_owned()
}

fn driver(facts: &Facts) -> Check {
    const ID: &str = "driver";
    const NAME: &str = "Graphics driver";
    let Some(card) = facts.gpu.primary() else {
        return check(ID, NAME, State::Unknown, "Windows did not say.");
    };
    let version = match driver_version(card.vendor, card.driver.trim()) {
        v if v.is_empty() => "Its version is not known".to_owned(),
        v => format!("Version {v}"),
    };
    let known = facts
        .reading
        .driver_date
        .filter(|date| (FIRST_DRIVER..=facts.now + DAY).contains(date));
    let Some(date) = known else {
        return check(ID, NAME, State::Unknown, format!("{version}. How old it is, is not known."));
    };
    let value = format!("{version}, from {}", &timefmt::date_time(date)[..10]);
    if facts.now.saturating_sub(date) <= OLD_DRIVER_DAYS * DAY {
        return check(ID, NAME, State::Fine, value);
    }
    let page = match card.vendor {
        Vendor::Nvidia => Some("https://www.nvidia.com/en-us/drivers/"),
        Vendor::Amd => Some("https://www.amd.com/en/support/download/drivers.html"),
        Vendor::Intel => Some("https://www.intel.com/content/www/us/en/download-center/home.html"),
        Vendor::Unknown => None,
    };
    check(ID, NAME, State::Look, value).advise(
        "It is more than a year old. Newer drivers fix crashes. Install the newest one from the maker of your card.",
        page.map(Help::Driver),
    )
}

/// Whether the processor writes into the card's memory directly, which takes Resizable BAR
/// and, before Windows 11 24H2, Developer Mode. Not for graphics built into the processor.
fn card_reach(facts: &Facts) -> Option<Check> {
    const ID: &str = "resizable-bar";
    const NAME: &str = "Direct way into the card's memory";
    facts.gpu.primary().filter(|card| card.is_discrete())?;
    let Some(window) = facts.reading.card_window else {
        return Some(check(ID, NAME, State::Unknown, "Windows did not say."));
    };
    if !larp_pccheck::resizable_bar(window) {
        return Some(check(ID, NAME, State::Look, "Resizable BAR is off").advise(
            "With it LARP writes into the card's memory without a detour. Switch it on in the BIOS of the PC, where it is called Resizable BAR, Smart Access Memory or Above 4G Decoding; the manual of the mainboard says where. Older cards and many laptops do not have it, and the game runs without it.",
            None,
        ));
    }
    let on = "Resizable BAR is on";
    Some(match (windows_build(&facts.sys.os), facts.reading.developer_mode) {
        (Some(build), _) if build >= larp_pccheck::CARD_MEMORY_FROM_BUILD => check(ID, NAME, State::Fine, on),
        (Some(_), Some(true)) => check(ID, NAME, State::Fine, format!("{on}, and so is Developer Mode")),
        (Some(_), Some(false)) => check(ID, NAME, State::Look, format!("{on}, but Windows' Developer Mode is off"))
            .advise(
                "Your Windows lets LARP use Resizable BAR only in Developer Mode. Switch on \"Developer Mode\" on the page that opens. Windows 11 24H2 and newer do not need it.",
                Help::Windows(WindowsPage::Developers),
            ),
        _ => check(ID, NAME, State::Unknown, format!("{on}. Whether your Windows lets LARP use it is not known.")),
    })
}

fn shader_heap(heap: &Heap) -> Option<Check> {
    const ID: &str = "shader-heap";
    const NAME: &str = "NVIDIA shader heap";
    Some(match heap {
        Heap::NotForThisCard => return None,
        Heap::NotInstalled => check(ID, NAME, State::Unknown, "Known once LARP is installed."),
        Heap::Asking => check(ID, NAME, State::Unknown, "Asking the NVIDIA driver…"),
        Heap::Failed => check(ID, NAME, State::Unknown, "The NVIDIA driver did not say."),
        Heap::Known { too_small: false, line } => check(ID, NAME, State::Fine, line.as_str()),
        Heap::Known { too_small: true, line } => check(ID, NAME, State::Look, line.as_str())
            .advise(
                "It is set once, with a command that Settings shows you. Windows asks for an administrator then.",
                Help::ShaderHeap,
            )
            .said_on_home(),
    })
}

fn shader_cache(facts: &Facts) -> Option<Check> {
    const ID: &str = "shader-cache";
    const NAME: &str = "NVIDIA shader cache";
    if facts.heap == Heap::NotForThisCard {
        return None;
    }
    let small = |value: String| {
        check(ID, NAME, State::Look, value).advise(
            "Shaders that do not fit are made anew, which takes time in the menu and can stutter. In the NVIDIA Control Panel, under \"Manage 3D settings\", \"Global Settings\", \"Shader Cache Size\", choose a larger limit, or \"Unlimited\" if the drive has room.",
            None,
        )
    };
    Some(match facts.shader_cache {
        None => check(ID, NAME, State::Unknown, "The NVIDIA driver was not asked or did not say."),
        Some(CacheLimit::Unlimited) => check(ID, NAME, State::Fine, "No limit"),
        Some(CacheLimit::Driver) => check(ID, NAME, State::Fine, "The driver's own limit"),
        Some(CacheLimit::Mb(0)) => small("Switched off".to_owned()),
        Some(CacheLimit::Mb(mb)) if mb < SHADER_CACHE_ENOUGH_MB => {
            small(format!("Limited to {}", timefmt::size(u64::from(mb) << 20)))
        }
        Some(CacheLimit::Mb(mb)) => check(
            ID,
            NAME,
            State::Fine,
            format!("Up to {}", timefmt::size(u64::from(mb) << 20)),
        ),
    })
}

/// One check per drive, however many of the folders are on it.
fn drives(reading: &Reading) -> Vec<Check> {
    let mut found: Vec<(&Drive, Vec<Role>)> = Vec::new();
    for (role, drive) in &reading.drives {
        match found.iter_mut().find(|(d, _)| d.id == drive.id) {
            Some((_, roles)) => roles.push(*role),
            None => found.push((drive, vec![*role])),
        }
    }
    if found.is_empty() {
        return vec![check(
            "drives",
            "Drive of the game",
            State::Unknown,
            "Not known.",
        )];
    }
    found.iter().map(|(drive, roles)| one_drive(drive, roles)).collect()
}

fn one_drive(drive: &Drive, roles: &[Role]) -> Check {
    let labels: Vec<&str> = roles.iter().map(|r| r.label()).collect();
    let with = match labels.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, before)) => format!("{} and {last}", before.join(", ")),
        None => String::new(),
    };
    let place = drive
        .letter
        .map_or("For".to_owned(), |l| format!("{}: for", char::from(l)));
    let kind = match drive.kind {
        Some(DriveKind::Ssd) => "SSD",
        Some(DriveKind::HardDisk) => "Hard disk",
        None => "Windows does not say whether it is an SSD",
    };
    let free = drive.free.map_or("free space not known".to_owned(), |f| {
        format!("{} free", gb(f))
    });
    let value = format!("{place} {with}. {kind}, {free}.");
    let id = format!("drive-{}", drive.letter.map_or("x".to_owned(), |l| char::from(l).to_string()));
    let check = |state| check(&id, "Drive", state, value.clone());
    let less_than = |need: u64| drive.free.is_some_and(|f| f < need);
    // Played from: what is read while the game runs.
    let played = roles.iter().any(|r| *r != Role::Saves);
    let mut advice = Vec::new();
    let mut state = State::Look;
    if roles.contains(&Role::Saves) && less_than(SAVES_NEED) {
        state = State::Danger;
        advice.push("Your next save may not fit there any more. Free some space before you play.");
    } else if roles.contains(&Role::Cache) && less_than(CACHE_KEEPS_FREE) {
        advice.push("LARP keeps no more textures ready while less than 10 GB is free there, which can stutter. Free some space.");
    }
    let full = !advice.is_empty();
    if played && drive.kind == Some(DriveKind::HardDisk) {
        advice.push("On a hard disk the first start takes long, textures come late, and the game can stop for a second or more. If you have an SSD, move the game, LARP and the cache there.");
    }
    if !advice.is_empty() {
        let help = full.then_some(Help::Windows(WindowsPage::Storage));
        return check(state).advise(advice.join(" "), help);
    }
    if drive.free.is_none() || (played && drive.kind.is_none()) {
        return check(State::Unknown);
    }
    check(State::Fine)
}

/// The build in the text of [`SystemInfo::os`]; `None` when it has none.
fn windows_build(os: &str) -> Option<u32> {
    let (_, rest) = os.split_once("(build ")?;
    rest.split_once(')')?.0.parse().ok().filter(|build| *build != 0)
}

fn windows(sys: &SystemInfo) -> Check {
    const ID: &str = "windows";
    const NAME: &str = "Windows";
    match windows_build(&sys.os) {
        None => check(ID, NAME, State::Unknown, "Its version is not known."),
        Some(build) if build < OLDEST_WINDOWS => {
            check(ID, NAME, State::Look, sys.os.as_str()).advise(
                "LARP brings newer parts of DirectX, and those need Windows 10 version 1909 or later. Install the updates for Windows.",
                Help::Windows(WindowsPage::Update),
            )
        }
        Some(_) => check(ID, NAME, State::Fine, sys.os.as_str()),
    }
}

fn power(reading: &Reading) -> Check {
    const ID: &str = "power";
    const NAME: &str = "Power plan";
    match reading.power_saver {
        None => check(ID, NAME, State::Unknown, "Windows did not say."),
        Some(false) => check(ID, NAME, State::Fine, "Power saver is off"),
        Some(true) => check(ID, NAME, State::Look, "Power saver is on")
            .advise(
                "It slows the processor down, and the game can stutter. Choose Balanced or High performance.",
                Help::Windows(WindowsPage::Power),
            )
            .said_on_home(),
    }
}
