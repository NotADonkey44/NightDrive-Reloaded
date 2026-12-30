//! The title's graphics settings the layer offers the player (the
//! settings file and the menu over the game, `larp_hle::settings`):
//! where each lies in the title's settings block, its type, the values
//! offered, and when a change reaches the picture.
//!
//! The block (0x6F8 bytes) is the one `frame_settings_mgr_apply` takes
//! and makes current: a profile part at +0x10 and the system part at
//! +0x450, whose graphics part is at +0x460, its advanced graphics part
//! at +0x4E0 and its video part at +0x628. Offsets here are of the
//! block, as read in the title's code.

/// The size of a settings block.
pub const BLOCK_SIZE: usize = 0x6F8;

/// How a field is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One byte, 0 or 1.
    Bool,
    U32,
    I32,
    F32,
}

/// What an option sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Limit title frames while another process has the foreground.
    BackgroundFps,
    /// A field of the title's settings block, at this offset.
    Field { at: usize, kind: Kind },
    /// The render size while an upscaler of ours answers the title's, as
    /// a part of the output size (`apps/larp` `fsr_render_size`).
    UpscalerScale,
    /// The driver's low latency mode (`larp_gpu::reflex`): 0 off, 1 on,
    /// 2 on with boost.
    Reflex,
    /// AMD Radeon Anti-Lag 2 (`larp_gpu::antilag`): 0 off, 1 on.
    AntiLag2,
    /// What answers the title's upscaler (`larp_gpu::dlss`): 0 the
    /// title's own, 1 DLSS, 2 FSR.
    Upscaler,
    /// The upscaled picture's sharpening (`larp_gpu::sharpen`): 0 off
    /// to 1.
    Sharpening,
    /// Live Cascade 0 sun shadow sharpness (`larp_hle::sunreach`): 0% stock
    /// to 100% (100x narrower sun angular reach).
    ShadowSharpness,
    /// The stabiliser of DLSS super resolution's picture
    /// (`larp_gpu::stabilise`): 0 off, 1 the notch, 2 the temporal part,
    /// 3 both, 4 both with looser thresholds.
    Stabilise,
    /// DLSS Ray Reconstruction in place of DLSS's upscaling
    /// (`larp_gpu::rr`): 0 off, 1 on.
    RayReconstruction,
    /// Live exposure brightness offset in EV (`larp_gpu::planes`): -2.0 to +2.0.
    Exposure,
    /// HDR10 output (`larp_gpu::hdr`): 0 off, 1 on.
    HdrOutput,
    /// The SDR picture's white on an HDR10 output, in nits
    /// (`larp_gpu::hdr`): 80 to 500.
    HdrPaperWhite,
    /// The peak luminance the title is told the display has, in nits
    /// (`larp_gpu::hdr`): 200 to 10000.
    HdrPeakNits,
    HudPlacement,
    HudScale,
    /// The pictures frame generation makes to each of the title's frames
    /// (`larp_gpu::dlssfg`): 0 none, 1 to 5.
    FrameGeneration,
    /// What generates them (`larp_gpu::dlssfg`): 1 DLSS, 2 FSR.
    FrameGenerator,
    /// The levels below the title's choice every streamed texture is asked
    /// for (`larp_gpu::cardmem` `ask_texture_drop`): 0 to 2.
    TextureDetail,
    /// Opt-in NVAPI CPU-Visible VRAM (CVV) for NVIDIA GPUs with Resizable BAR /
    /// expanded BAR1 (> 256 MiB) when D3D12 `GPU_UPLOAD` is unavailable: 0 off, 1 on.
    NvapiCvv,
    /// The profile for cards with 4 to 6 GB of memory
    /// (`larp_hle::settings` `small_card`): 0 off, 1 on.
    SmallCard,
    /// Whether first-person view is available on foot.
    FirstPersonOnFoot,
    /// Whether first-person view is available in vehicles.
    FirstPersonVehicle,
    /// The title's vignette (`larp_hle::screenfx`): 0 left out, 1 as the
    /// title draws it.
    Vignette,
    /// The title's screen gradient (`larp_hle::screenfx`, `postfx_grad_*`):
    /// 0 left out, 1 as the title draws it.
    ScreenGradient,
    /// The title's film grain (`larp_hle::screenfx`): 0 left out, 1 as the
    /// title draws it.
    FilmGrain,
    /// The title's lens flares (`larp_hle::screenfx`): 0 left out, 1 as
    /// the title draws them.
    LensFlares,
    /// How much of the title's warm colour filter stays, in percent
    /// (`larp_hle::color_filter`): 0 none to 100, as the title draws it.
    ColorFilter,
    /// The gameplay camera's horizontal field of view at 16:9 in one view,
    /// degrees (`larp_hle::fov`).
    Fov(FovView),
    /// The title's stuck weather put right (`larp_hle::weather`): 0 off,
    /// 1 on.
    WeatherFix,
    /// The calendar's rain types drawn with a rainy sky
    /// (`larp_hle::weather` `rain`): 0 off, 1 on.
    WeatherRainSky,
    /// Display language for the layer's menu, overlay and advisor
    /// (`larp_core::i18n`): index into `LANGUAGE_TAGS`, or `None` for auto.
    Language,
    /// A size, two u32 fields of the title's settings block: the width at
    /// `width_at`, the height at `height_at`. Its choices' values are
    /// [`size`]'s.
    OutputSize { width_at: usize, height_at: usize },
    /// A composite scale of object LOD, grass LOD and small-object culling.
    DrawScale,
}

impl Target {
    /// The text of what the layer does with one of its own options left
    /// at default; `None` for a field of the title's, whose default is the
    /// title's value.
    pub const fn layer_default(self) -> Option<&'static str> {
        match self {
            Target::Field { .. } | Target::OutputSize { .. } => None,
            Target::Upscaler => Some("DLSS where the card has it, else FSR"),
            Target::UpscalerScale => Some("performance"),
            Target::BackgroundFps => Some("off"),
            Target::Sharpening => Some("0.2"),
            Target::ShadowSharpness => Some("off"),
            Target::Stabilise => Some("on"),
            Target::RayReconstruction => Some("off"),
            Target::Exposure => Some("0.0 EV"),
            Target::HdrOutput => Some("off"),
            Target::HdrPaperWhite => Some("150 nits"),
            Target::HdrPeakNits => Some("the display's own"),
            Target::HudPlacement => Some("centered"),
            Target::HudScale | Target::DrawScale => Some("100%"),
            Target::Reflex => Some("on"),
            Target::AntiLag2 => Some("off"),
            Target::FrameGeneration => Some("off"),
            Target::FrameGenerator => Some("DLSS where the card has it, else FSR"),
            Target::TextureDetail => Some("full"),
            Target::NvapiCvv | Target::SmallCard => Some("off"),
            Target::Language => Some("auto"),
            Target::FirstPersonOnFoot | Target::FirstPersonVehicle => Some("on"),
            Target::Vignette | Target::ScreenGradient | Target::FilmGrain | Target::LensFlares => Some("on"),
            Target::ColorFilter => Some("100%"),
            Target::Fov(_) => Some("the title's own"),
            Target::WeatherFix | Target::WeatherRainSky => Some("off"),
        }
    }

    /// Whether it sets fields of the title's settings block (else it is one
    /// of the layer's own options).
    pub const fn in_block(self) -> bool {
        match self {
            Target::Field { .. } | Target::OutputSize { .. } | Target::DrawScale => true,
            Target::UpscalerScale
            | Target::Reflex
            | Target::AntiLag2
            | Target::Upscaler
            | Target::BackgroundFps
            | Target::Sharpening
            | Target::ShadowSharpness
            | Target::Stabilise
            | Target::RayReconstruction
            | Target::HudPlacement
            | Target::HudScale
            | Target::Exposure
            | Target::HdrOutput
            | Target::HdrPaperWhite
            | Target::HdrPeakNits
            | Target::FrameGeneration
            | Target::FrameGenerator
            | Target::TextureDetail
            | Target::WeatherFix
            | Target::WeatherRainSky
            | Target::NvapiCvv
            | Target::SmallCard
            | Target::FirstPersonOnFoot | Target::FirstPersonVehicle
            | Target::Vignette
            | Target::ScreenGradient
            | Target::FilmGrain
            | Target::LensFlares
            | Target::ColorFilter
            | Target::Fov(_)
            | Target::Language => false,
        }
    }
}

/// The gameplay views that each have a field of view of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FovView {
    ThirdOnFoot,
    ThirdVehicle,
    FirstOnFoot,
    FirstVehicle,
}

/// A size as one number, a [`Choice`]'s value for [`Target::OutputSize`]:
/// width x 65536 + height. Both sides are below 65536, so the number is
/// below 2^32 and an f64 holds it exactly; [`size_of`] gives the two back.
pub const fn size(width: u32, height: u32) -> f64 {
    (width as u64 * 65536 + height as u64) as f64
}

/// The width and the height of a number made by [`size`].
pub fn size_of(v: f64) -> (u32, u32) {
    let n = v as u64;
    ((n >> 16) as u32, (n & 0xFFFF) as u32)
}

