// SPDX-License-Identifier: GPL-3.0-or-later
//! Graphics card detection. Read once from the registry (Windows) or sysfs
//! (Linux), with no child process, and cached for the life of the program.

use super::config::ConsoleProfile;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

impl Vendor {
    pub fn from_pci_id(id: u32) -> Vendor {
        match id {
            0x10de => Vendor::Nvidia,
            0x1002 | 0x1022 => Vendor::Amd,
            0x8086 => Vendor::Intel,
            _ => Vendor::Unknown,
        }
    }
    pub fn from_setting(s: &str) -> Option<Vendor> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nvidia" => Some(Vendor::Nvidia),
            "amd" => Some(Vendor::Amd),
            "arc" | "intel" => Some(Vendor::Intel),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Vendor::Nvidia => "NVIDIA",
            Vendor::Amd => "AMD",
            Vendor::Intel => "Intel",
            Vendor::Unknown => "Unknown",
        }
    }
}

/// Dedicated memory under which Home advises Series S, as `docs/recommended-settings.md`
/// does. The same line LARP draws for its automatic streaming budget (`SMALL_CARD` in
/// `crates/larp-gpu/src/cardmem.rs`): 6 and 8 GB cards, and a 10 GB card that reports a
/// little less. The guide's advice for 12 GB cards is less certain, so nothing is said there.
const SERIES_S_UNDER: u64 = 10 << 30;

/// Dedicated memory under which Home offers the small graphics card profile: a card sold
/// with 6 GB or less, by the line `larp recommend` draws for it (`tier` in
/// `crates/larp-recommend/src/lib.rs`).
const SMALL_CARD_PROFILE_UNDER: u64 = 7_000 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub vendor: Vendor,
    /// Dedicated video memory in bytes; 0 when the system does not say.
    pub vram: u64,
    pub driver: String,
}

