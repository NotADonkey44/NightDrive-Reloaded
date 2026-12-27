// SPDX-License-Identifier: GPL-3.0-or-later
//! NVIDIA's shader heap for larp.exe: what the driver has it at, as `larp.exe nv-profile`
//! tells it, and the command that sets the size for the card. Only read here: setting it
//! needs an administrator, and the launcher does not ask for one.

use larp_recommend::{SHADER_HEAP_ENOUGH_MB, shader_heap_mb, shader_heap_mib};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Loading the driver's profiles takes a second or so.
pub(crate) const LONGEST: Duration = Duration::from_secs(20);

/// The driver's profile that applies to larp.exe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Profile {
    /// LARP's own, or none yet: `nv-profile --mb` sets the size.
    Larp,
    /// Another program's, by its name: `nv-profile --mb` refuses to change it.
    Other(String),
    /// One found by the full path of larp.exe, which `nv-profile --mb` does not reach.
    ByPath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderHeap {
    /// MiB; `None`: not set, so the driver's own 512 MiB.
    pub mb: Option<u32>,
    pub profile: Profile,
}

impl ShaderHeap {
    /// Whether it is so small that the game is known to crash with it.
    pub fn too_small(&self) -> bool {
        self.mb.is_none_or(|mb| mb < SHADER_HEAP_ENOUGH_MB)
    }

    /// The size the command is to set, for a card with `card_mb` of memory: none when it
    /// is set already or the command would not reach it.
    pub fn to_set(&self, card_mb: u64) -> Option<u32> {
        let mb = shader_heap_mb(card_mb);
        let needs = if card_mb == 0 { self.too_small() } else { self.mb != Some(mb) };
        (self.profile == Profile::Larp && needs).then_some(mb)
    }

    /// How it is set, and the size for the card named `card` with `card_mb` of memory.
    pub fn describe(&self, card: &str, card_mb: u64) -> String {
        let is = match self.mb {
            Some(mb) => format!("Set to {mb} MiB for larp.exe."),
            None => "Not set for larp.exe, so it is the driver's 512 MiB. The game can crash with that (0x887A0005).".to_owned(),
        };
        let place = match &self.profile {
            Profile::Larp => String::new(),
            Profile::Other(name) => format!(
                " larp.exe is in the NVIDIA profile \"{name}\" of another program. Set the size there, in NVIDIA Profile Inspector."
            ),
            Profile::ByPath => {
                " The driver finds larp.exe by its full path in a profile that LARP does not change. Set the size there, in NVIDIA Profile Inspector.".to_owned()
            }
        };
        format!("{is} {}{place}", recommended(card, card_mb))
    }
}

/// The size recommended for the card named `card` with `card_mb` of memory, 0 when that is
/// not known. It is named because a PC can have two, and the game may run on the other one.
pub fn recommended(card: &str, card_mb: u64) -> String {
    let name = match card.trim() {
        "" => "this card",
        name => name,
    };
    let memory = match (card_mb + 512) >> 10 {
        0 => String::new(),
        gb => format!(" ({gb} GB)"),
    };
    format!(
        "Recommended for {name}{memory}: {} MiB.",
        shader_heap_mb(card_mb)
    )
}

/// The command for PowerShell. An administrator's opens in another folder, so `exe` is
/// named in full, in single quotes, where only a quote has to be doubled. PowerShell
/// takes the typographic ones as quotes too.
pub fn command(exe: &Path, mb: u32) -> String {
    let mut path = String::new();
    for c in exe.to_string_lossy().chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201B}') {
            path.push(c);
        }
        path.push(c);
    }
    format!("& '{path}' nv-profile --mb {mb}")
}

/// How much of the shaders it made for games the driver keeps on the drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheLimit {
    /// Nothing is set, so it is the driver's own limit.
    Driver,
    /// MiB; 0 is switched off.
    Mb(u32),
    Unlimited,
}

/// Asks the driver through `exe`, without a window: the shader heap, and the limit of the
/// driver's shader cache when it is said.
pub fn read(exe: &Path) -> (Result<ShaderHeap, String>, Option<CacheLimit>) {
    match ask(exe) {
        Err(why) => (Err(why), None),
        Ok((out, err)) => (
            parse(&out, &err).ok_or_else(|| "The NVIDIA driver gave larp.exe no answer.".to_owned()),
            cache_limit(&out),
        ),
    }
}