/// When a changed value reaches the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// While it runs: the title does not list the field among those
    /// whose change needs a restart (`frame_settings_needs_restart_cmp`),
    /// and the change goes the way the title's own changes go (its
    /// settings manager's set, then its commit at the manager's update).
    Now,
    /// While it runs, by the title's frame reset: the title lists the
    /// field among those whose change it keeps apart
    /// (`frame_settings_needs_restart_cmp`). Its settings manager's set
    /// puts such a change into its restart-pending block and asks for a
    /// frame reset; at the next frame boundary the render thread commits
    /// the block, gives the alias pool back, runs the 48 callbacks that
    /// make the targets, pools and passes again from the current
    /// settings, and builds the pool anew (the frame reset).
    /// The change goes to the same set as one that takes
    /// effect at once.
    Reset,
    /// At the next start, for the reason given: the field's only reader
    /// runs once.
    Start(&'static str),
}

/// The page of the menu and the section of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// Fields whose effect was read in the title's code, and the layer's
    /// own option.
    Picture,
    /// Fields the title reads whose effect on this host is not known.
    Untested,
}

include!("settings_values.rs");

/// One option of the file and the menu.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    /// The file's key (ours, not the title's).
    pub key: &'static str,
    pub page: Page,
    pub label: &'static str,
    /// What it does, in one line.
    pub about: &'static str,
    pub target: Target,
    pub choices: &'static [Choice],
    pub when: When,
    /// An environment variable that sets the same thing and wins over
    /// the file.
    pub env: Option<&'static str>,
}

const SWITCH: &[Choice] = &[c("off", 0.0), c("on", 1.0)];
/// The title's quality levels offered in the file and menu. Its enum table
/// (`0x146D70D18`) also has `Custom` (4) and `Special` (5), kept in
/// [`QUALITY_EXTRA`] so they are named when read from the title without
/// being offered as selectable choices.
const QUALITY: &[Choice] = &[c("low", 0.0), c("medium", 1.0), c("high", 2.0), c("ultra", 3.0)];
const QUALITY_EXTRA: &[Choice] = &[c("custom", 4.0), c("special", 5.0)];

/// Off to 100% in steps of 5%.
const PERCENT_OFF: &[Choice] = &[
    c("off", 0.0), c("5%", 5.0), c("10%", 10.0), c("15%", 15.0), c("20%", 20.0), c("25%", 25.0), c("30%", 30.0),
    c("35%", 35.0), c("40%", 40.0), c("45%", 45.0), c("50%", 50.0), c("55%", 55.0), c("60%", 60.0), c("65%", 65.0),
    c("70%", 70.0), c("75%", 75.0), c("80%", 80.0), c("85%", 85.0), c("90%", 90.0), c("95%", 95.0), c("100%", 100.0),
];
/// Off to 1 in steps of 0.05.
const STRENGTH: &[Choice] = &[
    c("off", 0.0), c("0.05", 0.05), c("0.1", 0.1), c("0.15", 0.15), c("0.2", 0.2), c("0.25", 0.25), c("0.3", 0.3),
    c("0.35", 0.35), c("0.4", 0.4), c("0.45", 0.45), c("0.5", 0.5), c("0.55", 0.55), c("0.6", 0.6), c("0.65", 0.65),
    c("0.7", 0.7), c("0.75", 0.75), c("0.8", 0.8), c("0.85", 0.85), c("0.9", 0.9), c("0.95", 0.95), c("1", 1.0),
];
/// 20% to 150% in steps of 5%.
const DRAW_SCALE: &[Choice] = &[
    c("20%", 0.20), c("25%", 0.25), c("30%", 0.30), c("35%", 0.35), c("40%", 0.40), c("45%", 0.45), c("50%", 0.50),
    c("55%", 0.55), c("60%", 0.60), c("65%", 0.65), c("70%", 0.70), c("75%", 0.75), c("80%", 0.80), c("85%", 0.85),
    c("90%", 0.90), c("95%", 0.95), c("100%", 1.00), c("105%", 1.05), c("110%", 1.10), c("115%", 1.15),
    c("120%", 1.20), c("125%", 1.25), c("130%", 1.30), c("135%", 1.35), c("140%", 1.40), c("145%", 1.45),
    c("150%", 1.50),
];
/// 50% to 150% in steps of 5%.
const HUD_SCALE: &[Choice] = &[
    c("50%", 0.5), c("55%", 0.55), c("60%", 0.6), c("65%", 0.65), c("70%", 0.7), c("75%", 0.75), c("80%", 0.8),
    c("85%", 0.85), c("90%", 0.9), c("95%", 0.95), c("100%", 1.0), c("105%", 1.05), c("110%", 1.1), c("115%", 1.15),
    c("120%", 1.2), c("125%", 1.25), c("130%", 1.3), c("135%", 1.35), c("140%", 1.4), c("145%", 1.45),
    c("150%", 1.5),
];
/// -2 to +2 EV in steps of 0.05.
const EXPOSURE: &[Choice] = &[
    c("-2.0", -2.0), c("-1.95", -1.95), c("-1.9", -1.9), c("-1.85", -1.85), c("-1.8", -1.8), c("-1.75", -1.75),
    c("-1.7", -1.7), c("-1.65", -1.65), c("-1.6", -1.6), c("-1.55", -1.55), c("-1.5", -1.5), c("-1.45", -1.45),
    c("-1.4", -1.4), c("-1.35", -1.35), c("-1.3", -1.3), c("-1.25", -1.25), c("-1.2", -1.2), c("-1.15", -1.15),
    c("-1.1", -1.1), c("-1.05", -1.05), c("-1.0", -1.0), c("-0.95", -0.95), c("-0.9", -0.9), c("-0.85", -0.85),
    c("-0.8", -0.8), c("-0.75", -0.75), c("-0.7", -0.7), c("-0.65", -0.65), c("-0.6", -0.6), c("-0.55", -0.55),
    c("-0.5", -0.5), c("-0.45", -0.45), c("-0.4", -0.4), c("-0.35", -0.35), c("-0.3", -0.3), c("-0.25", -0.25),
    c("-0.2", -0.2), c("-0.15", -0.15), c("-0.1", -0.1), c("-0.05", -0.05), c("0.0", 0.0), c("+0.05", 0.05),
    c("+0.1", 0.1), c("+0.15", 0.15), c("+0.2", 0.2), c("+0.25", 0.25), c("+0.3", 0.3), c("+0.35", 0.35),
    c("+0.4", 0.4), c("+0.45", 0.45), c("+0.5", 0.5), c("+0.55", 0.55), c("+0.6", 0.6), c("+0.65", 0.65),
    c("+0.7", 0.7), c("+0.75", 0.75), c("+0.8", 0.8), c("+0.85", 0.85), c("+0.9", 0.9), c("+0.95", 0.95),
    c("+1.0", 1.0), c("+1.05", 1.05), c("+1.1", 1.1), c("+1.15", 1.15), c("+1.2", 1.2), c("+1.25", 1.25),
    c("+1.3", 1.3), c("+1.35", 1.35), c("+1.4", 1.4), c("+1.45", 1.45), c("+1.5", 1.5), c("+1.55", 1.55),
    c("+1.6", 1.6), c("+1.65", 1.65), c("+1.7", 1.7), c("+1.75", 1.75), c("+1.8", 1.8), c("+1.85", 1.85),
    c("+1.9", 1.9), c("+1.95", 1.95), c("+2.0", 2.0),
];
/// 80 to 500 nits in steps of 10, and the 203 of ITU-R BT.2408.
const PAPER_WHITE: &[Choice] = &[
    c("80", 80.0), c("90", 90.0), c("100", 100.0), c("110", 110.0), c("120", 120.0), c("130", 130.0),
    c("140", 140.0), c("150", 150.0), c("160", 160.0), c("170", 170.0), c("180", 180.0), c("190", 190.0),
    c("200", 200.0), c("203", 203.0), c("210", 210.0), c("220", 220.0), c("230", 230.0), c("240", 240.0),
    c("250", 250.0), c("260", 260.0), c("270", 270.0), c("280", 280.0), c("290", 290.0), c("300", 300.0),
    c("310", 310.0), c("320", 320.0), c("330", 330.0), c("340", 340.0), c("350", 350.0), c("360", 360.0),
    c("370", 370.0), c("380", 380.0), c("390", 390.0), c("400", 400.0), c("410", 410.0), c("420", 420.0),
    c("430", 430.0), c("440", 440.0), c("450", 450.0), c("460", 460.0), c("470", 470.0), c("480", 480.0),
    c("490", 490.0), c("500", 500.0),
];
/// What displays are sold with, 400 to 10000 nits.
const PEAK_NITS: &[Choice] = &[
    c("400", 400.0), c("500", 500.0), c("600", 600.0), c("700", 700.0), c("800", 800.0), c("900", 900.0),
    c("1000", 1000.0), c("1100", 1100.0), c("1200", 1200.0), c("1300", 1300.0), c("1400", 1400.0), c("1500", 1500.0),
    c("1600", 1600.0), c("1700", 1700.0), c("1800", 1800.0), c("1900", 1900.0), c("2000", 2000.0), c("2500", 2500.0),
    c("3000", 3000.0), c("4000", 4000.0), c("5000", 5000.0), c("10000", 10000.0),
];
/// 15 to 60 in steps of 5.
const FRAME_RATE: &[Choice] = &[
    c("15", 15.0), c("20", 20.0), c("25", 25.0), c("30", 30.0), c("35", 35.0), c("40", 40.0), c("45", 45.0),
    c("50", 50.0), c("55", 55.0), c("60", 60.0),
];
/// 4 to 32 in steps of 2.
const BLUR_LIMIT: &[Choice] = &[
    c("4", 4.0), c("6", 6.0), c("8", 8.0), c("10", 10.0), c("12", 12.0), c("14", 14.0), c("16", 16.0), c("18", 18.0),
    c("20", 20.0), c("22", 22.0), c("24", 24.0), c("26", 26.0), c("28", 28.0), c("30", 30.0), c("32", 32.0),
];
/// 0.05 to 2 in steps of 0.05.
const BLUR_SCALE: &[Choice] = &[
    c("0.05", 0.05), c("0.1", 0.1), c("0.15", 0.15), c("0.2", 0.2), c("0.25", 0.25), c("0.3", 0.3), c("0.35", 0.35),
    c("0.4", 0.4), c("0.45", 0.45), c("0.5", 0.5), c("0.55", 0.55), c("0.6", 0.6), c("0.65", 0.65), c("0.7", 0.7),
    c("0.75", 0.75), c("0.8", 0.8), c("0.85", 0.85), c("0.9", 0.9), c("0.95", 0.95), c("1", 1.0), c("1.05", 1.05),
    c("1.1", 1.1), c("1.15", 1.15), c("1.2", 1.2), c("1.25", 1.25), c("1.3", 1.3), c("1.35", 1.35), c("1.4", 1.4),
    c("1.45", 1.45), c("1.5", 1.5), c("1.55", 1.55), c("1.6", 1.6), c("1.65", 1.65), c("1.7", 1.7), c("1.75", 1.75),
    c("1.8", 1.8), c("1.85", 1.85), c("1.9", 1.9), c("1.95", 1.95), c("2", 2.0),
];
/// 0.25 to 2 in steps of 0.05, then to 4 in steps of 0.25.
const DISTANCE_SCALE: &[Choice] = &[
    c("0.25", 0.25), c("0.3", 0.3), c("0.35", 0.35), c("0.4", 0.4), c("0.45", 0.45), c("0.5", 0.5), c("0.55", 0.55),
    c("0.6", 0.6), c("0.65", 0.65), c("0.7", 0.7), c("0.75", 0.75), c("0.8", 0.8), c("0.85", 0.85), c("0.9", 0.9),
    c("0.95", 0.95), c("1", 1.0), c("1.05", 1.05), c("1.1", 1.1), c("1.15", 1.15), c("1.2", 1.2), c("1.25", 1.25),
    c("1.3", 1.3), c("1.35", 1.35), c("1.4", 1.4), c("1.45", 1.45), c("1.5", 1.5), c("1.55", 1.55), c("1.6", 1.6),
    c("1.65", 1.65), c("1.7", 1.7), c("1.75", 1.75), c("1.8", 1.8), c("1.85", 1.85), c("1.9", 1.9), c("1.95", 1.95),
    c("2", 2.0), c("2.25", 2.25), c("2.5", 2.5), c("2.75", 2.75), c("3", 3.0), c("3.25", 3.25), c("3.5", 3.5),
    c("3.75", 3.75), c("4", 4.0),
];
/// 0 to 4 in steps of 0.25.
const CULL_SIZE: &[Choice] = &[
    c("0", 0.0), c("0.25", 0.25), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("1.25", 1.25), c("1.5", 1.5),
    c("1.75", 1.75), c("2", 2.0), c("2.25", 2.25), c("2.5", 2.5), c("2.75", 2.75), c("3", 3.0), c("3.25", 3.25),
    c("3.5", 3.5), c("3.75", 3.75), c("4", 4.0),
];
/// -1 to 1 in steps of 0.1.
const VEHICLE_BIAS: &[Choice] = &[
    c("-1", -1.0), c("-0.9", -0.9), c("-0.8", -0.8), c("-0.7", -0.7), c("-0.6", -0.6), c("-0.5", -0.5),
    c("-0.4", -0.4), c("-0.3", -0.3), c("-0.2", -0.2), c("-0.1", -0.1), c("0", 0.0), c("0.1", 0.1), c("0.2", 0.2),
    c("0.3", 0.3), c("0.4", 0.4), c("0.5", 0.5), c("0.6", 0.6), c("0.7", 0.7), c("0.8", 0.8), c("0.9", 0.9),
    c("1", 1.0),
];
/// 0 to 8.
const VEHICLE_COUNT: &[Choice] = &[
    c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("5", 5.0), c("6", 6.0), c("7", 7.0),
    c("8", 8.0),
];
/// 1 to 5 one by one, then to 40 in steps of 5.
const UPGRADES: &[Choice] = &[
    c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("5", 5.0), c("10", 10.0), c("15", 15.0), c("20", 20.0),
    c("25", 25.0), c("30", 30.0), c("35", 35.0), c("40", 40.0),
];

