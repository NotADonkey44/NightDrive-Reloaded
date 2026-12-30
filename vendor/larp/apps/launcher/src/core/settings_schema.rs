// SPDX-License-Identifier: GPL-3.0-or-later
//! The LARP switches the Settings page offers, as documented in LARP's
//! `docs/environment-variables.md` and `options.ini`. "Default" always means the
//! line is removed and LARP decides; the launcher never invents a value.

use super::Os;
use super::inifile::KeyValueFile;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// `user.env` on Windows, `launch.ini` on Linux. A setting that the F10 menu has
    /// too is written to that menu's own file instead (see `gamesettings`).
    Env,
    /// `options.ini` in the Larp folder.
    Options,
    /// `controls.ini` in the Larp folder. Optional: the game writes it when a control
    /// is changed in its own menu, and the launcher only edits one that exists.
    Controls,
    /// Linux only: `linux.env`, where LARP's start script wants folders named. No
    /// setting is listed under it; `Setting::file_on` chooses it by the key.
    LinuxEnv,
}

/// What LARP's Linux start script (`linux/run.sh`) does with a `LARP_*` switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnLinux {
    /// Passed on from `launch.ini`.
    Used,
    /// A folder: refused in `launch.ini`, read from `linux.env`.
    LinuxEnv,
    /// Not passed on from `launch.ini`, so a line for it there does nothing.
    NotUsed,
}

/// The switches `launch.ini` may set: `LARP_LAUNCH_INI_KEYS` in LARP's
/// `linux/common.sh` as of v1.4, in its order. A line for any other name is skipped
/// there with a warning.
pub const LAUNCH_INI_KEYS: &[&str] = &[
    "LARP_CVV",
    "LARP_D3D12_DRED",
    "LARP_DISPLAY_MODE",
    "LARP_FRAME_GENERATION",
    "LARP_FRAME_GENERATOR",
    "LARP_FRAME_RATE",
    "LARP_GUARD_HOT",
    "LARP_HDR",
    "LARP_HOST_RAM_FLOOR_MB",
    "LARP_KEEP_DRAWN_PIPELINES",
    "LARP_KEEP_GRAPHICS_PIPELINES",
    "LARP_KEEP_WORLD_LOAD",
    "LARP_LANGUAGE",
    "LARP_LOG",
    "LARP_MEMORY_ORPHANS",
    "LARP_NO_TEARING",
    "LARP_PERF_OVERLAY",
    "LARP_PIPELINE_BLOBS",
    "LARP_PIPELINE_HOLD_PRIORITY",
    "LARP_PIPELINE_WAIT_MS",
    "LARP_PRELOAD",
    "LARP_PRELOAD_THREADS",
    "LARP_PROMPTS",
    "LARP_QUAD_VARIANT_WAIT",
    "LARP_RADV_TRANSFER_QUEUE",
    "LARP_REFLEX",
    "LARP_REFLEX_SLEEP",
    "LARP_RESOLUTION",
    "LARP_SHADOW_SHARPNESS",
    "LARP_SHARPENING",
    "LARP_STACKS_AT_KILL",
    "LARP_TEXTURE_DETAIL",
    "LARP_TITLE_MEMORY",
    "LARP_UMA",
    "LARP_UPSCALER",
    "LARP_UPSCALER_SCALE",
    "LARP_WINE_NO_SPARSE",
    "LARP_WORKER_STACK_MB",
];

/// The folders the launcher sets. On Linux they go to `linux.env`, written the way
/// larp.exe is given them (`Z:\home\...`).
pub const LINUX_ENV_KEYS: &[&str] = &[
    "LARP_CACHE_DIR",
    "LARP_DATA_DIR",
    "LARP_DLSS_PATH",
    "LARP_PIPELINE_CACHE_DIR",
];

/// Said beside a setting the Linux start script does not pass on.
pub const NOT_ON_LINUX: &str = "Not used by the Linux build of LARP.";