impl Adapter {
    /// Whether the name says which card it is; from sysfs only its number is known.
    pub fn model_known(&self) -> bool {
        !self.name.contains("(0x")
    }
    /// A card of its own, as opposed to graphics built into the processor.
    pub fn is_discrete(&self) -> bool {
        // By its memory a card such as the Radeon RX Vega 64, whose name is much like that of
        // graphics in a processor. (Those can reserve several GiB of system memory too:
        // `GpuInfo::from_adapters` puts a card known by its name first.)
        self.is_card_by_name()
            || matches!(self.vendor, Vendor::Amd | Vendor::Intel)
                && !self.name.starts_with(AMD_BUILT_IN)
                && self.vram >= 3 << 30
    }
    /// Whether the name alone says that this is a card of its own.
    fn is_card_by_name(&self) -> bool {
        let n = self.name.to_ascii_lowercase();
        match self.vendor {
            Vendor::Nvidia => true,
            Vendor::Amd if self.name.starts_with(AMD_BUILT_IN) => false,
            Vendor::Amd => {
                let integrated_name = n.ends_with("radeon(tm) graphics")
                    || n.ends_with("radeon graphics")
                    || n.contains("vega")
                    || n.contains("radeon(tm) 6")
                    || n.contains("radeon(tm) 7")
                    || n.contains("radeon(tm) 8");
                !integrated_name
            }
            // Arc A/B-series cards are "Arc(TM) A770", "Arc(TM) B580"; "Arc(TM) Graphics",
            // UHD, Iris and HD are built into the processor.
            Vendor::Intel => {
                n.split("arc").nth(1).is_some_and(|rest| {
                    let model = rest.trim_start_matches("(tm)").trim_start();
                    let mut c = model.chars();
                    // "Arc A-series" is the name given on Linux, where only the id is known.
                    matches!(c.next(), Some('a' | 'b' | 'c'))
                        && c.next().is_some_and(|d| d.is_ascii_digit() || d == '-')
                })
            }
            Vendor::Unknown => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuInfo {
    /// Every real adapter found, the one LARP will most likely run on first.
    pub adapters: Vec<Adapter>,
}

impl GpuInfo {
    /// The card, if it has too little memory for Series X. Never one whose memory is
    /// not known, nor built-in graphics, whose memory is the PC's.
    fn small_card(&self) -> Option<&Adapter> {
        self.primary()
            .filter(|a| a.is_discrete() && a.vram > 0 && a.vram < SERIES_S_UNDER)
    }
    /// Whether a new player should start with Series S.
    pub fn needs_series_s(&self) -> bool {
        self.small_card().is_some()
    }
    /// The memory in GB of a card the small graphics card profile is for.
    pub fn small_card_profile_gb(&self) -> Option<u64> {
        self.small_card()
            .filter(|a| a.vram < SMALL_CARD_PROFILE_UNDER)
            .map(|a| gigabytes(a.vram))
    }
    /// The memory in GB of a card known to have more than 8 GB, too large for the profile.
    /// Never of built-in graphics, which can reserve as much of the PC's memory: the name decides.
    pub fn too_large_for_small_card_profile(&self) -> Option<u64> {
        self.primary()
            .filter(|a| a.is_card_by_name() && a.vram > 8 << 30)
            .map(|a| gigabytes(a.vram))
    }
    /// What Home says under PLAY while Series X is chosen on a card with too little
    /// memory for it, or nothing.
    pub fn console_advice(&self, chosen: ConsoleProfile) -> Option<String> {
        let card = self.small_card()?;
        (chosen == ConsoleProfile::SeriesX).then(|| {
            format!(
                "Note: Series S is recommended for this graphics card ({} GB). Series X needs more card memory and can run much slower.",
                gigabytes(card.vram)
            )
        })
    }
    /// Orders adapters: a discrete card before built-in graphics, then by memory. A card known
    /// by its name comes before one that is only taken for a card for its memory: graphics in a
    /// Ryzen that reserve 8 GB of the PC's memory would else outrank a GeForce with 8 GB.
    /// Software and remote-display adapters (unknown vendor) are dropped.
    pub fn from_adapters(mut adapters: Vec<Adapter>) -> GpuInfo {
        adapters.retain(|a| a.vendor != Vendor::Unknown);
        let rank = |a: &Adapter| (a.is_card_by_name(), a.is_discrete(), a.vram);
        adapters.sort_by_key(|a| std::cmp::Reverse(rank(a)));
        adapters.dedup_by(|a, b| a.name == b.name && a.vram == b.vram);
        GpuInfo { adapters }
    }
    pub fn primary(&self) -> Option<&Adapter> {
        self.adapters.first()
    }
    pub fn vendor(&self) -> Vendor {
        self.primary().map_or(Vendor::Unknown, |a| a.vendor)
    }
    pub fn summary(&self) -> String {
        match self.primary() {
            Some(a) if a.vram > 0 => format!("{} ({} GB)", a.name, gigabytes(a.vram)),
            Some(a) => a.name.clone(),
            None => "No graphics card recognised".into(),
        }
    }
}

/// Whole gigabytes, rounded: a card reports a little less than it is sold with.
fn gigabytes(bytes: u64) -> u64 {
    (bytes + (1 << 29)) >> 30
}

/// Parses `PCI\VEN_10DE&DEV_2684&...` (Windows) or `0x10de` (sysfs).
pub fn parse_vendor_id(text: &str) -> Option<u32> {
    let upper = text.to_ascii_uppercase();
    let hex = match upper.find("VEN_") {
        Some(i) => &upper[i + 4..],
        None => upper.trim().trim_start_matches("0X"),
    };
    let digits: String = hex.chars().take_while(char::is_ascii_hexdigit).collect();
    u32::from_str_radix(&digits, 16)
        .ok()
        .filter(|_| !digits.is_empty())
}

/// Intel's cards of their own, by PCI device id: Arc A-series (0x56xx) and
/// B-series (0xE2xx). Any other Intel id is graphics built into a processor.
pub fn intel_card_series(device: u32) -> Option<char> {
    match device >> 8 {
        0x56 => Some('A'),
        0xE2 => Some('B'),
        _ => None,
    }
}

const AMD_BUILT_IN: &str = "AMD integrated graphics";

/// Known Ryzen graphics functions (AMD display devices in pci.ids). Keep
/// treating other AMD ids as cards: a small Radeon can have little VRAM too.
fn amd_built_in(device: &str) -> bool {
    matches!(
        device.to_ascii_lowercase().as_str(),
        "0x13c0" | "0x164e" | "0x1506" // Granite Ridge, Raphael, Mendocino
        | "0x15dd" | "0x15d8" | "0x1636" | "0x1638" // Raven, Picasso, Renoir, Cezanne
        | "0x164c" | "0x15e7" | "0x163f" | "0x1435" // Lucienne, Barcelo, Van Gogh, Sephiroth
        | "0x164d" | "0x1681" | "0x15bf" | "0x15c8" | "0x164f" // Rembrandt, Phoenix
        | "0x1900" | "0x1901" | "0x150e" | "0x1586" // Hawk Point, Strix
        | "0x1114" | "0x1902" // Krackan
    )
}

/// A name for a card on Linux, where sysfs gives ids and no name. `device` is the
/// id as sysfs has it (`0x56a0`). Intel's drivers do not say how much memory a
/// card has (AMD's does), so an Intel card is known by its id.
pub fn sysfs_name(vendor: Vendor, device: &str, vram: u64) -> String {
    let device = device.trim();
    match (vendor, parse_vendor_id(device).and_then(intel_card_series)) {
        (Vendor::Amd, _) if amd_built_in(device) => format!("{AMD_BUILT_IN} ({device})"),
        (Vendor::Intel, Some(series)) => format!("Intel Arc {series}-series ({device})"),
        (Vendor::Intel, None) if vram >= 3 << 30 => format!("Intel Arc A-series ({device})"),
        _ => format!("{} graphics ({device})", vendor.label()),
    }
}

/// Where Windows keeps an entry for every graphics card it has a driver for. One that was
/// taken out keeps its entry, so which are there now has to be asked ([`present_now`]).
#[cfg(windows)]
pub(crate) const DISPLAY_CLASS: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

/// The cards of `entries` (their number under the display class, `0001`) that are in the PC
/// now, by the driver keys of the devices that are (`{4d36e968-...}\0001`). All of them where
/// Windows did not say (`None`), or named none that has an entry.
#[cfg_attr(not(windows), allow(dead_code))]
fn in_the_pc(entries: Vec<(String, Adapter)>, present: Option<&[String]>) -> Vec<Adapter> {
    let is_there = |entry: &str| {
        present.is_some_and(|keys| {
            keys.iter()
                .any(|k| k.rsplit('\\').next().is_some_and(|n| n.eq_ignore_ascii_case(entry)))
        })
    };
    let known = entries.iter().any(|(entry, _)| is_there(entry));
    entries
        .into_iter()
        .filter(|(entry, _)| !known || is_there(entry))
        .map(|(_, adapter)| adapter)
        .collect()
}

/// The driver keys of the display devices that are in the PC now; `None` if Windows does
/// not say. Asks the device manager's own list, which starts no driver.
#[cfg(windows)]
fn present_now() -> Option<Vec<String>> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT, CM_Get_Device_ID_List_SizeW,
        CM_Get_Device_ID_ListW, CR_SUCCESS,
    };
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let class = DISPLAY_CLASS.rsplit('\\').next()?;
    let filter: Vec<u16> = class.encode_utf16().chain([0]).collect();
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let mut length = 0;
    // SAFETY: a string that ends in 0 and a number of ours to write to.
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut length, filter.as_ptr(), flags) } != CR_SUCCESS {
        return None;
    }
    let mut ids = vec![0u16; length as usize];
    // SAFETY: as above; `ids` has the length that is given.
    if unsafe { CM_Get_Device_ID_ListW(filter.as_ptr(), ids.as_mut_ptr(), length, flags) } != CR_SUCCESS {
        return None;
    }
    let devices = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Enum")
        .ok()?;
    let keys = ids
        .split(|&c| c == 0)
        .filter(|id| !id.is_empty())
        .filter_map(|id| {
            let device = devices.open_subkey(String::from_utf16_lossy(id)).ok()?;
            device.get_value::<String, _>("Driver").ok()
        });
    Some(keys.collect())
}