impl Setting {
    /// Text of a value this setting's field can carry in the title's own
    /// settings block even though it is not offered in [`Self::choices`].
    pub fn title_only_choice(&self, value: f64) -> Option<&'static str> {
        if self.choices == QUALITY {
            QUALITY_EXTRA
                .iter()
                .find(|c| (c.value - value).abs() < 1e-4)
                .map(|c| c.text)
        } else {
            None
        }
    }
}

/// Horizontal degrees at 16:9; `default` (the title's own, about 79) is the
/// narrowest.
const FOV: &[Choice] = &[
    c("80", 80.0), c("81", 81.0), c("82", 82.0), c("83", 83.0), c("84", 84.0), c("85", 85.0), c("86", 86.0),
    c("87", 87.0), c("88", 88.0), c("89", 89.0), c("90", 90.0), c("91", 91.0), c("92", 92.0), c("93", 93.0),
    c("94", 94.0), c("95", 95.0), c("96", 96.0), c("97", 97.0), c("98", 98.0), c("99", 99.0), c("100", 100.0),
    c("101", 101.0), c("102", 102.0), c("103", 103.0), c("104", 104.0), c("105", 105.0), c("106", 106.0),
    c("107", 107.0), c("108", 108.0), c("109", 109.0), c("110", 110.0), c("111", 111.0), c("112", 112.0),
    c("113", 113.0), c("114", 114.0), c("115", 115.0), c("116", 116.0), c("117", 117.0), c("118", 118.0),
    c("119", 119.0), c("120", 120.0),
];

const fn fov(key: &'static str, label: &'static str, about: &'static str, view: FovView) -> Setting {
    Setting { key, page: Page::Picture, label, about, target: Target::Fov(view), choices: FOV, when: When::Now, env: None }
}

const fn field(at: usize, kind: Kind) -> Target {
    Target::Field { at, kind }
}

/// Why an option waits for the next start that the title takes at once but
/// draws with only from what its renderer made for it.
pub const MADE_AT_THE_START: &str =
    "the title takes the value while it runs, but draws with it only once its renderer's resources are made again";

/// The switches of the shadow pass that reads a texture made only at the start
/// and at a frame reset. None of them is on the title's restart list. Tinted
/// see-through shadows turned on while it runs have the pass read through a
/// null pointer. Long and particle shadows switched one after the other ended
/// it at the same place. Which of the two does is not known, and long shadows
/// alone have been turned on without it, so both wait.
pub const SHADOW_TEXTURE_KEYS: [&str; 3] =
    ["shadow_alpha_tinted_shadows", "shadow_long_shadows", "shadow_particle_shadows"];

const fn untested(
    key: &'static str,
    label: &'static str,
    about: &'static str,
    at: usize,
    kind: Kind,
    choices: &'static [Choice],
    when: When,
) -> Setting {
    Setting { key, page: Page::Untested, label, about, target: field(at, kind), choices, when, env: None }
}

/// A setting whose effect was read in the title's code, shown on the
/// Picture page. It keeps the file section ([`Page::Picture`]) and the
/// menu page together; a key already written under an older section still
/// loads, because entries are read by key.
const fn picture(
    key: &'static str,
    label: &'static str,
    about: &'static str,
    at: usize,
    kind: Kind,
    choices: &'static [Choice],
    when: When,
) -> Setting {
    Setting { key, page: Page::Picture, label, about, target: field(at, kind), choices, when, env: None }
}

// Also included by the standalone launcher, without pulling in the title runtime.
include!("settings_aliases.rs");

/// Keys of options that are gone, because a change of them did nothing: no code
/// of the title was found to read their field while it runs. Of asynchronous
/// compute the title's own switch is known, and a constant sets it
/// (`crate::subrender`; `LARP_ASYNC_COMPUTE` is the way to turn it off).
///
/// A settings file or an export from before still has them. It loads without a
/// word about them, and their lines stay in the file.
pub const RETIRED_KEYS: [&str; 5] =
    ["async_compute_enabled", "desired_fps", "graphics_quality_preset", "sharpen_intensity", "texture_quality"];

/// Whether `key` is that of an option that is gone ([`RETIRED_KEYS`]).
pub fn retired_key(key: &str) -> bool {
    RETIRED_KEYS.contains(&key)
}