pub fn on_linux(key: &str) -> OnLinux {
    if LAUNCH_INI_KEYS.contains(&key) {
        OnLinux::Used
    } else if LINUX_ENV_KEYS.contains(&key) {
        OnLinux::LinuxEnv
    } else {
        OnLinux::NotUsed
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// (value written, label shown).
    Choice(&'static [(&'static str, &'static str)]),
    /// Free text with a hint; `validate` says whether a value is acceptable.
    Text {
        hint: &'static str,
        validate: fn(&str) -> bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub group: &'static str,
    pub target: Target,
    pub kind: Kind,
    /// What LARP does when the line is absent, in words.
    pub default: &'static str,
    /// Marked in the UI with the word "Experimental", not by colour.
    pub experimental: bool,
}

const ON_OFF: &[(&str, &str)] = &[("1", "On"), ("0", "Off")];

fn number_in(v: &str, lo: u32, hi: u32) -> bool {
    v.parse::<u32>().is_ok_and(|n| (lo..=hi).contains(&n))
}
/// The steps the F10 menu has for the two HDR values. The variables take any number;
/// one that is not a step stays where it is and is shown as set by hand.
const PEAK_NITS: &[(&str, &str)] = &[
    ("400", "400"),
    ("600", "600"),
    ("800", "800"),
    ("1000", "1000"),
    ("1500", "1500"),
    ("2000", "2000"),
    ("4000", "4000"),
];
const PAPER_WHITE_NITS: &[(&str, &str)] = &[
    ("80", "80"),
    ("100", "100"),
    ("120", "120"),
    ("150", "150"),
    ("203", "203"),
    ("250", "250"),
    ("300", "300"),
    ("400", "400"),
    ("500", "500"),
];
/// The output sizes LARP has (`resolution` in its `settings.rs`). It refuses any other.
const RESOLUTIONS: &[(&str, &str)] = &[
    ("3840x2160", "3840 x 2160 (4K)"),
    ("2560x1440", "2560 x 1440 (1440p)"),
    ("1920x1080", "1920 x 1080 (1080p)"),
    ("1664x936", "1664 x 936 (936p)"),
    ("1280x720", "1280 x 720 (720p)"),
    ("5120x1440", "5120 x 1440 (ultrawide 32:9)"),
    ("3440x1440", "3440 x 1440 (ultrawide 21:9)"),
    ("3840x1200", "3840 x 1200 (ultrawide 32:10)"),
    ("2880x1800", "2880 x 1800 (16:10)"),
    ("2560x1600", "2560 x 1600 (16:10)"),
    ("1920x1200", "1920 x 1200 (16:10)"),
    ("1280x800", "1280 x 800 (16:10)"),
];
/// LARP's short names for some of those sizes, as a line written by hand or by the
/// first version of this launcher may have them.
const RESOLUTION_NAMES: &[(&str, &str)] = &[
    ("4k", "3840x2160"),
    ("2160p", "3840x2160"),
    ("1440p", "2560x1440"),
    ("1080p", "1920x1080"),
    ("936p", "1664x936"),
    ("720p", "1280x720"),
];
fn memory_budget(v: &str) -> bool {
    v == "default" || number_in(v, 1, 1_048_576)
}
fn folder(v: &str) -> bool {
    !v.trim().is_empty() && !v.contains(['\n', '\r', '"'])
}
fn log_filter(v: &str) -> bool {
    !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_:=,".contains(c))
}

const fn s(
    key: &'static str,
    label: &'static str,
    group: &'static str,
    target: Target,
    kind: Kind,
    default: &'static str,
    help: &'static str,
) -> Setting {
    Setting {
        key,
        label,
        help,
        group,
        target,
        kind,
        default,
        experimental: false,
    }
}
const fn x(mut setting: Setting) -> Setting {
    setting.experimental = true;
    setting
}

pub const GROUP_DISPLAY: &str = "Display";
pub const GROUP_UPSCALING: &str = "Upscaling and frame generation";
pub const GROUP_PERFORMANCE: &str = "Performance";
pub const GROUP_INPUT: &str = "Input";
pub const GROUP_MODS: &str = "Mods and safety";
pub const GROUP_DIAGNOSTICS: &str = "Diagnostics";
pub const GROUP_CONTROLS: &str = "Controls file (controls.ini)";

pub const SETTINGS: &[Setting] = &[
    s(
        "frame_rate",
        "Frame rate target",
        GROUP_DISPLAY,
        Target::Options,
        Kind::Choice(&[("30", "30"), ("40", "40"), ("60", "60")]),
        "60 in a new package",
        "Frames a second the game aims for. Set at every start, so the F10 menu cannot change it: change it here.",
    ),
    s(
        "LARP_RESOLUTION",
        "Resolution",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(RESOLUTIONS),
        "the game's own",
        "Output size at start. These are all the sizes LARP can use.",
    ),
    s(
        "LARP_DISPLAY_MODE",
        "Window mode",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(&[
            ("windowed", "Windowed"),
            ("borderless", "Borderless full screen"),
        ]),
        "windowed",
        "Borderless covers the monitor without a frame. Alt+Enter switches while playing.",
    ),
    s(
        "LARP_TEARING",
        "Allow tearing",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(ON_OFF),
        "on",
        "On shows each frame at once, which is what G-SYNC and FreeSync need. Off keeps frames from changing in the middle of the screen. Needs LARP v1.4.1 or newer.",
    ),
    s(
        "LARP_HDR",
        "HDR10 output",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(ON_OFF),
        "off",
        "Needs HDR switched on in Windows.",
    ),
    s(
        "LARP_HDR_MAX_NITS",
        "HDR peak brightness (nits)",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(PEAK_NITS),
        "read from the display",
        "Peak luminance reported to the game in HDR10 mode.",
    ),
    s(
        "LARP_HDR_PAPER_WHITE",
        "HDR interface brightness (nits)",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(PAPER_WHITE_NITS),
        "150",
        "Brightness of the HUD and menus when HDR10 is on.",
    ),
    x(s(
        "LARP_DEPTH_OF_FIELD",
        "Depth of field",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(ON_OFF),
        "on",
        "The blur of what the camera is not focused on, in play and in cutscenes. Off keeps the whole picture in focus. A change counts from the next start of the game.",
    )),
    s(
        "LARP_PERF_OVERLAY",
        "Performance panel",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(&[("mini", "Small"), ("1", "Medium"), ("full", "Large"), ("0", "Off")]),
        "off",
        "Frame rate and frame times in a corner of the picture. F9 changes it while playing.",
    ),
    s(
        "LARP_PANEL_OPACITY",
        "Performance panel: background",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(&[
            ("0", "0% (none)"),
            ("25", "25%"),
            ("50", "50%"),
            ("75", "75%"),
            ("100", "100% (solid)"),
        ]),
        "50%",
        "How solid the background behind the performance panel is.",
    ),
    s(
        "LARP_PANEL_COLOR",
        "Performance panel: colour",
        GROUP_DISPLAY,
        Target::Env,
        Kind::Choice(&[
            ("black", "Black"),
            ("plum", "Plum"),
            ("graphite", "Graphite"),
            ("navy", "Navy"),
            ("petrol", "Petrol"),
            ("forest", "Forest"),
            ("wine", "Wine"),
            ("violet", "Violet"),
            ("brown", "Brown"),
            ("midnight", "Midnight"),
        ]),
        "black",
        "The colour of the background behind the performance panel.",
    ),
    s(
        "LARP_UPSCALER",
        "Upscaler",
        GROUP_UPSCALING,
        Target::Env,
        Kind::Choice(&[
            ("dlss", "NVIDIA DLSS"),
            ("fsr", "AMD FSR"),
            ("dittosr", "DittoSR"),
            ("xess", "Intel XeSS"),
            ("off", "Off (the game's own)"),
        ]),
        "DLSS where it is ready, else FSR",
        "Choose an upscaler here or in F10. Intel XeSS is included. If bin/xess/libxess.dll is missing, unzip the FULL package again.",
    ),
    s(
        "LARP_UPSCALER_SCALE",
        "Upscaler quality",
        GROUP_UPSCALING,
        Target::Env,
        Kind::Choice(&[
            ("native", "Native"),
            ("ultra quality", "Ultra quality"),
            ("quality", "Quality"),
            ("balanced", "Balanced"),
            ("performance", "Performance"),
            ("ultra performance", "Ultra performance"),
        ]),
        "performance",
        "Render size while the upscaler works. Higher quality costs frame rate.",
    ),
    s(
        "LARP_FRAME_GENERATION",
        "Frame generation",
        GROUP_UPSCALING,
        Target::Env,
        Kind::Choice(&[
            ("off", "Off"),
            ("2x", "2x"),
            ("3x", "3x"),
            ("4x", "4x"),
            ("5x", "5x"),
            ("6x", "6x"),
        ]),
        "off",
        "Pictures generated between the game's frames. Needs an upscaler that supports it.",
    ),
    s(
        "LARP_FRAME_GENERATOR",
        "Frame generator",
        GROUP_UPSCALING,
        Target::Env,
        Kind::Choice(&[
            ("dlss", "NVIDIA DLSS"),
            ("fsr", "AMD FSR"),
            ("mvfg", "MVFG"),
            ("ditto", "Ditto"),
            ("xess", "XeSS"),
        ]),
        "DLSS where it can run, else FSR",
        "What generates the extra frames. XeSS is included and takes effect after a restart.",
    ),
    s(
        "LARP_FG_BACKEND",
        "DLSS frame generation backend",
        GROUP_UPSCALING,
        Target::Env,
        Kind::Choice(&[
            ("ngx", "NGX (LARP's own)"),
            ("streamline", "NVIDIA Streamline"),
        ]),
        "Streamline when MFG Unlocker or OptiScaler needs it, else NGX",
        "Streamline needs the Streamline files in bin\\streamline.",
    ),
    s(
        "LARP_REFLEX",
        "NVIDIA Reflex",
        GROUP_UPSCALING,
        Target::Env,
        Kind::Choice(&[("on", "On"), ("boost", "On + boost"), ("off", "Off")]),
        "on",
        "Low-latency mode. Boost also holds the card at its highest clock.",
    ),
    s(
        "LARP_MFG_UNLOCKER",
        "Multi-frame generation unlocker",
        GROUP_UPSCALING,
        Target::Env,
        Kind::Choice(ON_OFF),
        "On when MFG Unlocker is in LARP's folder, else off",
        "LARP's built-in unlocker for 2x to 6x on supported NVIDIA cards. Off also keeps an MFG Unlocker file out that is in LARP's folder.",
    ),
    s(
        "LARP_LAMP_SHADOW_REACH",
        "Lamp shadow distance",
        GROUP_PERFORMANCE,
        Target::Env,
        Kind::Choice(&[("1", "Off"), ("1.5", "1.5x"), ("2", "2x"), ("2.5", "2.5x")]),
        "off",
        "How far away lamps keep their sharp shadows. Higher values cost some frame rate where many lamps are near, and no graphics memory.",
    ),
    s(
        super::gamesettings::SMALL_CARD,
        "Small graphics card profile",
        GROUP_PERFORMANCE,
        Target::Env,
        Kind::Choice(ON_OFF),
        "off",
        "For cards with 6 GB of memory or less: Series S at 1280x720 with lower textures, a shorter draw distance and half the cars. Your own settings are kept and come back when it is off. Needs LARP v1.4-rc.4 or newer.",
    ),
    s(
        "stream_budget",
        "Texture and model streaming (MiB)",
        GROUP_PERFORMANCE,
        Target::Options,
        Kind::Text {
            hint: "default, or MiB such as 2000",
            validate: memory_budget,
        },
        "default",
        "Only limits streamed textures and models. A manual value replaces automatic sizing and cannot increase the game's original pool. Use Total VRAM budget for the whole card.",
    ),
    s(
        "card_budget",
        "Total VRAM budget (MiB)",
        GROUP_PERFORMANCE,
        Target::Options,
        Kind::Text {
            hint: "default, or MiB such as 12288",
            validate: memory_budget,
        },
        "default",
        "In LARP 1.4.1 and newer, lowers the overall VRAM budget if below the system budget. Use 12288 for 12 GiB. Required resources may exceed it. Default leaves the choice to F10 or the system.",
    ),
    x(s(
        "LARP_VRAM_RESERVE",
        "Keep video memory resident",
        GROUP_PERFORMANCE,
        Target::Env,
        Kind::Choice(ON_OFF),
        "off",
        "Asks Windows to keep the game's card memory resident. Only does something in builds that include it.",
    )),
    s(
        "LARP_PRELOAD_THREADS",
        "Shader compile threads",
        GROUP_PERFORMANCE,
        Target::Env,
        Kind::Choice(&[
            ("low", "Low"),
            ("medium", "Medium"),
            ("high", "High"),
            ("max", "Maximum"),
        ]),
        "by processor and memory",
        "Worker threads for background shader and pipeline compilation.",
    ),
    s(
        "LARP_PIPELINE_CACHE_DIR",
        "Pipeline cache folder",
        GROUP_PERFORMANCE,
        Target::Env,
        Kind::Text {
            hint: "a folder on a fast drive",
            validate: folder,
        },
        "pipelines inside the cache folder",
        "Moves only the compiled pipeline cache (several GB) to another drive.",
    ),
    s(
        "LARP_CONTROLS",
        "Controls",
        GROUP_INPUT,
        Target::Env,
        Kind::Choice(&[
            ("auto", "Automatic"),
            ("mnk", "Keyboard and mouse"),
            ("direct", "Keyboard and mouse, direct bindings"),
            ("pad", "Gamepad only"),
        ]),
        "automatic",
        "Automatic follows the device used last.",
    ),
    s(
        "LARP_PROMPTS",
        "Button prompts",
        GROUP_INPUT,
        Target::Env,
        Kind::Choice(&[
            ("auto", "Automatic"),
            ("keys", "Keyboard keys"),
            ("xbox", "Xbox"),
            ("playstation", "PlayStation"),
            ("nintendo", "Nintendo"),
        ]),
        "automatic",
        "Which button icons the game shows.",
    ),
    s(
        "LARP_MOUSE_SENS",
        "Mouse sensitivity",
        GROUP_INPUT,
        Target::Env,
        Kind::Text {
            hint: "a number, such as 1.0",
            validate: |v| v.parse::<f32>().is_ok_and(|f| f > 0.0 && f <= 20.0),
        },
        "1.0",
        "Mouse look multiplier.",
    ),
    s(
        "LARP_MOUSE_INVERT_Y",
        "Invert mouse Y",
        GROUP_INPUT,
        Target::Env,
        Kind::Choice(ON_OFF),
        "off",
        "Inverts vertical mouse look.",
    ),
    s(
        "LARP_DS_TRIGGERS",
        "DualSense adaptive triggers",
        GROUP_INPUT,
        Target::Env,
        Kind::Choice(ON_OFF),
        "on while a PlayStation pad is connected",
        "Adaptive triggers and light bar on a DualSense.",
    ),
    s(
        "LARP_NO_MODS",
        "Start without mods",
        GROUP_MODS,
        Target::Env,
        Kind::Choice(&[("1", "On (mods are not loaded)"), ("0", "Off")]),
        "off",
        "Skips every .dll and .asi in the mods folder without renaming anything.",
    ),
    s(
        "LARP_SAFE_MODE",
        "Safe mode",
        GROUP_MODS,
        Target::Env,
        Kind::Choice(ON_OFF),
        "ask after a crash",
        "On starts in a window without mods or frame generation. Off skips the recovery prompt after a crash.",
    ),
    s(
        "LARP_CRASH_DUMP",
        "Crash dumps",
        GROUP_DIAGNOSTICS,
        Target::Env,
        Kind::Choice(&[("small", "Small"), ("full", "Full (large)"), ("0", "Off")]),
        "small",
        "What LARP writes next to crashes.log when the game crashes.",
    ),
    s(
        "LARP_D3D12_DRED",
        "Device-removed details",
        GROUP_DIAGNOSTICS,
        Target::Env,
        Kind::Choice(ON_OFF),
        "off",
        "Records which command each list stopped at when the graphics device is lost. Costs some speed.",
    ),
    s(
        "LARP_LOG",
        "Log filter",
        GROUP_DIAGNOSTICS,
        Target::Env,
        Kind::Text {
            hint: "info, or larp_loader=trace,info",
            validate: log_filter,
        },
        "info",
        "How much goes into play.log.",
    ),
    s(
        "LARP_LOG_FRAME_TIMES",
        "Log frame times",
        GROUP_DIAGNOSTICS,
        Target::Env,
        Kind::Choice(ON_OFF),
        "off",
        "Adds each frame's interval to the five-second frame reports.",
    ),
    s(
        "profile",
        "Keyboard layout",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Choice(&[
            ("classic", "Classic PC"),
            ("modern", "Modern PC"),
            ("custom", "Custom (your own bindings)"),
        ]),
        "classic",
        "The same choice as F10, Controls in the game. Key bindings themselves are edited there.",
    ),
    s(
        "sensitivity",
        "Mouse sensitivity (file)",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Text {
            hint: "a number, 0.05 to 10",
            validate: |v| v.parse::<f32>().is_ok_and(|f| (0.05..=10.0).contains(&f)),
        },
        "LARP_MOUSE_SENS, else 1.0",
        "A line in controls.ini wins over the switch of the same meaning in the Input group.",
    ),
    s(
        "invert_y",
        "Invert mouse Y (file)",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Choice(ON_OFF),
        "LARP_MOUSE_INVERT_Y, else off",
        "Wins over the switch in the Input group.",
    ),
    s(
        "wheel_invert",
        "Invert mouse wheel",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Choice(ON_OFF),
        "off",
        "Swaps the direction of wheel scrolling in weapon and radio wheels.",
    ),
    s(
        "vehicle_auto_center",
        "Vehicle camera auto-center",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Choice(&[
            ("1", "On (the game's behaviour)"),
            ("0", "Off (the camera stays where you left it)"),
        ]),
        "set by the launch preset",
        "F8 cycles this while playing.",
    ),
    s(
        "keyboard_driving",
        "Keyboard driving",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Choice(ON_OFF),
        "on in Classic PC",
        "At the wheel, W and S are gas and brake, A and D steer, Space is the handbrake.",
    ),
    s(
        "smooth_steering",
        "Progressive keyboard steering",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Choice(ON_OFF),
        "on in Classic PC",
        "A and D turn the wheel gradually instead of at once.",
    ),
    s(
        "smooth_throttle",
        "Progressive keyboard throttle and brake",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Choice(ON_OFF),
        "off",
        "At the wheel, throttle and brake build up gradually instead of at once.",
    ),
    s(
        "flight_mouse",
        "Mouse flight control",
        GROUP_CONTROLS,
        Target::Controls,
        Kind::Choice(ON_OFF),
        "off",
        "Pitch and roll with the mouse in the pilot seat.",
    ),
];

pub fn groups() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for setting in SETTINGS {
        if !out.contains(&setting.group) {
            out.push(setting.group);
        }
    }
    out
}

impl Setting {
    pub fn by_key(key: &str) -> Option<&'static Setting> {
        SETTINGS.iter().find(|s| s.key == key)
    }
    /// The file this setting is written to on `os`; `None` where LARP would not
    /// read it from any file the launcher writes.
    pub fn file_on(&self, os: Os) -> Option<Target> {
        match (os, self.target) {
            (Os::Linux, Target::Env) => match on_linux(self.key) {
                OnLinux::Used => Some(Target::Env),
                OnLinux::LinuxEnv => Some(Target::LinuxEnv),
                OnLinux::NotUsed => None,
            },
            (_, target) => Some(target),
        }
    }
    /// Whether `value` may be written for this setting.
    pub fn accepts(&self, value: &str) -> bool {
        match self.kind {
            Kind::Choice(options) => options.iter().any(|(v, _)| *v == value),
            Kind::Text { validate, .. } => !value.contains(['\n', '\r']) && validate(value.trim()),
        }
    }
    /// The label of the current value, or the raw text for something the launcher does not offer.
    pub fn describe(&self, current: Option<&str>) -> String {
        match (current.map(|v| self.full_name(v)), self.kind) {
            (None, _) => format!("Default ({})", self.default),
            (Some(v), Kind::Choice(options)) => options
                .iter()
                .find(|(o, _)| o.eq_ignore_ascii_case(v))
                .map_or_else(|| format!("{v} (set by hand)"), |(_, l)| (*l).to_owned()),
            (Some(v), Kind::Text { .. }) => v.to_owned(),
        }
    }
    /// The value the list has for `v`: LARP's short names of the output sizes are
    /// written out, everything else is left as it is.
    pub fn full_name<'a>(&self, v: &'a str) -> &'a str {
        if self.key != "LARP_RESOLUTION" {
            return v;
        }
        RESOLUTION_NAMES
            .iter()
            .find(|(short, _)| short.eq_ignore_ascii_case(v.trim()))
            .map_or(v, |(_, full)| *full)
    }
    /// For the output size: said when `value` has another shape than the `screen` and a size
    /// in the list has the screen's own. Without a `value` the picture is 16:9.
    pub fn other_shape(&self, value: Option<&str>, screen: Option<(u32, u32)>) -> Option<String> {
        if self.key != "LARP_RESOLUTION" {
            return None;
        }
        let size = |v: &str| {
            let (w, h) = v.split_once('x')?;
            Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
        };
        // Within 3 in 100: 2560 x 1080 and 3840 x 1600 are 3440 x 1440's shape.
        let same = |a: (u32, u32), b: (u32, u32)| {
            let (a, b) = (
                f64::from(a.0) * f64::from(b.1),
                f64::from(b.0) * f64::from(a.1),
            );
            (a - b).abs() <= 0.03 * b
        };
        let screen = screen.filter(|&(w, h)| w > 0 && h > 0)?;
        // A size set by hand is the player's own choice.
        let listed = |v| Some(self.full_name(v)).filter(|v| self.accepts(v));
        let picture = value.map_or(Some((16, 9)), |v| listed(v).and_then(size))?;
        if same(picture, screen) {
            return None;
        }
        let pixels = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
        let (w, h) = RESOLUTIONS
            .iter()
            .filter_map(|(v, _)| size(v))
            .filter(|&s| same(s, screen))
            .min_by_key(|&s| pixels(s).abs_diff(pixels(screen)))?;
        Some(format!(
            "This size does not have the shape of your screen ({} x {}). {w} x {h} does.",
            screen.0, screen.1
        ))
    }
    /// Writes `value`, or removes the line for `None`. Refuses values LARP would reject.
    pub fn write(&self, file: &mut KeyValueFile, value: Option<&str>) -> Result<(), String> {
        if let Some(v) = value {
            if !self.accepts(v) {
                return Err(format!("{v:?} is not a value {} accepts.", self.label));
            }
        }
        file.set_or_remove(self.key, value.map(str::trim));
        Ok(())
    }
}