/// Detected once; later calls return the cached answer.
pub fn detect() -> &'static GpuInfo {
    static INFO: OnceLock<GpuInfo> = OnceLock::new();
    INFO.get_or_init(|| GpuInfo::from_adapters(read_adapters()))
}

/// Read again, as a driver can be installed while the launcher is open.
pub fn detect_now() -> GpuInfo {
    GpuInfo::from_adapters(read_adapters())
}

#[cfg(windows)]
fn read_adapters() -> Vec<Adapter> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let Ok(class) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(DISPLAY_CLASS) else {
        return Vec::new();
    };
    let entries = class
        .enum_keys()
        .flatten()
        .filter(|k| k.len() == 4 && k.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|k| {
            let key = class.open_subkey(&k).ok()?;
            let name: String = key.get_value("DriverDesc").ok()?;
            let id: String = key.get_value("MatchingDeviceId").unwrap_or_default();
            // Not `HardwareInformation.MemorySize`: its 32 bits cannot say 4 GB or more,
            // so a large card would pass for a small one.
            let vram = key
                .get_value::<u64, _>("HardwareInformation.qwMemorySize")
                .unwrap_or(0);
            let adapter = Adapter {
                name,
                vendor: parse_vendor_id(&id).map_or(Vendor::Unknown, Vendor::from_pci_id),
                vram,
                driver: key.get_value("DriverVersion").unwrap_or_default(),
            };
            Some((k, adapter))
        })
        .collect();
    in_the_pc(entries, present_now().as_deref())
}