/// Every option, in the order of the file and the menu. Left out of the
/// title's graphics, advanced graphics and video parts: what the layer's
/// presentation decides on this host (adapter and output, the other
/// resolutions, refresh rate, the window, triple buffering) and the HDR
/// fields (the title is told of an HDR display by the layer, `hdr` below,
/// not by its settings block).
pub const SETTINGS: &[Setting] = &[
    Setting {
        key: "language",
        page: Page::Picture,
        label: "Menu language",
        about: "Language of this menu, the performance overlay and the advisor, not of the game itself. Takes effect immediately.",
        target: Target::Language,
        choices: &[
            c("en", 0.0),
            c("de", 1.0),
            c("fr", 2.0),
            c("pl", 3.0),
            c("tr", 4.0),
            c("zh-CN", 5.0),
            c("zh-TW", 6.0),
            c("es", 7.0),
            c("pt-BR", 8.0),
            c("ru", 9.0),
            c("it", 10.0),
        ],
        when: When::Now,
        env: Some("LARP_LANGUAGE"),
    },
    Setting {
        key: "resolution",
        page: Page::Picture,
        label: "Resolution",
        about: "Output size the title renders at: its window, its back buffers and the targets sized from the output (the render size is a part of it). The 16:10 sizes show as much to the sides as 16:9, and more above and below.",
        // video.resolutionFullscreen: frame_settings_fill_device_cfg copies
        // it into the device config and takes the mode of that size from
        // the title's own fixed list (these five sizes; one not in it
        // becomes a listed one there, while the frame resets take the
        // setting as it is). rdev_init makes the window and the back
        // buffers at the config's size, once; nothing makes the back
        // buffers again for a changed size.
        target: Target::OutputSize { width_at: 0x654, height_at: 0x658 },
        choices: &[
            c("3840x2160", size(3840, 2160)),
            c("5120x1440", size(5120, 1440)),
            c("3440x1440", size(3440, 1440)),
            c("3840x1200", size(3840, 1200)),
            c("2880x1800", size(2880, 1800)),
            c("2560x1600", size(2560, 1600)),
            c("1920x1200", size(1920, 1200)),
            c("1280x800", size(1280, 800)),
            c("2560x1440", size(2560, 1440)),
            c("1920x1080", size(1920, 1080)),
            c("1664x936", size(1664, 936)),
            c("1280x720", size(1280, 720)),
        ],
        when: When::Start("the title makes its window and back buffers at this size once, at start"),
        env: Some("LARP_RESOLUTION"),
    },
    Setting {
        key: "frame_rate",
        page: Page::Picture,
        label: "Frame-rate cap",
        about: "Frames a second the title aims for: the frame interval it asks for and the least step of its game clock.",
        // video.frameRateLimit: frame_settings_apply_display_q makes the
        // target interval and the game timer's least step from it at
        // every apply.
        target: field(0x660, Kind::U32),
        choices: FRAME_RATE,
        when: When::Now,
        env: Some("LARP_FRAME_RATE"),
    },
    Setting {
        key: "background_fps",
        page: Page::Picture,
        label: "Background FPS limit",
        about: "Limit game frames per second while another app is active. A controller in use keeps the full rate. Generated frames are extra.",
        target: Target::BackgroundFps,
        choices: &[
            c("off", 0.0),
            c("5", 5.0),
            c("10", 10.0),
            c("15", 15.0),
            c("20", 20.0),
            c("30", 30.0),
            c("60", 60.0),
        ],
        when: When::Now,
        env: Some("LARP_BACKGROUND_FPS"),
    },
    Setting {
        key: "upscaler",
        page: Page::Picture,
        label: "Upscaler",
        about: "What upscales the picture: NVIDIA DLSS, AMD FSR (FSR 4 on the AMD cards that have it, else FSR 3.1), DittoSR (its folder dittosr beside larp.exe, or LARP_DITTOSR_PATH) or Intel XeSS (any card with shader model 6.4), in place of the title's own (off), which renders at two thirds of the output size unless the render scale is set. Choosing XeSS loads the included bin/xess/libxess.dll. If it is missing, unzip the FULL package again. LARP_XESS_PATH overrides its folder.",
        target: Target::Upscaler,
        choices: &[c("off", 0.0), c("dlss", 1.0), c("fsr", 2.0), c("dittosr", 3.0), c("xess", 4.0)],
        when: When::Reset,
        env: Some("LARP_UPSCALER"),
    },
    Setting {
        key: "upscaler_mode",
        page: Page::Picture,
        label: "Upscaler mode",
        about: "Render size while DLSS, FSR, DittoSR or XeSS upscales, each side as a part of the output's: native 1 (anti-aliasing alone, the output size), ultra quality 0.77, quality 0.667, balanced 0.58, performance 0.5, ultra performance 0.333, on the 16-pixel grid except for DLSS ultra performance, which uses the nearest third. XeSS runs the preset of its own that takes the size (Native Anti-Aliasing, Ultra Quality Plus, Ultra Quality, Quality, Balanced, Ultra Performance), and is never given less than a third of the output a side.",
        target: Target::UpscalerScale,
        choices: &[
            c("native", 1.0),
            c("ultra quality", 0.77),
            c("quality", 2.0 / 3.0),
            c("balanced", 0.58),
            c("performance", 0.5),
            c("ultra performance", 1.0 / 3.0),
        ],
        when: When::Reset,
        env: Some("LARP_UPSCALER_SCALE"),
    },
    Setting {
        key: "upscaler_sharpening",
        page: Page::Picture,
        label: "Upscaler sharpening",
        about: "Sharpening of the upscaled picture: FSR's own under FSR, NVIDIA Image Scaling's under DLSS and XeSS, none with the title's own upscaler. DittoSR sharpens by its own dittosr.ini (sharpness). The title's own sharpening never runs with an upscaler.",
        target: Target::Sharpening,
        choices: STRENGTH,
        when: When::Now,
        env: Some("LARP_SHARPENING"),
    },
    Setting {
        key: "shadow_sharpness",
        page: Page::Picture,
        label: "Shadow sharpness",
        about: "Narrows the sun's angular reach for Cascade 0 shadows on an exponential 1x-100x curve (off = stock 1x, 50% = 10x, 100% = 100x) to remove the close-up soft-edge shadow aura. Zero GPU cost; off leaves shadows unchanged.",
        target: Target::ShadowSharpness,
        choices: PERCENT_OFF,
        when: When::Now,
        env: Some("LARP_SHADOW_SHARPNESS"),
    },
    Setting {
        key: "upscaler_stabilise",
        page: Page::Picture,
        label: "DLSS stabiliser",
        about: "Takes the fine stipple left by the title's half-size ray-traced reflections and shadows out of DLSS's picture (the title's own TAA2 averages it away; DLSS keeps it as detail): notch takes out patterns that alternate every pixel at native render size, temporal blends a reprojected history in where pixels flicker, on (the default) does both, strong does both with looser thresholds and on moving pixels too. Not for Ray Reconstruction's frames, FSR or DittoSR.",
        target: Target::Stabilise,
        choices: &[c("off", 0.0), c("notch", 1.0), c("temporal", 2.0), c("on", 3.0), c("strong", 4.0)],
        when: When::Now,
        env: Some("LARP_DLSS_STABILISE"),
    },
    Setting {
        key: "ray_reconstruction",
        page: Page::Picture,
        label: "Ray Reconstruction",
        about: "Denoises ray-traced lighting with NVIDIA DLSS Ray Reconstruction while upscaling. Needs an RTX card, DLSS as the upscaler, and the Ray Reconstruction runtime (nvngx_dlssd.dll); otherwise the normal upscaler is used.",
        target: Target::RayReconstruction,
        choices: SWITCH,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "hud_placement",
        page: Page::Picture,
        label: "HUD placement",
        about: "Experimental radar placement on native ultrawide output.",
        target: Target::HudPlacement,
        choices: &[c("centered", 0.0), c("screen edges", 1.0)],
        when: When::Now,
        env: Some("LARP_HUD_PLACEMENT"),
    },
    Setting {
        key: "hud_scale",
        page: Page::Picture,
        label: "HUD scale",
        about: "Experimental radar size, anchored at the bottom left.",
        target: Target::HudScale,
        choices: HUD_SCALE,
        when: When::Now,
        env: Some("LARP_HUD_SCALE"),
    },
    Setting {
        key: "exposure",
        page: Page::Picture,
        label: "Exposure (EV)",
        about: "Live brightness offset in EV for the finished picture (-2.0 to +2.0 EV). Works immediately without restarting.",
        target: Target::Exposure,
        choices: EXPOSURE,
        when: When::Now,
        env: Some("LARP_EXPOSURE"),
    },
    Setting {
        key: "hdr",
        page: Page::Picture,
        label: "HDR10 output",
        about: "The picture as HDR10 on a display Windows has in HDR mode; the title then makes its own HDR picture. Off is the SDR picture.",
        target: Target::HdrOutput,
        choices: SWITCH,
        when: When::Start("the display is told to the title, and the swap chain's colour space chosen, once at start"),
        env: Some("LARP_HDR"),
    },
    Setting {
        key: "hdr_paper_white",
        page: Page::Picture,
        label: "HDR paper white (nits)",
        about: "How bright the SDR parts (the HUD and the menus) are on an HDR10 output. Works immediately without restarting.",
        target: Target::HdrPaperWhite,
        choices: PAPER_WHITE,
        when: When::Now,
        env: Some("LARP_HDR_PAPER_WHITE"),
    },
    Setting {
        key: "hdr_peak_nits",
        page: Page::Picture,
        label: "HDR peak brightness (nits)",
        about: "The display's peak brightness as the title is told it, which its HDR tone mapping aims at. Default is what the display reports.",
        target: Target::HdrPeakNits,
        choices: PEAK_NITS,
        when: When::Start("the display is told to the title once, at start"),
        env: Some("LARP_HDR_MAX_NITS"),
    },
    Setting {
        key: "frame_generation",
        page: Page::Picture,
        label: "Frame generation",
        about: "Pictures generated between the title's frames: one to five to each (2x to 6x; FSR and DittoSR make one). Needs DLSS, FSR, DittoSR or XeSS upscaling.",
        target: Target::FrameGeneration,
        choices: &[c("off", 0.0), c("2x", 1.0), c("3x", 2.0), c("4x", 3.0), c("5x", 4.0), c("6x", 5.0)],
        when: When::Now,
        env: Some("LARP_FRAME_GENERATION"),
    },
    Setting {
        key: "frame_generator",
        page: Page::Picture,
        label: "Frame generator",
        about: "What generates the pictures between the title's frames: NVIDIA DLSS frame generation, AMD FSR's, MVFG, the layer's own (any card, up to 6x), or DittoSR's (its ini's frame_gen=1). XeSS (2x to 6x) is included and takes effect after a restart. Each works with each upscaler.",
        target: Target::FrameGenerator,
        choices: &[c("dlss", 1.0), c("fsr", 2.0), c("mvfg", 3.0), c("ditto", 4.0), c("xess", 5.0)],
        when: When::Now,
        env: Some("LARP_FRAME_GENERATOR"),
    },
    Setting {
        key: "reflex",
        page: Page::Picture,
        label: "NVIDIA Reflex",
        about: "The driver starts each frame's game tick as late as the card can take the frame, so what the pad does shows sooner. Boost also holds the card at its highest clock. NVIDIA cards.",
        target: Target::Reflex,
        choices: &[c("off", 0.0), c("on", 1.0), c("boost", 2.0)],
        when: When::Now,
        env: Some("LARP_REFLEX"),
    },
    Setting {
        key: "antilag2",
        page: Page::Picture,
        label: "AMD Anti-Lag 2",
        about: "The driver starts each frame's game tick as late as the card can take the frame, so what the pad does shows sooner. AMD cards. Off by itself while frame generation runs.",
        target: Target::AntiLag2,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Now,
        env: Some("LARP_ANTILAG2"),
    },
    Setting {
        key: "texture_detail",
        page: Page::Picture,
        label: "Texture detail",
        about: "Streamed textures one or two levels coarser than the title asks for, each level about three quarters less of a texture's memory on the card. What is nearest stays one level finer than the rest (LARP_NEAREST_DETAIL): whole at 1 level down, one level coarser at 2. For a card whose memory fills (the VRAM row of the panel, F9).",
        target: Target::TextureDetail,
        choices: TEXTURE_DETAIL_CHOICES,
        when: When::Now,
        env: Some("LARP_TEXTURE_DETAIL"),
    },
    Setting {
        key: "draw_scale",
        page: Page::Picture,
        label: "Draw distance scale",
        about: "Scales object and grass detail distances together. Below 100%, small-object culling becomes more aggressive; above 100%, object and grass detail remain visible farther away. Raw settings explicitly set below take precedence. Default leaves the title's values unchanged.",
        target: Target::DrawScale,
        choices: DRAW_SCALE,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "small_card",
        page: Page::Picture,
        label: "Small graphics card profile",
        about: "For cards with 6 GB of memory or less, one switch: Series S, 1280x720 with the upscaler on performance, textures 2 levels down, 80% draw distance, half the cars, no frame generation or Ray Reconstruction, and memory budgets sized to the card. Your own settings are kept and come back when it is off.",
        target: Target::SmallCard,
        choices: SWITCH,
        when: When::Start("the console and the output size are set before the title starts"),
        env: Some("LARP_SMALL_CARD"),
    },
    Setting {
        key: "nvapi_cvv",
        page: Page::Picture,
        label: "NVAPI CPU-Visible VRAM (CVV)",
        about: "Opt-in NVIDIA NVAPI CPU-visible VRAM for NVIDIA GPUs with Resizable BAR / expanded BAR1 (> 256 MiB) when D3D12 GPU_UPLOAD is unavailable (e.g. RTX 20 Turing or Windows 10 / pre-24H2 RTX 30/40/50). Off by default; takes effect on next start.",
        target: Target::NvapiCvv,
        choices: &[c("off", 0.0), c("on", 1.0)],
        when: When::Start("host GPU upload buffers are chosen once at device startup"),
        env: Some("LARP_CVV"),
    },
    Setting {
        key: "first_person_on_foot",
        page: Page::Picture,
        label: "Allow first-person on foot",
        about: "Allow switching to first-person while controlling the character on foot. F7 and the title's camera prompt switch the active view when enabled. Game build 1.0.2.1 only.",
        target: Target::FirstPersonOnFoot,
        choices: SWITCH,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "first_person_vehicle",
        page: Page::Picture,
        label: "Allow first-person in vehicles",
        about: "Allow switching to first-person while in a vehicle. F7 and the title's camera prompt switch the active view when enabled. Game build 1.0.2.1 only.",
        target: Target::FirstPersonVehicle,
        choices: SWITCH,
        when: When::Now,
        env: None,
    },
    fov("fov_third_on_foot", "FOV: third person, on foot", "Width of the view behind the character on foot, in horizontal degrees at 16:9. Default is the title's own. Game build 1.0.2.1 only. The number is exact for the title's normal view; where its camera is wider or tighter, so is yours.", FovView::ThirdOnFoot),
    fov("fov_third_vehicle", "FOV: third person, vehicle", "Width of the view behind a vehicle you are in, in horizontal degrees at 16:9. Default is the title's own. Game build 1.0.2.1 only. The number is exact for the title's normal view; where its camera is wider or tighter, so is yours.", FovView::ThirdVehicle),
    fov("fov_first_on_foot", "FOV: first person, on foot", "Width of the first-person view on foot, in horizontal degrees at 16:9. Default is the title's own. Game build 1.0.2.1 only. The number is exact for the title's normal view; where its camera is wider or tighter, so is yours.", FovView::FirstOnFoot),
    fov("fov_first_vehicle", "FOV: first person, vehicle", "Width of the first-person view in a vehicle, in horizontal degrees at 16:9. Default is the title's own. Game build 1.0.2.1 only. The number is exact for the title's normal view; where its camera is wider or tighter, so is yours.", FovView::FirstVehicle),
    Setting {
        key: "vignette",
        page: Page::Picture,
        label: "Vignette",
        about: "The darkened corners of the picture, also when aiming or moving fast. Off removes them. The edge gradient is controlled separately by Screen gradient (screen_gradient). Game build 1.0.2.1 only.",
        target: Target::Vignette,
        choices: SWITCH,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "screen_gradient",
        page: Page::Picture,
        label: "Screen gradient",
        about: "The tinted top, bottom and side gradients the title lays over the picture. Off removes them. Game build 1.0.2.1 only.",
        target: Target::ScreenGradient,
        choices: SWITCH,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "film_grain",
        page: Page::Picture,
        label: "Film grain",
        about: "Experimental: the noise the title lays over the picture. Off removes it. Not yet confirmed in game. Game build 1.0.2.1 only.",
        target: Target::FilmGrain,
        choices: SWITCH,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "lens_flares",
        page: Page::Picture,
        label: "Lens flares",
        about: "Experimental: the flares bright lights and the sun leave on the lens. Off removes them. Not yet confirmed in game. Game build 1.0.2.1 only.",
        target: Target::LensFlares,
        choices: SWITCH,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "color_filter",
        page: Page::Picture,
        label: "Color filter",
        about: "How much of the title's warm yellow-green tint stays: 100% is the picture as the title draws it, off takes the tint out. Costs no frame rate. Game build 1.0.2.1 only.",
        target: Target::ColorFilter,
        choices: &[
            c("off", 0.0),
            c("10%", 10.0),
            c("20%", 20.0),
            c("30%", 30.0),
            c("40%", 40.0),
            c("50%", 50.0),
            c("60%", 60.0),
            c("70%", 70.0),
            c("80%", 80.0),
            c("90%", 90.0),
            c("100%", 100.0),
        ],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "weather_fix",
        page: Page::Picture,
        label: "Weather fix",
        about: "Experimental: puts right the title's stuck weather: expired weather holds, weather locks that scripts leave behind, and the season of the story chapter reached. Weather still changes slowly, by the title's own schedule. Game build 1.0.2.1 only.",
        target: Target::WeatherFix,
        choices: SWITCH,
        when: When::Start("the hook is placed once, before the title starts"),
        env: Some("LARP_WEATHER_FIX"),
    },
    Setting {
        key: "weather_rain_sky",
        page: Page::Picture,
        label: "Rain clouds",
        about: "Experimental. Changes the sky and lighting during rain in free roam. Drops may remain invisible. Restart to apply. Game build 1.0.2.1 only.",
        target: Target::WeatherRainSky,
        choices: SWITCH,
        when: When::Start("the hook is placed once, before the title starts"),
        env: Some("LARP_WEATHER_RAIN_SKY"),
    },
    Setting {
        key: "scaling_mode",
        page: Page::Picture,
        label: "Render scale (title's)",
        about: "The title's own upscaler's render size (upscaler off) as a part of the output size, 1/1 the whole output. Console default renders at 2/3: on Series S the upscaler takes it to the full output, on Series X it upscales only to 2/3 and the rest is stretched, so picking 2/3 is sharper there. DLSS, FSR, XeSS and DittoSR use the upscaler mode instead.",
        // advancedGraphics.scalingMode: frame_render_ratio_by_mode_q.
        target: field(0x594, Kind::I32),
        choices: &[
            c("1/1", 0.0),
            c("1/2", 1.0),
            c("2/3", 2.0),
            c("3/4", 3.0),
            c("4/5", 4.0),
            c("5/6", 5.0),
            c("7/8", 6.0),
            c("9/10", 7.0),
            c("11/12", 8.0),
            c("14/15", 9.0),
            c("29/30", 10.0),
        ],
        when: When::Reset,
        env: None,
    },
    Setting {
        key: "taa",
        page: Page::Picture,
        label: "Temporal anti-aliasing",
        about: "The title's temporal anti-aliasing: 0 turns it off, above 0 on. Under DLSS, FSR, DittoSR and XeSS the title already runs its FidelityFX path instead of its own TAA2 pass, so leave it at default (the title's own value).",
        // graphics.taa: frame_settings_apply_sharpen_taa_fsr (> 0, == 1).
        target: field(0x4CC, Kind::I32),
        choices: &[c("0", 0.0), c("1", 1.0), c("2", 2.0)],
        when: When::Reset,
        env: None,
    },
    Setting {
        key: "motion_blur",
        page: Page::Picture,
        label: "Motion blur",
        about: "The title's motion blur.",
        // advancedGraphics.motionBlur: frame_settings_apply_motion_blur.
        target: field(0x56C, Kind::Bool),
        choices: SWITCH,
        when: When::Reset,
        env: None,
    },
    Setting {
        key: "motion_blur_limit",
        page: Page::Picture,
        label: "Motion blur limit",
        about: "Longest blur, the limit of the motion blur's length (the title's default is 16).",
        // advancedGraphics.motionBlurLimit: read every frame by
        // frame_settings_apply_motion_blur.
        target: field(0x570, Kind::F32),
        choices: BLUR_LIMIT,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "motion_blur_scale",
        page: Page::Picture,
        label: "Motion blur scale",
        about: "Strength of the motion blur, a factor on its length (the title's default is 1).",
        target: field(0x574, Kind::F32),
        choices: BLUR_SCALE,
        when: When::Now,
        env: None,
    },
    Setting {
        key: "gamma",
        page: Page::Picture,
        label: "Gamma",
        about: "The picture's gamma, 2.4 at the title's default of 15 (gamma x 0.0533 + 1.6).",
        // graphics.gamma: frame_render_settings_init_q at the renderer's
        // start, and frame_settings_listener_gamma_q, a listener of the
        // settings manager's, at every apply that changes it.
        target: field(0x490, Kind::U32),
        choices: &[
            c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("5", 5.0), c("6", 6.0), c("7", 7.0),
            c("8", 8.0), c("9", 9.0), c("10", 10.0), c("11", 11.0), c("12", 12.0), c("13", 13.0), c("14", 14.0),
            c("15", 15.0), c("16", 16.0), c("17", 17.0), c("18", 18.0), c("19", 19.0), c("20", 20.0), c("21", 21.0),
            c("22", 22.0), c("23", 23.0), c("24", 24.0), c("25", 25.0), c("26", 26.0), c("27", 27.0), c("28", 28.0),
            c("29", 29.0), c("30", 30.0),
        ],
        when: When::Now,
        env: None,
    },
    Setting {
        key: "sync_interval",
        page: Page::Picture,
        label: "VSync interval",
        about: "How many display refreshes each frame of the game lasts: 1 is every refresh, 2 every second one. It sets the frame rate only while the frame-rate cap is 0, and it does not stop tearing.",
        // video.vSync: frame_settings_target_fps.
        target: field(0x664, Kind::U32),
        choices: &[c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0)],
        when: When::Reset,
        env: None,
    },
    untested("directional_shadow_quality", "Sun shadow quality", "Quality of the sun's shadows.", 0x4a0, Kind::I32, QUALITY, When::Reset),
    untested("global_illumination_quality", "Global illumination quality", "Quality of the global illumination.", 0x4a8, Kind::I32, QUALITY, When::Reset),
    untested("lighting_quality", "Lighting quality", "Quality of the lighting.", 0x4b4, Kind::I32, QUALITY, When::Now),
    untested("local_shadow_quality", "Local shadow quality", "Quality of the shadows of local lights.", 0x4b8, Kind::I32, QUALITY, When::Reset),
    untested("mirror_quality", "Mirror quality", "Quality of mirror reflections.", 0x4bc, Kind::I32, QUALITY, When::Reset),
    untested("particle_quality", "Particle quality", "Quality of particles.", 0x4c0, Kind::I32, QUALITY, When::Now),
    untested("reflection_quality", "Reflection quality", "Quality of reflections.", 0x4c4, Kind::I32, QUALITY, When::Reset),
    untested("subsurface_scatter_quality", "Subsurface scattering", "Quality of subsurface scattering (skin and the like).", 0x4c8, Kind::I32, QUALITY, When::Reset),
    untested("tessellation", "Tessellation", "Tessellation level.", 0x4d0, Kind::I32, QUALITY, When::Now),
    untested("volumetrics_quality", "Volumetrics quality", "Quality of volumetric effects (fog, light shafts).", 0x4d8, Kind::I32, QUALITY, When::Now),
    untested("water_quality", "Water quality", "Quality of water.", 0x4dc, Kind::I32, QUALITY, When::Now),
    untested("alpha_transmission", "Light through thin surfaces", "Quality of light through thin surfaces (leaves, cloth).", 0x4f4, Kind::I32, QUALITY, When::Now),
    // Not When::Now: the title's set puts the level into the title's own copy
    // at once, but the scene the rays are traced in keeps the level it was
    // built with until it is built again. That is at a frame reset, which the
    // set does not ask for (the field is not on the title's restart list).
    untested("bvh_quality", "Ray-tracing structure quality", "Quality of the ray-tracing structures.", 0x4f8, Kind::I32, QUALITY, When::Start(MADE_AT_THE_START)),
    untested("damage_models_enabled", "Damage models", "Damage models of vehicles and objects.", 0x4fc, Kind::Bool, SWITCH, When::Now),
    untested("decal_quality", "Decal quality", "Quality of decals.", 0x500, Kind::I32, QUALITY, When::Now),
    untested("decoration_texture_shift", "Decoration texture shift", "Resolution of decoration textures, as a power-of-two shift down.", 0x504, Kind::I32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Reset),
    untested("deepsurface_quality", "Deep surface quality", "Quality of deep surfaces (snow, mud, sand that deforms).", 0x508, Kind::I32, QUALITY, When::Reset),
    untested("directional_screen_space_shadow_quality", "Sun screen-space shadows", "Quality of the sun's screen-space shadows.", 0x50c, Kind::F32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Now),
    untested("fur_display_quality", "Fur display quality", "Quality of fur.", 0x514, Kind::I32, QUALITY, When::Now),
    untested("grass_lod", "Grass detail distance", "Distance scale of grass detail.", 0x518, Kind::F32, DISTANCE_SCALE, When::Now),
    untested("hair_gpu_memory_budget", "Hair memory budget", "Memory budget of hair on the card.", 0x51c, Kind::I32, QUALITY, When::Now),
    untested("hair_simulation_quality", "Hair simulation quality", "Quality of the hair simulation.", 0x520, Kind::I32, QUALITY, When::Now),
    untested("object_detail_distance", "Object detail distance", "Distance scale of object detail.", 0x524, Kind::F32, DISTANCE_SCALE, When::Now),
    untested("texture_distance_all", "Texture distance, all", "Texture detail distance scale, all textures.", 0x528, Kind::F32, DISTANCE_SCALE, When::Now),
    untested("texture_distance_high_mat", "Texture distance, high mat.", "Texture detail distance scale, high-detail materials.", 0x52c, Kind::F32, &[c("0.0625", 0.0625), c("0.125", 0.125), c("0.1875", 0.1875), c("0.25", 0.25), c("0.375", 0.375), c("0.5", 0.5), c("1", 1.0)], When::Now),
    untested("texture_distance_medium_mat", "Texture distance, medium mat.", "Texture detail distance scale, medium-detail materials.", 0x530, Kind::F32, &[c("0.125", 0.125), c("0.25", 0.25), c("0.375", 0.375), c("0.5", 0.5), c("0.75", 0.75), c("1", 1.0), c("2", 2.0)], When::Now),
    untested("texture_distance_low_mat", "Texture distance, low mat.", "Texture detail distance scale, low-detail materials.", 0x534, Kind::F32, DISTANCE_SCALE, When::Now),
    untested("texture_distance_buildings", "Texture distance, buildings", "Texture detail distance scale, buildings.", 0x538, Kind::F32, DISTANCE_SCALE, When::Now),
    untested("texture_distance_objects", "Texture distance, objects", "Texture detail distance scale, objects.", 0x53c, Kind::F32, DISTANCE_SCALE, When::Now),
    untested("texture_distance_hd_models", "Texture distance, HD models", "Texture detail distance scale, high-detail models.", 0x540, Kind::F32, DISTANCE_SCALE, When::Now),
    untested("texture_distance_lone_hd", "Texture distance, lone HD", "Texture detail distance scale, high-detail models without a parent.", 0x544, Kind::F32, DISTANCE_SCALE, When::Now),
    untested("texture_distance_distant", "Texture distance, distant", "Texture detail distance scale, distant models.", 0x548, Kind::F32, &[c("0.5", 0.5), c("1", 1.0), c("1.5", 1.5), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("8", 8.0)], When::Now),
    untested("texture_distance_far_1", "Texture distance, far 1", "Texture detail distance scale, far models, level 1.", 0x54c, Kind::F32, &[c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0), c("6", 6.0), c("8", 8.0), c("16", 16.0)], When::Now),
    untested("texture_distance_far_2", "Texture distance, far 2", "Texture detail distance scale, far models, level 2.", 0x550, Kind::F32, &[c("2", 2.0), c("4", 4.0), c("6", 6.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("32", 32.0)], When::Now),
    untested("texture_distance_far_3", "Texture distance, far 3", "Texture detail distance scale, far models, level 3.", 0x554, Kind::F32, &[c("4", 4.0), c("8", 8.0), c("12", 12.0), c("16", 16.0), c("24", 24.0), c("32", 32.0), c("64", 64.0)], When::Now),
    untested("texture_distance_far_4", "Texture distance, far 4", "Texture detail distance scale, far models, level 4.", 0x558, Kind::F32, &[c("8", 8.0), c("16", 16.0), c("24", 24.0), c("32", 32.0), c("48", 48.0), c("64", 64.0), c("128", 128.0)], When::Now),
    untested("small_cull_threshold", "Small object cull size", "Size under which small objects are not drawn.", 0x55c, Kind::F32, CULL_SIZE, When::Now),
    picture("texture_upgrades_a_frame", "Texture upgrades a frame", "How many streamed texture detail levels the title upgrades each frame. Higher lets the streamer work through detail sooner and uses more card memory and GPU time; lower uses less.", 0x560, Kind::I32, UPGRADES, When::Now),
    untested("texture_streaming_quality", "Texture streaming quality", "Quality of texture streaming.", 0x564, Kind::I32, QUALITY, When::Now),
    untested("lens_flares_screen_res_div_exponent", "Lens flare resolution shift", "Resolution of lens flares, as a power-of-two division of the screen.", 0x568, Kind::I32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0), c("4", 4.0)], When::Now),
    untested("people_texture_limit", "People texture limit", "Highest texture quality of people.", 0x57c, Kind::I32, QUALITY, When::Now),
    untested("people_props_texture_limit", "People props texture limit", "Highest texture quality of people's props.", 0x580, Kind::I32, QUALITY, When::Now),
    untested("pom_quality", "Parallax occlusion quality", "Quality of parallax occlusion mapping.", 0x584, Kind::I32, QUALITY, When::Now),
    untested("rt_directional_shadows", "Ray-traced sun shadows", "Ray-traced shadows of the sun.", 0x588, Kind::I32, QUALITY, When::Now),
    // Not When::Now: the title's set takes the field (it is not on the
    // title's restart list, so no frame reset is asked for), but the
    // picture keeps the old level until the renderer's resources are
    // made again. Seen on an RTX 5080: ultra set in the menu left the
    // shadows as they were, ultra from the start drew them blocky.
    untested("rt_local_shadows", "Ray-traced local shadows", "Ray-traced shadows of local lights.", 0x58c, Kind::I32, QUALITY, When::Start(MADE_AT_THE_START)),
    untested("rt_lod_light_shadows", "Ray-traced distant lights", "Ray-traced shadows of distant lights.", 0x590, Kind::Bool, SWITCH, When::Now),
    untested("rt_dynamic_shadows", "Ray-traced moving shadows", "Ray-traced shadows of moving objects.", 0x591, Kind::Bool, SWITCH, When::Now),
    untested("shadow_alpha_shadow_quality", "See-through shadow quality", "Quality of shadows of see-through surfaces.", 0x59c, Kind::I32, QUALITY, When::Now),
    untested("shadow_alpha_tinted_shadows", "Tinted see-through shadows", "Tinted shadows of see-through surfaces.", 0x5a0, Kind::Bool, SWITCH, When::Start(MADE_AT_THE_START)),
    untested("shadow_grass_shadows", "Grass shadows", "Quality of grass shadows.", 0x5a4, Kind::I32, QUALITY, When::Now),
    untested("shadow_long_shadows", "Long shadows", "Long shadows.", 0x5a8, Kind::Bool, SWITCH, When::Start(MADE_AT_THE_START)),
    untested("shadow_particle_shadows", "Particle shadows", "Shadows of particles.", 0x5a9, Kind::Bool, SWITCH, When::Start(MADE_AT_THE_START)),
    untested("shadow_soft_shadows", "Soft shadows", "Soft shadows.", 0x5ac, Kind::I32, QUALITY, When::Reset),
    untested("ssro_sample_count", "Screen-space samples", "Samples of the screen-space reflection and occlusion.", 0x5b8, Kind::I32, &[c("1", 1.0), c("2", 2.0), c("4", 4.0), c("8", 8.0)], When::Now),
    untested("transfer_queues_enabled", "Transfer queues", "Lets the title use its transfer queues.", 0x5c4, Kind::Bool, SWITCH, When::Now),
    untested("tree_quality", "Tree quality", "Quality of trees.", 0x5c8, Kind::I32, QUALITY, When::Now),
    untested("tree_tessellation_enabled", "Tree tessellation", "Tessellation of trees.", 0x5cc, Kind::Bool, SWITCH, When::Now),
    untested("imposter_quality", "Imposter quality", "Quality of imposters (flat stand-ins for distant objects).", 0x5d0, Kind::I32, QUALITY, When::Now),
    untested("vehicle_lod_bias", "Vehicle detail bias", "Detail bias of vehicles.", 0x5d4, Kind::F32, VEHICLE_BIAS, When::Now),
    untested("vehicle_texture_limit", "Vehicle texture limit", "Highest texture quality of vehicles.", 0x5d8, Kind::I32, QUALITY, When::Now),
    untested("vehicle_hd_count", "High-detail vehicles", "Vehicles in high detail at once.", 0x5dc, Kind::I32, VEHICLE_COUNT, When::Now),
    untested("volumetrics_lighting_quality", "Volumetric lighting quality", "Quality of the lighting of volumetric effects.", 0x5e0, Kind::I32, QUALITY, When::Reset),
    untested("volumetrics_raymarch_resolution_unclamped", "Volumetric full resolution", "Ray marching of volumetric effects at an unclamped resolution.", 0x5e8, Kind::Bool, SWITCH, When::Reset),
    untested("water_lighting_quality", "Water lighting quality", "Quality of the lighting of water.", 0x5ec, Kind::I32, QUALITY, When::Reset),
    untested("water_reflection_res_x", "Water reflection width", "Width of the water reflection.", 0x5f0, Kind::I32, &[c("256", 256.0), c("512", 512.0), c("1024", 1024.0), c("2048", 2048.0)], When::Now),
    untested("water_reflection_res_y", "Water reflection height", "Height of the water reflection.", 0x5f4, Kind::I32, &[c("128", 128.0), c("256", 256.0), c("512", 512.0), c("1024", 1024.0)], When::Now),
    untested("water_reflection_ssr", "Water screen-space reflection", "Screen-space reflections on water.", 0x5f8, Kind::Bool, SWITCH, When::Now),
    untested("water_simulation_quality", "Water simulation quality", "Quality of the water simulation.", 0x604, Kind::I32, QUALITY, When::Reset),
    untested("water_surface_wave_sim_quality", "Water wave simulation", "Quality of the water surface wave simulation.", 0x608, Kind::I32, QUALITY, When::Now),
    untested("water_tessellation_quality", "Water tessellation", "Tessellation of water.", 0x60c, Kind::I32, QUALITY, When::Now),
    untested("weapon_texture_limit", "Weapon texture limit", "Highest texture quality of weapons.", 0x610, Kind::I32, QUALITY, When::Now),
    untested("world_height_shadow_quality", "Height-map shadow quality", "Quality of the world height-map shadows.", 0x614, Kind::F32, &[c("0", 0.0), c("1", 1.0), c("2", 2.0), c("3", 3.0)], When::Now),
    untested("map_msaa", "Map multisampling", "Multisampling of the map.", 0x618, Kind::Bool, SWITCH, When::Now),
    untested("vrs_enabled", "Variable-rate shading", "Variable-rate shading.", 0x619, Kind::Bool, SWITCH, When::Now),
    untested("timecycle_quality", "Time-of-day quality", "Quality of the time-of-day effects.", 0x61c, Kind::I32, QUALITY, When::Now),
    untested("texture_level_bias", "Texture level bias", "Texture level bias added by hand (below 0 sharper, above 0 blurrier).", 0x620, Kind::F32, TEXTURE_LEVEL_BIAS_CHOICES, When::Now),
];