/// What `larp.exe nv-profile` printed, and what it printed as errors.
fn ask(exe: &Path) -> Result<(String, String), String> {
    let mut cmd = Command::new(exe);
    cmd.arg("nv-profile")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("larp.exe could not be started ({e})."))?;
    let (out, err) = (gather(child.stdout.take()), gather(child.stderr.take()));
    let start = Instant::now();
    while !matches!(child.try_wait(), Ok(Some(_))) {
        if start.elapsed() > LONGEST {
            let _ = child.kill();
            let _ = child.wait();
            return Err("larp.exe did not answer.".to_owned());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let text = |pipe: JoinHandle<String>| pipe.join().unwrap_or_default();
    Ok((text(out), text(err)))
}

/// Reads `pipe` to its end on a thread of its own: a full one would hold larp.exe back.
fn gather(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// What `larp.exe nv-profile` printed (`report_heap` in `apps/larp/src/nvprofile.rs`).
fn parse(out: &str, err: &str) -> Option<ShaderHeap> {
    // LARP's own profile has "(shader heap)" in its name, so the comma counts.
    let (before, size) = out.lines().find_map(|l| l.split_once(", shader heap "))?;
    let mb = if size.starts_with("not set") {
        None
    } else {
        // The text rounds fractional MiB to two decimals; the accompanying
        // hexadecimal DWORD is the exact configured byte count.
        let (_, raw) = size.split_once(" MiB (0x")?;
        let (hex, _) = raw.split_once(')')?;
        if hex.len() != 8 {
            return None;
        }
        Some(shader_heap_mib(u32::from_str_radix(hex, 16).ok()?))
    };
    let name = before
        .split_once(": profile \"")
        .and_then(|(_, rest)| rest.split_once("\", matched application"))
        .map(|(name, _)| name);
    let profile = match name {
        _ if err.contains("did not identify the same profile") => Profile::ByPath,
        Some(name) if name != "Larp (shader heap)" => Profile::Other(name.to_owned()),
        _ => Profile::Larp,
    };
    Some(ShaderHeap { mb, profile })
}

/// The limit of the driver's shader cache for larp.exe: its own profile's, or else the
/// one for all programs (`report_heap` and `report_global_dxcache` in
/// `apps/larp/src/nvprofile.rs`).
fn cache_limit(out: &str) -> Option<CacheLimit> {
    let read = |text: &str| {
        if text.starts_with("not set") {
            Some(CacheLimit::Driver)
        } else if text.starts_with("Unlimited") {
            Some(CacheLimit::Unlimited)
        } else if text.starts_with("Disabled") {
            Some(CacheLimit::Mb(0))
        } else {
            text.split_once(" MiB (0x")?.0.parse().ok().map(CacheLimit::Mb)
        }
    };
    let own = out
        .lines()
        .find_map(|l| l.split_once(", dxcache cap "))
        .map(|(_, text)| read(text));
    match own {
        Some(Some(CacheLimit::Driver)) | None => out
            .lines()
            .find_map(|l| l.strip_prefix("global NVIDIA shader disk cache: cap "))
            .and_then(read),
        Some(own) => own,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLOBAL: &str = "global NVIDIA shader disk cache: cap not set (driver default)\r\n";
    const TAIL: &str = ", dxcache dir not set (driver default), dxcache cap not set (inherits global/driver default)\r\n";

    fn heap(mb: Option<u32>, profile: Profile) -> ShaderHeap {
        ShaderHeap { mb, profile }
    }

    /// The lines are those of `report_heap`.
    #[test]
    fn what_larp_prints_is_understood() {
        let row = |name: &str, size: &str| {
            format!(
                "{GLOBAL}larp.exe: profile \"{name}\", matched application \"larp.exe\" (lookup \"C:\\Larp\\bin\\larp.exe\"), shader heap {size}{TAIL}"
            )
        };
        let own = "Larp (shader heap)";
        for (text, want) in [
            (
                row(own, "2048 MiB (0x80000000)"),
                heap(Some(2048), Profile::Larp),
            ),
            (
                row(own, "not set (the driver's 512 MiB)"),
                heap(None, Profile::Larp),
            ),
            (
                row(own, "1.75 MiB (0x001C0000)"),
                heap(Some(2), Profile::Larp),
            ),
            (
                row("Some Other Game", "1024 MiB (0x40000000)"),
                heap(Some(1024), Profile::Other("Some Other Game".into())),
            ),
            (
                format!(
                    "{GLOBAL}larp.exe: in no profile, shader heap not set (the driver's 512 MiB), dxcache dir not set (driver default); lookup \"C:\\Larp\\bin\\larp.exe\"\r\n"
                ),
                heap(None, Profile::Larp),
            ),
        ] {
            assert_eq!(parse(&text, ""), Some(want), "{text}");
        }
        let by_path = "C:\\Larp\\bin\\larp.exe: the basename lookup did not identify the same profile. `nv-profile --mb` uses basenames";
        assert_eq!(
            parse(&row(own, "1024 MiB (0x40000000)"), by_path),
            Some(heap(Some(1024), Profile::ByPath))
        );
        assert_eq!(parse(GLOBAL, ""), None);
        assert_eq!(parse("", "Error: nvapi64.dll was not found"), None);
    }

    /// The lines are those of `report_heap` and `report_global_dxcache`.
    #[test]
    fn the_limit_of_the_shader_cache_is_larps_own_or_the_one_for_all() {
        let global = |cap: &str| format!("global NVIDIA shader disk cache: cap {cap}\r\n");
        let own = |cap: &str| {
            format!(
                "larp.exe: profile \"Larp (shader heap)\", matched application \"larp.exe\" (lookup \"larp.exe\"), shader heap 1024 MiB (0x40000000), dxcache dir not set (driver default), dxcache cap {cap}\r\n"
            )
        };
        let inherits = own("not set (inherits global/driver default)");
        for (text, want) in [
            (format!("{GLOBAL}{inherits}"), Some(CacheLimit::Driver)),
            (global("5120 MiB (0x00001400)") + &inherits, Some(CacheLimit::Mb(5120))),
            (global("Unlimited (0xFFFFFFFF), dir \"C:\\Cache\"") + &inherits, Some(CacheLimit::Unlimited)),
            (global("Disabled (0 MiB)") + &inherits, Some(CacheLimit::Mb(0))),
            // LARP's own profile goes before the one for all programs.
            (global("5120 MiB (0x00001400)") + &own("16384 MiB (0x00004000)"), Some(CacheLimit::Mb(16_384))),
            (global("5120 MiB (0x00001400)") + "larp.exe: in no profile", Some(CacheLimit::Mb(5120))),
            // Neither said, or not in words known here.
            ("global NVIDIA shader disk cache: could not be read (0x5)\r\n".to_owned() + &inherits, None),
            (global("5120 MiB (0x00001400)") + &own("some new words"), None),
            (String::new(), None),
        ] {
            assert_eq!(cache_limit(&text), want, "{text}");
        }
    }

    #[test]
    fn the_size_follows_the_cards_memory() {
        let (eight, ten, twelve) = (8_188, 10_240, 12_282);
        let unset = heap(None, Profile::Larp);
        assert_eq!(unset.to_set(eight), Some(1024));
        assert_eq!(unset.to_set(ten), Some(1024));
        assert_eq!(unset.to_set(twelve), Some(2048));
        assert!(unset.too_small());
        let name = "NVIDIA GeForce RTX 3070 Ti";
        assert!(
            unset
                .describe(name, eight)
                .ends_with("Recommended for NVIDIA GeForce RTX 3070 Ti (8 GB): 1024 MiB.")
        );
        assert!(
            unset
                .describe("", 0)
                .ends_with("Recommended for this card: 1024 MiB.")
        );

        let set = heap(Some(1024), Profile::Larp);
        assert!(!set.too_small() && set.to_set(eight).is_none());
        assert!(set.describe(name, eight).starts_with("Set to 1024 MiB"));
    }

    #[test]
    fn fractional_heap_status_uses_raw_bytes_and_unknown_card_does_not_lower_a_heap() {
        let row = |bytes, label| format!(
            "larp.exe: profile \"Larp (shader heap)\", matched application \"larp.exe\", shader heap {label} MiB (0x{bytes:08X})"
        );
        let below = (1024u32 << 20) - (1 << 19) - 1;
        let boundary = below + 1;
        // These different values have the same displayed two-decimal label.
        for (bytes, mb, too_small) in [(below, 1023, true), (boundary, 1024, false)] {
            let got = parse(&row(bytes, "1023.5"), "").unwrap();
            assert_eq!(got.mb, Some(mb));
            assert_eq!(got.too_small(), too_small);
        }
        assert!(parse(&row(boundary, "1023.5").replace("0x", "0y"), "").is_none());
        assert_eq!(heap(Some(2048), Profile::Larp).to_set(0), None);
        assert_eq!(heap(None, Profile::Larp).to_set(0), Some(1024));
        assert_eq!(heap(Some(2048), Profile::Larp).to_set(8192), Some(1024));
    }

    /// The command is refused in another program's profile and does nothing for one
    /// found by the full path, so it is not offered there.
    #[test]
    fn a_profile_the_command_does_not_reach_gets_none() {
        for profile in [Profile::Other("Some Other Game".into()), Profile::ByPath] {
            let heap = heap(None, profile);
            assert_eq!(heap.to_set(8_192), None);
            assert!(heap.describe("", 8_192).contains("NVIDIA Profile Inspector"));
        }
    }

    #[test]
    fn the_command_names_larp_in_full() {
        assert_eq!(
            command(Path::new(r"C:\My Games\Larp\bin\larp.exe"), 1024),
            r"& 'C:\My Games\Larp\bin\larp.exe' nv-profile --mb 1024"
        );
        assert_eq!(
            command(Path::new("D:\\$a\\O'N\u{2019}s\\larp.exe"), 2048),
            "& 'D:\\$a\\O''N\u{2019}\u{2019}s\\larp.exe' nv-profile --mb 2048"
        );
    }
}