#[cfg(not(windows))]
fn read_adapters() -> Vec<Adapter> {
    let Ok(cards) = std::fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    cards
        .flatten()
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.starts_with("card") && !n.contains('-')
        })
        .filter_map(|e| {
            let dev = e.path().join("device");
            let read = |f: &str| std::fs::read_to_string(dev.join(f)).ok();
            let vendor = Vendor::from_pci_id(parse_vendor_id(&read("vendor")?)?);
            let device = read("device").unwrap_or_default();
            let vram = read("mem_info_vram_total")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            Some(Adapter {
                name: sysfs_name(vendor, &device, vram),
                vendor,
                vram,
                driver: String::new(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(name: &str, vendor: Vendor, gb: u64) -> Adapter {
        Adapter {
            name: name.into(),
            vendor,
            vram: gb << 30,
            driver: String::new(),
        }
    }

    #[test]
    fn reads_vendor_ids() {
        assert_eq!(
            parse_vendor_id(r"PCI\VEN_10DE&DEV_2684&SUBSYS_88E21043"),
            Some(0x10de)
        );
        assert_eq!(parse_vendor_id("pci\\ven_1002&dev_744c"), Some(0x1002));
        assert_eq!(parse_vendor_id("0x8086\n"), Some(0x8086));
        assert_eq!(parse_vendor_id("ROOT\\BasicRender"), None);
        assert_eq!(parse_vendor_id(""), None);
        assert_eq!(Vendor::from_pci_id(0x1414), Vendor::Unknown);
    }

    #[test]
    fn tells_cards_from_built_in_graphics() {
        assert!(a("NVIDIA GeForce RTX 4070", Vendor::Nvidia, 12).is_discrete());
        assert!(a("AMD Radeon RX 7800 XT", Vendor::Amd, 16).is_discrete());
        assert!(!a("AMD Radeon(TM) Graphics", Vendor::Amd, 0).is_discrete());
        assert!(!a("AMD Radeon(TM) 780M", Vendor::Amd, 0).is_discrete());
        assert!(a("Intel(R) Arc(TM) A770 Graphics", Vendor::Intel, 16).is_discrete());
        assert!(a("Intel(R) Arc(TM) B580 Graphics", Vendor::Intel, 0).is_discrete());
        assert!(!a("Intel(R) Arc(TM) Graphics", Vendor::Intel, 0).is_discrete());
        assert!(!a("Intel(R) UHD Graphics 770", Vendor::Intel, 0).is_discrete());
    }

    #[test]
    fn an_intel_card_is_known_by_its_id_where_the_system_gives_no_name() {
        let card = |device: &str| Adapter {
            name: sysfs_name(Vendor::Intel, device, 0),
            vendor: Vendor::Intel,
            vram: 0,
            driver: String::new(),
        };
        assert_eq!(card("0x56a0\n").name, "Intel Arc A-series (0x56a0)");
        assert!(card("0x56a0\n").is_discrete(), "an A-series card");
        assert!(card("0xe20b").is_discrete(), "a B-series card");
        assert!(
            !card("0x4680").is_discrete(),
            "built into a desktop processor"
        );
        assert!(
            !card("0x7d55").is_discrete(),
            "built into a laptop processor"
        );
        assert!(!card("").is_discrete());
        assert_eq!(
            sysfs_name(Vendor::Amd, "0x744c", 16 << 30),
            "AMD graphics (0x744c)"
        );
    }

    #[test]
    fn a_ryzen_on_linux_does_not_outrank_a_card_with_unknown_memory() {
        let card = |vendor, device, vram| Adapter {
            name: sysfs_name(vendor, device, vram),
            vendor,
            vram,
            driver: String::new(),
        };
        let nvidia = card(Vendor::Nvidia, "0x2783\n", 0);
        for (device, memory) in [
            ("0x13c0\n", 512 << 20),
            ("0x15bf", 4 << 30),
            ("0x15e7", 2 << 30),
            ("0x164E", 0),
        ] {
            let built_in = card(Vendor::Amd, device, memory);
            let info = GpuInfo::from_adapters(vec![built_in.clone(), nvidia.clone()]);
            assert_eq!(info.primary(), Some(&nvidia), "{device}");
            assert!(!built_in.is_discrete(), "{device}");
            assert_eq!(GpuInfo::from_adapters(vec![built_in]).vendor(), Vendor::Amd);
        }
        // A small memory figure alone cannot tell a card from built-in graphics.
        assert!(card(Vendor::Amd, "0x67df", 2 << 30).is_discrete());
        assert!(card(Vendor::Amd, "0x744c", 0).is_discrete());
        assert!(card(Vendor::Amd, "", 0).is_discrete());
    }

    /// Built-in graphics can reserve as much of the PC's memory as a card has, or more.
    #[test]
    fn built_in_graphics_with_much_memory_do_not_outrank_a_card() {
        for built_in in [
            a("AMD Radeon(TM) Graphics", Vendor::Amd, 8),
            a("AMD Radeon(TM) 780M", Vendor::Amd, 16),
            a("AMD Radeon(TM) Vega 8 Graphics", Vendor::Amd, 8),
            a("Intel(R) Arc(TM) 140V GPU (16GB)", Vendor::Intel, 16),
            a("Intel(R) Arc(TM) Graphics", Vendor::Intel, 8),
        ] {
            for card in [
                a("NVIDIA GeForce RTX 4060", Vendor::Nvidia, 8),
                a("NVIDIA GeForce RTX 3050 Laptop GPU", Vendor::Nvidia, 4),
                a("NVIDIA GeForce RTX 5070", Vendor::Nvidia, 0),
                a("AMD Radeon RX 6500 XT", Vendor::Amd, 4),
                a("Intel(R) Arc(TM) A380 Graphics", Vendor::Intel, 6),
            ] {
                for both in [[built_in.clone(), card.clone()], [card.clone(), built_in.clone()]] {
                    let info = GpuInfo::from_adapters(both.to_vec());
                    assert_eq!(info.primary(), Some(&card), "{} beside it", built_in.name);
                }
            }
            // Alone it is what the PC has, with the advice for its memory as before.
            let alone = GpuInfo::from_adapters(vec![built_in.clone()]);
            assert_eq!(alone.needs_series_s(), built_in.vram < SERIES_S_UNDER);
        }
        // A card whose name is like theirs still comes before graphics with little memory.
        let vega = a("Radeon RX Vega", Vendor::Amd, 8);
        let info = GpuInfo::from_adapters(vec![
            a("Intel(R) UHD Graphics 630", Vendor::Intel, 1),
            vega.clone(),
        ]);
        assert_eq!(info.primary(), Some(&vega));
    }

    #[test]
    fn a_laptop_with_two_adapters_uses_the_discrete_card() {
        let info = GpuInfo::from_adapters(vec![
            a("Microsoft Basic Render Driver", Vendor::Unknown, 0),
            a("Intel(R) Iris(R) Xe Graphics", Vendor::Intel, 1),
            a("NVIDIA GeForce RTX 3060 Laptop GPU", Vendor::Nvidia, 6),
        ]);
        assert_eq!(info.vendor(), Vendor::Nvidia);
        assert_eq!(info.adapters.len(), 2);
        assert_eq!(info.summary(), "NVIDIA GeForce RTX 3060 Laptop GPU (6 GB)");

        let amd = GpuInfo::from_adapters(vec![
            a("AMD Radeon(TM) Graphics", Vendor::Amd, 0),
            a("AMD Radeon RX 7600M XT", Vendor::Amd, 8),
        ]);
        assert_eq!(amd.primary().unwrap().name, "AMD Radeon RX 7600M XT");

        let arc = GpuInfo::from_adapters(vec![
            a("AMD Radeon(TM) Graphics", Vendor::Amd, 0),
            a("Intel(R) Arc(TM) A750 Graphics", Vendor::Intel, 8),
        ]);
        assert_eq!(
            arc.vendor(),
            Vendor::Intel,
            "an Arc card beside AMD built-in graphics gets the Arc build"
        );
    }

    /// A player's launcher named the RTX 4070 SUPER that an RX 6650 XT had replaced.
    #[test]
    fn a_card_that_was_taken_out_is_not_the_card() {
        use crate::core::releases::{Flavor, flavors_for};
        use crate::core::Os;
        let old = a("NVIDIA GeForce RTX 4070 SUPER", Vendor::Nvidia, 12);
        let new = a("AMD Radeon RX 6650 XT", Vendor::Amd, 8);
        let entries = || {
            [("0000", &old), ("0001", &new)].map(|(n, card)| (n.to_owned(), card.clone())).to_vec()
        };
        let found = |present: Option<&[&str]>| {
            let keys = present.map(|p| {
                p.iter().map(|n| format!(r"{{4D36E968-E325-11CE-BFC1-08002BE10318}}\{n}")).collect::<Vec<_>>()
            });
            GpuInfo::from_adapters(in_the_pc(entries(), keys.as_deref()))
        };
        let now = found(Some(&["0001"]));
        assert_eq!(now.adapters, [new.clone()]);
        assert_eq!(flavors_for(Os::Windows, now.vendor()), [Flavor::Amd]);
        assert!(now.needs_series_s(), "the advice is for the card that is there");
        // Both there: the one with more memory, as before.
        assert_eq!(found(Some(&["0000", "0001"])).primary(), Some(&old));
        // Windows says nothing, or names a device without an entry: all entries, as before.
        for unknown in [None, Some(&[][..]), Some(&["0007"][..])] {
            assert_eq!(found(unknown).adapters.len(), 2, "{unknown:?}");
        }
        // The new card still without its driver: the old one is not named for it.
        let bare = a("Microsoft Basic Display Adapter", Vendor::Unknown, 0);
        let entries = vec![("0000".to_owned(), old), ("0001".to_owned(), bare)];
        let info = GpuInfo::from_adapters(in_the_pc(entries, Some(&[r"{x}\0001".to_owned()])));
        assert_eq!(info.vendor(), Vendor::Unknown);
    }

    /// Windows names the devices of this PC, and those have entries.
    #[cfg(windows)]
    #[test]
    fn windows_says_which_display_devices_are_there() {
        let class = DISPLAY_CLASS.rsplit('\\').next().unwrap();
        let keys = present_now().expect("the device manager's list");
        for key in keys {
            let (of, number) = key.split_once('\\').expect(&key);
            assert!(of.eq_ignore_ascii_case(class), "{key}");
            assert!(number.len() == 4 && number.bytes().all(|b| b.is_ascii_digit()), "{key}");
        }
    }

    #[test]
    fn series_s_is_advised_only_for_a_known_small_card_set_to_series_x() {
        let with = |vendor, name: &str, vram| {
            GpuInfo::from_adapters(vec![Adapter {
                name: name.into(),
                vendor,
                vram,
                driver: String::new(),
            }])
        };
        let card = |mib: u64| with(Vendor::Nvidia, "Test card", mib << 20);
        let x = ConsoleProfile::SeriesX;
        // Cards report a little under the size they are sold with.
        for (mib, gb) in [(5_980, 6), (7_956, 8), (10_053, 10)] {
            let advice = card(mib).console_advice(x).expect("a small card");
            assert!(advice.contains(&format!("({gb} GB)")), "{advice}");
            assert_eq!(card(mib).console_advice(ConsoleProfile::SeriesS), None);
        }
        for mib in [10_240, 11_264, 12_010, 16_048, 24_142] {
            assert_eq!(card(mib).console_advice(x), None, "{mib} MiB");
        }
        // Memory not known, built-in graphics, no card.
        assert_eq!(card(0).console_advice(x), None);
        let built_in = with(Vendor::Amd, "AMD Radeon(TM) Graphics", 512 << 20);
        assert_eq!(built_in.console_advice(x), None);
        assert_eq!(GpuInfo::default().console_advice(x), None);
        // The profile is for 6 GB and less, and never for a card that is not known.
        for (mib, gb) in [(3_962, 4), (5_980, 6), (6_144, 6)] {
            assert_eq!(card(mib).small_card_profile_gb(), Some(gb), "{mib} MiB");
        }
        for info in [card(7_956), card(24_142), card(0), built_in, GpuInfo::default()] {
            assert_eq!(info.small_card_profile_gb(), None, "{info:?}");
        }
    }

    #[test]
    fn only_a_known_card_with_more_than_8_gb_is_too_large_for_the_profile() {
        let with = |vendor, name: &str, mib: u64| {
            let vram = mib << 20;
            GpuInfo::from_adapters(vec![Adapter { name: name.into(), vendor, vram, driver: String::new() }])
                .too_large_for_small_card_profile()
        };
        let card = |mib| with(Vendor::Amd, "AMD Radeon RX 7800 XT", mib);
        for (mib, gb) in [(10_053, 10), (12_010, 12), (16_304, 16), (24_142, 24)] {
            assert_eq!(card(mib), Some(gb), "{mib} MiB");
        }
        for mib in [0, 3_962, 5_980, 7_956, 8_192] {
            assert_eq!(card(mib), None, "{mib} MiB");
        }
        for (vendor, built_in) in [
            (Vendor::Amd, "AMD Radeon(TM) Graphics"),
            (Vendor::Amd, "AMD Radeon(TM) 780M"),
            (Vendor::Intel, "Intel(R) Arc(TM) 140V GPU (16GB)"),
        ] {
            assert_eq!(with(vendor, built_in, 16_384), None, "{built_in}");
        }
        assert_eq!(GpuInfo::default().too_large_for_small_card_profile(), None);
    }

    #[test]
    fn no_adapter_means_unknown_and_every_build_is_shown() {
        let none = GpuInfo::from_adapters(vec![a(
            "Parsec Virtual Display Adapter",
            Vendor::Unknown,
            0,
        )]);
        assert_eq!(none.vendor(), Vendor::Unknown);
        assert_eq!(none.summary(), "No graphics card recognised");
        assert_eq!(Vendor::from_setting(" ARC "), Some(Vendor::Intel));
        assert_eq!(Vendor::from_setting(""), None);
    }

    #[test]
    fn detection_runs_on_this_machine_and_is_cached() {
        let first = detect() as *const GpuInfo;
        assert_eq!(first, detect() as *const GpuInfo);
    }
}