#[cfg(test)]
mod picture_effect_tests {
    use super::{Kind, Page, SETTINGS, Setting, Target, When};

    fn option(key: &str) -> &'static Setting {
        SETTINGS.iter().find(|s| s.key == key).unwrap_or_else(|| panic!("{key} is no option"))
    }

    #[test]
    fn the_screen_effects_are_switches_of_the_menu_and_the_file_with_no_variable() {
        for (key, target) in
            [
                ("vignette", Target::Vignette),
                ("screen_gradient", Target::ScreenGradient),
                ("film_grain", Target::FilmGrain),
                ("lens_flares", Target::LensFlares),
            ]
        {
            let s = option(key);
            assert_eq!(s.target, target);
            // F10 and settings.ini only: no variable for a look of the title's.
            assert_eq!(s.env, None);
            assert_eq!(s.when, When::Now);
            assert_eq!(s.choices.iter().map(|c| (c.text, c.value)).collect::<Vec<_>>(), [("off", 0.0), ("on", 1.0)]);
            // Left at default, the effect is as the title draws it.
            assert_eq!(target.layer_default(), Some("on"));
            assert!(!target.in_block());
        }
    }

    #[test]
    fn the_color_filter_goes_from_none_to_the_titles_own_look() {
        let s = option("color_filter");
        assert_eq!((s.target, s.page, s.when, s.env), (Target::ColorFilter, Page::Picture, When::Now, None));
        assert_eq!(s.choices.first().map(|c| (c.text, c.value)), Some(("off", 0.0)));
        // Left at default, the picture is as the title draws it, which is also the last choice.
        assert_eq!(s.choices.last().map(|c| (c.text, c.value)), Some(("100%", 100.0)));
        assert_eq!(s.target.layer_default(), Some("100%"));
        assert!(!s.target.in_block());
    }

    #[test]
    fn ray_reconstruction_is_an_off_by_default_switch_of_the_menu_and_the_file_with_no_variable() {
        let s = option("ray_reconstruction");
        assert_eq!(s.target, Target::RayReconstruction);
        assert_eq!(s.page, Page::Picture);
        // F10 and settings.ini only, taken while the title runs.
        assert_eq!(s.env, None);
        assert_eq!(s.when, When::Now);
        assert_eq!(s.choices.iter().map(|c| (c.text, c.value)).collect::<Vec<_>>(), [("off", 0.0), ("on", 1.0)]);
        // Opt-in: left at default, DLSS upscales as it does without it.
        assert_eq!(s.target.layer_default(), Some("off"));
        assert!(!s.target.in_block());
    }

    #[test]
    fn motion_blur_is_the_titles_own_field_and_has_no_variable() {
        let s = option("motion_blur");
        assert_eq!(s.target, Target::Field { at: 0x56C, kind: Kind::Bool });
        assert_eq!(s.env, None);
        // A field's default is the title's value.
        assert_eq!(s.target.layer_default(), None);
    }

    #[test]
    fn the_hdr_rows_are_the_variables_and_their_ranges() {
        let hdr = option("hdr");
        assert_eq!((hdr.target, hdr.env), (Target::HdrOutput, Some("LARP_HDR")));
        assert!(matches!(hdr.when, When::Start(_)));
        assert_eq!(hdr.target.layer_default(), Some("off"));
        let white = option("hdr_paper_white");
        assert_eq!((white.target, white.env, white.when), (Target::HdrPaperWhite, Some("LARP_HDR_PAPER_WHITE"), When::Now));
        assert!(white.choices.iter().all(|c| (80.0..=500.0).contains(&c.value)));
        // The default the layer has with nothing set is among the choices.
        assert!(white.choices.iter().any(|c| c.value == 150.0));
        let peak = option("hdr_peak_nits");
        assert_eq!((peak.target, peak.env), (Target::HdrPeakNits, Some("LARP_HDR_MAX_NITS")));
        assert!(matches!(peak.when, When::Start(_)));
        assert!(peak.choices.iter().all(|c| (200.0..=10_000.0).contains(&c.value)));
        for s in [hdr, white, peak] {
            assert!(!s.target.in_block());
        }
    }
}