/// Removes every line the Settings page manages from `file`: "reset to LARP's defaults".
/// Anything else the player wrote in the file stays.
pub fn reset(file: &mut KeyValueFile, target: Target) -> usize {
    SETTINGS
        .iter()
        .filter(|s| s.target == target)
        .filter(|s| file.remove(s.key))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::inifile::Dialect;
    use std::collections::HashSet;

    #[test]
    fn the_card_budget_is_separate_from_the_stream_budget() {
        let card = Setting::by_key("card_budget").expect("card memory row");
        for os in [Os::Windows, Os::Linux] {
            assert_eq!(card.file_on(os), Some(Target::Options));
        }
        let mut ini = KeyValueFile::parse("stream_budget = 4000\n", Dialect::Ini);
        card.write(&mut ini, Some("12288")).unwrap();
        assert_eq!(ini.get("card_budget").as_deref(), Some("12288"));
        assert_eq!(ini.get("stream_budget").as_deref(), Some("4000"));
        assert!(card.accepts("default") && !card.accepts("0") && !card.accepts("1048577"));
        assert_eq!(reset(&mut ini, Target::Options), 2);
    }

    #[test]
    fn the_table_is_consistent() {
        let mut seen = HashSet::new();
        for st in SETTINGS {
            assert!(seen.insert(st.key), "{} is listed twice", st.key);
            assert!(
                !st.label.is_empty() && !st.help.is_empty() && !st.default.is_empty(),
                "{}",
                st.key
            );
            match st.target {
                Target::Env => assert!(
                    st.key.starts_with("LARP_")
                        && st
                            .key
                            .chars()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'),
                    "{}",
                    st.key
                ),
                Target::Options | Target::Controls => assert!(
                    st.key.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                    "{}",
                    st.key
                ),
                Target::LinuxEnv => panic!("{}: linux.env is chosen by the key", st.key),
            }
            if let Kind::Choice(options) = st.kind {
                assert!(options.len() >= 2, "{}", st.key);
                assert!(options.iter().all(|(v, l)| st.accepts(v) && !l.is_empty()));
            }
        }
        assert_eq!(groups().len(), 7);
        assert_eq!(SETTINGS.len(), 45);
        for key in [
            "LARP_UPSCALER",
            "LARP_FRAME_GENERATION",
            "LARP_VRAM_RESERVE",
            "LARP_NO_MODS",
            "frame_rate",
            "stream_budget",
        ] {
            assert!(Setting::by_key(key).is_some(), "{key}");
        }
        assert!(Setting::by_key("LARP_VRAM_RESERVE").unwrap().experimental);
    }

    #[test]
    fn linux_takes_each_setting_from_the_file_its_start_script_reads() {
        assert_eq!(LAUNCH_INI_KEYS.len(), 38);
        assert!(LAUNCH_INI_KEYS.is_sorted() && LINUX_ENV_KEYS.is_sorted());
        assert!(LINUX_ENV_KEYS.iter().all(|k| !LAUNCH_INI_KEYS.contains(k)));
        // On Windows every setting is used, each from its own file.
        assert!(
            SETTINGS
                .iter()
                .all(|s| s.file_on(Os::Windows) == Some(s.target))
        );
        let file = |key: &str| Setting::by_key(key).unwrap().file_on(Os::Linux);
        assert_eq!(file("LARP_UPSCALER"), Some(Target::Env));
        assert_eq!(file("frame_rate"), Some(Target::Options));
        assert_eq!(file("profile"), Some(Target::Controls));
        assert_eq!(file("LARP_PIPELINE_CACHE_DIR"), Some(Target::LinuxEnv));
        let unused: Vec<&str> = SETTINGS
            .iter()
            .filter(|s| s.file_on(Os::Linux).is_none())
            .map(|s| s.key)
            .collect();
        assert_eq!(
            unused,
            [
                "LARP_TEARING",
                "LARP_HDR_MAX_NITS",
                "LARP_HDR_PAPER_WHITE",
                "LARP_DEPTH_OF_FIELD",
                "LARP_PANEL_OPACITY",
                "LARP_PANEL_COLOR",
                "LARP_FG_BACKEND",
                "LARP_MFG_UNLOCKER",
                "LARP_LAMP_SHADOW_REACH",
                "LARP_SMALL_CARD",
                "LARP_VRAM_RESERVE",
                "LARP_CONTROLS",
                "LARP_MOUSE_SENS",
                "LARP_MOUSE_INVERT_Y",
                "LARP_DS_TRIGGERS",
                "LARP_NO_MODS",
                "LARP_SAFE_MODE",
                "LARP_CRASH_DUMP",
                "LARP_LOG_FRAME_TIMES",
            ]
        );
        // The folders and the input presets are written outside the table.
        assert_eq!(on_linux("LARP_DATA_DIR"), OnLinux::LinuxEnv);
        assert_eq!(on_linux("LARP_CACHE_DIR"), OnLinux::LinuxEnv);
        for key in [
            "LARP_MOUSE_CAMERA",
            "LARP_KEYBOARD_DRIVING",
            "LARP_VEHICLE_AUTO_CENTER",
        ] {
            assert_eq!(on_linux(key), OnLinux::NotUsed, "{key}");
        }
        assert_eq!(on_linux("LARP_PROMPTS"), OnLinux::Used);
    }

    #[test]
    fn xess_is_a_packaged_choice_and_the_default_stays_with_dlss_or_fsr() {
        let upscaler = Setting::by_key("LARP_UPSCALER").unwrap();
        assert!(upscaler.accepts("xess"));
        assert!(upscaler.help.contains("bin/xess/libxess.dll"));
        assert_eq!(upscaler.default, "DLSS where it is ready, else FSR");
    }

    #[test]
    fn a_size_written_by_its_short_name_is_shown_as_the_size_it_is() {
        let res = Setting::by_key("LARP_RESOLUTION").unwrap();
        assert_eq!(res.describe(Some("1440p")), "2560 x 1440 (1440p)");
        assert_eq!(res.describe(Some("4K")), "3840 x 2160 (4K)");
        assert_eq!(res.describe(Some("3440x1440")), "3440 x 1440 (ultrawide 21:9)");
        // A size LARP does not have is shown as it stands in the file.
        assert_eq!(res.describe(Some("2560x1080")), "2560x1080 (set by hand)");
        for (short, full) in RESOLUTION_NAMES {
            assert!(res.accepts(full), "{short} is {full}, which is not in the list");
        }
        // Only the output sizes have short names.
        let scale = Setting::by_key("LARP_UPSCALER").unwrap();
        assert_eq!(scale.full_name("4k"), "4k");
    }

    #[test]
    fn values_larp_would_reject_are_not_written() {
        let mut f = KeyValueFile::parse("", Dialect::Env);
        let res = Setting::by_key("LARP_RESOLUTION").unwrap();
        for ok in ["3840x2160", "2560x1440", "3440x1440", "2560x1600", "1280x800"] {
            assert!(res.accepts(ok), "{ok}");
        }
        for bad in [
            "big",
            "0x0",
            "1920x",
            "2560x1080",
            "1920x1080\nLARP_NO_MODS=1",
        ] {
            assert!(res.write(&mut f, Some(bad)).is_err(), "{bad}");
        }
        assert_eq!(f.to_string(), "");
        let fg = Setting::by_key("LARP_FRAME_GENERATION").unwrap();
        assert!(fg.write(&mut f, Some("9x")).is_err());
        fg.write(&mut f, Some("2x")).unwrap();
        assert_eq!(f.get("LARP_FRAME_GENERATION").as_deref(), Some("2x"));
        let budget = Setting::by_key("stream_budget").unwrap();
        assert!(
            budget.accepts("default")
                && budget.accepts("2000")
                && !budget.accepts("0")
                && !budget.accepts("lots")
        );
        assert!(
            Setting::by_key("LARP_LOG")
                .unwrap()
                .accepts("larp_loader=trace,info")
        );
        assert!(!Setting::by_key("LARP_LOG").unwrap().accepts("info; rm"));
    }

    #[test]
    fn safe_mode_distinguishes_asking_after_a_crash_from_off() {
        let safe = Setting::by_key("LARP_SAFE_MODE").unwrap();
        let mut file = KeyValueFile::parse("", Dialect::Env);
        safe.write(&mut file, Some("0")).unwrap();
        assert_eq!(file.get(safe.key).as_deref(), Some("0"));
        assert_eq!(safe.describe(file.get(safe.key).as_deref()), "Off");
        safe.write(&mut file, None).unwrap();
        assert_eq!(file.get(safe.key), None);
        assert!(safe.describe(None).contains("ask after a crash"));
    }

    #[test]
    fn describes_values_and_resets_only_what_it_manages() {
        let up = Setting::by_key("LARP_UPSCALER").unwrap();
        assert_eq!(
            up.describe(None),
            "Default (DLSS where it is ready, else FSR)"
        );
        assert_eq!(up.describe(Some("FSR")), "AMD FSR");
        assert_eq!(up.describe(Some("3")), "3 (set by hand)");

        let mut env = KeyValueFile::parse(
            "# mine\r\nLARP_UPSCALER=fsr\r\nLARP_HDR=1\r\nLARP_DLSS_PRESET=K\r\nDXVK_HUD=fps\r\n",
            Dialect::Env,
        );
        assert_eq!(reset(&mut env, Target::Env), 2);
        assert_eq!(
            env.to_string(),
            "# mine\r\nLARP_DLSS_PRESET=K\r\nDXVK_HUD=fps\r\n"
        );
        let mut opt = KeyValueFile::parse(
            "; cap\nframe_rate = 40\nstream_budget = 2000\nwave_lanes = 2\n",
            Dialect::Ini,
        );
        assert_eq!(reset(&mut opt, Target::Options), 2);
        assert_eq!(opt.to_string(), "; cap\nwave_lanes = 2\n");
        // Key bindings in controls.ini are the player's: a reset leaves them alone.
        let mut controls = KeyValueFile::parse(
            "profile = custom\r\nsensitivity = 1.4\r\nmove_up = W, UP\r\n",
            Dialect::Ini,
        );
        assert_eq!(reset(&mut controls, Target::Controls), 2);
        assert_eq!(controls.to_string(), "move_up = W, UP\r\n");
    }

    #[test]
    fn a_size_of_another_shape_than_the_screen_names_one_that_fits() {
        let res = Setting::by_key("LARP_RESOLUTION").unwrap();
        let names = |value, screen| {
            let said = res.other_shape(value, Some(screen))?;
            let fits = said.split(").").nth(1).unwrap().trim();
            Some(fits.trim_end_matches(" does.").replace(' ', ""))
        };
        for (value, screen, fits) in [
            (None, (3440, 1440), "3440x1440"),
            (Some("1440p"), (2560, 1080), "3440x1440"),
            (Some("2560x1440"), (3840, 1600), "3440x1440"),
            (Some("3440x1440"), (5120, 1440), "5120x1440"),
            (None, (3840, 1080), "5120x1440"),
            (Some("1920x1080"), (2560, 1600), "2560x1600"),
            (None, (1920, 1200), "1920x1200"),
            // A wide picture on an ordinary screen.
            (Some("5120x1440"), (2560, 1440), "2560x1440"),
        ] {
            assert_eq!(names(value, screen).as_deref(), Some(fits), "{value:?} on {screen:?}");
        }
        for (value, screen) in [
            (None, (3840, 2160)),
            (None, (1366, 768)),
            (Some("3440x1440"), (3440, 1440)),
            (Some("3440x1440"), (2560, 1080)),
            (Some("1920x1200"), (2560, 1600)),
            // No size of the list has these shapes.
            (None, (1024, 768)),
            (None, (1080, 1920)),
            (Some("set by hand"), (3440, 1440)),
            (Some("2560x1080"), (1920, 1080)),
            (Some("1920x0"), (3440, 1440)),
        ] {
            assert_eq!(names(value, screen), None, "{value:?} on {screen:?}");
        }
        assert_eq!(res.other_shape(None, None), None);
        let mode = Setting::by_key("LARP_DISPLAY_MODE").unwrap();
        assert_eq!(mode.other_shape(None, Some((3440, 1440))), None);
    }
}