#[cfg(test)]
mod weather_fix_tests {
    use super::{SETTINGS, Target, When};

    #[test]
    fn the_weather_fix_is_a_switch_of_the_menu_the_file_and_its_variable_read_at_start() {
        let s = SETTINGS.iter().find(|s| s.key == "weather_fix").expect("weather_fix is no option");
        assert_eq!((s.target, s.env), (Target::WeatherFix, Some("LARP_WEATHER_FIX")));
        assert_eq!(s.choices.iter().map(|c| (c.text, c.value)).collect::<Vec<_>>(), [("off", 0.0), ("on", 1.0)]);
        // The hook is placed before the title runs, or not at all.
        assert!(matches!(s.when, When::Start(_)));
        // The layer's own: nothing of it goes into the title's settings block.
        assert!(!s.target.in_block());
        assert!(s.target.layer_default().is_some());
    }

    #[test]
    fn the_rain_sky_is_an_off_by_default_switch_read_at_start() {
        let s = SETTINGS.iter().find(|s| s.key == "weather_rain_sky").expect("weather_rain_sky is no option");
        assert_eq!((s.target, s.env), (Target::WeatherRainSky, Some("LARP_WEATHER_RAIN_SKY")));
        assert_eq!(s.choices.iter().map(|c| (c.text, c.value)).collect::<Vec<_>>(), [("off", 0.0), ("on", 1.0)]);
        assert!(matches!(s.when, When::Start(_)));
        assert!(!s.target.in_block());
        assert_eq!(s.target.layer_default(), Some("off"));
    }
}

#[cfg(test)]
mod when_tests {
    use super::{MADE_AT_THE_START, SETTINGS, SHADOW_TEXTURE_KEYS, When};

    #[test]
    fn the_switches_of_a_texture_made_at_the_start_wait_for_one() {
        for key in SHADOW_TEXTURE_KEYS {
            let s = SETTINGS.iter().find(|s| s.key == key).expect("the option is there");
            assert_eq!(s.when, When::Start(MADE_AT_THE_START), "{key}");
        }
        // Their neighbours change no texture and stay live.
        for key in ["shadow_grass_shadows", "shadow_alpha_shadow_quality", "rt_dynamic_shadows"] {
            let s = SETTINGS.iter().find(|s| s.key == key).expect("the option is there");
            assert_eq!(s.when, When::Now, "{key}");
        }
    }

    #[test]
    fn ray_traced_local_shadows_do_not_claim_to_take_effect_at_once() {
        // A change made in the menu did not reach the picture until a
        // restart (or another row's frame reset), so the menu must not
        // say "at once" for it.
        let s = SETTINGS.iter().find(|s| s.key == "rt_local_shadows").expect("the option is there");
        assert!(matches!(s.when, When::Start(_)), "{:?}", s.when);
    }

    #[test]
    fn the_ray_tracing_structures_level_does_not_claim_to_take_effect_at_once() {
        let when = |key: &str| SETTINGS.iter().find(|s| s.key == key).expect("the option is there").when;
        assert_eq!(when("bvh_quality"), When::Start(MADE_AT_THE_START));
        // On the title's restart list: its frame reset takes these up.
        for key in ["global_illumination_quality", "reflection_quality"] {
            assert_eq!(when(key), When::Reset, "{key}");
        }
    }
}

#[cfg(test)]
mod renamed_tests {
    use super::{RENAMED_KEYS, RETIRED_KEYS, SETTINGS, renamed_key, retired_key};

    #[test]
    fn a_retired_key_is_no_option_and_no_renamed_one() {
        for key in RETIRED_KEYS {
            assert!(retired_key(key), "{key}");
            assert!(SETTINGS.iter().all(|s| s.key != key), "{key} is still an option");
            assert!(RENAMED_KEYS.iter().all(|&(old, new)| old != key && new != key), "{key} is renamed too");
        }
        for key in ["texture_streaming_quality", "no_such_option", ""] {
            assert!(!retired_key(key), "{key}");
        }
    }

    #[test]
    fn a_renamed_key_leads_to_an_option_and_its_old_key_is_no_option() {
        for &(old, new) in RENAMED_KEYS {
            assert!(SETTINGS.iter().any(|s| s.key == new), "{new} is no option");
            assert!(SETTINGS.iter().all(|s| s.key != old), "{old} is still an option");
            assert_eq!(renamed_key(old), Some(new));
        }
        assert_eq!(renamed_key("texture_distance_all"), None);
    }

    #[test]
    fn a_texture_distance_key_spells_its_label() {
        // "Texture distance, high mat." is texture_distance_high_mat.
        for s in SETTINGS.iter().filter(|s| s.label.starts_with("Texture distance, ")) {
            let tail: String = s.label["Texture distance, ".len()..]
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
                .collect();
            let tail = tail.trim_matches('_');
            assert_eq!(s.key, format!("texture_distance_{tail}"), "{}", s.label);
        }
    }

    #[test]
    fn frame_rate_offers_low_power_caps() {
        let setting = SETTINGS
            .iter()
            .find(|setting| setting.key == "frame_rate")
            .unwrap();
        assert_eq!(setting.env, Some("LARP_FRAME_RATE"));
        assert_eq!(
            setting
                .choices
                .iter()
                .map(|choice| (choice.text.to_owned(), choice.value))
                .collect::<Vec<_>>(),
            (15..=60).step_by(5).map(|fps| (fps.to_string(), f64::from(fps))).collect::<Vec<_>>()
        );
    }

    #[test]
    fn quality_settings_name_title_only_custom_and_special() {
        let volumetrics = SETTINGS.iter().find(|s| s.key == "volumetrics_quality").unwrap();
        let water = SETTINGS.iter().find(|s| s.key == "water_quality").unwrap();
        for s in [volumetrics, water] {
            assert_eq!(s.title_only_choice(3.0), None);
            assert_eq!(s.title_only_choice(4.0), Some("custom"));
            assert_eq!(s.title_only_choice(5.0), Some("special"));
            assert_eq!(s.title_only_choice(6.0), None);
        }
        // Numeric settings that also take 4 or 5 must not be mislabelled.
        for key in ["ssro_sample_count", "gamma", "motion_blur_limit", "sync_interval", "vehicle_hd_count"] {
            let s = SETTINGS.iter().find(|s| s.key == key).unwrap();
            assert_eq!(s.title_only_choice(4.0), None, "{key}");
            assert_eq!(s.title_only_choice(5.0), None, "{key}");
        }
    }
}

#[cfg(test)]
mod locale_tests {
    use super::SETTINGS;

    #[test]
    fn every_option_has_label_and_about_messages_in_the_catalogues() {
        // The menu reads `setting.{key}.label` / `.about` from the
        // catalogues and falls back to the definition's English strings
        // when a key is absent, so a missing key shows English in every
        // locale instead of failing anywhere. The catalogue tests in
        // `larp-core` only compare the catalogues with each other, so a
        // key missing from all of them slips through. No test in this
        // crate switches the display language, so `lookup` here reads
        // the default (English) catalogue, which every other catalogue
        // must match key for key.
        for s in SETTINGS {
            for suffix in ["label", "about"] {
                let key = format!("setting.{}.{suffix}", s.key);
                assert!(
                    larp_core::i18n::lookup(&key).is_some(),
                    "{key} is missing from the English catalogue"
                );
            }
        }
    }
}
