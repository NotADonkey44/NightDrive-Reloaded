//! The settings menu's new look: the tabs along the top, the rows of the tab
//! on the left and what the row picked does on the right. The rows, their
//! values and what changing them does are the menu's (`super::menu`); this
//! file says which tab and section a row is in and how it all looks.
//!
//! Rows most players want are always there; the rest are behind the switch
//! "Advanced settings" ([`Level`]). A row left at its default shows the
//! default's own value, and the help names it.
//!
//! Painted on the processor with GDI (Inter, the launcher's font) into a
//! picture the size of the output only when something changes, and blended
//! over the game by each pixel's alpha (`larp_gpu::overlay`): the
//! background see-through, the text and the controls solid. Measures are
//! those of a 1080-line picture times the menu's own size ([`Frame`]).
//! If the picture cannot be painted the classic panel is shown instead.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use larp_game::settings::{Page, When};

use crate::modules::gameinput::mouse;
use crate::modules::xgamesave::conflicts::{self, Conflict};

use super::{State, draft};
use super::menu::{self, GameAction, APPLY, BACK, CONFIRM, DISCARD, DOWN, LEFT, NEXT_PAGE, PREV_PAGE, RESET, RESET_ALL, RIGHT, UP};

/// Where the cursor is in the new look.
#[derive(Default)]
pub(super) struct Place {
    tab: usize,
    /// Per tab: the row picked (an index into the tab's rows).
    row: Vec<usize>,
    /// Per tab, how far the list is scrolled, in the layout's measures.
    scroll: Vec<f32>,
    /// The question asked.
    ask: Option<Ask>,
    /// The button at the foot the cursor is on, instead of a row.
    foot: Option<usize>,
    /// Choosing a value of the row from its list (Enter opened it): the
    /// value the cursor is on.
    pub(super) choosing: Option<usize>,
    /// A number being typed for the row picked.
    typing: Option<String>,
    /// The last input came from a pad: its buttons are shown at the foot.
    pub(super) pad: bool,
    binding_button: usize,
}

impl Place {
    /// The menu closes: what was being chosen, typed or asked is dropped.
    pub(super) fn leave(&mut self) {
        self.choosing = None;
        self.typing = None;
        self.ask = None;
        self.foot = None;
    }
}

/// A question in place of the menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ask {
    /// Set options back to their defaults?
    Reset(Reset),
    /// Discard the changes that wait?
    Discard,
    /// Changes wait: apply them, discard them or go on, and what comes after.
    Unsaved(After),
    /// Some of what was applied needs a restart: now or later? What "later"
    /// goes on with, if the changes were applied on the way to it.
    Restart(Option<After>),
}

/// What the player was doing when asked about the changes that wait.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum After {
    Close,
    /// Pressing the row the cursor is on.
    Press,
}

/// The buttons at the foot, on every tab.
const FOOT_APPLY: usize = 0;
const FOOT_DISCARD: usize = 1;
const FOOT_RESET: usize = 2;
const FOOT: usize = 3;

/// What a question asks to set back to the defaults.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reset {
    Tab,
    Everything,
}

/// A row of a tab: an option (an index into the state's) or the menu's style.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Item {
    Opt(usize),
    Style,
    Console,
    See,
    /// The size of the new look.
    Text,
    /// NVIDIA's shader heap.
    Heap,
    /// One of `super::extra::STARTS`.
    Start(usize),
    /// Shows or hides the advanced rows, in every tab.
    Advanced,
    /// Writes every F10 setting to a shareable `.ini` (`super::share`).
    Export,
    /// Reads such a file, chosen in a dialog, and applies it.
    Import,
    /// The recommended settings for this PC, reviewed before anything changes
    /// (`super::recommend`).
    Recommend,
    /// Every option back to its default, after a question.
    ResetAll,
    /// Starts the game again (two presses).
    Restart,
    /// Ends the game (two presses).
    Quit,
    /// Keyboard driving.
    KeyboardDriving,
    /// A save slot holding more than one version: its index in
    /// `conflicts::list()` (`crate::modules::xgamesave::conflicts`).
    Save(usize),
    Binding(usize),
    /// A row of the native mode's key page (`super::keys`).
    Key(usize),
}

struct Section {
    title: &'static str,
    items: Vec<Item>,
}

struct Tab {
    name: &'static str,
    sections: Vec<Section>,
}

/// Whether a section is always there or only with the advanced settings shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Level {
    Basic,
    Advanced,
}
use Level::{Advanced, Basic};

/// The options' places: tab, then its sections and their keys, the advanced
/// ones last. `+key` is a start option (`super::extra`), `*key` one of the
/// menu's own rows ([`own_row`]).
const LAYOUT: &[(&str, &[(&str, Level, &[&str])])] = &[
    (
        "look.tab.display",
        &[
            ("look.section.output", Basic, &["+display_mode", "resolution", "frame_rate", "background_fps", "+tearing", "+stretch"]),
            ("look.section.image", Basic, &["exposure", "gamma"]),
            ("look.section.hdr", Basic, &["hdr", "hdr_paper_white", "hdr_peak_nits"]),
            ("look.section.fov", Basic, &["fov_third_on_foot", "fov_third_vehicle", "fov_first_on_foot", "fov_first_vehicle"]),
            ("look.section.hud", Basic, &["hud_scale", "hud_placement"]),
            (
                "look.section.panels",
                Basic,
                &["+panel_shown", "+perf_overlay", "+panel_small_detail", "+panel_corner", "+panel_scale", "+panel_opacity", "+panel_color"],
            ),
            ("look.section.language", Basic, &["language", "+game_language"]),
            ("look.section.output", Advanced, &["sync_interval"]),
        ],
    ),
    (
        "look.tab.graphics",
        &[
            ("look.section.preset", Basic, &["*console", "+graphics_preset", "+high_end_preset", "small_card"]),
            (
                "look.section.quality",
                Basic,
                &[
                    "global_illumination_quality", "reflection_quality", "directional_shadow_quality",
                    "rt_directional_shadows", "texture_detail", "draw_scale",
                ],
            ),
            (
                "look.section.effects",
                Basic,
                &["motion_blur", "vignette", "screen_gradient", "film_grain", "lens_flares", "color_filter", "+heat_haze", "+depth_of_field"],
            ),
            ("look.section.weather", Basic, &["weather_fix", "weather_rain_sky"]),
            (
                "look.section.lighting",
                Advanced,
                &[
                    "lighting_quality", "mirror_quality", "ssro_sample_count", "subsurface_scatter_quality",
                    "alpha_transmission", "bvh_quality", "timecycle_quality", "+lamp_contact_shadows",
                ],
            ),
            (
                "look.section.shadows",
                Advanced,
                &[
                    "shadow_sharpness", "local_shadow_quality", "+lamp_shadow_reach", "rt_local_shadows", "rt_dynamic_shadows",
                    "rt_lod_light_shadows", "directional_screen_space_shadow_quality", "shadow_soft_shadows",
                    "shadow_long_shadows", "shadow_grass_shadows", "shadow_particle_shadows",
                    "shadow_alpha_shadow_quality", "shadow_alpha_tinted_shadows", "world_height_shadow_quality",
                ],
            ),
            (
                "look.section.textures",
                Advanced,
                &[
                    "texture_upgrades_a_frame", "texture_streaming_quality", "texture_level_bias",
                    "decoration_texture_shift", "people_texture_limit", "people_props_texture_limit",
                    "vehicle_texture_limit", "weapon_texture_limit", "pom_quality", "decal_quality",
                ],
            ),
            (
                "look.section.texture_distance",
                Advanced,
                &[
                    "texture_distance_all", "texture_distance_high_mat", "texture_distance_medium_mat",
                    "texture_distance_low_mat", "texture_distance_buildings", "texture_distance_objects",
                    "texture_distance_hd_models", "texture_distance_lone_hd", "texture_distance_distant",
                    "texture_distance_far_1", "texture_distance_far_2", "texture_distance_far_3", "texture_distance_far_4",
                ],
            ),
            (
                "look.section.distance",
                Advanced,
                &[
                    "object_detail_distance", "grass_lod", "small_cull_threshold", "tree_quality",
                    "tree_tessellation_enabled", "tessellation", "imposter_quality", "vehicle_hd_count",
                    "vehicle_lod_bias", "damage_models_enabled",
                ],
            ),
            (
                "look.section.hair",
                Advanced,
                &["hair_simulation_quality", "hair_gpu_memory_budget", "fur_display_quality", "particle_quality", "deepsurface_quality"],
            ),
            (
                "look.section.water",
                Advanced,
                &[
                    "water_quality", "water_lighting_quality", "water_reflection_ssr", "water_reflection_res_x",
                    "water_reflection_res_y", "water_simulation_quality", "water_surface_wave_sim_quality",
                    "water_tessellation_quality",
                ],
            ),
            (
                "look.section.volumetrics",
                Advanced,
                &["volumetrics_quality", "volumetrics_lighting_quality", "volumetrics_raymarch_resolution_unclamped"],
            ),
            (
                "look.section.effects",
                Advanced,
                &["motion_blur_scale", "motion_blur_limit", "lens_flares_screen_res_div_exponent"],
            ),
            (
                "look.section.engine",
                Advanced,
                &["transfer_queues_enabled", "vrs_enabled", "map_msaa"],
            ),
        ],
    ),
    (
        "look.tab.upscaling",
        &[
            ("look.section.upscaler", Basic, &["upscaler", "upscaler_mode", "upscaler_sharpening", "ray_reconstruction"]),
            ("look.section.generation", Basic, &["frame_generation", "frame_generator"]),
            ("look.section.latency", Basic, &["reflex", "antilag2"]),
            ("look.section.upscaler", Advanced, &["+dlss_preset", "upscaler_stabilise", "scaling_mode", "taa"]),
            ("look.section.generation", Advanced, &["+fg_backend", "+mfg_unlocker"]),
        ],
    ),
    (
        "look.tab.controls",
        &[
            ("look.section.mouse", Basic, &["+sensitivity", "+invert_y", "+wheel_invert", "+analog_triggers"]),
            ("look.section.camera", Basic, &["first_person_on_foot", "first_person_vehicle", "+vehicle_auto_center"]),
            ("look.section.vehicle", Basic, &["*keyboard_driving"]),
            (
                "look.section.pad",
                Basic,
                &["+controls", "+native_kbm", "+prompts", "+ds_triggers", "+ds_trigger_strength", "+ds_lightbar", "+ds_haptics", "+haptics_gain"],
            ),
        ],
    ),
    (
        "look.tab.memory",
        &[
            ("look.section.memory", Basic, &["+stream_budget", "+card_budget", "*heap"]),
            ("look.section.memory", Advanced, &["nvapi_cvv"]),
        ],
    ),
    (
        "look.tab.config",
        &[
            ("look.section.config", Basic, &["*recommend", "*export", "*import", "*reset_all"]),
            ("look.section.menu", Basic, &["*text", "*see", "*style"]),
            ("look.section.game", Basic, &["*restart", "*quit"]),
            ("look.section.troubleshooting", Advanced, &["+advisor"]),
        ],
    ),
];

/// The tab the key bindings go before.
const TAB_AFTER_KEYS: &str = "look.tab.memory";

/// One of the menu's own rows by its name in [`LAYOUT`].
fn own_row(name: &str) -> Option<Item> {
    Some(match name {
        "style" => Item::Style,
        "see" => Item::See,
        "text" => Item::Text,
        "heap" => Item::Heap,
        "console" => Item::Console,
        "recommend" => Item::Recommend,
        "reset_all" => Item::ResetAll,
        "restart" => Item::Restart,
        "quit" => Item::Quit,
        "export" => Item::Export,
        "import" => Item::Import,
        "keyboard_driving" => Item::KeyboardDriving,
        _ => return None,
    })
}

/// The preset a start option's row applies and undoes, if it is one.
fn preset_of(start: usize) -> Option<&'static super::extra::Preset> {
    super::extra::preset(super::extra::STARTS[start].key)
}

/// Whether the advanced rows are shown.
fn advanced(s: &State) -> bool {
    menu::value(s, "advanced").as_deref() == Some("1")
}

/// F11 analog trigger keys steer the stand-in pad only. Native keyboard
/// and mouse uses its own trigger pressure handling, not that switch.
fn extra_item(key: &str, native: bool) -> Option<Item> {
    if native && key == "analog_triggers" {
        return None;
    }
    super::extra::start(key).map(Item::Start)
}

/// The sections of a key page from its rows' scenes and categories: a scene's
/// title, then its categories with their rows.
fn key_sections(rows: impl Iterator<Item = (&'static str, &'static str)>, item: fn(usize) -> Item) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut last = ("", "");
    for (i, (scene, category)) in rows.enumerate() {
        if scene != last.0 {
            sections.push(Section { title: scene, items: Vec::new() });
        }
        if (scene, category) != last {
            sections.push(Section { title: category, items: Vec::new() });
        }
        last = (scene, category);
        sections.last_mut().expect("binding category").items.push(item(i));
    }
    sections
}

/// The row of a [`LAYOUT`] key, if there is one in this run.
fn item_of(s: &State, key: &str, native: bool) -> Option<Item> {
    if let Some(name) = key.strip_prefix('*') {
        return own_row(name);
    }
    if let Some(name) = key.strip_prefix('+') {
        return extra_item(name, native);
    }
    s.opts.iter().position(|o| o.def.key == key).map(Item::Opt)
}

/// Whether the row picked is one of the performance panel's own.
pub(super) fn on_panel_row(s: &State) -> bool {
    let look = &s.menu.look;
    if look.ask.is_some() {
        return false;
    }
    let tabs = tabs(s);
    let tab = look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let Some(&Item::Start(i)) = list.get(at) else { return false };
    let key = super::extra::STARTS[i].key;
    key == "perf_overlay" || key.starts_with("panel_")
}

/// The tabs as shown: the advanced rows only when they are switched on.
fn tabs(s: &State) -> Vec<Tab> {
    tabs_with(s, advanced(s))
}

/// Include advanced rows in the index even while hidden. Otherwise they
/// would return as basic rows when the advanced switch is off.
fn placed(start: bool, key: &str) -> bool {
    use std::{collections::HashSet, sync::LazyLock};
    static KEYS: LazyLock<HashSet<(bool, &str)>> = LazyLock::new(|| {
        LAYOUT.iter().flat_map(|(_, sections)| *sections)
            .flat_map(|(_, _, keys)| *keys)
            .filter(|key| !key.starts_with('*'))
            .map(|key| (key.starts_with('+'), key.trim_start_matches('+')))
            .collect()
    });
    KEYS.contains(&(start, key))
}

/// Keep new settings reachable until they get a more specific section.
/// Startup options still go through the normal device visibility check.
fn unplaced(s: &State, tab: &str, section: &mut Section, native: bool) {
    match (tab, section.title) {
        ("look.tab.graphics", "look.section.quality" | "look.section.engine") => {
            let advanced = section.title == "look.section.engine";
            section.items.extend(s.opts.iter().enumerate().filter_map(|(i, opt)| {
                let key = opt.def.key;
                ((opt.def.page == Page::Untested) == advanced && !placed(false, key))
                    .then_some(Item::Opt(i))
            }));
        }
        ("look.tab.config", "look.section.config") => {
            section.items.extend(super::extra::STARTS.iter()
                .filter(|start| !placed(true, start.key))
                .filter_map(|start| extra_item(start.key, native)));
        }
        _ => {}
    }
}

/// The tabs, every option in one of them with `advanced`.
fn tabs_with(s: &State, advanced: bool) -> Vec<Tab> {
    let native = crate::nativekbm::on();
    let mut tabs: Vec<Tab> = Vec::new();
    for (name, layout) in LAYOUT {
        if *name == TAB_AFTER_KEYS {
            tabs.push(Tab { name: "bindings.tab", sections: key_tab() });
        }
        let level = |level: Level| {
            layout.iter().filter(move |(_, l, _)| *l == level).map(|(title, _, keys)| Section {
                title,
                items: keys.iter().filter_map(|k| item_of(s, k, native)).collect(),
            })
        };
        let mut sections: Vec<Section> = level(Basic).collect();
        if level(Advanced).any(|section| !section.items.is_empty()) {
            sections.push(Section { title: "look.section.advanced", items: vec![Item::Advanced] });
            if advanced {
                sections.extend(level(Advanced));
            }
        }
        for section in &mut sections {
            unplaced(s, name, section, native);
        }
        tabs.push(Tab { name, sections });
    }
    // Save slots holding more than one version: a tab of their own, there only while some do.
    let saves: Vec<Item> = (0..conflicts::list().len()).map(Item::Save).collect();
    tabs.push(Tab { name: "menu.page.saves", sections: vec![Section { title: "menu.page.saves", items: saves }] });
    for t in &mut tabs {
        t.sections.retain(|s| !s.items.is_empty() || s.title.starts_with("bindings.scene."));
    }
    tabs.retain(|t| !t.sections.is_empty());
    tabs
}

/// The key page's sections: the native mode's keys, or the direct one's.
fn key_tab() -> Vec<Section> {
    if super::keys::on() {
        key_sections(super::keys::rows().iter().map(|r| (r.scene, r.category)), Item::Key)
    } else {
        key_sections(super::bindings::ROWS.iter().map(|r| (r.scene, r.category)), Item::Binding)
    }
}

fn rows(tab: &Tab) -> Vec<Item> {
    tab.sections.iter().flat_map(|s| s.items.iter().copied()).collect()
}

fn t(key: &str) -> &str {
    larp_core::i18n::text(key)
}

pub(super) fn text(key: &str) -> &str { t(key) }

pub(super) fn unsaved_binding_note(error: &str) -> String {
    larp_core::i18n::format("bindings.active_unsaved", &[&error])
}
pub(super) fn binding_error_note(error: super::bindings::BindingError) -> String {
    match error {
        super::bindings::BindingError::Invalid(message) => message,
        super::bindings::BindingError::Save(message) => unsaved_binding_note(&message),
    }
}

fn binding_button(current: usize, changed: bool, slot_mode: bool, alternate_enabled: bool, act: u32) -> usize {
    let choices: &[usize] = if slot_mode {
        match (alternate_enabled, changed) {
            (true, true) => &[0, 1, 2],
            (true, false) => &[0, 1],
            (false, true) => &[0, 2],
            (false, false) => &[0],
        }
    } else if changed {
        &[0, 1]
    } else {
        &[0]
    };
    let at = choices.iter().position(|&choice| choice == current).unwrap_or(0);
    if act & LEFT != 0 {
        choices[at.saturating_sub(1)]
    } else if act & RIGHT != 0 {
        choices[(at + 1).min(choices.len() - 1)]
    } else {
        choices[at]
    }
}

/// A native key row's buttons: its first key, its second, and Restore while
/// the row differs from its defaults.
fn key_button(current: usize, changed: bool, act: u32) -> usize {
    let last = 1 + usize::from(changed);
    let current = current.min(last);
    if act & LEFT != 0 {
        current.saturating_sub(1)
    } else if act & RIGHT != 0 {
        (current + 1).min(last)
    } else {
        current
    }
}

/// The choice an option's default is, where the choices have it. Not for the
/// game's own render scale: its default is no plain 2/3 on every console.
fn default_choice(opt: &super::Opt) -> Option<usize> {
    let choices = opt.def.choices;
    if matches!(opt.def.key, "scaling_mode" | "resolution") {
        return None;
    }
    match opt.def.target.layer_default() {
        Some(ours) => {
            let ours = ours.split_once(' ').filter(|(_, unit)| matches!(*unit, "EV" | "nits")).map_or(ours, |(n, _)| n);
            choices.iter().position(|c| c.text == ours)
        }
        None => {
            let v = opt.title_in_effect()?;
            choices.iter().position(|c| (c.value - v).abs() < 1e-4)
        }
    }
}

/// An option's values as the menu offers them, in order: its choices, the
/// default standing in for the choice it is, or first when it is none of them.
fn picks(opt: &super::Opt) -> Vec<super::Pick> {
    let all = (0..opt.def.choices.len()).map(Some);
    match default_choice(opt) {
        // Left out of the file, the gradient follows the vignette: on is said there.
        Some(_) if opt.def.key == "screen_gradient" => all.collect(),
        Some(d) => all.map(|pick| pick.filter(|&i| i != d)).collect(),
        None => std::iter::once(None).chain(all).collect(),
    }
}

/// Where `pick` is among [`picks`].
fn place_of(opt: &super::Opt, pick: super::Pick) -> usize {
    match (pick, default_choice(opt)) {
        (Some(i), Some(_)) => i,
        (Some(i), None) => i + 1,
        (None, d) => d.unwrap_or(0),
    }
}

/// A value's name in the menu: the default's is the value it stands for.
fn pick_name(opt: &super::Opt, pick: super::Pick) -> String {
    use larp_game::settings::Target;
    let named = match pick.or_else(|| default_choice(opt)) {
        Some(i) => opt.display_text(Some(i)),
        None => match opt.def.target {
            Target::Upscaler | Target::FrameGenerator | Target::Language | Target::HdrPeakNits => t("menu.choice.auto").to_owned(),
            Target::Fov(_) => t("look.value.game").to_owned(),
            _ if matches!(opt.def.key, "scaling_mode" | "resolution") => t("menu.choice.auto").to_owned(),
            _ => opt.title_in_effect().map_or_else(|| t("look.value.game").to_owned(), |v| opt.number(v)),
        },
    };
    capital(&named)
}

/// `text` with a capital first letter.
fn capital(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some('i') if larp_core::i18n::language() == "tr" => format!("\u{130}{}", chars.as_str()),
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The number a value's text says, its unit left out; `off` is 0.
fn number_in(text: &str) -> Option<f64> {
    if text.eq_ignore_ascii_case("off") {
        return Some(0.0);
    }
    let text = text.trim().replace(',', ".");
    let text = text.strip_suffix(" dB").or(text.strip_suffix(" MB")).or(text.strip_suffix('%')).unwrap_or(&text);
    text.trim().trim_start_matches('+').parse().ok()
}

/// The numbers of a row whose values are a scale to slide along, in the
/// order of [`values_of`]; a first value that is no number (auto) has none.
fn scale_of(s: &State, item: &Item) -> Option<Vec<Option<f64>>> {
    /// Fewer values than this are stepped through as names.
    const LEAST: usize = 5;
    let numbers: Vec<Option<f64>> = match *item {
        Item::Opt(o) if s.opts[o].fixed().is_none() => {
            let opt = &s.opts[o];
            let number = |i: usize| number_in(opt.def.choices[i].text);
            let default = default_choice(opt);
            picks(opt).into_iter().map(|pick| pick.or(default).and_then(number)).collect()
        }
        Item::Start(i) if !super::extra::fixed(i) => super::extra::STARTS[i].values.iter().map(|v| number_in(v.0)).collect(),
        Item::Text => SIZES.iter().map(|&v| Some(f64::from(v))).collect(),
        Item::See => menu::SEES.iter().map(|&v| Some(f64::from(v))).collect(),
        _ => return None,
    };
    (numbers.len() >= LEAST && numbers[1..].iter().all(Option::is_some)).then_some(numbers)
}

/// The mouse sensitivity's row, whose value is any number and not one of a list.
fn is_sensitivity(item: &Item) -> bool {
    matches!(*item, Item::Start(i) if super::extra::STARTS[i].store == super::extra::Store::Sensitivity)
}

/// The step of the arrows on the mouse sensitivity, and the end of its slider
/// (a higher one is typed).
const SENS_STEP: f32 = 0.05;
const SENS_SHOWN: f32 = 5.0;

/// Whether a number can be typed for the row.
fn takes_number(s: &State, item: &Item) -> bool {
    is_sensitivity(item) || scale_of(s, item).is_some()
}

/// The row's value set to the number typed: the nearest value it has.
fn set_number(s: &mut State, item: Item, typed: &str) {
    let Some(number) = number_in(typed) else { return };
    if is_sensitivity(&item) {
        set_sensitivity(s, number as f32);
        return;
    }
    let Some(numbers) = scale_of(s, &item) else { return };
    let nearest = numbers
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.map(|v| (i, (v - number).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((to, _)) = nearest {
        set_to(s, item, to);
    }
}

fn set_sensitivity(s: &mut State, to: f32) {
    if s.menu.draft.on {
        draft::set_control(s, "sensitivity", &to.to_string());
        return;
    }
    if let Err(e) = mouse::set_sensitivity(to) {
        s.menu.note = Some(larp_core::i18n::format("look.sensitivity.not_saved", &[&e]));
    }
}

/// How many values a row has and the index of the one it has, in the order
/// the help lists them; none for a row whose value is not chosen here.
fn values_of(s: &State, item: &Item) -> Option<(usize, usize)> {
    match *item {
        Item::Opt(o) if s.opts[o].fixed().is_none() => {
            let opt = &s.opts[o];
            Some((picks(opt).len(), place_of(opt, opt.wanted)))
        }
        Item::Style => Some((2, usize::from(menu::classic(s)))),
        Item::Advanced => Some((2, usize::from(advanced(s)))),
        Item::Text => Some((SIZES.len(), SIZES.iter().position(|&v| v == size(s)).unwrap_or(0))),
        Item::Heap => {
            let now = super::extra::asked().or(super::extra::heap().flatten());
            Some((super::extra::HEAPS.len(), super::extra::HEAPS.iter().position(|&mb| Some(mb) == now).unwrap_or(0)))
        }
        Item::Start(i) if !super::extra::fixed(i) => Some((super::extra::STARTS[i].values.len(), super::extra::current(s, i))),
        Item::See => Some((menu::SEES.len(), menu::SEES.iter().position(|&v| v == menu::see(s)).unwrap_or(0))),
        Item::Console if !menu::console_fixed() => Some((2, usize::from(menu::series_s(s)))),
        Item::KeyboardDriving => Some((2, usize::from(draft::control(s, "keyboard_driving") == "1"))),
        Item::Save(i) => {
            let c = conflicts::list().into_iter().nth(i).filter(|c| c.done.is_none())?;
            let options = menu::saves_options(&c);
            Some((options.len(), options.iter().position(|o| *o == c.choice).unwrap_or(0)))
        }
        _ => None,
    }
}

/// The row given its value `to`, an index as [`values_of`] counts.
fn set_to(s: &mut State, item: Item, to: usize) {
    match item {
        Item::Opt(o) => {
            let opt = &s.opts[o];
            // The value it has already, said in the file or not, stays as it is.
            if place_of(opt, opt.wanted) != to {
                let pick = picks(opt)[to];
                menu::change(s, o, pick);
            }
        }
        Item::Style => {
            if (to == 1) != menu::classic(s) {
                menu::switch_style(s);
            }
        }
        Item::Advanced => menu::set_value(s, "advanced", (to == 1).then_some("1")),
        Item::Text => set_size(s, SIZES[to]),
        Item::Heap => {
            let mb = super::extra::HEAPS[to];
            let now = super::extra::asked().or(super::extra::heap().flatten());
            if Some(mb) != now
                && let Err(Some(note)) = super::extra::set_heap(mb)
            {
                s.menu.note = Some(note);
            }
        }
        Item::Start(i) => {
            if !super::extra::selection(s, i).selected(to) {
                super::extra::set(s, i, to);
            }
        }
        Item::See => menu::set_see(s, menu::SEES[to]),
        Item::Console => {
            if (to == 1) != menu::series_s(s) {
                menu::switch_console(s);
            }
        }
        Item::KeyboardDriving => menu::set_keyboard_driving(s, to != 0),
        Item::Save(i) => {
            if let Some(c) = conflicts::list().into_iter().nth(i) {
                let options = menu::saves_options(&c);
                if let Some(&choice) = options.get(to)
                    && choice != c.choice
                {
                    menu::choose_save(s, i, &c, choice);
                }
            }
        }
        Item::Quit | Item::Restart | Item::Export | Item::Import | Item::Recommend | Item::ResetAll => {}
        Item::Binding(_) | Item::Key(_) => {}
    }
}

/// The value of the row that is its default, as [`values_of`] counts; none
/// for a row with nothing to set back.
fn default_place(s: &State, item: &Item) -> Option<usize> {
    match *item {
        Item::Opt(o) => Some(place_of(&s.opts[o], None)),
        Item::Style | Item::Advanced | Item::Console => Some(0),
        Item::KeyboardDriving => Some(usize::from(mouse::keyboard_driving_default())),
        Item::Text => SIZES.iter().position(|&v| v == SIZE_DEFAULT),
        Item::See => menu::SEES.iter().position(|&v| v == menu::SEE_DEFAULT),
        Item::Start(i) if preset_of(i).is_some() => None,
        Item::Start(i) => Some(super::extra::default_of(&super::extra::STARTS[i])),
        _ => None,
    }
}

/// The row set back to its default. What the environment, the command line
/// or a profile fixes stays.
fn set_back(s: &mut State, item: Item) {
    match item {
        Item::Opt(o) => {
            if s.opts[o].fixed().is_none() {
                menu::change(s, o, None);
            }
        }
        Item::Start(i) if super::extra::fixed(i) => {}
        Item::Console if menu::console_fixed() => {}
        _ => {
            if let Some(to) = default_place(s, &item) {
                set_to(s, item, to);
            }
        }
    }
}

/// Whether a change of the row takes effect without Apply: how the menu is
/// shown, and what has a question of its own.
fn at_once(item: &Item) -> bool {
    matches!(item, Item::Advanced | Item::Style | Item::Heap | Item::Save(_))
}

/// Changes the row by `f`, to be applied later unless it is one of [`at_once`].
fn by_player(s: &mut State, item: Item, f: impl FnOnce(&mut State)) {
    if at_once(&item) { f(s) } else { draft::edit(s, f) }
}

/// Whether the row has a change that is not applied yet.
fn waits(s: &State, item: &Item) -> bool {
    match *item {
        Item::Opt(o) => draft::has_opt(s, o),
        Item::Start(i) => draft::has(s, super::extra::STARTS[i].key),
        Item::Text => draft::has(s, "text"),
        Item::See => draft::has(s, "see"),
        Item::Console => draft::has(s, "console"),
        Item::KeyboardDriving => draft::has(s, "keyboard_driving"),
        _ => false,
    }
}

/// Whether pressing the row reads or writes the files, ends the game or takes
/// this menu away: nothing may wait then.
fn needs_applied(item: &Item) -> bool {
    match *item {
        Item::Export | Item::Import | Item::Recommend | Item::ResetAll | Item::Restart | Item::Quit | Item::Style => true,
        // A preset saves the player's own values and its own at once.
        Item::Start(i) => preset_of(i).is_some(),
        _ => false,
    }
}

/// The same unsaved-changes and restart questions take input in both styles.
pub(super) fn asking(s: &State) -> bool {
    s.menu.look.ask.is_some()
}

/// Resumes the selected row in its own menu after the draft is settled.
pub(super) fn ask_before_press(s: &mut State) {
    s.menu.look.ask = Some(Ask::Unsaved(After::Press));
}

/// The player closes the menu while changes wait.
pub(super) fn ask_to_leave(s: &mut State) {
    s.menu.look.leave();
    s.menu.note = None;
    s.menu.look.ask = Some(Ask::Unsaved(After::Close));
}

/// Applies what waits. Whether some of it needs a restart; none if it could
/// not be saved.
fn apply_waiting(s: &mut State) -> Option<bool> {
    let (note, restart) = match draft::apply(s) {
        Ok(n) => (larp_core::i18n::format("look.apply.done", &[&n]), Some(draft::take_restart(s))),
        Err(e) => (larp_core::i18n::format("look.apply.failed", &[&e]), None),
    };
    s.menu.note = Some(note);
    restart
}

/// One of the buttons at the foot, or its key, pressed.
fn press_foot(s: &mut State, button: usize, direct_keys: bool) {
    match button {
        FOOT_APPLY | FOOT_DISCARD if draft::count(s) == 0 => s.menu.note = Some(t("look.apply.none").to_owned()),
        FOOT_APPLY => {
            if apply_waiting(s) == Some(true) {
                s.menu.look.ask = Some(Ask::Restart(None));
            }
        }
        FOOT_DISCARD => s.menu.look.ask = Some(Ask::Discard),
        // The direct key page's rows have their own Restore.
        _ if direct_keys => {}
        _ => s.menu.look.ask = Some(Ask::Reset(Reset::Tab)),
    }
}

/// The answer to the question `ask`.
fn answer(s: &mut State, ask: Ask, act: u32, tab: &Tab, run: impl FnOnce(GameAction) -> bool) {
    let discard = matches!(ask, Ask::Unsaved(_)) && act & (RESET | DISCARD) != 0;
    let yes = act == CONFIRM || (matches!(ask, Ask::Unsaved(_)) && act & APPLY != 0);
    if !yes && !discard && act & BACK == 0 {
        return;
    }
    s.menu.look.ask = None;
    match ask {
        Ask::Reset(Reset::Everything) if yes => s.menu.note = Some(set_all_back(s)),
        Ask::Reset(Reset::Tab) if yes => {
            if matches!(tab.sections.first().and_then(|x| x.items.first()), Some(Item::Key(_))) {
                s.menu.note = Some(super::keys::restore_all());
                return;
            }
            // The hidden rows too: a change nobody sees is not left behind.
            let all = tabs_with(s, true);
            let items = all.iter().filter(|t| t.name == tab.name).flat_map(rows);
            for item in items.filter(|item| !stays_with_tab(item)) {
                by_player(s, item, |s| set_back(s, item));
            }
            if draft::count(s) > 0 {
                s.menu.note = Some(t("look.reset.done").to_owned());
            }
        }
        Ask::Discard if yes => {
            let n = draft::discard(s);
            s.menu.note = Some(larp_core::i18n::format("look.discard.done", &[&n]));
            // An Apply that failed halfway may have saved something that needs it.
            if draft::take_restart(s) {
                s.menu.look.ask = Some(Ask::Restart(None));
            }
        }
        Ask::Unsaved(after) if yes || discard => {
            let restart = if yes {
                let Some(restart) = apply_waiting(s) else { return };
                restart
            } else {
                draft::discard(s);
                draft::take_restart(s)
            };
            // Quit and Restart still need a second press, which can be cancelled.
            if restart {
                s.menu.look.ask = Some(Ask::Restart(Some(after)));
            } else {
                go_on(s, after, run);
            }
        }
        Ask::Restart(_) if yes => {
            if !run(GameAction::Restart) {
                s.menu.note = Some(t("look.restart.failed").to_owned());
            }
        }
        Ask::Restart(Some(after)) => go_on(s, after, run),
        Ask::Reset(_) | Ask::Discard | Ask::Unsaved(_) | Ask::Restart(None) => {}
    }
}

/// What the player was doing goes on, the questions answered.
fn go_on(s: &mut State, after: After, run: impl FnOnce(GameAction) -> bool) {
    match after {
        After::Close => menu::close(s),
        After::Press => menu::act_on_with(s, CONFIRM, run),
    }
}

/// What a tab's reset leaves alone: the switch that shows the rows, the
/// menu's style, which would take this menu away, and which console it is,
/// as all the other defaults follow it.
fn stays_with_tab(item: &Item) -> bool {
    matches!(item, Item::Advanced | Item::Style | Item::Console)
}

/// What the reset of everything leaves alone besides: the languages and the
/// save slots. The keys are no rows of [`LAYOUT`].
fn stays_with_everything(s: &State, item: &Item) -> bool {
    stays_with_tab(item)
        || match *item {
            Item::Save(_) => true,
            Item::Opt(o) => s.opts[o].def.key == "language",
            Item::Start(i) => super::extra::STARTS[i].key == "game_language",
            _ => false,
        }
}

/// Every option of the menu set back, the files with the old ones copied
/// first. What to tell the player: also which files still have the old ones,
/// as they could not be written.
fn set_all_back(s: &mut State) -> String {
    let kept = match super::keep_copies(&s.path) {
        Ok(name) => name,
        Err(e) => return larp_core::i18n::format("look.reset_all.not_kept", &[&e]),
    };
    let items: Vec<Item> = tabs_with(s, true).iter().flat_map(rows).filter(|item| !stays_with_everything(s, item)).collect();
    let failed = reset_rows(s, items);
    if failed.is_empty() {
        larp_core::i18n::format("look.reset_all.done", &[&kept])
    } else {
        let failed = failed.join(", ");
        println!("settings       menu: reset, but not written: {failed}");
        larp_core::i18n::format("look.reset_all.not_saved", &[&failed, &kept])
    }
}

/// Retry each file used by these rows even when a previous attempt left
/// the defaults in memory. A tab reset must not rewrite unrelated files.
fn reset_rows(s: &mut State, items: impl IntoIterator<Item = Item>) -> Vec<String> {
    use super::extra::{STARTS, Store};
    let mut settings = false;
    let mut style = false;
    s.menu.controls_unsaved = None;
    for item in items {
        match item {
            Item::Opt(_) => settings = true,
            Item::Text | Item::See => style = true,
            Item::Start(i) if STARTS[i].store == Store::Menu => style = true,
            _ => {}
        }
        set_back(s, item);
    }
    let mut failed = Vec::new();
    if settings && let Err(e) = super::save(&s.path, &s.file.text()) {
        failed.push(format!("settings.ini ({e})"));
    }
    if style && let Err(e) = menu::set_values(s, []) {
        failed.push(format!("menu_style.ini ({e})"));
    }
    if let Some(e) = s.menu.controls_unsaved.take() {
        failed.push(format!("controls.ini ({e})"));
    }
    failed
}

/// Whether a number is being typed.
#[cfg(test)]
fn typing(s: &State) -> bool {
    s.menu.look.typing.is_some()
}

/// Keys pressed since the last poll: a digit on a row that takes a number
/// starts typing it, and more of them go on. True if the menu is to be shown
/// again.
pub(super) fn typed(s: &mut State, pressed: &[u8]) -> bool {
    /// Longest number typed: "-10000.25" and one to spare.
    const MOST: usize = 10;
    let place = &s.menu.look;
    if place.ask.is_some() || place.choosing.is_some() || place.foot.is_some() {
        return false;
    }
    let mut text = match &place.typing {
        Some(text) => text.clone(),
        None => {
            let tabs = tabs(s);
            let tab = place.tab.min(tabs.len() - 1);
            let list = rows(&tabs[tab]);
            let at = place.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
            if !list.get(at).is_some_and(|item| takes_number(s, item)) {
                return false;
            }
            String::new()
        }
    };
    let before = text.clone();
    for &vk in pressed {
        let c = match vk {
            0x30..=0x39 => char::from(vk),
            0x60..=0x69 => char::from(vk - 0x60 + b'0'),
            0x6E | 0xBC | 0xBE if !text.contains('.') => '.',
            0x6D | 0xBD if text.is_empty() => '-',
            0x08 => {
                text.pop();
                continue;
            }
            _ => continue,
        };
        if text.len() < MOST {
            text.push(c);
        }
    }
    if text == before {
        return false;
    }
    s.menu.look.typing = Some(text);
    true
}

/// The new look's share of a press: `act`, the actions pressed or repeating.
pub(super) fn act_on_with(s: &mut State, act: u32, run: impl FnOnce(GameAction) -> bool) {
    let tabs = tabs(s);
    let n = tabs.len();
    s.menu.look.row.resize(n, 0);
    s.menu.look.tab = s.menu.look.tab.min(n - 1);
    let tab = s.menu.look.tab;
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row[tab].min(list.len().saturating_sub(1));
    let armed = s.menu.take_armed();
    s.menu.note = None;
    // A number being typed: Enter takes it, an arrow or back leaves it.
    if let Some(number) = s.menu.look.typing.take() {
        if act & CONFIRM != 0
            && let Some(&item) = list.get(at)
        {
            by_player(s, item, |s| set_number(s, item, &number));
            return;
        }
        if act & (CONFIRM | BACK) != 0 {
            return;
        }
        if act & (UP | DOWN | LEFT | RIGHT | PREV_PAGE | NEXT_PAGE) == 0 {
            s.menu.look.typing = Some(number);
            return;
        }
    }
    if let Some(ask) = s.menu.look.ask {
        answer(s, ask, act, &tabs[tab], run);
        return;
    }
    // The key is another action's: take it, or leave everything.
    if let Some(question) = s.menu.key_question.take() {
        if act & CONFIRM != 0 {
            s.menu.note = Some(question.take_over());
        } else if act & BACK != 0 {
            s.menu.note = Some(t("bindings.cancelled").to_owned());
        } else {
            s.menu.key_question = Some(question);
        }
        return;
    }
    let direct_keys = matches!(list.first(), Some(Item::Binding(_)));
    if s.menu.look.choosing.is_none() {
        for (key, button) in [(APPLY, FOOT_APPLY), (DISCARD, FOOT_DISCARD), (RESET_ALL, FOOT_RESET)] {
            if act & key != 0 {
                press_foot(s, button, direct_keys);
                return;
            }
        }
    }
    if let Some(button) = s.menu.look.foot {
        if act & LEFT != 0 {
            s.menu.look.foot = Some((button + FOOT - 1) % FOOT);
        } else if act & RIGHT != 0 {
            s.menu.look.foot = Some((button + 1) % FOOT);
        } else if act & CONFIRM != 0 {
            press_foot(s, button, direct_keys);
        } else if act & UP != 0 {
            s.menu.look.foot = None;
            s.menu.look.row[tab] = list.len().saturating_sub(1);
        } else if act & DOWN != 0 {
            s.menu.look.foot = None;
            s.menu.look.row[tab] = 0;
        }
        if act & (PREV_PAGE | NEXT_PAGE | BACK) == 0 {
            return;
        }
        s.menu.look.foot = None;
    }
    if let Some(&Item::Binding(i)) = list.get(at) {
        let row = &super::bindings::ROWS[i];
        let slot_mode = row.supports_alternates();
        let (_, _, alternate_enabled) = if slot_mode {
            row.slots_with(mouse::action_binding)
        } else {
            (String::new(), String::new(), false)
        };
        let changed = row.changed();
        s.menu.look.binding_button = binding_button(
            s.menu.look.binding_button, changed, slot_mode, alternate_enabled, act,
        );
        if act & (LEFT | RIGHT | CONFIRM | RESET | RESET_ALL) != 0 {
            let button = s.menu.look.binding_button;
            if slot_mode && act & RESET != 0 && act & (LEFT | RIGHT | CONFIRM) == 0 && button < 2 {
                let slot_name = t(if button == 0 { "bindings.primary" } else { "bindings.alternate" });
                s.menu.note = match row.clear_slot(button) {
                    Ok(Some(_)) => Some(larp_core::i18n::format("bindings.cleared", &[&slot_name])),
                    Ok(None) => None,
                    Err(error) => Some(binding_error_note(error)),
                };
            } else if act & CONFIRM != 0 && act & (LEFT | RIGHT) == 0 {
                if slot_mode && button < 2 {
                    menu::begin_binding(s, i, Some(button));
                } else if !slot_mode && button == 0 {
                    menu::begin_binding(s, i, None);
                } else {
                    s.menu.note = Some(match row.apply(None) {
                        Ok(_) => t("bindings.restored").to_owned(),
                        Err(error) => binding_error_note(error),
                    });
                    s.menu.look.binding_button = 0;
                }
            }
            return;
        }
    }
    if let Some(&Item::Key(i)) = list.get(at) {
        let changed = super::keys::Table::now().changed(&super::keys::rows()[i]);
        let button = key_button(s.menu.look.binding_button, changed, act);
        s.menu.look.binding_button = button;
        if act & (LEFT | RIGHT | CONFIRM | RESET) != 0 {
            if act & RESET != 0 || (act & CONFIRM != 0 && button == 2) {
                menu::key_change_ended(s, super::keys::restore(i));
                s.menu.look.binding_button = 0;
            } else if act & CONFIRM != 0 {
                menu::begin_key(s, i, button);
            }
            return;
        }
    }
    // Choosing from the row's list: up and down move, Enter takes, back leaves.
    if let Some(k) = s.menu.look.choosing {
        let Some((n, _)) = list.get(at).and_then(|i| values_of(s, i)) else {
            s.menu.look.choosing = None;
            return;
        };
        if act & UP != 0 {
            s.menu.look.choosing = Some((k + n - 1) % n);
        } else if act & DOWN != 0 {
            s.menu.look.choosing = Some((k + 1) % n);
        } else if act & CONFIRM != 0 {
            s.menu.look.choosing = None;
            by_player(s, list[at], |s| set_to(s, list[at], k));
        } else if act & BACK != 0 {
            s.menu.look.choosing = None;
        }
        return;
    }
    if act & UP != 0 {
        s.menu.look.binding_button = 0;
        // Past either end of the list are the buttons at the foot.
        if at == 0 {
            s.menu.look.foot = Some(FOOT_APPLY);
        } else {
            s.menu.look.row[tab] = at - 1;
        }
    } else if act & DOWN != 0 {
        s.menu.look.binding_button = 0;
        if at + 1 >= list.len() {
            s.menu.look.foot = Some(FOOT_APPLY);
        } else {
            s.menu.look.row[tab] = at + 1;
        }
    } else if act & PREV_PAGE != 0 {
        s.menu.look.binding_button = 0;
        s.menu.look.tab = (tab + n - 1) % n;
    } else if act & NEXT_PAGE != 0 {
        s.menu.look.binding_button = 0;
        s.menu.look.tab = (tab + 1) % n;
    } else if act & (LEFT | RIGHT | CONFIRM) != 0
        && let Some(item) = list.get(at)
        && needs_applied(item)
        && (act & CONFIRM != 0 || *item == Item::Style)
        && draft::count(s) > 0
    {
        ask_before_press(s);
    } else if act & CONFIRM != 0
        && let Some(item) = list.get(at)
        && takes_number(s, item)
        && !matches!(*item, Item::Start(i) if super::extra::fixed(i))
    {
        // A keyboard types the number; on a pad there is nothing to pick from.
        if !s.menu.look.pad {
            s.menu.look.typing = Some(String::new());
        }
    } else if act & CONFIRM != 0
        && let Some(item) = list.get(at)
        && !matches!(*item, Item::Start(i) if preset_of(i).is_some())
        && let Some((n, now)) = values_of(s, item)
        // A save slot's choice is made only from its list: it may apply at once.
        && (n > 2 || matches!(item, Item::Save(_)))
    {
        s.menu.look.choosing = Some(now);
    } else if act & (LEFT | RIGHT | CONFIRM | RESET) != 0 {
        let back = act & LEFT != 0;
        match list.get(at) {
            Some(Item::Export) => {
                if act & CONFIRM != 0 {
                    s.menu.note = Some(super::share::export(s));
                }
            }
            Some(Item::Import) => {
                if act & CONFIRM != 0 {
                    s.menu.note = Some(super::share::start_import(s));
                }
            }
            Some(Item::Recommend) => {
                if act & CONFIRM != 0 {
                    super::recommend::open(s, false);
                }
            }
            Some(Item::Restart) => {
                if act == CONFIRM {
                    GameAction::Restart.press(s, armed, run);
                }
            }
            Some(Item::Quit) => {
                if act == CONFIRM {
                    GameAction::Quit.press(s, armed, run);
                }
            }
            Some(Item::ResetAll) => {
                if act & CONFIRM != 0 {
                    s.menu.look.ask = Some(Ask::Reset(Reset::Everything));
                }
            }
            // A preset is a button: a press applies it, the next one undoes it.
            Some(&Item::Start(i)) if preset_of(i).is_some() => {
                if act & CONFIRM != 0
                    && let Some(preset) = preset_of(i)
                {
                    preset.toggle(s);
                }
            }
            Some(&Item::Start(i)) if super::extra::fixed(i) => {
                s.menu.note = Some(super::extra::fixed_note(i));
            }
            Some(Item::Console) if menu::console_fixed() => {
                s.menu.note = Some(menu::console_note().to_owned());
            }
            Some(&Item::Opt(o)) if s.opts[o].fixed().is_some() => {
                s.menu.note = s.opts[o].fixed().map(|fixed| fixed.note());
            }
            // Its value is NVIDIA's profile's, set only when it is asked for.
            Some(Item::Heap) => {
                if act & RESET == 0 {
                    let now = super::extra::asked().or(super::extra::heap().flatten());
                    let to = match now {
                        Some(1024) if !back => 1,
                        Some(2048) if back => 0,
                        Some(1024 | 2048) => return,
                        _ => usize::from(back),
                    };
                    set_to(s, Item::Heap, to);
                }
            }
            // Left, right and reset do not change a save slot (see above).
            Some(Item::Save(_)) => {}
            Some(&item) if act & RESET != 0 => {
                if item != Item::Style || draft::count(s) == 0 {
                    by_player(s, item, |s| set_back(s, item));
                }
            }
            Some(item) if is_sensitivity(item) => {
                let steps = (draft::sensitivity(s) / SENS_STEP).round();
                draft::edit(s, |s| set_sensitivity(s, (steps + if back { -1.0 } else { 1.0 }) * SENS_STEP));
            }
            Some(
                &(item @ Item::Opt(_)
                | item @ Item::Start(_)
                | item @ Item::See
                | item @ Item::Text
                | item @ Item::Console
                | item @ Item::Style
                | item @ Item::Advanced
                | item @ Item::KeyboardDriving),
            ) => {
                let Some((n, now)) = values_of(s, &item) else { return };
                let to = if scale_of(s, &item).is_some() {
                    // A scale ends at its ends.
                    if back { now.saturating_sub(1) } else { (now + 1).min(n - 1) }
                } else if back {
                    (now + n - 1) % n
                } else {
                    (now + 1) % n
                };
                by_player(s, item, |s| set_to(s, item, to));
            }
            Some(Item::Binding(_) | Item::Key(_)) | None => {}
        }
    } else if act & BACK != 0 {
        menu::leave(s);
    }
}

/// A row's control at the right of the list, one of a kind for every row.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Control {
    /// Off or on.
    Switch(bool),
    /// One of a few named values, between two arrows.
    Choice,
    /// A number on a scale: how far along it is and where its default is, 0 to 1.
    Slider { at: f32, default: Option<f32> },
    /// Something to do.
    Button,
}

/// An option's row as it is laid out.
#[derive(Clone)]
struct Row {
    label: String,
    value: String,
    control: Control,
    /// Nothing changes it as things stand.
    dim: bool,
    /// Set to something else than its default.
    changed: bool,
    /// Its change waits for the next start.
    pending: bool,
    /// Its change is not applied yet.
    waiting: bool,
    /// The number being typed for it.
    typing: Option<String>,
}

impl Row {
    fn new(label: &str, value: impl Into<String>, control: Control) -> Self {
        Row { label: label.to_owned(), value: value.into(), control, dim: false, changed: false, pending: false, waiting: false, typing: None }
    }
}

/// A line of the list as it is laid out.
#[derive(Clone)]
enum Line {
    Heading(String),
    Scene(String),
    Binding {
        label: String, value: String, changed: bool, button: usize, capturing: bool,
        slot_mode: bool, alternate_enabled: bool,
    },
    /// A native key row: its two keys, and which of them waits for a press.
    Keys { label: String, cells: [String; 2], changed: bool, button: usize, waiting: Option<usize> },
    Row(Row),
}

impl Line {
    fn is_title(&self) -> bool {
        matches!(self, Line::Heading(_) | Line::Scene(_))
    }
}

/// The heights of the list's lines, in the layout's measures.
const ROW_H: f32 = 44.0;
const TITLE_H: f32 = 38.0;
const SECTION_GAP: f32 = 16.0;

/// Where the list's lines are, from its top, and how far it is scrolled.
#[derive(Clone)]
struct ListLayout {
    bounds: Vec<(f32, f32)>,
    scroll: f32,
}

impl ListLayout {
    /// `lines` in a list `height` high, scrolled as little from `previous` as
    /// shows the line `picked`.
    fn new(lines: &[Line], picked: usize, previous: f32, height: f32) -> Self {
        let mut y = 0.0;
        let mut bounds = Vec::with_capacity(lines.len());
        for (i, line) in lines.iter().enumerate() {
            if i > 0 && line.is_title() && !lines[i - 1].is_title() {
                y += SECTION_GAP;
            }
            let h = if line.is_title() { TITLE_H } else { ROW_H };
            bounds.push((y, y + h));
            y += h;
        }
        let mut scroll = previous.clamp(0.0, (y - height).max(0.0));
        if let Some(&(start, end)) = bounds.get(picked) {
            // Keep a section heading with its first row when scrolling back up.
            let mut first = picked;
            while first > 0 && lines[first - 1].is_title() { first -= 1; }
            let start = if first == picked { start } else { bounds[first].0 };
            // In a list too low for both the row itself is what shows.
            scroll = scroll.min(start).max(end - height);
        }
        Self { bounds, scroll }
    }

    /// Where the last line ends.
    fn end(&self) -> f32 {
        self.bounds.last().map_or(0.0, |&(_, end)| end)
    }
}

/// The parts of the picture in the layout's measures: those of a 1080-line
/// picture at the menu's size of 100%. A smaller menu has more of them, a
/// larger one fewer, and where the two columns no longer fit side by side
/// the help goes under the list.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    /// Pixels to one of the layout's measures.
    k: f32,
    left: f32,
    right: f32,
    title: f32,
    tabs: f32,
    list_right: f32,
    list_top: f32,
    list_bottom: f32,
    /// The help's left, top, right and bottom.
    help: (f32, f32, f32, f32),
    /// The middle of the buttons at the foot, and of the keys under them.
    actions: f32,
    foot: f32,
}

impl Frame {
    /// Wider than this the lines get too long to read across.
    const WIDEST: f32 = 1720.0;
    /// Narrower than this the help goes under the list.
    const TWO_COLUMNS: f32 = 1140.0;

    fn new(size: u16, w: u32, h: u32) -> Self {
        let k = (w as f32 / 1920.0).min(h as f32 / 1080.0) * f32::from(size) / 100.0;
        let (wide, high) = (w as f32 / k, h as f32 / k);
        let margin = if wide < 1200.0 { 24.0 } else { 56.0 };
        let content = (wide - 2.0 * margin).min(Self::WIDEST);
        let left = (wide - content) / 2.0;
        let right = left + content;
        let low = high < 760.0;
        let (title, tabs, list_top) = if low { (26.0, 64.0, 98.0) } else { (44.0, 98.0, 146.0) };
        let bottom = high - if low { 92.0 } else { 108.0 };
        let (list_right, list_bottom, help) = if content >= Self::TWO_COLUMNS {
            let list_right = left + (content * 0.57).round();
            (list_right, bottom, (list_right + 36.0, list_top, right, bottom))
        } else {
            let split = list_top + ((bottom - list_top) * 0.56).round();
            (right, split, (left, split + 12.0, right, bottom))
        };
        Frame { k, left, right, title, tabs, list_right, list_top, list_bottom, help, actions: high - if low { 64.0 } else { 72.0 }, foot: high - 26.0 }
    }

    fn list_height(&self) -> f32 {
        self.list_bottom - self.list_top
    }

    /// A measure in pixels.
    fn s(&self, v: f32) -> f32 {
        v * self.k
    }

    /// A letter size in pixels.
    fn px(&self, v: f32) -> u32 {
        (v * self.k).round().max(8.0) as u32
    }
}

/// The output's size at the last painting, which the list's scrolling needs
/// before the next one.
static OUTPUT: Mutex<(u32, u32)> = Mutex::new((1920, 1080));

fn output() -> (u32, u32) {
    *OUTPUT.lock().unwrap_or_else(|e| e.into_inner())
}

/// How a small tag in the help is coloured.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tone {
    Plain,
    Good,
    Middling,
    Heavy,
    Accent,
}

impl Tone {
    fn rgb(self) -> Rgb {
        match self {
            Tone::Plain => MUTED,
            Tone::Good => GREEN,
            Tone::Middling => AMBER,
            Tone::Heavy => RED,
            Tone::Accent => PINK,
        }
    }
}

/// What the help says of the row picked.
#[derive(Clone, Default)]
struct Help {
    title: String,
    /// The estimated load on each part of the PC, and when a change applies.
    tags: Vec<(String, Tone)>,
    text: String,
    /// How the row stands in this run. Said above the values: a long list of
    /// them leaves no room under it.
    status: Option<String>,
    /// "Default: Low".
    default: Option<String>,
    /// The values, and which one is set.
    options: Vec<(String, bool)>,
    /// Pink before a tab, plain after it.
    notes: Vec<String>,
}

impl Help {
    fn new(title: &str, text: impl Into<String>) -> Self {
        Help { title: title.to_owned(), text: text.into(), ..Help::default() }
    }

    /// The tags of the row `key`: its estimated load.
    fn load(mut self, key: &str) -> Self {
        use super::guide::Impact;
        if let Some(load) = super::guide::load_of(key) {
            for (part, impact) in [("look.impact.gpu", load.gpu), ("look.impact.cpu", load.cpu), ("look.impact.memory", load.memory)] {
                let tone = match impact {
                    Impact::None => Tone::Plain,
                    Impact::Low => Tone::Good,
                    Impact::Medium => Tone::Middling,
                    Impact::High => Tone::Heavy,
                };
                self.tags.push((larp_core::i18n::format(part, &[&t(impact.key())]), tone));
            }
        }
        self
    }

    /// The tag that says when a change applies.
    fn applies(mut self, when: Applies) -> Self {
        let (key, tone) = match when {
            Applies::Now => ("look.tag.now", Tone::Plain),
            Applies::Reload => ("look.tag.reload", Tone::Plain),
            Applies::Restart => ("look.tag.restart", Tone::Accent),
        };
        self.tags.push((t(key).to_owned(), tone));
        self
    }

    fn default_is(mut self, name: &str) -> Self {
        self.default = Some(larp_core::i18n::format("look.default.is", &[&name]));
        self
    }
}

/// When a change of a row reaches the game.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Applies {
    Now,
    /// While playing, after the game made its picture's resources again.
    Reload,
    Restart,
}

/// What the picture shows, read from the state under its lock, so that the
/// painting (at the present) needs nothing of it.
#[derive(Clone)]
struct View {
    bindings: bool,
    typography: Typography,
    title: String,
    playtime: Option<String>,
    tabs: Vec<String>,
    tab: usize,
    lines: Vec<Line>,
    layout: ListLayout,
    picked: usize,
    help: Help,
    /// The option the cursor is on while a value is chosen from the list.
    choosing: Option<usize>,
    foot_note: Option<String>,
    pad: bool,
    ask: Option<Question>,
    /// Apply, Discard and Reset tab.
    foot: [FootButton; FOOT],
    /// The one of them the cursor is on, instead of a row.
    foot_at: Option<usize>,
    see: u8,
    /// The menu's size, in percent.
    size: u16,
    words: Words,
}

/// A question in place of the menu, and its answers with their keys.
#[derive(Clone)]
struct Question {
    title: String,
    text: String,
    answers: Vec<(String, char)>,
}

/// A button at the foot.
#[derive(Clone)]
struct FootButton {
    word: String,
    key: char,
    /// It has something to do.
    on: bool,
}

/// The look's own words in the language shown.
#[derive(Clone)]
struct Words {
    options: String,
    impact: String,
    restart: String,
    waiting: String,
    buttons: Vec<(String, char)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Typography {
    Default,
    Russian,
    Chinese,
}

impl Typography {
    fn for_language(language: &str) -> Self {
        match language {
            "ru" => Self::Russian,
            tag if tag.starts_with("zh") => Self::Chinese,
            _ => Self::Default,
        }
    }

    fn heading(self, text: &str) -> String {
        match self {
            Self::Default => text.to_uppercase(),
            Self::Russian | Self::Chinese => text.to_owned(),
        }
    }

    fn font(self, (face, px, weight): Font) -> Font {
        match self {
            Self::Default => (face, px, weight),
            Self::Russian => (RUSSIAN_FACE, px, if face == BODY_FACE { weight } else { 600 }),
            Self::Chinese => (CHINESE_FACE, px, if face == BODY_FACE { weight } else { 600 }),
        }
    }
}

/// The sizes of the menu offered, in percent.
const SIZES: [u16; 31] = {
    let mut sizes = [0; 31];
    let mut i = 0;
    while i < sizes.len() {
        sizes[i] = 50 + 5 * i as u16;
        i += 1;
    }
    sizes
};
const SIZE_DEFAULT: u16 = 100;

/// A size from its text: a percentage, taken to the nearest one offered, or
/// one of the names that were kept before the size was a number.
pub(super) fn size_in(text: &str) -> Option<u16> {
    let text = text.trim();
    let percent = match text.to_ascii_lowercase().as_str() {
        "small" => 100,
        "medium" => 110,
        "large" => 125,
        "xlarge" => 140,
        _ => text.trim_end_matches('%').trim().parse::<u16>().ok()?,
    };
    SIZES.iter().copied().min_by_key(|size| size.abs_diff(percent))
}

/// The menu's size kept in its file, in percent.
pub(super) fn size(s: &State) -> u16 {
    menu::value(s, "text").as_deref().and_then(size_in).unwrap_or(SIZE_DEFAULT)
}

pub(super) fn set_size(s: &mut State, percent: u16) {
    let text = percent.to_string();
    menu::set_value(s, "text", (percent != SIZE_DEFAULT).then_some(text.as_str()));
}

fn heap_name(mb: Option<u32>) -> String {
    match mb {
        Some(mb) => format!("{mb} MiB"),
        None => format!("512 MiB ({})", t("look.heap.driver_default")),
    }
}

fn console_name(series_s: bool) -> &'static str {
    if series_s { "Xbox Series S" } else { "Xbox Series X" }
}

/// Where on its slider the game's own number is, for the value `i` that is it but none of
/// the choices.
fn own_number_place(s: &State, item: &Item, i: usize) -> Option<f32> {
    let Item::Opt(o) = *item else { return None };
    let opt = &s.opts[o];
    if i != 0 || default_choice(opt).is_some() {
        return None;
    }
    let (own, choices) = (opt.title_in_effect()?, opt.def.choices);
    let below = choices.iter().filter(|c| c.value < own).count();
    Some((below as f32 / choices.len() as f32).min(1.0))
}

/// The control of a row whose value is one of [`values_of`].
fn control_of(s: &State, item: &Item) -> Control {
    let Some((n, at)) = values_of(s, item) else { return Control::Choice };
    if scale_of(s, item).is_some() {
        let along = |i: usize| match own_number_place(s, item, i) {
            Some(place) => place,
            None => i as f32 / (n - 1) as f32,
        };
        return Control::Slider { at: along(at), default: default_place(s, item).map(along) };
    }
    let off_on = match *item {
        Item::Opt(o) => s.opts[o].def.choices.iter().map(|c| c.text).eq(["off", "on"]) && n == 2,
        Item::Start(i) => {
            let names = super::extra::STARTS[i].values;
            if names.len() == 2 && names.iter().all(|v| matches!(v.1, "menu.choice.off" | "menu.choice.on")) {
                return Control::Switch(names[at].0 == "1");
            }
            false
        }
        Item::Advanced | Item::KeyboardDriving => true,
        _ => false,
    };
    if off_on { Control::Switch(at == 1) } else { Control::Choice }
}

/// Whether the row is set to something else than its default.
fn is_changed(s: &State, item: &Item) -> bool {
    if is_sensitivity(item) {
        return (draft::sensitivity(s) - 1.0).abs() > 1e-4;
    }
    !matches!(item, Item::Advanced | Item::Console)
        && values_of(s, item).is_some_and(|(_, at)| default_place(s, item).is_some_and(|default| default != at))
}

/// The sensitivity as the row shows it: "1.5", "0.05".
fn sensitivity_text(s: &State) -> String {
    let text = format!("{:.2}", draft::sensitivity(s));
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The row of an item that is no key binding.
fn row_of(s: &State, item: Item, saves: &[Conflict]) -> Row {
    let button = |label: &str, value: &str| Row::new(t(label), t(value), Control::Button);
    let mut row = match item {
        Item::Export => button("look.share.export.label", "look.share.export.value"),
        Item::Import => button("look.share.import.label", "look.share.import.value"),
        Item::Recommend => button("recommend.row.label", "recommend.row.value"),
        Item::ResetAll => button("look.reset_all.label", "look.reset_all.value"),
        Item::Restart => button("look.restart.label", "look.restart.value"),
        Item::Quit => button("look.quit.label", "look.quit.value"),
        Item::Style => Row::new(
            t("look.menu_style.label"),
            capital(t(if menu::classic(s) { "look.menu_style.classic" } else { "look.menu_style.new" })),
            control_of(s, &item),
        ),
        Item::Advanced => Row::new(t("look.advanced.label"), "", control_of(s, &item)),
        Item::KeyboardDriving => Row::new(t("controls.keyboard_driving.label"), "", control_of(s, &item)),
        Item::Text => Row::new(t("look.text.label"), format!("{}%", size(s)), control_of(s, &item)),
        Item::See => Row::new(t("look.see.label"), format!("{}%", menu::see(s)), control_of(s, &item)),
        Item::Save(i) => match saves.get(i) {
            Some(c) => Row {
                dim: c.done.is_some(),
                // A choice waiting for the next start.
                pending: c.choice.is_some() && c.done.is_none(),
                ..Row::new(c.label(), capital(&menu::choice_text(c.choice)), Control::Choice)
            },
            None => Row::new("", "", Control::Choice),
        },
        Item::Heap => {
            let read = super::extra::heap();
            let shown = super::extra::asked().map(Some).or(read);
            Row {
                dim: read.is_none(),
                pending: super::extra::asked().is_some_and(|a| Some(Some(a)) != read),
                ..Row::new(
                    t("look.heap.label"),
                    shown.map_or_else(|| t("look.heap.none").to_owned(), heap_name),
                    Control::Choice,
                )
            }
        }
        Item::Console => {
            let chosen = menu::series_s(s);
            let running = crate::console::current() == crate::console::Console::SeriesS;
            let fixed = menu::console_fixed();
            Row {
                dim: fixed,
                pending: !fixed && chosen != running,
                ..Row::new(t("look.console.label"), console_name(chosen), Control::Choice)
            }
        }
        Item::Start(i) if preset_of(i).is_some() => button(
            &format!("look.start.{}.label", super::extra::STARTS[i].key),
            if preset_of(i).is_some_and(|preset| preset.backup_available(s)) {
                "look.preset.performance.restore"
            } else {
                "look.preset.performance.apply"
            },
        ),
        Item::Start(i) if is_sensitivity(&item) => {
            let along = |v: f32| (v / SENS_SHOWN).clamp(0.0, 1.0);
            Row::new(
                t(&format!("look.start.{}.label", super::extra::STARTS[i].key)),
                sensitivity_text(s),
                Control::Slider { at: along(draft::sensitivity(s)), default: Some(along(1.0)) },
            )
        }
        Item::Start(i) => {
            let o = &super::extra::STARTS[i];
            let at = super::extra::selection(s, i);
            let waits = super::extra::waits(s, i);
            // A switch or a slider has no place for a text of its own.
            let control = if at.custom.is_some() { Control::Choice } else { control_of(s, &item) };
            Row {
                dim: super::extra::fixed(i),
                pending: waits,
                ..Row::new(
                    t(&format!("look.start.{}.label", o.key)),
                    at.custom.unwrap_or_else(|| capital(&super::extra::shown_value(o, at.index, super::extra::in_force(o), waits))),
                    control,
                )
            }
        }
        Item::Opt(o) => {
            let opt = &s.opts[o];
            let label = menu::setting_label(opt.def);
            match opt.fixed() {
                Some(fixed) => Row { dim: true, ..Row::new(label, capital(&fixed.text), Control::Choice) },
                None => Row {
                    dim: unused(s, opt),
                    pending: opt.wanted != opt.running && matches!(opt.when(s.live), When::Start(_)),
                    ..Row::new(label, with_size(s, opt, opt.wanted, pick_name(opt, opt.wanted)), control_of(s, &item))
                },
            }
        }
        Item::Binding(_) | Item::Key(_) => Row::new("", "", Control::Choice),
    };
    row.changed = is_changed(s, &item);
    row.waiting = waits(s, &item);
    row
}

/// The help of a row that is no key binding.
fn help_of(s: &State, item: Item, saves: &[Conflict]) -> Help {
    let two = |a: &str, b: &str, second: bool| vec![(capital(t(a)), !second), (capital(t(b)), second)];
    match item {
        Item::Style => Help {
            options: two("look.menu_style.new", "look.menu_style.classic", menu::classic(s)),
            ..Help::new(t("look.menu_style.label"), t("look.menu_style.about"))
        },
        Item::Advanced => {
            let hidden = LAYOUT
                .iter()
                .flat_map(|(_, sections)| *sections)
                .filter(|(_, level, _)| *level == Advanced)
                .map(|(_, _, keys)| keys.len())
                .sum::<usize>();
            Help::new(t("look.advanced.label"), larp_core::i18n::format("look.advanced.about", &[&hidden]))
        }
        Item::Export => Help {
            notes: vec![format!("\t{}", t("look.share.effect"))],
            ..Help::new(
                t("look.share.export.label"),
                larp_core::i18n::format("look.share.export.about", &[&super::share::FILE_NAME]),
            )
        },
        Item::Import => Help {
            notes: vec![format!("\t{}", t("look.share.effect"))],
            ..Help::new(t("look.share.import.label"), t("look.share.import.about"))
        },
        Item::Recommend => Help::new(t("recommend.row.label"), t("recommend.row.about")),
        Item::ResetAll => Help::new(t("look.reset_all.label"), t("look.reset_all.about")),
        Item::Restart => Help::new(t("look.restart.label"), t("look.restart.about")),
        Item::Quit => Help::new(t("look.quit.label"), t("look.quit.about")),
        Item::KeyboardDriving => {
            Help::new(t("controls.keyboard_driving.label"), t("controls.about.keyboard_driving"))
                .applies(Applies::Now)
                .default_is(&capital(t(if mouse::keyboard_driving_default() { "menu.choice.on" } else { "menu.choice.off" })))
        }
        Item::Save(i) => match saves.get(i) {
            Some(c) => {
                // The choice the list's cursor is on while choosing, else the one made.
                let options = menu::saves_options(c);
                let shown = s.menu.look.choosing.and_then(|k| options.get(k).copied()).unwrap_or(c.choice);
                let mut notes = vec![menu::effect_text(c, shown)];
                let caveat = menu::caveat_text(Some(c));
                if !caveat.is_empty() {
                    notes.push(format!("\t{caveat}"));
                }
                Help {
                    options: options.into_iter().map(|o| (capital(&menu::choice_text(o)), o == c.choice)).collect(),
                    notes,
                    ..Help::new(c.label(), menu::versions_text(c))
                }
            }
            None => Help::default(),
        },
        Item::Text => Help::new(t("look.text.label"), t("look.text.about"))
            .applies(Applies::Now)
            .default_is(&format!("{SIZE_DEFAULT}%")),
        Item::See => Help::new(t("look.see.label"), t("look.see.about"))
            .applies(Applies::Now)
            .default_is(&format!("{}%", menu::SEE_DEFAULT)),
        Item::Heap => {
            let read = super::extra::heap();
            let mut notes = vec![format!("\t{}", t("look.heap.admin"))];
            if read.is_none() {
                notes.push(t("look.heap.unknown").to_owned());
            }
            match super::extra::heap_target() {
                Some(super::extra::HeapTarget::Existing(name)) => {
                    notes.push(larp_core::i18n::format("look.heap.existing_profile", &[&name]));
                }
                Some(super::extra::HeapTarget::ByPath) => notes.push(t("look.heap.by_path").to_owned()),
                Some(super::extra::HeapTarget::Ours) | None => {}
            }
            if let Some(a) = super::extra::heap_set() {
                notes.push(format!("\t{}", larp_core::i18n::format("look.heap.asked", &[&heap_name(Some(a))])));
            }
            match super::extra::heap_failure() {
                Some(super::extra::HeapFailure::ExistingProfile) => notes.push(t("look.heap.failed_existing").to_owned()),
                Some(super::extra::HeapFailure::Exit(code)) => {
                    notes.push(larp_core::i18n::format("look.heap.failed", &[&code]));
                }
                None => {}
            }
            Help {
                options: super::extra::HEAPS.iter().map(|&mb| (heap_name(Some(mb)), read == Some(Some(mb)))).collect(),
                notes,
                ..Help::new(t("look.heap.label"), t("look.heap.about")).applies(Applies::Restart)
            }
        }
        Item::Console => {
            let chosen = menu::series_s(s);
            let running = crate::console::current() == crate::console::Console::SeriesS;
            let mut notes = Vec::new();
            if menu::console_fixed() {
                notes.push(menu::console_note().to_owned());
            }
            Help {
                status: Some(larp_core::i18n::format("menu.status.this_run", &[&console_name(running)])),
                options: vec![(console_name(false).to_owned(), !chosen), (console_name(true).to_owned(), chosen)],
                notes,
                ..Help::new(t("look.console.label"), t("look.console.about")).load("console").applies(Applies::Restart)
            }
        }
        Item::Start(i) => help_of_start(s, i),
        Item::Opt(o) => help_of_option(s, o),
        Item::Binding(_) | Item::Key(_) => Help::default(),
    }
}

fn help_of_start(s: &State, i: usize) -> Help {
    let o = &super::extra::STARTS[i];
    let item = Item::Start(i);
    let applies = if super::extra::live_now(o) { Applies::Now } else { Applies::Restart };
    let mut help = Help::new(t(&format!("look.start.{}.label", o.key)), t(&format!("look.start.{}.about", o.key)))
        .load(o.key)
        .applies(applies);
    if let Some(now) = super::extra::in_force(o) {
        use super::extra::Why;
        let value = capital(super::extra::name(o.values[now.value].1));
        help.notes.push(format!("\t{}", larp_core::i18n::format("menu.status.this_run", &[&value])));
        help.notes.extend(now.why.map(|why| match why {
            Why::PickedFor(tool) => format!("\t{}", larp_core::i18n::format("look.fg_backend.picked", &[&tool])),
            Why::Found => format!("\t{}", t("look.mfg_unlocker.found")),
        }));
        help.notes.push(format!("\t{}", t(&format!("look.{}.auto", o.key))));
    }
    if super::extra::fixed(i) {
        help.notes.push(format!(
            "{}\t{}",
            larp_core::i18n::format("look.start.fixed_by", &[&super::extra::fixed_by(i)]),
            super::extra::fixed_note(i)
        ));
    }
    if super::extra::preset(o.key).is_some() {
        return help;
    }
    if is_sensitivity(&item) {
        return help.default_is("1");
    }
    let at = super::extra::selection(s, i);
    if !matches!(control_of(s, &item), Control::Slider { .. } | Control::Switch(_)) {
        help.options = o.values.iter().enumerate().map(|(j, v)| (capital(super::extra::name(v.1)), at.selected(j))).collect();
    }
    help.default_is(&capital(super::extra::name(o.values[super::extra::default_of(o)].1)))
}

fn help_of_option(s: &State, o: usize) -> Help {
    let opt = &s.opts[o];
    let item = Item::Opt(o);
    let mut help = Help::new(menu::setting_label(opt.def), menu::setting_about(opt.def)).load(opt.def.key);
    if matches!(opt.def.key, "scaling_mode" | "upscaler_mode") {
        let (w, h) = output_size(s);
        help.notes.push(format!("\t{}", larp_core::i18n::format("look.res.output", &[&format!("{w} × {h}")])));
        if unused(s, opt) {
            help.notes.push(t(if opt.def.key == "scaling_mode" { "look.res.unused_upscaler" } else { "look.res.needs_upscaler" }).to_owned());
        }
    }
    // The value in effect, the small-card profile's too, marked in the list.
    let chosen = place_of(opt, opt.held.or(opt.wanted));
    if !matches!(control_of(s, &item), Control::Slider { .. } | Control::Switch(_)) {
        help.options = picks(opt)
            .into_iter()
            .enumerate()
            .map(|(i, pick)| (with_size(s, opt, pick, pick_name(opt, pick)), i == chosen))
            .collect();
    }
    match opt.fixed() {
        Some(fixed) => help.notes.push(format!("{}\t{}", fixed.effect(), fixed.note())),
        None => {
            let when = opt.when(s.live);
            help = help.applies(match when {
                When::Now => Applies::Now,
                When::Reset => Applies::Reload,
                When::Start(_) => Applies::Restart,
            });
            let running = if opt.wanted != opt.running && matches!(when, When::Start(_)) {
                larp_core::i18n::format("menu.status.this_run", &[&pick_name(opt, opt.running)])
            } else {
                super::ours_status(opt.def.target)
            };
            help.status = Some(running).filter(|status| !status.is_empty());
        }
    }
    if opt.def.page == Page::Untested && !KNOWN_TO_WORK.contains(&opt.def.key) {
        help.notes.push(format!("\t{}", t("look.unconfirmed")));
    }
    if s.manager.is_none() && opt.def.target.in_block() {
        help.notes.push(t("menu.status.no_hooks").to_owned());
    }
    help.default_is(&pick_name(opt, None))
}

/// The options of the untested page whose effect on the picture has been seen
/// since: global illumination (`super::GI_DOWN`), reflections
/// (`crate::reflection_size`) and the lamps' ray-traced shadows (the note at
/// `rt_local_shadows`).
const KNOWN_TO_WORK: [&str; 3] = [super::GI_KEY, "reflection_quality", "rt_local_shadows"];

/// The line of a key binding.
fn key_line(s: &State, item: Item, key_table: Option<&super::keys::Table>) -> Option<Line> {
    match item {
        Item::Binding(i) => {
            let row = &super::bindings::ROWS[i];
            let changed = row.changed();
            let slot_mode = row.supports_alternates();
            let (primary, alternate, alternate_enabled) = if slot_mode {
                row.slots_with(mouse::action_binding)
            } else {
                (String::new(), String::new(), false)
            };
            let capturing = menu::capturing_binding(s, i);
            let capturing_slot = menu::capturing_binding_slot(s, i);
            let value = if slot_mode {
                let primary = if capturing_slot == Some(0) { String::new() } else { primary };
                let alternate = if capturing_slot == Some(1) { String::new() } else { alternate };
                format!("{}: {}  {}: {}", t("bindings.primary"), primary, t("bindings.alternate"), alternate)
            } else if capturing {
                String::new()
            } else {
                row.display()
            };
            Some(Line::Binding {
                label: t(row.label).into(),
                value,
                changed,
                button: binding_button(s.menu.look.binding_button, changed, slot_mode, alternate_enabled, 0),
                capturing,
                slot_mode,
                alternate_enabled,
            })
        }
        Item::Key(i) => {
            let row = &super::keys::rows()[i];
            let (cells, changed) = key_table.map_or_else(Default::default, |table| (table.cells(row), table.changed(row)));
            Some(Line::Keys {
                label: row.name(),
                cells,
                changed,
                button: key_button(s.menu.look.binding_button, changed, 0),
                waiting: s.menu.key_wait.as_ref().filter(|w| w.row == i).map(|w| w.slot),
            })
        }
        _ => None,
    }
}

/// The help of a key binding.
fn key_help(s: &State, item: Item) -> Option<Help> {
    match item {
        Item::Binding(i) => {
            let row = &super::bindings::ROWS[i];
            let mut notes = vec![
                format!("\t{}", t("bindings.help.navigate")),
                format!("\t{}", t("bindings.help.change")),
                format!("\t{}", t("bindings.help.restore")),
                format!("\t{}", t("bindings.help.cancel")),
            ];
            if row.supports_alternates() { notes.push(format!("\t{}", t("bindings.help.clear"))); }
            if row.double_tap { notes.push(format!("\t{}", t("bindings.help.sprint"))); }
            if menu::capturing_binding(s, i) { notes.insert(0, t("bindings.listening").into()); }
            Some(Help { notes, ..Help::new(t(row.label), format!("{} / {}", t(row.scene), t(row.category))) })
        }
        Item::Key(i) => {
            let row = &super::keys::rows()[i];
            let mut notes: Vec<String> = Vec::new();
            if s.menu.key_wait.is_some() {
                notes.push(t("bindings.listening").to_owned());
                notes.push(format!("\t{}", t("bindings.native.help.waiting")));
            } else if let Some(question) = s.menu.key_question.as_ref().filter(|q| q.row == i) {
                notes.push(question.text());
                notes.push(format!("\t{}", t("bindings.native.conflict_answer")));
            } else {
                notes.push(format!("\t{}", t("bindings.native.help.cells")));
                notes.push(format!("\t{}", t("bindings.native.help.waiting")));
                notes.push(format!("\t{}", t("bindings.help.restore")));
            }
            if matches!(row.label, super::keys::Label::Action(_)) {
                notes.push(format!("\t{}", t("bindings.native.help.more")));
            }
            Some(Help { notes, ..Help::new(&row.name(), format!("{} / {}", t(row.scene), t(row.category))) })
        }
        _ => None,
    }
}

/// The current question and its shortcuts for the classic text panel.
pub(super) fn classic_question(s: &State) -> Option<Vec<String>> {
    let question = question_of(s, s.menu.look.ask?);
    let mut lines = vec![question.title, question.text];
    for (word, key) in question.answers {
        lines.push(format!("{} / {}  {word}", key_name(key, false), key_name(key, true)));
    }
    Some(lines)
}

/// The question `ask` as it is shown.
fn question_of(s: &State, ask: Ask) -> Question {
    let n = draft::count(s);
    let (title, text, answers): (_, _, &[(&str, char)]) = match ask {
        Ask::Reset(Reset::Tab) => ("look.reset.title", t("look.reset.text").to_owned(), &[("look.reset.yes", 'A'), ("look.reset.no", 'B')]),
        Ask::Reset(Reset::Everything) => {
            ("look.reset_all.title", t("look.reset_all.text").to_owned(), &[("look.reset.yes", 'A'), ("look.reset.no", 'B')])
        }
        Ask::Discard => (
            "look.discard.title",
            larp_core::i18n::format("look.discard.text", &[&n]),
            &[("look.foot.discard", 'A'), ("look.unsaved.keep", 'B')],
        ),
        Ask::Unsaved(_) => (
            "look.unsaved.title",
            larp_core::i18n::format("look.unsaved.text", &[&n]),
            &[("look.foot.apply", 'A'), ("look.foot.discard", 'X'), ("look.unsaved.keep", 'B')],
        ),
        Ask::Restart(_) => (
            "look.restart_now.title",
            t("look.restart_now.text").to_owned(),
            &[("look.restart.value", 'A'), ("look.restart_now.later", 'B')],
        ),
    };
    Question {
        title: t(title).to_owned(),
        text,
        answers: answers.iter().map(|&(word, key)| (t(word).to_owned(), key)).collect(),
    }
}

/// The help of a button at the foot, with the rows that wait.
fn help_of_foot(s: &State, button: usize, direct_keys: bool) -> Help {
    let (title, about) = match button {
        FOOT_APPLY => ("look.foot.apply", "look.apply.about"),
        FOOT_DISCARD => ("look.foot.discard", "look.discard.about"),
        _ if direct_keys => return Help::default(),
        _ => return Help::new(t("look.foot.reset_all"), t("look.reset.text")),
    };
    let mut help = Help::new(t(title), t(about));
    let saves = conflicts::list();
    let waiting: Vec<String> =
        tabs_with(s, true).iter().flat_map(rows).filter(|item| waits(s, item)).map(|item| row_of(s, item, &saves).label).collect();
    help.notes.push(if waiting.is_empty() {
        format!("\t{}", t("look.apply.none"))
    } else {
        larp_core::i18n::format("look.apply.waiting", &[&waiting.join(", ")])
    });
    help
}

fn view(s: &mut State) -> View {
    let typography = Typography::for_language(larp_core::i18n::language());
    let tabs = tabs(s);
    let tab = s.menu.look.tab.min(tabs.len() - 1);
    let list = rows(&tabs[tab]);
    let at = s.menu.look.row.get(tab).copied().unwrap_or(0).min(list.len().saturating_sub(1));
    let key_table = matches!(list.first(), Some(Item::Key(_))).then(super::keys::Table::now);
    let saves = conflicts::list();
    let mut lines = Vec::new();
    let mut picked = 0;
    let mut n = 0;
    let mut pending_any = false;
    for section in &tabs[tab].sections {
        let title = typography.heading(t(section.title));
        lines.push(if section.title.starts_with("bindings.scene.") { Line::Scene(title) } else { Line::Heading(title) });
        for &item in &section.items {
            if n == at {
                picked = lines.len();
            }
            let line = key_line(s, item, key_table.as_ref()).unwrap_or_else(|| {
                let mut row = row_of(s, item, &saves);
                if n == at {
                    row.typing.clone_from(&s.menu.look.typing);
                }
                pending_any |= row.pending && !row.waiting;
                Line::Row(row)
            });
            lines.push(line);
            n += 1;
        }
    }
    // The native key page resets as the option tabs do; the direct one has no such keys.
    let direct_keys = matches!(list.first(), Some(Item::Binding(_)));
    let foot_at = s.menu.look.foot;
    let help = match foot_at {
        Some(button) => help_of_foot(s, button, direct_keys),
        None => list.get(at).map_or_else(Help::default, |&item| key_help(s, item).unwrap_or_else(|| help_of(s, item, &saves))),
    };
    let mut help = Help { title: typography.heading(&help.title), ..help };
    if s.menu.look.typing.is_some() {
        help.notes.insert(0, t("look.typing").to_owned());
    } else if foot_at.is_none() && !s.menu.look.pad && list.get(at).is_some_and(|item| takes_number(s, item)) {
        help.notes.push(format!("\t{}", t("look.type_hint")));
    }
    let foot_note = match &s.menu.note {
        Some(note) => Some(note.clone()),
        None if pending_any => Some(t("look.pending_restart").to_owned()),
        None if super::safe_mode() => Some(t("look.safe_mode").to_owned()),
        None => None,
    };
    let waiting = draft::count(s);
    let foot_button = |word: String, key, on| FootButton { word, key, on };
    let foot = [
        foot_button(
            if waiting > 0 { larp_core::i18n::format("look.foot.apply_n", &[&waiting]) } else { t("look.foot.apply").to_owned() },
            'P',
            waiting > 0,
        ),
        foot_button(t("look.foot.discard").to_owned(), 'D', waiting > 0),
        foot_button(t("look.foot.reset_all").to_owned(), 'Y', !direct_keys),
    ];
    let mut buttons = Vec::new();
    if direct_keys {
        buttons.push((t("bindings.foot.rows").to_owned(), 'U'));
    }
    buttons.extend([
        (t(if direct_keys { "bindings.foot.buttons" } else { "look.foot.reset_default" }).to_owned(), if direct_keys { 'L' } else { 'X' }),
        (t("look.foot.switch_tab").to_owned(), 'T'),
        (t("look.foot.select").to_owned(), 'A'),
        (t("look.foot.back").to_owned(), 'B'),
    ]);
    let size = size(s);
    let (w, h) = output();
    s.menu.look.scroll.resize(tabs.len(), 0.0);
    let layout = ListLayout::new(&lines, picked, s.menu.look.scroll[tab], Frame::new(size, w, h).list_height());
    s.menu.look.scroll[tab] = layout.scroll;
    View {
        bindings: tabs[tab].name == "bindings.tab",
        typography,
        title: t("look.title").to_owned(),
        playtime: menu::playtime_line(s),
        tabs: tabs.iter().map(|t_| typography.heading(t(t_.name))).collect(),
        tab,
        lines,
        layout,
        picked,
        help,
        choosing: s.menu.look.choosing,
        foot_note,
        pad: s.menu.look.pad,
        ask: s.menu.look.ask.map(|ask| question_of(s, ask)),
        foot,
        foot_at,
        see: menu::see(s),
        size,
        words: Words {
            options: t("look.options").to_owned(),
            impact: t("look.impact.title").to_owned(),
            restart: t("look.tag.pending").to_owned(),
            waiting: t("look.tag.waiting").to_owned(),
            buttons,
        },
    }
}

fn opt_of<'a>(s: &'a State, key: &str) -> Option<&'a super::Opt> {
    s.opts.iter().find(|o| o.def.key == key)
}

/// The value an option has in the file (the environment's first), if any.
fn value_of(opt: &super::Opt) -> Option<f64> {
    match opt.fixed() {
        Some(fixed) => Some(fixed.value),
        None => opt.wanted.map(|i| opt.def.choices[i].value),
    }
}

/// The output size chosen (at the next start), else the console's default.
fn output_size(s: &State) -> (u32, u32) {
    match opt_of(s, "resolution").and_then(value_of) {
        Some(v) => larp_game::settings::size_of(v),
        None if crate::console::current() == crate::console::Console::SeriesS => (1920, 1080),
        None => (3840, 2160),
    }
}

/// Whether DLSS or FSR upscales (the default is the layer's DLSS or FSR).
fn upscaler_on(s: &State) -> bool {
    opt_of(s, "upscaler").and_then(value_of).is_none_or(|v| v != 0.0)
}

/// Whether the option does nothing as the others stand.
fn unused(s: &State, opt: &super::Opt) -> bool {
    match opt.def.key {
        "scaling_mode" => upscaler_on(s),
        "upscaler_mode" => !upscaler_on(s),
        _ => false,
    }
}

/// The render size of a value of the render scale or of the upscaler's mode,
/// after its name: "2/3 · 1280 × 720".
fn with_size(s: &State, opt: &super::Opt, pick: Option<usize>, text: String) -> String {
    let (w, h) = output_size(s);
    let size = match opt.def.key {
        "scaling_mode" => {
            let i = match pick {
                Some(i) => Some(i),
                None => opt.title_in_effect().map(|v| v as usize),
            };
            i.and_then(|i| opt.def.choices.get(i)).and_then(|c| {
                let (a, b) = c.text.split_once('/')?;
                let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
                Some(((w as f64 * a / b).round() as u32, (h as f64 * a / b).round() as u32))
            })
        }
        "upscaler_mode" => {
            let r = match &opt.env {
                Some((_, v, _)) => *v,
                None => pick.map_or(0.5, |i| opt.def.choices[i].value),
            };
            Some(upscaler_size((w, h), r, larp_gpu::dlss::asked_upscaler()))
        }
        _ => None,
    };
    match size {
        Some((a, b)) => format!("{text} · {a} × {b}"),
        None => text,
    }
}

/// The render size the upscaler is given for an output of `output` at `r`, as
/// the menu shows it, using the same mode, scale precision and lighting
/// limit as the runtime callback. DLSS Ultra Performance uses the nearest
/// third; other scaled modes use the title's grid.
fn upscaler_size(output: (u32, u32), r: f64, mode: u32) -> (u32, u32) {
    let (width, height) = (output.0 as i32, output.1 as i32);
    let scale = larp_core::upscale::lit_scale(width, height, f64::from(r as f32));
    let (w, h) = larp_gpu::dlss::render_size_for_mode(mode, width, height, scale);
    (w as u32, h as u32)
}

/// Shows the menu as it stands in the new look, from the next present on.
/// False if it cannot be (the caller shows the classic panel).
pub(super) fn show(s: &mut State) -> bool {
    if s.opts.is_empty() {
        return false;
    }
    let v = view(s);
    // A first canvas here, small, tells whether GDI paints at all.
    if Canvas::new(64, 36, v.typography).is_none() {
        return false;
    }
    larp_gpu::overlay::show_painted(Arc::new(move |w, h| {
        *OUTPUT.lock().unwrap_or_else(|e| e.into_inner()) = (w, h);
        paint(&v, w, h)
    }));
    true
}

// ---------------------------------------------------------------- painting

type Rgb = (u8, u8, u8);

/// The launcher's dark palette (`apps/launcher/src/ui/theme.rs`), the
/// background a little darker at the foot and warmer at the top right.
const BACK_TL: Rgb = (0x1C, 0x1A, 0x1D);
const BACK_BL: Rgb = (0x14, 0x12, 0x15);
const BACK_TR: Rgb = (0x30, 0x22, 0x2C);
const BACK_BR: Rgb = (0x1C, 0x18, 0x1C);
const WHITE: Rgb = (0xF6, 0xF2, 0xF4);
const MUTED: Rgb = (0xC4, 0xBC, 0xC1);
const DIM: Rgb = (0x8A, 0x82, 0x88);
const SURFACE: Rgb = (0x27, 0x24, 0x28);
const RAISED: Rgb = (0x48, 0x3E, 0x47);
/// A slider's or a switch's empty part, seen on the row picked too.
const TRACK: Rgb = (0x6B, 0x5F, 0x69);
const INK: Rgb = (0x1C, 0x1A, 0x1D);
const PINK: Rgb = (0xF2, 0x97, 0xC3);
const GREEN: Rgb = (0x8C, 0xE0, 0xA8);
const AMBER: Rgb = (0xF2, 0xCB, 0x7D);
const RED: Rgb = (0xFF, 0x9C, 0x9C);

/// The launcher's own Inter (SIL Open Font License 1.1, `OFL.txt` beside it), cut down to Latin: Windows has it nowhere, and Wine has none of the
/// faces of Windows this menu could ask for.
const INTER: [&[u8]; 2] = [
    include_bytes!("../../../../apps/launcher/assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../../../apps/launcher/assets/fonts/Inter-SemiBold.ttf"),
];
const BODY_FACE: &str = "Inter";
const HEAD_FACE: &str = "Inter SemiBold";
const RUSSIAN_FACE: &str = "Segoe UI";
const CHINESE_FACE: &str = "Microsoft YaHei UI";

/// Inter given to GDI, once, for this process alone. Without it GDI takes a
/// face of its own for the name.
fn load_fonts() {
    static LOADED: std::sync::Once = std::sync::Once::new();
    LOADED.call_once(|| {
        for font in INTER {
            let mut faces = 0;
            // SAFETY: the bytes are static and only read; `faces` is ours.
            let handle = unsafe { AddFontMemResourceEx(font.as_ptr().cast(), font.len() as u32, std::ptr::null_mut(), &mut faces) };
            if handle.is_null() {
                tracing::warn!("settings menu: its font could not be loaded, another one is used (said once)");
                return;
            }
        }
    });
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[repr(C)]
struct GdiSize {
    cx: i32,
    cy: i32,
}

/// `TEXTMETRICW`; only the ascent is read.
#[repr(C)]
#[derive(Default)]
struct TextMetrics {
    height: i32,
    ascent: i32,
    /// Descent, the leadings, widths, weight, overhang and aspects.
    others: [i32; 9],
    /// First, last, default and break character.
    chars: [u16; 4],
    /// Italic, underlined, struck out, pitch and family, character set.
    flags: [u8; 5],
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: *mut c_void) -> *mut c_void;
    fn DeleteDC(hdc: *mut c_void) -> i32;
    fn CreateDIBSection(
        hdc: *mut c_void,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> *mut c_void;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, color: u32) -> u32;
    fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, count: i32) -> i32;
    fn GetTextExtentPoint32W(hdc: *mut c_void, text: *const u16, count: i32, size: *mut GdiSize) -> i32;
    fn GdiFlush() -> i32;
    fn GetTextMetricsW(hdc: *mut c_void, metrics: *mut TextMetrics) -> i32;
    fn AddFontMemResourceEx(font: *const c_void, size: u32, reserved: *mut c_void, faces: *mut u32) -> *mut c_void;
}

const TRANSPARENT: i32 = 1;
const ANTIALIASED_QUALITY: u32 = 4;
const DEFAULT_CHARSET: u32 = 1;

/// A face, its letters' size in pixels and its weight.
type Font = (&'static str, u32, i32);

/// A DIB section to paint on: shapes into its pixels, text with GDI as it
/// comes (GDI leaves the alpha byte of the pixels it touched at 0, which
/// [`Canvas::finish`] makes solid).
struct Canvas {
    dc: *mut c_void,
    bitmap: *mut c_void,
    old: *mut c_void,
    bits: *mut u8,
    w: i32,
    h: i32,
    /// Each font and its ascent in pixels.
    fonts: HashMap<Font, (*mut c_void, f32)>,
    typography: Typography,
}

impl Canvas {
    fn new(w: u32, h: u32, typography: Typography) -> Option<Canvas> {
        load_fonts();
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                size: size_of::<BitmapInfoHeader>() as u32,
                width: w as i32,
                height: -(h as i32),
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        };
        // SAFETY: a DC and a DIB section of our own, released in `drop`.
        unsafe {
            let dc = CreateCompatibleDC(std::ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT);
            Some(Canvas { dc, bitmap, old, bits: bits.cast(), w: w as i32, h: h as i32, fonts: HashMap::new(), typography })
        }
    }

    fn px(&mut self) -> &mut [u8] {
        // SAFETY: the DIB section's pixels, 4 bytes each, ours while the canvas lives; GDI's
        // drawing so far is finished first.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize)
        }
    }

    fn font(&mut self, font: Font) -> (*mut c_void, f32) {
        let (face, px, weight) = self.typography.font(font);
        let dc = self.dc;
        *self.fonts.entry((face, px, weight)).or_insert_with(|| {
            let name: Vec<u16> = face.encode_utf16().chain([0]).collect();
            let mut metrics = TextMetrics::default();
            // SAFETY: a font of our own, deleted in `drop`; the DC and the metrics are ours.
            unsafe {
                let font = CreateFontW(-(px as i32), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, 0, 0, ANTIALIASED_QUALITY, 0, name.as_ptr());
                SelectObject(dc, font);
                GetTextMetricsW(dc, &mut metrics);
                (font, metrics.ascent as f32)
            }
        })
    }

    fn width(&mut self, text: &str, font: Font) -> f32 {
        let (f, _) = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut size = GdiSize { cx: 0, cy: 0 };
        // SAFETY: our DC and font; the text and size are ours.
        unsafe {
            SelectObject(self.dc, f);
            GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut size);
        }
        size.cx as f32
    }

    /// Text at `x`, the middle of its capitals at `mid`.
    fn text(&mut self, x: f32, mid: f32, text: &str, font: Font, (r, g, b): Rgb) {
        /// Half of the height of a capital, a part of the letter size.
        const HALF_CAPITAL: f32 = 0.36;
        let (f, ascent) = self.font(font);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let top = mid + font.1 as f32 * HALF_CAPITAL - ascent;
        // SAFETY: our DC and font; the text is ours.
        unsafe {
            SelectObject(self.dc, f);
            SetTextColor(self.dc, u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16);
            TextOutW(self.dc, x.round() as i32, top.round() as i32, wide.as_ptr(), wide.len() as i32);
        }
    }

    fn text_right(&mut self, right: f32, mid: f32, text: &str, font: Font, rgb: Rgb) {
        let w = self.width(text, font);
        self.text(right - w, mid, text, font, rgb);
    }

    fn text_middle(&mut self, middle: f32, mid: f32, text: &str, font: Font, rgb: Rgb) {
        let w = self.width(text, font);
        self.text(middle - w / 2.0, mid, text, font, rgb);
    }

    /// `text` cut with "…" to fit `room`.
    fn fitted(&mut self, text: &str, font: Font, room: f32) -> String {
        if self.width(text, font) <= room {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            let cut = chars[..n].iter().collect::<String>().trim_end().to_owned() + "…";
            if self.width(&cut, font) <= room {
                return cut;
            }
        }
        String::new()
    }

    /// `text` broken into lines no wider than `room`.
    fn wrap(&mut self, text: &str, font: Font, room: f32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        let cjk = text.chars().any(|c| larp_core::i18n::char_width(c) > 1);
        let pieces: Vec<String> =
            if cjk { text.chars().map(String::from).collect() } else { text.split_whitespace().map(|w| format!("{w} ")).collect() };
        for p in pieces {
            let next = format!("{line}{p}");
            if !line.is_empty() && self.width(next.trim_end(), font) > room {
                lines.push(line.trim_end().to_owned());
                line = p;
            } else {
                line = next;
            }
        }
        if !line.trim().is_empty() {
            lines.push(line.trim_end().to_owned());
        }
        lines
    }

    /// `rgb` over pixel `(x, y)` by `a`; `solid`: the pixel becomes as solid as that much of it.
    fn put(px: &mut [u8], w: i32, h: i32, x: i32, y: i32, (r, g, b): Rgb, a: f32, solid: bool) {
        if x < 0 || y < 0 || x >= w || y >= h || a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let i = (y * w + x) as usize * 4;
        let p = &mut px[i..i + 4];
        if a == 1.0 {
            // What the mixing below gives at 1, without it.
            Self::fill(p, (r, g, b), solid);
            return;
        }
        p[0] = mix(p[0], b, a);
        p[1] = mix(p[1], g, a);
        p[2] = mix(p[2], r, a);
        if solid {
            let old = if p[3] == 0 { 255.0 } else { f32::from(p[3]) };
            p[3] = (old + (255.0 - old) * a).round().clamp(1.0, 255.0) as u8;
        }
    }

    /// The pixels of `px` (4 bytes each) become `rgb`, and solid with `solid`: what
    /// [`Canvas::put`] makes of a pixel covered wholly by an opaque colour.
    fn fill(px: &mut [u8], (r, g, b): Rgb, solid: bool) {
        for p in px.chunks_exact_mut(4) {
            p[..3].copy_from_slice(&[b, g, r]);
            if solid {
                p[3] = 255;
            }
        }
    }

    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, rgb: Rgb, a: f32, solid: bool) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        let (left, right) = ((x0.floor() as i32).max(0), (x1.ceil() as i32).min(w));
        // The columns each row covers wholly (`cx` 1 below).
        let (inner_left, inner_right) = ((x0.ceil() as i32).max(left), (x1.floor() as i32).min(right));
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
            let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
            let mut x = left;
            while x < right {
                if x == inner_left && inner_left < inner_right && a * cy >= 1.0 {
                    // Wholly covered by an opaque colour: filled at once (#5116; the
                    // reset question covers the screen so).
                    let at = (y * w) as usize * 4;
                    Self::fill(&mut px[at + inner_left as usize * 4..at + inner_right as usize * 4], rgb, solid);
                    x = inner_right;
                    continue;
                }
                let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                Self::put(px, w, h, x, y, rgb, a * cx * cy, solid);
                x += 1;
            }
        }
    }

    /// A box with round corners of radius `r`: its middle filled at once, the corners by their shape.
    fn rounded(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), r: f32, rgb: Rgb, a: f32) {
        let (x0, y0, x1, y1, r) = (x0.round(), y0.round(), x1.round(), y1.round(), r.round());
        self.rect(x0 + r, y0, x1 - r, y1, rgb, a, true);
        self.rect(x0, y0 + r, x0 + r, y1 - r, rgb, a, true);
        self.rect(x1 - r, y0 + r, x1, y1 - r, rgb, a, true);
        for (left, top) in [(x0, y0), (x1 - r, y0), (x0, y1 - r), (x1 - r, y1 - r)] {
            let (cx, cy) = (if left == x0 { x0 + r } else { x1 - r }, if top == y0 { y0 + r } else { y1 - r });
            let (w, h) = (self.w, self.h);
            let px = self.px();
            for y in (top as i32).max(0)..((top + r) as i32).min(h) {
                for x in (left as i32).max(0)..((left + r) as i32).min(w) {
                    let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt() - r;
                    Self::put(px, w, h, x, y, rgb, a * (0.5 - d).clamp(0.0, 1.0), true);
                }
            }
        }
    }

    /// The edge of a [`Canvas::rounded`] box, `t` thick, inside it.
    fn rounded_edge(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), r: f32, t: f32, rgb: Rgb) {
        let (cx, cy, hx, hy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, (x1 - x0) / 2.0, (y1 - y0) / 2.0);
        self.shape((x0, y0, x1, y1), rgb, 1.0, true, |px, py| {
            let (qx, qy) = ((px - cx).abs() - hx + r, (py - cy).abs() - hy + r);
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            (d + t / 2.0).abs() - t / 2.0
        });
    }

    /// A shape by its signed distance (negative inside) over its box, smoothed at the edge.
    fn shape(&mut self, (x0, y0, x1, y1): (f32, f32, f32, f32), rgb: Rgb, a: f32, solid: bool, d: impl Fn(f32, f32) -> f32) {
        let (w, h) = (self.w, self.h);
        let px = self.px();
        for y in (y0.floor() as i32 - 1).max(0)..(y1.ceil() as i32 + 1).min(h) {
            for x in (x0.floor() as i32 - 1).max(0)..(x1.ceil() as i32 + 1).min(w) {
                let cover = (0.5 - d(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                if cover > 0.0 {
                    Self::put(px, w, h, x, y, rgb, a * cover, solid);
                }
            }
        }
    }

    /// A bar with round ends, lying or standing.
    fn capsule(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: Rgb) {
        let r = w.min(h) / 2.0;
        let (ax, bx) = (x + r, (x + w - r).max(x + r));
        let (ay, by) = (y + r, (y + h - r).max(y + r));
        self.shape((x, y, x + w, y + h), rgb, 1.0, true, |px, py| {
            ((px - px.clamp(ax, bx)).powi(2) + (py - py.clamp(ay, by)).powi(2)).sqrt() - r
        });
    }

    fn disc(&mut self, cx: f32, cy: f32, r: f32, rgb: Rgb) {
        self.shape((cx - r, cy - r, cx + r, cy + r), rgb, 1.0, true, |px, py| ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r);
    }

    fn wrench(&mut self, cx: f32, cy: f32, size: f32) {
        static POINTS: std::sync::LazyLock<Vec<(f32, f32)>> = std::sync::LazyLock::new(|| {
            include_str!("wrench.svg").split_once("points=\"").expect("wrench points").1.split('"').next().expect("wrench polygon")
                .split_whitespace().map(|point| {
                    let (x, y) = point.split_once(',').expect("wrench coordinate");
                    (x.parse().expect("wrench x"), y.parse().expect("wrench y"))
                }).collect()
        });
        let scale = size / 24.0;
        self.shape((cx - size / 2.0, cy - size / 2.0, cx + size / 2.0, cy + size / 2.0), WHITE, 1.0, true, |x, y| {
            let (x, y) = ((x - cx) / scale + 12.0, (y - cy) / scale + 12.0);
            let mut inside = false;
            let mut distance = f32::MAX;
            for i in 0..POINTS.len() {
                let (ax, ay) = POINTS[i];
                let (bx, by) = POINTS[(i + 1) % POINTS.len()];
                if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax { inside = !inside; }
                let (dx, dy) = (bx - ax, by - ay);
                let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                distance = distance.min(((x - ax - t * dx).powi(2) + (y - ay - t * dy).powi(2)).sqrt());
            }
            distance * scale * if inside { -1.0 } else { 1.0 }
        });
    }

    fn line(&mut self, (ax, ay): (f32, f32), (bx, by): (f32, f32), t: f32, rgb: Rgb) {
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let r = t / 2.0;
        let b = (ax.min(bx) - r, ay.min(by) - r, ax.max(bx) + r, ay.max(by) + r);
        self.shape(b, rgb, 1.0, true, |px, py| {
            let s = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
            ((px - ax - s * dx).powi(2) + (py - ay - s * dy).powi(2)).sqrt() - r
        });
    }

    /// A chevron pointing left or right, its middle at `(x, y)`, `h` high.
    fn chevron(&mut self, x: f32, y: f32, h: f32, right: bool, rgb: Rgb) {
        let w = h * 0.45 * if right { 1.0 } else { -1.0 };
        let t = (h * 0.13).max(1.4);
        self.line((x - w / 2.0, y - h / 2.0), (x + w / 2.0, y), t, rgb);
        self.line((x + w / 2.0, y), (x - w / 2.0, y + h / 2.0), t, rgb);
    }

    /// The picture as RGBA: GDI's letters (alpha left at 0) made solid.
    fn finish(mut self) -> Vec<[u8; 4]> {
        to_rgba(self.px())
    }
}

/// BGRA pixels to RGBA, an alpha GDI left at 0 made 255 ([`Canvas::finish`]): a word at a
/// time, with no branch, so the compiler does several at once (#5116: at 4K this was a fifth
/// of the painting). Pixels that do not start on a word (never a DIB section's, which start on
/// a page) take the same conversion from their bytes.
fn to_rgba(px: &[u8]) -> Vec<[u8; 4]> {
    fn rgba(bgra: u32) -> [u8; 4] {
        let rgba = (bgra & 0xFF00_FF00) | (bgra >> 16 & 0xFF) | (bgra & 0xFF) << 16;
        (rgba | (u32::from(rgba >> 24 == 0) * 0xFF00_0000)).to_le_bytes()
    }
    // SAFETY: `align_to` is an unsafe fn; any 4 initialised bytes are a valid `u32`.
    let (head, words, tail) = unsafe { px.align_to::<u32>() };
    if head.is_empty() && tail.is_empty() {
        words.iter().map(|&w| rgba(u32::from_le(w))).collect()
    } else {
        px.chunks_exact(4).map(|p| rgba(u32::from_le_bytes([p[0], p[1], p[2], p[3]]))).collect()
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: objects created by `new` and `font`, deselected before deletion.
        unsafe {
            SelectObject(self.dc, self.old);
            for &(f, _) in self.fonts.values() {
                DeleteObject(f);
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

fn mix(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round().clamp(0.0, 255.0) as u8
}

fn mix_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    (mix(a.0, b.0, t), mix(a.1, b.1, t), mix(a.2, b.2, t))
}

/// A small button with `word` in it, made smaller where it is too long.
#[allow(clippy::too_many_arguments)]
fn row_button(c: &mut Canvas, f: &Frame, (x0, x1): (f32, f32), mid: f32, word: &str, selected: bool, ink: Rgb) {
    let area = (f.s(x0), mid - f.s(15.0), f.s(x1), mid + f.s(15.0));
    if selected {
        c.rounded(area, f.s(7.0), PINK, 1.0);
    } else {
        c.rounded_edge(area, f.s(7.0), f.s(1.2).max(1.0), DIM);
    }
    let mut font = (BODY_FACE, f.px(16.0), 400);
    let room = f.s(x1 - x0 - 14.0);
    font.1 = ((font.1 as f32 * (room / c.width(word, font).max(1.0)).min(1.0)).floor() as u32).max(8);
    let word = c.fitted(word, font, room);
    c.text_middle(f.s((x0 + x1) / 2.0), mid, &word, font, if selected { INK } else { ink });
}

/// `text` for a place `room` wide: in smaller letters if it is a little too long, cut if
/// it is far too long.
fn squeezed(c: &mut Canvas, text: &str, (face, px, weight): Font, room: f32) -> (String, Font) {
    let part = (room / c.width(text, (face, px, weight)).max(1.0)).clamp(0.75, 1.0);
    let font = (face, ((px as f32 * part).floor() as u32).max(8), weight);
    (c.fitted(text, font, room), font)
}

/// How wide the controls' column at the right of the list is.
const CONTROL_W: f32 = 330.0;

/// A row's control, its column ending at `right`, its middle at `mid`.
fn draw_control(c: &mut Canvas, f: &Frame, row: &Row, right: f32, mid: f32, picked: bool) {
    let left = right - CONTROL_W;
    let ink = if row.dim { DIM } else if picked { WHITE } else { MUTED };
    let font = (BODY_FACE, f.px(18.0), 400);
    if let Some(number) = &row.typing {
        let area = (f.s(right - 130.0), mid - f.s(16.0), f.s(right), mid + f.s(16.0));
        c.rounded(area, f.s(7.0), INK, 1.0);
        c.rounded_edge(area, f.s(7.0), f.s(1.6).max(1.0), PINK);
        let x = f.s(right - 118.0);
        c.text(x, mid, number, font, WHITE);
        let caret = x + c.width(number, font) + f.s(3.0);
        c.rect(caret, mid - f.s(10.0), caret + f.s(1.6).max(1.0), mid + f.s(10.0), PINK, 1.0, true);
        return;
    }
    match row.control {
        Control::Switch(on) => {
            let (w, h) = (f.s(46.0), f.s(24.0));
            let x = f.s(right) - w;
            c.capsule(x, mid - h / 2.0, w, h, if on && !row.dim { PINK } else { TRACK });
            let r = h / 2.0 - f.s(3.5);
            c.disc(if on { x + w - h / 2.0 } else { x + h / 2.0 }, mid, r, if on { INK } else { WHITE });
        }
        Control::Slider { at, default } => {
            // The value at the right, the track before it.
            const VALUE_W: f32 = 122.0;
            let (x0, x1) = (left, right - VALUE_W);
            let (y, thick) = (mid - f.s(2.5), f.s(5.0));
            let along = |v: f32| f.s(x0) + (f.s(x1) - f.s(x0)) * v;
            c.capsule(f.s(x0), y, f.s(x1) - f.s(x0), thick, TRACK);
            if at > 0.0 {
                c.capsule(f.s(x0), y, (along(at) - f.s(x0)).max(thick), thick, if row.dim { DIM } else { PINK });
            }
            if let Some(default) = default {
                let x = along(default);
                let t = f.s(1.0).max(1.0);
                c.rect(x - t, mid - f.s(8.0), x + t, mid + f.s(8.0), DIM, 1.0, true);
            }
            c.disc(along(at), mid, f.s(if picked { 9.0 } else { 7.0 }), if row.dim { DIM } else { WHITE });
            let (shown, font) = squeezed(c, &row.value, font, f.s(VALUE_W - 14.0));
            c.text_right(f.s(right), mid, &shown, font, ink);
        }
        Control::Choice => {
            let arrow = if picked && !row.dim { PINK } else { DIM };
            c.chevron(f.s(left + 4.0), mid, f.s(13.0), false, arrow);
            c.chevron(f.s(right - 4.0), mid, f.s(13.0), true, arrow);
            let (shown, font) = squeezed(c, &row.value, font, f.s(CONTROL_W - 36.0));
            c.text_middle(f.s((left + right) / 2.0), mid, &shown, font, ink);
        }
        Control::Button => {
            let word = c.fitted(&row.value, font, f.s(CONTROL_W - 32.0));
            let w = c.width(&word, font) + f.s(32.0);
            let area = (f.s(right) - w, mid - f.s(16.0), f.s(right), mid + f.s(16.0));
            if picked {
                c.rounded(area, f.s(8.0), PINK, 1.0);
            } else {
                c.rounded_edge(area, f.s(8.0), f.s(1.2).max(1.0), DIM);
            }
            c.text_middle((area.0 + area.2) / 2.0, mid, &word, font, if picked { INK } else { ink });
        }
    }
}

/// What a key of the menu is called on a pad or a keyboard.
fn key_name(key: char, pad: bool) -> &'static str {
    match (key, pad) {
        ('P', true) => "RT",
        ('P', false) => "C",
        ('D', true) => "LT",
        ('D', false) => "Z",
        ('U' | 'L', true) => "D-Pad",
        ('U', false) => "Up / Down",
        ('L', false) => "Left / Right",
        ('T', true) => "LB / RB",
        ('T', false) => "Q / E",
        ('A', true) => "A",
        ('B', true) => "B",
        ('X', true) => "X",
        ('Y', true) => "Y",
        ('A', false) => "Enter",
        ('X', false) => "Space",
        ('Y', false) => "F",
        _ => "Esc",
    }
}

/// The buttons at the foot that are the same on every tab. Where they end.
fn paint_actions(c: &mut Canvas, v: &View, f: &Frame) -> f32 {
    let (font, key_font) = ((HEAD_FACE, f.px(16.0), 400), (HEAD_FACE, f.px(13.0), 400));
    let (mid, half) = (f.s(f.actions), f.s(18.0));
    let mut x = f.s(f.left);
    for (i, button) in v.foot.iter().enumerate() {
        let picked = v.foot_at == Some(i);
        let name = key_name(button.key, v.pad);
        let key_w = (c.width(name, key_font) + f.s(14.0)).max(f.s(24.0));
        let key_x = x + f.s(10.0);
        let word_x = key_x + key_w + f.s(9.0);
        let end = word_x + c.width(&button.word, font) + f.s(16.0);
        let area = (x, mid - half, end, mid + half);
        c.rounded(area, f.s(9.0), if picked { PINK } else { SURFACE }, 1.0);
        // Changes wait: the one to press stands out.
        if i == FOOT_APPLY && button.on && !picked {
            c.rounded_edge(area, f.s(9.0), f.s(1.6).max(1.0), PINK);
        }
        c.rounded((key_x, mid - f.s(11.0), key_x + key_w, mid + f.s(11.0)), f.s(5.0), if picked { INK } else { RAISED }, 1.0);
        c.text_middle(key_x + key_w / 2.0, mid, name, key_font, if button.on { WHITE } else { DIM });
        let ink = if picked { INK } else if button.on { WHITE } else { DIM };
        c.text(word_x, mid, &button.word, font, ink);
        x = end + f.s(12.0);
    }
    x
}

/// A button's word and its key at the foot, ending at `right`. Where it begins.
fn foot_button(c: &mut Canvas, f: &Frame, right: f32, mid: f32, word: &str, key: char, pad: bool) -> f32 {
    let name = key_name(key, pad);
    let font = (BODY_FACE, f.px(16.0), 400);
    let word_x = right - c.width(word, font);
    c.text(word_x, mid, word, font, MUTED);
    let key_font = (HEAD_FACE, f.px(14.0), 400);
    let key_w = (c.width(name, key_font) + f.s(16.0)).max(f.s(26.0));
    let key_x = word_x - f.s(8.0) - key_w;
    c.rounded((key_x, mid - f.s(13.0), key_x + key_w, mid + f.s(13.0)), f.s(6.0), RAISED, 1.0);
    c.text_middle(key_x + key_w / 2.0, mid, name, key_font, WHITE);
    key_x
}

/// The menu's background into `px` (BGRA, `w` by `h`): darkest at the foot, lightest at the
/// top right, `alpha` solid.
fn background(px: &mut [u8], w: u32, h: u32, alpha: u8) {
    let (fw, fh) = ((w.max(2) - 1) as f32, (h.max(2) - 1) as f32);
    let row = w as usize * 4;
    // A row is made of its two ends' colours alone, and those change every few rows at most:
    // a row with the same ends as the one above is a copy of it (#5116).
    let mut above = None;
    for y in 0..h as usize {
        let t = y as f32 / fh;
        let ends = (mix_rgb(BACK_TL, BACK_BL, t), mix_rgb(BACK_TR, BACK_BR, t));
        if above == Some(ends) {
            px.copy_within((y - 1) * row..y * row, y * row);
            continue;
        }
        above = Some(ends);
        let (l, r) = ends;
        for x in 0..w as usize {
            let col = mix_rgb(l, r, x as f32 / fw);
            let i = y * row + x * 4;
            px[i..i + 4].copy_from_slice(&[col.2, col.1, col.0, alpha]);
        }
    }
}

/// The question, in place of the menu: opaque, and the menu is
/// not painted under it (#5116).
fn paint_question(c: &mut Canvas, v: &View, f: &Frame, Question { title, text, answers }: &Question, w: u32, h: u32) {
    background(c.px(), w, h, 255);
    const WIDE: f32 = 640.0;
    const PAD: f32 = 32.0;
    let title_font = (HEAD_FACE, f.px(26.0), 400);
    let text_font = (BODY_FACE, f.px(19.0), 400);
    let middle = w as f32 / f.k / 2.0;
    let (x0, x1) = (middle - WIDE / 2.0, middle + WIDE / 2.0);
    let titles = c.wrap(title, title_font, f.s(WIDE - 2.0 * PAD));
    let lines = c.wrap(text, text_font, f.s(WIDE - 2.0 * PAD));
    let high = 2.0 * PAD + 34.0 * titles.len() as f32 + 12.0 + 28.0 * lines.len() as f32 + 54.0;
    let top = (h as f32 / f.k - high) / 2.0;
    c.rounded((f.s(x0), f.s(top), f.s(x1), f.s(top + high)), f.s(16.0), SURFACE, 1.0);
    let mut y = top + PAD + 14.0;
    for line in titles {
        c.text(f.s(x0 + PAD), f.s(y), &line, title_font, WHITE);
        y += 34.0;
    }
    y += 12.0;
    for line in lines {
        c.text(f.s(x0 + PAD), f.s(y), &line, text_font, MUTED);
        y += 28.0;
    }
    let mid = f.s(top + high - PAD - 4.0);
    let mut right = f.s(x1 - PAD);
    for (word, key) in answers.iter().rev() {
        right = foot_button(c, f, right, mid, word, *key, v.pad) - f.s(26.0);
    }
}

/// The strip of tabs: the one shown is a pink pill, and the strip slides so that it is in
/// sight where they do not all fit. The keys that turn the tabs are at both ends.
fn paint_tabs(c: &mut Canvas, v: &View, f: &Frame, w: u32, h: u32) {
    let font = (HEAD_FACE, f.px(17.0), 400);
    let key_font = (HEAD_FACE, f.px(14.0), 400);
    let mid = f.s(f.tabs);
    let half = f.s(17.0);
    let (key_l, key_r) = if v.pad { ("LB", "RB") } else { ("Q", "E") };
    let key_w = f.s(28.0);
    let room0 = f.s(f.left) + key_w + f.s(12.0);
    let room1 = f.s(f.right) - key_w - f.s(12.0);
    let (pad_x, gap, fade) = (f.s(15.0), f.s(4.0), f.s(40.0));
    let widths: Vec<f32> = v.tabs.iter().map(|n| c.width(n, font) + 2.0 * pad_x).collect();
    let mut starts = Vec::with_capacity(widths.len());
    let mut x = 0.0;
    for wd in &widths {
        starts.push(x);
        x += wd + gap;
    }
    let (row_len, room) = (x - gap, room1 - room0);
    let shown_end = starts[v.tab] + widths[v.tab] + if v.tab + 1 < widths.len() { fade } else { 0.0 };
    let shift = (shown_end - room).max(0.0).min((row_len - room).max(0.0));
    // The ground before the tabs: what hidden parts and the fade go back to.
    let (sy0, sy1) = (((mid - half).floor() as u32).saturating_sub(1), ((mid + half).ceil() as u32 + 1).min(h));
    let fits = row_len <= room;
    let ground: Vec<u8> = if fits { Vec::new() } else { c.px()[(sy0 * w * 4) as usize..(sy1 * w * 4) as usize].to_vec() };
    for (i, name) in v.tabs.iter().enumerate() {
        let x0 = room0 + starts[i] - shift;
        let x1 = x0 + widths[i];
        if x1 <= room0 || x0 >= room1 {
            continue;
        }
        let active = i == v.tab;
        if active {
            c.rounded((x0, mid - half, x1, mid + half), half, PINK, 1.0);
        }
        c.text(x0 + pad_x, mid, name, font, if active { INK } else { MUTED });
    }
    if !fits {
        let (hidden_l, hidden_r) = (shift > 0.5, row_len - shift > room + 0.5);
        let out = c.px();
        for y in sy0..sy1 {
            for x in 0..w {
                let fx = x as f32 + 0.5;
                let back = if fx < room0 || fx > room1 {
                    1.0
                } else if hidden_r && fx > room1 - fade {
                    (fx - (room1 - fade)) / fade
                } else if hidden_l && fx < room0 + fade {
                    ((room0 + fade) - fx) / fade
                } else {
                    continue;
                };
                let (i, g) = (((y * w + x) * 4) as usize, (((y - sy0) * w + x) * 4) as usize);
                for b in 0..3 {
                    out[i + b] = mix(out[i + b], ground[g + b], back);
                }
                // GDI's letters leave the alpha at 0: the ground's is kept.
                out[i + 3] = if back >= 1.0 { ground[g + 3] } else { ground[g + 3].max(out[i + 3]) };
            }
        }
    }
    let end = (room0 + row_len.min(room) + f.s(12.0)).min(f.s(f.right) - key_w);
    for (name, x) in [(key_l, f.s(f.left)), (key_r, end)] {
        c.rounded((x, mid - f.s(12.0), x + key_w, mid + f.s(12.0)), f.s(6.0), RAISED, 1.0);
        c.text_middle(x + key_w / 2.0, mid, name, key_font, WHITE);
    }
}

/// The ground of a row: raised, with a pink edge, for the one picked; else a thin line under it.
fn paint_ground(c: &mut Canvas, f: &Frame, y0: f32, y1: f32, picked: bool) {
    let (x0, x1) = (f.s(f.left), f.s(f.list_right));
    if picked {
        c.rounded((x0, y0 + f.s(1.0), x1, y1 - f.s(1.0)), f.s(9.0), RAISED, 0.92);
        let edge = f.s(4.0).max(2.0);
        c.capsule(x0 + f.s(5.0), y0 + f.s(11.0), edge, y1 - y0 - f.s(22.0), PINK);
    } else {
        c.rect(x0 + f.s(18.0), y1 - f.s(1.0).max(1.0), x1 - f.s(18.0), y1, WHITE, 0.07, false);
    }
}

/// The list's rows that are in sight, and the bar that says where they are in it.
fn paint_list(c: &mut Canvas, v: &View, f: &Frame) {
    let heading_font = (HEAD_FACE, f.px(16.0), 400);
    let label_font = (BODY_FACE, f.px(19.0), 400);
    let small = (HEAD_FACE, f.px(13.0), 400);
    let height = f.list_height();
    let scroll = v.layout.scroll;
    let bounds = &v.layout.bounds;
    let whole = |i: usize| bounds[i].0 - scroll > -0.5 && bounds[i].1 - scroll < height + 0.5;
    // The key pages' cells, by their place in a list 937 wide.
    let cell = |x: f32| f.left + (x - 33.0) / 937.0 * (f.list_right - f.left);
    for (i, line) in v.lines.iter().enumerate() {
        // A heading is not left at the foot without its first row.
        let next = v.lines.iter().skip(i).position(|l| !l.is_title()).map(|n| i + n);
        if !whole(i) || (line.is_title() && next.is_some_and(|n| !whole(n))) {
            continue;
        }
        let picked = i == v.picked && v.foot_at.is_none();
        let (y0, y1) = (f.s(f.list_top + bounds[i].0 - scroll), f.s(f.list_top + bounds[i].1 - scroll));
        let mid = (y0 + y1) / 2.0;
        let ink = if picked { WHITE } else { MUTED };
        match line {
            Line::Scene(title) => {
                c.text(f.s(f.left + 4.0), mid, title, (HEAD_FACE, f.px(20.0), 400), WHITE);
            }
            Line::Heading(title) => {
                let title = c.fitted(title, heading_font, f.s(f.list_right - f.left - 20.0));
                c.text(f.s(f.left + 4.0), mid + f.s(2.0), &title, heading_font, PINK);
            }
            Line::Row(row) => {
                paint_ground(c, f, y0, y1, picked);
                let right = f.list_right - 20.0;
                let mut label_right = right - CONTROL_W - 16.0;
                let tag = if row.waiting { Some((&v.words.waiting, AMBER)) } else { row.pending.then_some((&v.words.restart, PINK)) };
                if let Some((word, rgb)) = tag {
                    let w = c.width(word, small) + f.s(16.0);
                    let area = (f.s(label_right) - w, mid - f.s(11.0), f.s(label_right), mid + f.s(11.0));
                    c.rounded_edge(area, f.s(11.0), f.s(1.2).max(1.0), rgb);
                    c.text(area.0 + f.s(8.0), mid, word, small, rgb);
                    label_right = area.0 / f.k - 10.0;
                }
                let x = f.left + 24.0;
                let label = c.fitted(&row.label, label_font, f.s(label_right - x));
                c.text(f.s(x), mid, &label, label_font, if row.dim { DIM } else { ink });
                if row.changed && !row.dim {
                    let dot = f.s(x) + c.width(&label, label_font) + f.s(11.0);
                    if dot < f.s(label_right) {
                        c.disc(dot, mid, f.s(3.2), PINK);
                    }
                }
                draw_control(c, f, row, right, mid, picked);
            }
            Line::Binding { label, value, changed, button, capturing, slot_mode, alternate_enabled } => {
                paint_ground(c, f, y0, y1, picked);
                if *changed {
                    c.wrench(f.s(cell(63.0)), mid, f.s(22.0));
                }
                let (label_width, value_width, value_right) = if *slot_mode { (220.0, 290.0, 620.0) } else { (285.0, 335.0, 722.0) };
                let label = c.fitted(label, label_font, f.s(label_width));
                c.text(f.s(cell(94.0)), mid, &label, label_font, ink);
                let value_font = (BODY_FACE, f.px(17.0), 400);
                let value = c.fitted(value, value_font, f.s(value_width));
                c.text_right(f.s(cell(value_right)), mid, &value, value_font, ink);
                let slots: &[(f32, f32, &str)] = if *slot_mode {
                    &[(630.0, 732.0, "bindings.primary"), (742.0, 844.0, "bindings.alternate"), (854.0, 958.0, "bindings.restore")]
                } else {
                    &[(744.0, 846.0, "bindings.change"), (856.0, 958.0, "bindings.restore")]
                };
                for (j, &(x0, x1, key)) in slots.iter().enumerate() {
                    if (*slot_mode && j == 1 && !alternate_enabled) || (j + 1 == slots.len() && !changed) {
                        continue;
                    }
                    row_button(c, f, (cell(x0), cell(x1)), mid, t(key), picked && *button == j, ink);
                }
                if *capturing {
                    let (x0, x1) = if *slot_mode { (330.0, 620.0) } else { (386.0, 728.0) };
                    c.rounded_edge((f.s(cell(x0)), mid - f.s(15.0), f.s(cell(x1)), mid + f.s(15.0)), f.s(7.0), f.s(1.6).max(1.0), PINK);
                }
            }
            Line::Keys { label, cells, changed, button, waiting } => {
                paint_ground(c, f, y0, y1, picked);
                if *changed {
                    c.wrench(f.s(cell(63.0)), mid, f.s(22.0));
                }
                let label = c.fitted(label, label_font, f.s(375.0));
                c.text(f.s(cell(94.0)), mid, &label, label_font, ink);
                let words = [cells[0].as_str(), cells[1].as_str(), t("bindings.restore")];
                for (j, ((x0, x1), word)) in KEY_CELLS.into_iter().zip(words).enumerate() {
                    if j == 2 && !changed {
                        continue;
                    }
                    let word = if *waiting == Some(j) { "..." } else if word.is_empty() { "-" } else { word };
                    row_button(c, f, (cell(x0), cell(x1)), mid, word, picked && *button == j, ink);
                }
            }
        }
    }
    let total = v.layout.end();
    if total > height + 0.5 {
        let (x, t) = (f.s(f.list_right + 8.0), f.s(4.0).max(2.0));
        let bar = f.s(height) * height / total;
        c.capsule(x, f.s(f.list_top), t, f.s(height), SURFACE);
        c.capsule(x, f.s(f.list_top) + f.s(height) * scroll / total, t, bar.max(t), DIM);
    }
}

/// Where the two keys and Restore are in a native key row, of a list 937 wide from 33.
const KEY_CELLS: [(f32, f32); 3] = [(480.0, 635.0), (645.0, 800.0), (810.0, 958.0)];

/// The help on its card: the title, the tags, the text, the default, the values and the notes,
/// as many of them as there is room for.
fn paint_help(c: &mut Canvas, v: &View, f: &Frame) {
    const PAD: f32 = 26.0;
    const LINE: f32 = 27.0;
    let help = &v.help;
    if help.title.is_empty() {
        return;
    }
    let (x0, y0, x1, y1) = f.help;
    c.rounded((f.s(x0), f.s(y0), f.s(x1), f.s(y1)), f.s(14.0), SURFACE, 0.94);
    let (left, right) = (x0 + PAD, x1 - PAD);
    let room = f.s(right - left);
    let (body, strong) = ((BODY_FACE, f.px(18.0), 400), (HEAD_FACE, f.px(18.0), 400));
    let low = y1 - y0 < 260.0;
    let last = y1 - if low { 14.0 } else { 22.0 };
    let mut y = y0 + if low { 24.0 } else { 38.0 };
    let title_font = (HEAD_FACE, f.px(if low { 19.0 } else { 23.0 }), 400);
    let title = c.fitted(&help.title, title_font, room);
    c.text(f.s(left), f.s(y), &title, title_font, WHITE);
    y += if low { 28.0 } else { 38.0 };

    if !help.tags.is_empty() {
        let font = (HEAD_FACE, f.px(14.0), 400);
        let mut x = f.s(left);
        for (tag, tone) in &help.tags {
            let dot = !matches!(tone, Tone::Accent);
            let w = c.width(tag, font) + f.s(if dot { 34.0 } else { 22.0 });
            if x > f.s(left) && x + w > f.s(right) {
                x = f.s(left);
                y += 32.0;
            }
            let area = (x, f.s(y - 13.0), x + w, f.s(y + 13.0));
            if dot {
                c.rounded(area, f.s(13.0), RAISED, 1.0);
                c.disc(x + f.s(14.0), f.s(y), f.s(4.0), tone.rgb());
                c.text(x + f.s(24.0), f.s(y), tag, font, WHITE);
            } else {
                c.rounded_edge(area, f.s(13.0), f.s(1.4).max(1.0), tone.rgb());
                c.text(x + f.s(11.0), f.s(y), tag, font, tone.rgb());
            }
            x += w + f.s(8.0);
        }
        y += if low { 30.0 } else { 38.0 };
    }
    // A line, unless the card is full; whether it was.
    let line = |c: &mut Canvas, y: &mut f32, text: &str, font: Font, ink: Rgb| {
        if *y + 8.0 > last {
            return false;
        }
        c.text(f.s(left), f.s(*y), text, font, ink);
        *y += LINE;
        true
    };
    // At 200% the card can have just two lines below the tags. The row
    // shows the saved value, so only this card can show the chooser cursor.
    let choosing = v.choosing.is_some() && help.options.len() > 1;
    let limit = last - 8.0 - if choosing { LINE } else { 0.0 };
    let status = help.status.as_deref().map(|s| c.wrap(s, body, room)).unwrap_or_default();
    let reserve = if status.is_empty() { 0.0 } else { 9.0 + LINE * status.len() as f32 };
    let start = y;
    for text in c.wrap(&help.text, body, room) {
        if y + reserve > limit {
            break;
        }
        line(c, &mut y, &text, body, MUTED);
    }
    if !status.is_empty() && y > start {
        y += 9.0;
    }
    for text in status {
        if y > limit {
            break;
        }
        line(c, &mut y, &text, body, WHITE);
    }
    if let Some(default) = &help.default && (!choosing || y + 9.0 <= limit) {
        y += 9.0;
        let default = c.fitted(default, body, room);
        line(c, &mut y, &default, body, WHITE);
    }
    if help.options.len() > 1 {
        if !choosing || y + 13.0 <= limit {
            y += 13.0;
            line(c, &mut y, &v.words.options, strong, WHITE);
        }
        // Count wrapped lines before the cursor so the selected choice stays visible.
        let fit = ((last - y - 8.0) / LINE + 1.0).floor().max(0.0) as usize;
        let at = v.choosing.or_else(|| help.options.iter().position(|o| o.1)).unwrap_or(0).min(help.options.len() - 1);
        let width = f.s(right - left - 24.0);
        let mut rows = Vec::new();
        let mut used = 0;
        let mut earlier_full = false;
        for n in (0..=at).rev().chain(at + 1..help.options.len()) {
            if n < at && earlier_full {
                continue;
            }
            if used >= fit {
                break;
            }
            let (option, current) = &help.options[n];
            let font = if *current { strong } else { body };
            let mut lines = c.wrap(option, font, width);
            if n < at && lines.len() > fit - used {
                earlier_full = true;
                continue;
            }
            lines.truncate(fit - used);
            used += lines.len();
            rows.push((n, *current, font, lines));
        }
        rows.sort_unstable_by_key(|row| row.0);
        for (n, current, font, lines) in rows {
            if v.choosing == Some(n) {
                let bottom = y + LINE * lines.len() as f32 - 14.0;
                c.rounded((f.s(left - 8.0), f.s(y - 13.0), f.s(right), f.s(bottom)), f.s(7.0), RAISED, 1.0);
            }
            let ink = if current { PINK } else if v.choosing == Some(n) { WHITE } else { MUTED };
            if current {
                c.disc(f.s(left + 7.0), f.s(y), f.s(4.0), PINK);
            }
            for text in lines {
                let text = c.fitted(&text, font, width);
                c.text(f.s(left + 22.0), f.s(y), &text, font, ink);
                y += LINE;
            }
        }
    }
    if v.bindings {
        y += 13.0;
        c.wrench(f.s(left + 11.0), f.s(y), f.s(22.0));
        c.text(f.s(left + 32.0), f.s(y), t("bindings.help.modified"), body, MUTED);
        y += LINE;
    }
    for note in &help.notes {
        y += 9.0;
        // Pink before a tab, plain after it.
        let (warn, plain) = note.split_once('\t').unwrap_or((note.as_str(), ""));
        for (part, ink) in [(warn, PINK), (plain, MUTED)] {
            for text in c.wrap(part, body, room) {
                if !line(c, &mut y, &text, body, ink) {
                    return;
                }
            }
        }
    }
    // What the tags are, where there is room for it at the foot of the card.
    if help.tags.len() > 1 && y + 12.0 < last {
        let font = (BODY_FACE, f.px(14.0), 400);
        let words = c.fitted(&v.words.impact, font, room);
        c.text(f.s(left), f.s(last - 4.0), &words, font, DIM);
    }
}

/// The picture of `v` for an output `w` x `h`.
fn paint(v: &View, w: u32, h: u32) -> Option<(u32, u32, Vec<[u8; 4]>)> {
    if w < 64 || h < 36 {
        return None;
    }
    let mut c = Canvas::new(w, h, v.typography)?;
    let f = Frame::new(v.size, w, h);
    if let Some(question) = &v.ask {
        paint_question(&mut c, v, &f, question, w, h);
        return Some((w, h, c.finish()));
    }
    background(c.px(), w, h, (255.0 * (1.0 - f32::from(v.see) / 100.0)).round() as u8);
    c.text(f.s(f.left), f.s(f.title), &v.title, (HEAD_FACE, f.px(24.0), 400), WHITE);
    if let Some(playtime) = &v.playtime {
        c.text_right(f.s(f.right), f.s(f.title), playtime, (BODY_FACE, f.px(17.0), 400), MUTED);
    }
    paint_tabs(&mut c, v, &f, w, h);
    paint_list(&mut c, v, &f);
    paint_help(&mut c, v, &f);

    // The foot: the buttons, the keys at the right under them, and what the menu says
    // beside the first or the second.
    let after = paint_actions(&mut c, v, &f);
    let mut right = f.s(f.right);
    for (word, key) in v.words.buttons.iter().rev() {
        let start = foot_button(&mut c, &f, right, f.s(f.foot), word, *key, v.pad);
        right = start - f.s(24.0);
    }
    if let Some(note) = &v.foot_note {
        let font = (BODY_FACE, f.px(17.0), 400);
        let (beside, under) = (f.s(f.right) - after - f.s(8.0), right - f.s(f.left));
        let long = c.width(note, font);
        let (x, mid, room) =
            if long <= beside || beside >= under { (after + f.s(8.0), f.actions, beside) } else { (f.s(f.left), f.foot, under) };
        let (note, font) = squeezed(&mut c, note, font, room);
        c.text(x, f.s(mid), &note, font, PINK);
    }
    Some((w, h, c.finish()))
}

#[cfg(test)]
fn act_on(s: &mut State, act: u32) {
    act_on_with(s, act, GameAction::run);
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn binding_buttons_select_only_visible_actions() {
        assert_eq!(binding_button(0, false, false, false, RIGHT), 0);
        assert_eq!(binding_button(0, true, false, false, RIGHT), 1);
        assert_eq!(binding_button(1, true, false, false, LEFT), 0);
        assert_eq!(binding_button(1, false, false, false, CONFIRM), 0);
        assert_eq!(binding_button(0, false, true, false, RIGHT), 0);
        assert_eq!(binding_button(0, true, true, false, RIGHT), 2);
        assert_eq!(binding_button(2, true, true, false, LEFT), 0);
        assert_eq!(binding_button(0, false, true, true, RIGHT), 1);
        assert_eq!(binding_button(1, true, true, true, RIGHT), 2);
        assert_eq!(binding_button(2, true, true, true, LEFT), 1);
    }

    #[test]
    fn grouped_binding_tab_is_separate_from_device_settings() {
        let state = State {
            path: std::path::PathBuf::new(), file: super::super::file::File::parse(""),
            opts: Vec::new(), menu: menu::Menu::default(), manager: None, live: false, applied: false,
        };
        let tabs = tabs(&state);
        let keys = tabs.iter().find(|tab| tab.name == "bindings.tab").expect("key tab");
        assert_eq!(rows(keys).len(), super::super::bindings::ROWS.len());
        assert!(keys.sections.iter().any(|s| s.title == "bindings.scene.general"));
        let controls = tabs.iter().find(|tab| tab.name == "look.tab.controls").expect("controls tab");
        assert!(controls.sections.iter().all(|s| s.items.iter().all(|i| !matches!(i, Item::Binding(_)))));
    }

    /// The state with every option at its default, its files in `dir`.
    fn state_in(dir: &std::path::Path) -> State {
        use crate::settings::{Opt, SETTINGS};
        State {
            path: dir.join("settings.ini"),
            file: super::super::file::File::parse(""),
            opts: SETTINGS
                .iter()
                .map(|def| Opt { def, wanted: None, running: None, queued: None, title: None, held: None, env: None })
                .collect(),
            menu: menu::Menu::default(),
            manager: None,
            live: false,
            applied: false,
        }
    }

    /// The row of the option or start option `key`.
    fn item(s: &State, key: &str) -> Item {
        item_of(s, key, false).unwrap_or_else(|| panic!("{key} has no row"))
    }

    #[test]
    fn new_options_keep_a_place_without_exposing_advanced_rows() {
        use larp_game::settings::{Setting, SETTINGS};
        const PICTURE: Setting = Setting { key: "future_picture", page: Page::Picture, ..SETTINGS[0] };
        const ADVANCED: Setting = Setting { key: "future_advanced", page: Page::Untested, ..SETTINGS[0] };
        let mut s = state_in(std::path::Path::new(""));
        s.opts[0].def = &PICTURE;
        s.opts[1].def = &ADVANCED;
        for advanced in [false, true] {
            let tabs = tabs_with(&s, advanced);
            let graphics = rows(tabs.iter().find(|t| t.name == "look.tab.graphics").unwrap());
            assert!(graphics.contains(&Item::Opt(0)));
            assert_eq!(graphics.contains(&Item::Opt(1)), advanced);
        }
    }

    /// The limit for the background stands right under the limit for play.
    #[test]
    fn the_background_limit_row_follows_the_frame_rate_limit() {
        let s = state_in(std::path::Path::new(""));
        let pair = ["frame_rate", "background_fps"].map(|key| item(&s, key));
        for advanced in [false, true] {
            let tabs = tabs_with(&s, advanced);
            let display = rows(tabs.iter().find(|t| t.name == "look.tab.display").unwrap());
            assert!(display.windows(2).any(|rows| rows == pair), "advanced {advanced}");
            assert_eq!(tabs.iter().flat_map(rows).filter(|x| *x == pair[1]).count(), 1);
        }
        for key in ["setting.background_fps.label", "setting.background_fps.about"] {
            assert_ne!(t(key), key, "{key} has no text");
        }
    }

    /// Nothing is lost between the tabs: every option has one row, the advanced ones only
    /// with the switch on, and the switch is in every tab that hides something.
    #[test]
    fn every_option_has_one_row() {
        let s = state_in(std::path::Path::new(""));
        let all: Vec<Item> = tabs_with(&s, true).iter().flat_map(rows).collect();
        let basic: Vec<Item> = tabs_with(&s, false).iter().flat_map(rows).collect();
        for (i, opt) in s.opts.iter().enumerate() {
            assert_eq!(all.iter().filter(|&&x| x == Item::Opt(i)).count(), 1, "{}", opt.def.key);
        }
        for (i, start) in super::super::extra::STARTS.iter().enumerate() {
            let count = all.iter().filter(|&&x| x == Item::Start(i)).count();
            assert_eq!(count, usize::from(extra_item(start.key, crate::nativekbm::on()).is_some()), "{}", start.key);
        }
        for key in ["global_illumination_quality", "texture_detail", "draw_scale", "*reset_all", "*export", "*import"] {
            assert!(basic.contains(&item(&s, key)), "{key}");
        }
        assert!(!basic.contains(&item(&s, "tessellation")));
        for (tab, sections) in LAYOUT {
            for (section, _, keys) in *sections {
                assert_ne!(t(section), *section, "{tab}: {section} has no text");
                for key in *keys {
                    assert!(item_of(&s, key, false).is_some(), "{tab}: {key} is no row");
                }
            }
            let hides = sections.iter().any(|(_, level, _)| *level == Advanced);
            let shown = tabs_with(&s, false);
            let shown = shown.iter().find(|t| t.name == *tab).expect("the tab");
            assert_eq!(rows(shown).contains(&Item::Advanced), hides, "{tab}");
        }
    }

    /// The default is one of the values, not one more beside them, and picking it leaves
    /// the option out of the file.
    #[test]
    fn a_default_is_shown_as_the_value_it_is() {
        let dir = std::env::temp_dir().join(format!("larp-look-default-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = state_in(&dir);
        let Item::Opt(o) = item(&s, "vignette") else { panic!("an option") };
        assert_eq!(picks(&s.opts[o]).len(), 2);
        for i in 0..s.opts.len() {
            let opt = &s.opts[i];
            for (at, pick) in picks(opt).into_iter().enumerate() {
                assert_eq!(place_of(opt, pick), at, "{}", opt.def.key);
                assert!(!pick_name(opt, pick).is_empty(), "{}", opt.def.key);
            }
        }
        let vignette = item(&s, "vignette");
        let default = default_place(&s, &vignette).unwrap();
        assert!(!is_changed(&s, &vignette));
        set_to(&mut s, vignette, 1 - default);
        assert!(s.opts[o].wanted.is_some() && is_changed(&s, &vignette));
        set_to(&mut s, vignette, default);
        assert!(s.opts[o].wanted.is_none() && !is_changed(&s, &vignette));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The preset for strong cards has its row right after the one for speed, in the Graphics
    /// tab without the advanced rows.
    #[test]
    fn the_two_presets_are_side_by_side_in_the_graphics_tab() {
        let s = state_in(std::path::Path::new(""));
        let presets = ["+graphics_preset", "+high_end_preset"].map(|key| item(&s, key));
        for advanced in [false, true] {
            let all = tabs_with(&s, advanced);
            let graphics = rows(all.iter().find(|t| t.name == "look.tab.graphics").unwrap());
            assert!(graphics.windows(2).any(|pair| pair == presets), "advanced {advanced}");
            assert_eq!(all.iter().flat_map(rows).filter(|row| presets.contains(row)).count(), 2);
        }
    }

    /// Each preset is a button: a press applies it, the next press gives the player's own
    /// values back, and left, right or the reset of the row change nothing.
    #[test]
    fn a_preset_is_a_button_that_applies_and_undoes() {
        let dir = std::env::temp_dir().join(format!("larp-look-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = state_in(&dir);
        // As in the presets' own tests: every option waits for a start, so none reaches the layer.
        for opt in &mut s.opts {
            let waits = larp_game::settings::Setting { when: larp_game::settings::When::Start("at the next start"), ..*opt.def };
            opt.def = Box::leak(Box::new(waits));
        }
        let all = tabs(&s);
        s.menu.look.row = vec![0; all.len()];
        for (key, applied) in [("+graphics_preset", "look.preset.performance.applied"), ("+high_end_preset", "look.preset.high_end.applied")] {
            let row = item(&s, key);
            let tab = all.iter().position(|t| rows(t).contains(&row)).unwrap_or_else(|| panic!("{key} has no row"));
            s.menu.look.tab = tab;
            s.menu.look.row[tab] = rows(&all[tab]).iter().position(|i| *i == row).unwrap();
            let shown = |s: &State| row_of(s, row, &[]);
            assert!(matches!(shown(&s).control, Control::Button), "{key}");
            assert_eq!(default_place(&s, &row), None, "{key}: nothing to set back");
            for other in [LEFT, RIGHT, RESET] {
                act_on(&mut s, other);
                assert_eq!(shown(&s).value, t("look.preset.performance.apply"), "{key}");
            }
            act_on(&mut s, CONFIRM);
            assert_eq!(s.menu.note.as_deref(), Some(t(applied)), "{key}");
            assert_eq!(shown(&s).value, t("look.preset.performance.restore"), "{key}");
            assert!(s.menu.look.choosing.is_none(), "{key}: no list of values");
            act_on(&mut s, CONFIRM);
            assert_eq!(s.menu.note.as_deref(), Some(t("look.preset.performance.restored")), "{key}");
            assert_eq!(shown(&s).value, t("look.preset.performance.apply"), "{key}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The arrows stop at the ends of a scale; a number typed goes to the nearest value.
    #[test]
    fn a_scale_ends_at_its_ends_and_takes_a_number() {
        let dir = std::env::temp_dir().join(format!("larp-look-scale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = state_in(&dir);
        let all = tabs(&s);
        let tab = all.iter().position(|t| t.name == "look.tab.config").unwrap();
        s.menu.look.tab = tab;
        s.menu.look.row = vec![0; all.len()];
        s.menu.look.row[tab] = rows(&all[tab]).iter().position(|i| *i == Item::Text).unwrap();
        assert!(matches!(control_of(&s, &Item::Text), Control::Slider { .. }));
        for _ in 0..60 {
            act_on(&mut s, RIGHT);
        }
        assert_eq!(size(&s), 200);
        for _ in 0..60 {
            act_on(&mut s, LEFT);
        }
        assert_eq!(size(&s), 50);
        assert!(typed(&mut s, b"132"), "digits start a number");
        assert!(typing(&s));
        act_on(&mut s, CONFIRM);
        assert_eq!((size(&s), typing(&s)), (130, false));
        // Back leaves the number and keeps the value.
        assert!(typed(&mut s, b"9"));
        assert!(typed(&mut s, &[0x08, b'7', b'0']));
        act_on(&mut s, BACK);
        assert_eq!((size(&s), typing(&s)), (130, false));
        act_on(&mut s, RESET);
        assert_eq!(size(&s), SIZE_DEFAULT);
        assert_eq!((size_in("large"), size_in("83%"), size_in("0"), size_in("x")), (Some(125), Some(85), Some(50), None));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The reset of everything copies the files first and leaves the console and languages.
    #[test]
    fn the_reset_of_everything_keeps_a_copy_and_the_languages() {
        with_controls(b"sensitivity = 2\r\njump = E\r\n", |s, path| {
            let full = state_in(path.parent().unwrap());
            s.opts = full.opts;
            s.path = full.path;
            for (key, to) in [("vignette", 0), ("tessellation", 0), ("language", 2)] {
                let item = item(s, key);
                let to = if place_of(&s.opts[match item { Item::Opt(o) => o, _ => unreachable!() }], None) == to { to + 1 } else { to };
                set_to(s, item, to);
                assert!(is_changed(s, &item), "{key}");
            }
            set_size(s, 80);
            let before = std::fs::read_to_string(&s.path).expect("saved");
            let note = set_all_back(s);
            assert!(note.contains("settings.before-reset.ini"), "{note}");
            assert_eq!(std::fs::read_to_string(s.path.with_file_name("settings.before-reset.ini")).unwrap(), before);
            assert!(std::fs::read_to_string(path.with_file_name("controls.before-reset.ini")).unwrap().contains("sensitivity = 2"));
            for key in ["vignette", "tessellation"] {
                assert!(!is_changed(s, &item(s, key)), "{key}");
            }
            assert!(is_changed(s, &item(s, "language")));
            assert_eq!((size(s), mouse::look_sensitivity()), (SIZE_DEFAULT, 1.0));
            assert!(std::fs::read_to_string(path).unwrap().contains("jump = E"), "the keys stay");
            // The next reset copies the files beside the first copies, not over them.
            let first = ["settings", "menu_style", "controls"].map(|f| s.path.with_file_name(format!("{f}.before-reset.ini")));
            let read = || first.clone().map(|f| std::fs::read_to_string(f).unwrap());
            let (kept, defaults) = (read(), std::fs::read_to_string(&s.path).unwrap());
            for name in ["settings.before-reset-2.ini", "settings.before-reset-3.ini"] {
                let note = set_all_back(s);
                assert!(note.contains(name), "{note}");
                assert_eq!(std::fs::read_to_string(s.path.with_file_name(name)).unwrap(), defaults);
                assert_eq!(read(), kept);
            }
        });
    }

    /// Put the cursor on the requested row.
    pub(in crate::settings) fn go_to(s: &mut State, it: Item) {
        let all = tabs(s);
        let (tab, row) = all.iter().enumerate().find_map(|(i, tab)| Some((i, rows(tab).iter().position(|x| *x == it)?))).expect("a row of it");
        s.menu.look.row.resize(all.len(), 0);
        (s.menu.look.tab, s.menu.look.row[tab], s.menu.look.foot) = (tab, row, None);
    }

    /// Runs `f` on a state with all options, its files in a folder of its own.
    fn with_files(f: impl FnOnce(&mut State, &dyn Fn(&str) -> String)) {
        with_controls(b"sensitivity = 2\r\njump = E\r\n", |s, path| {
            let dir = path.parent().unwrap().to_owned();
            let full = state_in(&dir);
            s.opts = full.opts;
            s.path = full.path;
            s.menu.open = true;
            menu::set_value(s, "advanced", Some("1"));
            f(s, &|name| std::fs::read_to_string(dir.join(name)).unwrap_or_default());
        });
    }

    fn start_item(key: &str) -> Item {
        Item::Start(super::super::extra::start(key).expect("a start option"))
    }

    /// Two values of an option that are not the one it has.
    fn others(s: &State, it: &Item) -> (usize, usize) {
        let (n, now) = values_of(s, it).unwrap();
        ((now + 1) % n, (now + 2) % n)
    }

    #[test]
    fn changes_wait_for_apply_and_are_then_saved_once() {
        with_files(|s, file| {
            let files = || (file("settings.ini"), file("menu_style.ini"), file("controls.ini"));
            let before = files();
            let tess = item(s, "tessellation");
            let sens = start_item("sensitivity");
            for it in [tess, Item::Text, sens] {
                go_to(s, it);
                act_on(s, RIGHT);
                assert!(waits(s, &it), "{it:?}");
            }
            assert_eq!(draft::count(s), 3);
            assert_eq!(size(s), 105, "shown at once");
            assert_eq!(sensitivity_text(s), "2.05");
            assert_eq!(mouse::look_sensitivity(), 2.0);
            assert_eq!(files(), before, "and written nowhere");
            let v = view(s);
            assert!(v.foot[FOOT_APPLY].word.contains('3') && v.foot[FOOT_DISCARD].on);
            act_on(s, APPLY);
            assert_eq!(draft::count(s), 0);
            assert!(file("settings.ini").contains("tessellation"));
            assert!(file("menu_style.ini").contains("text = 105"));
            assert!(file("controls.ini").contains("2.05") && file("controls.ini").contains("jump = E"));
            assert_eq!(mouse::look_sensitivity(), 2.05);
            s.menu.look.ask = None;
            let applied = files();
            act_on(s, APPLY);
            assert_eq!(s.menu.note.as_deref(), Some(t("look.apply.none")));
            assert_eq!(files(), applied, "a second press writes nothing");
        });
    }

    #[test]
    fn only_apply_changes_the_running_frame_generation_request() {
        with_files(|s, file| {
            for (key, to) in [("frame_generation", 0), ("frame_generator", 2)] {
                let Item::Opt(o) = item(s, key) else { unreachable!() };
                menu::change(s, o, Some(1));
                let before = file("settings.ini");
                draft::edit(s, |s| menu::change(s, o, Some(to)));
                assert_eq!(s.opts[o].wanted, Some(to), "{key}");
                assert_eq!(s.opts[o].running, Some(1), "{key}");
                assert_eq!(draft::discard(s), 1);
                assert_eq!(s.opts[o].wanted, Some(1));
                assert_eq!(file("settings.ini"), before);

                draft::edit(s, |s| menu::change(s, o, Some(to)));
                assert_eq!(draft::apply(s).unwrap(), 1);
                assert_eq!(s.opts[o].running, Some(to));
                assert_ne!(file("settings.ini"), before);
            }
        });
    }

    #[test]
    fn a_change_taken_back_by_hand_does_not_wait() {
        with_files(|s, _| {
            for it in [item(s, "tessellation"), Item::Text, start_item("sensitivity"), Item::See, start_item("perf_overlay")] {
                go_to(s, it);
                act_on(s, RIGHT);
                assert_eq!(draft::count(s), 1, "{it:?}");
                act_on(s, LEFT);
                assert_eq!(draft::count(s), 0, "{it:?}");
            }
        });
    }

    #[test]
    fn discard_restores_the_gradient_link_after_previewing_vignette() {
        with_files(|s, file| {
            let Item::Opt(v) = item(s, "vignette") else { unreachable!() };
            let Item::Opt(g) = item(s, "screen_gradient") else { unreachable!() };
            menu::change(s, v, Some(1));
            let before = file("settings.ini");
            for undo_vignette in [true, false] {
                draft::set_opt(s, v, Some(0));
                assert_eq!(s.opts[g].wanted, Some(0));
                draft::set_opt(s, g, Some(1));
                if undo_vignette {
                    draft::set_opt(s, v, Some(1));
                }
                draft::discard(s);
                assert_eq!((s.opts[v].wanted, s.opts[g].wanted), (Some(1), Some(1)));
                assert_eq!(file("settings.ini"), before);
            }
        });
    }

    #[test]
    fn discard_puts_everything_back() {
        with_files(|s, file| {
            let tess = item(s, "tessellation");
            let now = |s: &State| (s.opts.iter().map(|o| o.wanted).collect::<Vec<_>>(), size(s), sensitivity_text(s), menu::see(s));
            let (before, on_disk) = (now(s), file("settings.ini"));
            for it in [tess, item(s, "vignette"), Item::Text, Item::See, start_item("sensitivity")] {
                let (to, _) = others(s, &it);
                draft::edit(s, |s| set_to(s, it, to));
            }
            assert_ne!(now(s), before);
            act_on(s, DISCARD);
            assert_eq!(s.menu.look.ask, Some(Ask::Discard));
            act_on(s, BACK);
            assert_ne!(now(s), before, "kept when not confirmed");
            act_on(s, DISCARD);
            act_on(s, CONFIRM);
            assert_eq!((now(s), draft::count(s)), (before, 0));
            assert_eq!(file("settings.ini"), on_disk);
        });
    }

    #[test]
    fn closing_asks_about_what_waits() {
        with_files(|s, file| {
            go_to(s, Item::Text);
            act_on(s, RIGHT);
            act_on(s, BACK);
            assert_eq!((s.menu.look.ask, s.menu.open), (Some(Ask::Unsaved(After::Close)), true));
            assert_eq!(view(s).ask.unwrap().answers.len(), 3);
            act_on(s, BACK);
            assert_eq!((s.menu.look.ask, s.menu.open, size(s)), (None, true, 105), "goes on");
            act_on(s, BACK);
            act_on(s, RESET);
            assert_eq!((s.menu.open, size(s)), (false, 100), "discarded and closed");
            assert!(!file("menu_style.ini").contains("text"));
            s.menu.open = true;
            go_to(s, Item::Text);
            act_on(s, RIGHT);
            act_on(s, BACK);
            act_on(s, CONFIRM);
            assert_eq!((s.menu.open, size(s)), (false, 105), "applied and closed");
            assert!(file("menu_style.ini").contains("text = 105"));
        });
    }

    #[test]
    fn what_needs_a_restart_asks_for_it_once_applied() {
        with_files(|s, _| {
            let it = start_item("dlss_preset");
            let Item::Start(i) = it else { unreachable!() };
            if super::super::extra::fixed(i) {
                return;
            }
            draft::edit(s, |s| set_to(s, it, 3));
            act_on(s, APPLY);
            assert_eq!(s.menu.look.ask, Some(Ask::Restart(None)));
            act_on(s, BACK);
            assert!(s.menu.open, "later");
            draft::edit(s, |s| set_to(s, it, 0));
            act_on(s, BACK);
            act_on(s, CONFIRM);
            assert_eq!((s.menu.look.ask, s.menu.open), (Some(Ask::Restart(Some(After::Close))), true));
            act_on(s, BACK);
            assert!(!s.menu.open);
        });
    }

    #[test]
    fn restart_question_requires_a_plain_confirm() {
        let _held = super::super::test_globals();
        let mut s = state_in(std::path::Path::new(""));
        s.menu.look.ask = Some(Ask::Restart(None));
        for direction in [LEFT, RIGHT] {
            act_on_with(&mut s, CONFIRM | direction, |_| panic!("mixed restart"));
            assert_eq!(s.menu.look.ask, Some(Ask::Restart(None)));
        }
        let mut ran = None;
        act_on_with(&mut s, CONFIRM, |action| {
            ran = Some(action);
            true
        });
        assert_eq!(ran, Some(GameAction::Restart));
        assert_eq!(s.menu.look.ask, None);
    }

    /// The press that made the player apply goes on after the question of the restart.
    #[test]
    fn a_press_that_applied_first_still_asks_for_the_restart() {
        with_files(|s, _| {
            let it = start_item("dlss_preset");
            let Item::Start(i) = it else { unreachable!() };
            if super::super::extra::fixed(i) {
                return;
            }
            draft::edit(s, |s| set_to(s, it, 3));
            go_to(s, Item::ResetAll);
            act_on(s, CONFIRM);
            act_on(s, CONFIRM);
            assert_eq!((s.menu.look.ask, draft::count(s)), (Some(Ask::Restart(Some(After::Press))), 0));
            act_on(s, BACK);
            assert_eq!(s.menu.look.ask, Some(Ask::Reset(Reset::Everything)), "the press goes on");
            act_on(s, BACK);
            for (row, to, again) in [(Item::Quit, 0, "look.quit.again"), (Item::Restart, 3, "look.restart.again")] {
                draft::edit(s, |s| set_to(s, it, to));
                go_to(s, row);
                act_on(s, CONFIRM);
                act_on(s, CONFIRM);
                assert_eq!(s.menu.look.ask, Some(Ask::Restart(Some(After::Press))));
                assert!(!draft::take_restart(s), "asked once");
                act_on(s, BACK);
                assert_eq!((s.menu.look.ask, s.menu.note.as_deref()), (None, Some(t(again))));
            }
        });
    }

    /// An Apply that failed halfway: the restart that the saved half needs is
    /// asked for once the rest is applied or discarded.
    #[cfg(windows)]
    #[test]
    fn a_restart_is_still_asked_for_after_an_apply_that_failed_halfway() {
        use std::os::windows::fs::OpenOptionsExt;
        with_files(|s, file| {
            let (it, sens) = (start_item("dlss_preset"), start_item("sensitivity"));
            let Item::Start(i) = it else { unreachable!() };
            if super::super::extra::fixed(i) {
                return;
            }
            let hold = || std::fs::OpenOptions::new().read(true).share_mode(1).open(mouse::controls_path()).unwrap();
            for (to, discard) in [(3, false), (0, true)] {
                draft::edit(s, |s| set_to(s, it, to));
                go_to(s, sens);
                act_on(s, RIGHT);
                go_to(s, Item::Export);
                act_on(s, CONFIRM);
                assert_eq!(s.menu.look.ask, Some(Ask::Unsaved(After::Press)));
                let held = hold();
                act_on(s, CONFIRM);
                assert_eq!((s.menu.look.ask, draft::count(s)), (None, 1), "the sensitivity still waits");
                assert!(s.menu.note.as_deref().is_some_and(|note| note.contains("controls.ini")));
                assert_eq!(file("menu_style.ini").contains("dlss_preset"), to != 0, "the other is saved");
                drop(held);
                act_on(s, if discard { DISCARD } else { APPLY });
                if discard {
                    act_on(s, CONFIRM);
                }
                assert_eq!((s.menu.look.ask, draft::count(s)), (Some(Ask::Restart(None)), 0));
                act_on(s, BACK);
                assert_eq!(s.menu.look.ask, None);
                assert!(!draft::take_restart(s), "asked once");
            }
        });
    }

    /// Alt+Enter switches the window at once: what it says no longer waits, and Discard leaves it.
    #[test]
    fn alt_enter_settles_a_display_mode_that_waits() {
        with_files(|s, file| {
            let it = start_item("display_mode");
            let Item::Start(i) = it else { unreachable!() };
            if super::super::extra::fixed(i) {
                return;
            }
            let place = |mode: &str| super::super::extra::STARTS[i].values.iter().position(|(v, _)| *v == mode).unwrap();
            for (mode, borderless) in [("borderless", true), ("windowed", false)] {
                draft::edit(s, |s| set_to(s, it, place(mode)));
                assert!(waits(s, &it), "{mode}");
                super::super::extra::alt_enter_switched(s, borderless);
                assert_eq!(draft::count(s), 0, "{mode}");
                draft::discard(s);
                assert_eq!(super::super::extra::current(s, i), place(mode));
                assert_eq!(file("menu_style.ini").contains("display_mode = borderless"), borderless);
            }
        });
    }

    /// A control that could not be saved still waits, and once discarded no later save writes it.
    #[cfg(windows)]
    #[test]
    fn discard_takes_back_a_control_that_could_not_be_saved() {
        use std::os::windows::fs::OpenOptionsExt;
        with_files(|s, file| {
            let (sens, invert) = (start_item("sensitivity"), start_item("invert_y"));
            go_to(s, sens);
            act_on(s, RIGHT);
            let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(mouse::controls_path()).unwrap();
            act_on(s, APPLY);
            assert!(waits(s, &sens) && s.menu.look.ask.is_none());
            assert_eq!(mouse::look_sensitivity(), 2.0, "not used while it is not saved");
            drop(held);
            draft::discard(s);
            assert_eq!((draft::count(s), sensitivity_text(s).as_str()), (0, "2"));
            let (to, _) = others(s, &invert);
            draft::edit(s, |s| set_to(s, invert, to));
            act_on(s, APPLY);
            assert_eq!(draft::count(s), 0);
            assert!(file("controls.ini").contains("sensitivity = 2\r\n"), "{}", file("controls.ini"));
            assert!(file("controls.ini").contains("invert_y = "));
        });
    }

    #[test]
    fn rows_that_use_the_files_ask_first() {
        with_files(|s, _| {
            draft::edit(s, |s| set_size(s, 80));
            let presets = ["graphics_preset", "high_end_preset"].map(start_item);
            for it in [Item::Export, Item::Import, Item::Recommend, Item::ResetAll, Item::Restart, Item::Quit, Item::Style].into_iter().chain(presets) {
                go_to(s, it);
                act_on(s, CONFIRM);
                assert_eq!(s.menu.look.ask, Some(Ask::Unsaved(After::Press)), "{it:?}");
                act_on(s, BACK);
            }
            go_to(s, Item::Quit);
            act_on(s, CONFIRM);
            act_on(s, RESET);
            assert_eq!((size(s), s.menu.note.as_deref()), (100, Some(t("look.quit.again"))), "the press goes on, still asking");
        });
    }

    #[test]
    fn the_reset_of_a_tab_waits_too() {
        with_files(|s, file| {
            let tess = item(s, "tessellation");
            let (to, _) = others(s, &tess);
            set_to(s, tess, to);
            let on_disk = file("settings.ini");
            menu::set_value(s, "advanced", Some("1"));
            go_to(s, tess);
            act_on(s, RESET_ALL);
            act_on(s, CONFIRM);
            assert!(!is_changed(s, &tess) && waits(s, &tess));
            assert_eq!(file("settings.ini"), on_disk);
            draft::discard(s);
            assert!(is_changed(s, &tess));
        });
    }

    /// What is saved while changes wait is saved without them.
    #[test]
    fn a_save_meanwhile_does_not_write_what_waits() {
        with_files(|s, file| {
            let (tess, vignette) = (item(s, "tessellation"), item(s, "vignette"));
            let ((a, _), (b, _)) = (others(s, &tess), others(s, &vignette));
            draft::edit(s, |s| {
                set_size(s, 80);
                set_to(s, tess, a);
            });
            menu::set_value(s, "advanced", Some("1"));
            set_to(s, vignette, b);
            assert!(file("menu_style.ini").contains("advanced = 1") && !file("menu_style.ini").contains("text"));
            assert!(!file("settings.ini").contains("tessellation"), "{}", file("settings.ini"));
            assert_eq!(draft::count(s), 2);
        });
    }

    #[test]
    fn the_buttons_at_the_foot_are_past_both_ends_of_every_tab() {
        with_files(|s, _| {
            for tab in 0..tabs(s).len() {
                s.menu.look.tab = tab;
                s.menu.look.row = vec![0; tabs(s).len()];
                act_on(s, UP);
                assert_eq!(s.menu.look.foot, Some(FOOT_APPLY), "{tab}");
                act_on(s, RIGHT);
                act_on(s, RIGHT);
                assert_eq!(s.menu.look.foot, Some(FOOT_RESET));
                act_on(s, UP);
                let last = rows(&tabs(s)[tab]).len() - 1;
                assert_eq!((s.menu.look.foot, s.menu.look.row[tab]), (None, last));
                act_on(s, DOWN);
                assert_eq!(s.menu.look.foot, Some(FOOT_APPLY));
                act_on(s, DOWN);
                assert_eq!((s.menu.look.foot, s.menu.look.row[tab]), (None, 0));
            }
        });
    }

    #[test]
    fn resolution_can_pin_the_current_output_size() {
        let mut s = state_in(std::path::Path::new(""));
        let row = item(&s, "resolution");
        let Item::Opt(o) = row else { unreachable!() };
        let opt = &mut s.opts[o];
        let i = opt.def.choices.iter().position(|c| c.text == "1920x1080").unwrap();
        opt.title = Some(opt.def.choices[i].value);
        assert_eq!(picks(opt)[0], None);
        assert_eq!(picks(opt)[i + 1], Some(i));
        assert_ne!(pick_name(opt, None), pick_name(opt, Some(i)));
        opt.wanted = Some(i);
        assert!(is_changed(&s, &row));
    }

    #[cfg(windows)]
    #[test]
    fn tab_reset_retries_a_failed_write() {
        use std::os::windows::fs::OpenOptionsExt;
        with_controls(b"", |s, path| {
            *s = state_in(path.parent().unwrap());
            menu::set_value(s, "advanced", Some("1"));
            for (row, name) in [(item(s, "resolution"), "settings.ini"), (item(s, "+dlss_preset"), "menu_style.ini")] {
                let to = usize::from(default_place(s, &row) == Some(0));
                set_to(s, row, to);
                assert!(is_changed(s, &row));
                s.menu.look.tab = tabs(s).iter().position(|t| rows(t).contains(&row)).unwrap();
                let file = path.with_file_name(name);
                let before = std::fs::read(&file).unwrap();
                let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
                s.menu.look.ask = Some(Ask::Reset(Reset::Tab));
                act_on(s, CONFIRM);
                assert!(waits(s, &row));
                assert_eq!(std::fs::read(&file).unwrap(), before);
                assert_eq!(apply_waiting(s), None);
                assert!(waits(s, &row));
                assert!(s.menu.note.as_deref().is_some_and(|note| note.contains(name)));
                assert_eq!(std::fs::read(&file).unwrap(), before);
                drop(held);
                assert!(apply_waiting(s).is_some());
                assert!(!waits(s, &row));
                assert!(!is_changed(s, &row));
                assert_ne!(std::fs::read(&file).unwrap(), before);
                assert!(!s.menu.note.as_deref().is_some_and(|note| note.contains(name)));
            }
        });
    }

    /// A file that cannot be written is named, and the next reset tries again.
    #[cfg(windows)]
    #[test]
    fn the_reset_of_everything_names_the_files_it_could_not_write() {
        use std::os::windows::fs::OpenOptionsExt;
        with_controls(b"sensitivity = 2\r\n", |s, path| {
            let full = state_in(path.parent().unwrap());
            s.opts = full.opts;
            s.path = full.path;
            let tess = item(s, "tessellation");
            let to = usize::from(place_of(&s.opts[match tess { Item::Opt(o) => o, _ => unreachable!() }], None) == 0);
            set_to(s, tess, to);
            set_size(s, 80);
            let files = [s.path.clone(), s.path.with_file_name("menu_style.ini"), path.to_owned()];
            let read = || files.clone().map(|f| std::fs::read_to_string(f).expect("saved"));
            for (i, file) in files.iter().enumerate() {
                let before = read();
                let name = file.file_name().unwrap().to_str().unwrap();
                // Others may read it, as the copy does, but not replace it.
                let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(file).unwrap();
                for again in [false, true] {
                    let note = set_all_back(s);
                    assert!(note.contains(&format!("{name} (")) && note.contains("before-reset"), "{again} {note}");
                    assert_eq!(note.matches(".ini (").count(), 1, "only that one: {note}");
                    assert_eq!(read()[i], before[i], "{name}");
                }
                drop(held);
                let note = set_all_back(s);
                // Three resets for each file, and the first one's copy still has the old values.
                let copy = |n: usize| if n == 1 { "settings.before-reset.ini".to_owned() } else { format!("settings.before-reset-{n}.ini") };
                assert_eq!(note, larp_core::i18n::format("look.reset_all.done", &[&copy(3 * i + 3)]));
                assert_eq!(std::fs::read_to_string(s.path.with_file_name(copy(3 * i + 1))).unwrap(), before[0]);
                assert_ne!(read()[i], before[i], "{name}");
                // The next file starts from the same.
                set_to(s, tess, to);
                set_size(s, 80);
                mouse::set_sensitivity(2.0).unwrap();
            }
        });
    }

    /// Which console it is stays, whatever is set back: the other defaults follow it.
    #[test]
    fn no_reset_changes_the_console() {
        if menu::console_fixed() {
            return;
        }
        with_controls(b"sensitivity = 2\r\n", |s, path| {
            let full = state_in(path.parent().unwrap());
            s.opts = full.opts;
            s.path = full.path;
            menu::set_value(s, "console", Some("series-s"));
            menu::set_value(s, "advanced", Some("1"));
            let tess = item(s, "tessellation");
            let to = usize::from(place_of(&s.opts[match tess { Item::Opt(o) => o, _ => unreachable!() }], None) == 0);
            let tab = tabs(s).iter().position(|t| rows(t).contains(&Item::Console)).unwrap();
            for reset in [Reset::Tab, Reset::Everything] {
                set_to(s, tess, to);
                s.menu.look.tab = tab;
                s.menu.look.ask = Some(Ask::Reset(reset));
                act_on(s, CONFIRM);
                assert_eq!(s.menu.look.ask, None);
                draft::apply(s).unwrap();
                assert!(!is_changed(s, &tess) && menu::series_s(s));
                assert!(std::fs::read_to_string(s.path.with_file_name("menu_style.ini")).unwrap().contains("console = series-s"));
            }
        });
    }

    /// What `controls.ini` could not take is not used either, and no later save writes it.
    #[cfg(windows)]
    #[test]
    fn a_control_that_could_not_be_saved_is_not_changed() {
        use std::os::windows::fs::OpenOptionsExt;
        with_controls(b"sensitivity = 2\r\ninvert_y = 0\r\n", |_, path| {
            let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap();
            assert!(mouse::set_sensitivity(3.0).is_err());
            assert_eq!(mouse::look_sensitivity(), 2.0);
            drop(held);
            mouse::set_invert_y(true).unwrap();
            let text = std::fs::read_to_string(path).unwrap();
            assert!(mouse::look_invert_y() && text.contains("sensitivity = 2") && text.contains("invert_y = 1"), "{text}");
            assert_eq!(mouse::look_sensitivity(), 2.0);
        });
    }

    /// A state for the tests of the whole input path, with the menu closed.
    pub(in crate::settings) fn state_for_input(dir: &std::path::Path) -> State {
        state_in(dir)
    }

    /// What such a test looks at: the tab, the row in it, the menu's size and what is asked.
    pub(in crate::settings) fn seen(s: &State) -> (usize, usize, u16, bool) {
        let place = &s.menu.look;
        (place.tab, place.row.get(place.tab).copied().unwrap_or(0), size(s), place.ask.is_some())
    }

    /// The tab and the row of the menu's size.
    pub(in crate::settings) fn size_row(s: &State) -> (usize, usize) {
        let all = tabs(s);
        let tab = all.iter().position(|t| t.name == "look.tab.config").unwrap();
        (tab, rows(&all[tab]).iter().position(|i| *i == Item::Text).unwrap())
    }

    /// The two columns, or one under the other, are inside the picture at every size.
    #[test]
    fn the_frame_fits_every_output_and_size() {
        for (w, h) in [(640, 360), (1280, 720), (1920, 1080), (2560, 1440), (3840, 2160), (3440, 1440), (1024, 768), (1080, 1920)] {
            for size in SIZES {
                let f = Frame::new(size, w, h);
                let (wide, high) = (w as f32 / f.k, h as f32 / f.k);
                let (x0, y0, x1, y1) = f.help;
                assert!(f.left > 0.0 && f.right < wide && x1 <= f.right + 0.1 && f.list_right <= f.right, "{w}x{h} {size}: {f:?}");
                assert!(x0 >= f.left && y1 < high && f.foot < high, "{w}x{h} {size}: {f:?}");
                assert!(x0 >= f.list_right || y0 >= f.list_bottom, "{w}x{h} {size}: {f:?}");
                assert!(f.list_height() >= ROW_H, "{w}x{h} {size}: {f:?}");
            }
        }
    }

    #[test]
    fn the_upscaler_mode_size_is_the_one_the_upscaler_gets() {
        use larp_gpu::dlss::{DITTO, DLSS, FSR, XESS};
        let third = 1.0 / 3.0;
        assert_eq!(upscaler_size((1920, 1080), third, DLSS), (640, 360));
        assert_eq!(upscaler_size((3440, 1440), third, DLSS), (1147, 480));
        assert_eq!(upscaler_size((1922, 1082), third, DLSS), (641, 361));
        assert_eq!(upscaler_size((1, 1), third, DLSS), (1, 1));
        assert_eq!(upscaler_size((1920, 1080), third, FSR), (640, 368));
        assert_eq!(upscaler_size((1920, 1080), third, DITTO), (640, 368));
        assert_eq!(upscaler_size((12289, 6144), third, DLSS), (4096, 2048));

        // A 1920x1080 output at native: every line of the output, not the
        // 16-line multiple past it (1088) or below it (1072).
        assert_eq!(upscaler_size((1920, 1080), 1.0, DLSS), (1920, 1080));
        assert_eq!(upscaler_size((1920, 1080), 0.5, DLSS), (960, 544));
        assert_eq!(upscaler_size((1920, 1080), 2.0 / 3.0, DLSS), (1280, 720));
        // Past the lighting's 4096 pixels a side the scale is held, as the
        // render size holds it.
        assert_eq!(upscaler_size((5120, 1440), 1.0, DLSS), (4096, 1152));
        assert_eq!(upscaler_size((3840, 2160), 1.0, DLSS), (3840, 2160));
        assert_eq!(upscaler_size((2560, 1440), third, FSR), (848, 480));
        assert_eq!(upscaler_size((2560, 1440), third, XESS), (864, 480));
        assert_eq!(upscaler_size((1920, 1080), 0.5, XESS), (960, 544));
        assert_eq!(upscaler_size((5120, 1440), 1.0, XESS), (4096, 1152));
    }

    // The input store initializes once per process. Run the named test again
    // with its own controls file and known environment defaults.
    pub(in crate::settings) fn with_controls(ini: &[u8], check: impl FnOnce(&mut State, &std::path::Path)) {
        const CHILD: &str = "LARP_TEST_F10_CONTROLS_CHILD";
        let thread = std::thread::current();
        let test = thread.name().expect("named test");
        let name = test.rsplit("::").next().unwrap();
        let scratch = |pid| std::env::temp_dir().join(format!("larp-{name}-{pid}"));
        if std::env::var_os(CHILD).is_none() {
            let dir = scratch(std::process::id());
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("controls.ini");
            std::fs::write(&path, ini).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, std::process::id().to_string())
                .env("LARP_CONTROLS_INI", &path)
                .env("LARP_MOUSE_SENS", "0.75")
                .env("LARP_MOUSE_INVERT_Y", "1")
                .env("LARP_WHEEL_SCROLL_INVERT", "1")
                .env("LARP_VEHICLE_AUTO_CENTER", "0")
                .output().unwrap();
            let _ = std::fs::remove_dir_all(dir);
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        let parent: u32 = std::env::var(CHILD).unwrap().parse().unwrap();
        let path = scratch(parent).join("controls.ini");
        assert_eq!(mouse::controls_path(), path);
        let mut s = State {
            path: path.with_extension("settings.ini"),
            file: super::super::file::File::parse(""),
            opts: Vec::new(), menu: menu::Menu::default(), manager: None, live: false, applied: false,
        };
        check(&mut s, &path);
    }

    #[test]
    fn f10_controls_survive_a_key_rebind() {
        use super::super::extra::{STARTS, selection, start};
        let untouched = "; Caméra\r\nfocus = F\r\n";
        let ini = format!("{untouched}profile = custom\r\njump = E\r\nsensitivity = 1.48\r\ninvert_y = off\r\nwheel_invert = off\r\nvehicle_auto_center = on\r\n");
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(ini.encode_utf16().flat_map(u16::to_le_bytes));
        with_controls(&bytes, |s, path| {
            let sens = start("sensitivity").unwrap();
            let before = selection(s, sens);
            assert_eq!(before.custom.as_deref(), Some("1.48"));
            assert_eq!(STARTS[sens].values[before.index].0, "1.5");
            assert!(!before.selected(before.index));
            set_to(s, Item::Start(sens), before.index);
            assert_eq!(mouse::look_sensitivity(), 1.5);
            assert!(selection(s, sens).selected(before.index));
            let one = STARTS[sens].values.iter().position(|&(v, _)| v == "1").unwrap();
            set_to(s, Item::Start(sens), one);
            assert_eq!(mouse::look_sensitivity(), 1.0);
            assert!(selection(s, sens).selected(one));
            // The first F10 save converts the UTF-16 fixture to UTF-8.
            assert!(std::fs::read_to_string(path).unwrap().starts_with(untouched));
            for key in ["invert_y", "wheel_invert", "vehicle_auto_center"] {
                assert!(selection(s, start(key).unwrap()).selected(0), "{key} from controls.ini");
            }
            for (key, value) in [("sensitivity", "2"), ("invert_y", "1"), ("wheel_invert", "1"), ("vehicle_auto_center", "auto")] {
                let i = start(key).unwrap();
                let choice = STARTS[i].values.iter().position(|&(v, _)| v == value).unwrap();
                set_to(s, Item::Start(i), choice);
                assert!(selection(s, i).selected(choice), "{key}");
            }
            mouse::rebind_control("jump", b'Q').unwrap();
            let after = std::fs::read_to_string(path).unwrap();
            assert!(after.starts_with(untouched));
            for line in ["jump = Q", "sensitivity = 2.00", "invert_y = 1", "wheel_invert = 1", "vehicle_auto_center = auto"] {
                assert!(after.lines().any(|l| l == line), "{line} missing from {after}");
            }
        });
    }

    #[test]
    fn f10_reads_effective_values_and_updates_the_first_key_after_a_bom() {
        use super::super::extra::{STARTS, selection, start};
        let ini = "\u{FEFF}sensitivity = 2\r\nprofile = custom\r\ninvert_y = 1\r\nINVERT_Y = 0\r\nwheel_invert = 0\r\nwheel_invert =\r\n";
        with_controls(ini.as_bytes(), |s, path| {
            for (key, value) in [("sensitivity", "2"), ("invert_y", "0"), ("wheel_invert", "0"), ("vehicle_auto_center", "0")] {
                let i = start(key).unwrap();
                let choice = STARTS[i].values.iter().position(|&(v, _)| v == value).unwrap();
                assert!(selection(s, i).selected(choice), "{key}");
            }
            let i = start("sensitivity").unwrap();
            let choice = STARTS[i].values.iter().position(|&(v, _)| v == "3").unwrap();
            set_to(s, Item::Start(i), choice);
            let saved = std::fs::read_to_string(path).unwrap();
            assert_eq!(saved.lines().next(), Some("\u{FEFF}sensitivity = 3.00"));
            assert_eq!(saved.matches("sensitivity =").count(), 1);
        });
    }

    #[test]
    fn f10_can_override_all_four_environment_defaults() {
        use super::super::extra::{STARTS, selection, start};
        with_controls(b"profile = custom\r\njump = E\r\n", |s, path| {
            for (key, initial, edit, saved) in [
                ("sensitivity", "0.75", "2", "2.00"),
                ("invert_y", "1", "0", "0"),
                ("wheel_invert", "1", "0", "0"),
                ("vehicle_auto_center", "0", "auto", "auto"),
            ] {
                let i = start(key).unwrap();
                let values = STARTS[i].values;
                let index = |value: &str| values.iter().position(|&(v, _)| v == value).unwrap();
                assert_eq!(values_of(s, &Item::Start(i)), Some((values.len(), index(initial))), "{key}");
                set_to(s, Item::Start(i), index(edit));
                assert!(selection(s, i).selected(index(edit)), "{key}");
                let text = std::fs::read_to_string(path).unwrap();
                let line = format!("{key} = {saved}");
                assert!(text.lines().any(|l| l == line), "{line} missing from {text}");
            }
        });
    }

    fn section_of(tab: &str, title: &str) -> &'static [&'static str] {
        let (_, sections) = LAYOUT.iter().find(|(name, _)| *name == tab).expect(tab);
        sections.iter().find(|(t, level, _)| *t == title && *level == Basic).map(|(_, _, keys)| *keys).expect(title)
    }

    #[test]
    fn the_hdr_effect_and_weather_rows_are_always_there() {
        assert_eq!(section_of("look.tab.display", "look.section.hdr"), ["hdr", "hdr_paper_white", "hdr_peak_nits"]);
        assert_eq!(
            section_of("look.tab.graphics", "look.section.effects"),
            ["motion_blur", "vignette", "screen_gradient", "film_grain", "lens_flares", "color_filter", "+heat_haze", "+depth_of_field"]
        );
        assert_eq!(section_of("look.tab.graphics", "look.section.weather"), ["weather_fix", "weather_rain_sky"]);
    }

    #[test]
    fn the_upscaler_group_has_the_ray_reconstruction_row_after_the_sharpening() {
        let rows = section_of("look.tab.upscaling", "look.section.upscaler");
        assert!(rows.ends_with(&["upscaler_sharpening", "ray_reconstruction"]), "{rows:?}");
        // Its strings are in the catalog (every locale has every English key: `larp_core::i18n`).
        for key in [
            "setting.ray_reconstruction.label",
            "setting.ray_reconstruction.about",
            "status.rr_off",
            "status.rr_no_rtx",
            "status.rr_no_dlss",
            "status.rr_no_runtime",
            "status.rr_stopped",
            "status.rr_on",
            "status.rr_waiting",
            "status.rr_partly",
            "status.rr_fell_back",
        ] {
            assert_ne!(larp_core::i18n::text(key), key, "{key} has no text");
        }
    }

    #[test]
    fn only_the_legacy_trigger_row_is_hidden_while_native_keys_are_on() {
        let controls = LAYOUT.iter().find(|(tab, _)| *tab == "look.tab.controls").unwrap();
        assert!(controls.1.iter().any(|(_, _, items)| items.contains(&"+analog_triggers")));
        for start in super::super::extra::STARTS {
            let item = super::super::extra::start(start.key).map(Item::Start);
            assert_eq!(extra_item(start.key, false), item, "{}", start.key);
            assert_eq!(
                extra_item(start.key, true),
                if start.key == "analog_triggers" { None } else { item },
                "{}", start.key,
            );
        }
    }

    #[test]
    fn controls_tab_includes_keyboard_driving_toggle() {
        let controls = LAYOUT
            .iter()
            .find(|(tab, _)| *tab == "look.tab.controls")
            .expect("controls tab");
        assert!(
            controls
                .1
                .iter()
                .any(|(_, _, items)| items.contains(&"*keyboard_driving"))
        );
    }

    fn row(label: &str, control: Control) -> Line {
        Line::Row(Row { pending: true, changed: true, ..Row::new(label, "b", control) })
    }

    /// The lines laid out as [`view`] does for an output of 1080 lines.
    fn laid_out(lines: &[Line], picked: usize, previous: f32) -> ListLayout {
        ListLayout::new(lines, picked, previous, HEIGHT)
    }

    const HEIGHT: f32 = 826.0;

    fn sample(ask: bool) -> View {
        let lines = vec![
            Line::Heading("H".into()),
            row("one", Control::Choice),
            row("two", Control::Switch(true)),
            row("three", Control::Slider { at: 0.4, default: Some(0.5) }),
            row("four", Control::Button),
            Line::Row(Row { typing: Some("12.5".into()), ..Row::new("five", "1", Control::Slider { at: 0.0, default: None }) }),
        ];
        View {
            bindings: false,
            layout: laid_out(&lines, 1, 0.0),
            typography: Typography::Default,
            title: "LARPCITY".into(),
            playtime: Some("Session 0:15   Total 2:30".into()),
            tabs: (0..7).map(|i| format!("TAB NUMBER {i}")).collect(),
            tab: 5,
            lines,
            picked: 1,
            help: Help {
                options: vec![("a".into(), true), ("b".into(), false)],
                notes: vec!["note\tplain".into()],
                ..Help::new("T", "some help text that wraps").load("resolution").applies(Applies::Restart).default_is("a")
            },
            choosing: None,
            foot_note: Some("pending".into()),
            pad: false,
            ask: ask.then(|| Question { title: "Reset?".into(), text: "text".into(), answers: vec![("Yes".into(), 'A'), ("No".into(), 'B')] }),
            foot: [("Apply (3)", 'P', true), ("Discard", 'D', true), ("Reset tab", 'Y', false)].map(|(w, key, on)| FootButton { word: w.into(), key, on }),
            foot_at: None,
            see: 20,
            size: 100,
            words: Words {
                options: "Options".into(),
                impact: "Estimates".into(),
                restart: "RESTART".into(),
                buttons: [('Y', "Reset tab"), ('X', "Reset row"), ('T', "Tab"), ('A', "Select"), ('B', "Back")].map(|(k, w)| (w.to_owned(), k)).to_vec(),
                waiting: "NOT APPLIED".into(),
            },
        }
    }

    fn russian_sample() -> View {
        let typography = Typography::for_language("ru");
        let lines = vec![
            Line::Heading(typography.heading("Лимиты памяти")),
            Line::Row(Row::new("Лимит памяти для подгрузки", "Авто", Control::Choice)),
        ];
        View {
            bindings: false,
            layout: laid_out(&lines, 1, 0.0),
            typography,
            title: "НАСТРОЙКИ LARPCITY".into(),
            playtime: Some("Сеанс 0:15   Всего 2:30".into()),
            tabs: ["Экран", "Качество", "Кадры", "Масштабирование", "Текстуры", "Память", "Интерфейс"]
                .map(String::from)
                .to_vec(),
            tab: 5,
            lines,
            picked: 1,
            help: Help {
                options: vec![("Авто".into(), true), ("4 ГБ".into(), false), ("6 ГБ".into(), false)],
                ..Help::new(
                    "Лимит памяти для подгрузки",
                    "Лимит памяти под подгрузку текстур и геометрии. Меньший лимит экономит видеопамять. Слишком низкий может задержать подгрузку или скрыть часть деталей.",
                )
            },
            choosing: None,
            foot: [("Применить (3)", 'P'), ("Отменить", 'D'), ("Сбросить вкладку", 'Y')].map(|(w, key)| FootButton { word: w.into(), key, on: true }),
            foot_at: None,
            foot_note: None,
            pad: false,
            ask: None,
            see: 20,
            size: 100,
            words: Words {
                options: "Варианты".into(),
                impact: "Это оценка".into(),
                restart: "ПЕРЕЗАПУСК".into(),
                buttons: [
                    ("Сбросить всё", 'Y'),
                    ("Сбросить", 'X'),
                    ("Сменить вкладку", 'T'),
                    ("Выбрать", 'A'),
                    ("Назад", 'B'),
                ]
                .map(|(w, k)| (w.to_owned(), k)).to_vec(),
                waiting: "НЕ ПРИМЕНЕНО".into(),
            },
        }
    }

    #[test]
    fn russian_typography_paints_cyrillic() {
        let heading = (HEAD_FACE, 24, 400);
        let body = (BODY_FACE, 20, 400);
        let ru = Typography::for_language("ru");
        assert_eq!(ru, Typography::Russian);
        assert_eq!(ru.heading("Ёмкость"), "Ёмкость");
        assert_eq!(ru.font(heading), (RUSSIAN_FACE, 24, 600));
        assert_eq!(ru.font(body), (RUSSIAN_FACE, 20, 400));
        assert_eq!(Typography::for_language("en").heading("Settings"), "SETTINGS");
        assert_eq!(Typography::for_language("en").font(heading), heading);
        assert_eq!(Typography::for_language("zh-Hans").heading("显示"), "显示");
        assert_eq!(Typography::for_language("zh-Hans").font(heading), (CHINESE_FACE, 24, 600));

        let mut canvas = Canvas::new(240, 40, ru).unwrap();
        canvas.px().fill(0);
        let text = "Подгрузка ресурсов";
        assert!(canvas.width(text, body) > 0.0);
        canvas.text(0.0, 20.0, text, body, WHITE);
        assert!(canvas.px().chunks_exact(4).any(|p| p[0] != 0));

        let long_title = "Очень длинный заголовок настройки объёмного тумана и облаков в большом меню".repeat(2);
        let fitted = canvas.fitted(&long_title, (HEAD_FACE, 35, 600), 220.0);
        assert!(fitted.ends_with('…'));
        assert!(canvas.width(&fitted, (HEAD_FACE, 35, 600)) <= 220.0);

        let mut view = russian_sample();
        view.help.title = long_title;
        for size in [100, 140] {
            view.size = size;
            let (w, h, px) = paint(&view, 1280, 720).unwrap();
            assert_eq!(px.len(), (w * h) as usize);
            assert!(px.contains(&[WHITE.0, WHITE.1, WHITE.2, 255]));
        }
    }

    #[test]
    fn russian_classic_labels_fit_value_column() {
        fn unescape_json_str(s: &str, mut idx: usize) -> (String, usize) {
            let mut out = String::new();
            while idx < s.len() {
                let ch = s[idx..].chars().next().unwrap();
                idx += ch.len_utf8();
                match ch {
                    '"' => return (out, idx),
                    '\\' => {
                        let esc = s[idx..].chars().next().unwrap();
                        idx += esc.len_utf8();
                        match esc {
                            '"' | '\\' | '/' => out.push(esc),
                            'n' => out.push('\n'),
                            'r' => out.push('\r'),
                            't' => out.push('\t'),
                            'u' => {
                                if let Some(hex) = s.get(idx..idx + 4) {
                                    idx += 4;
                                    if let Ok(code) = u32::from_str_radix(hex, 16)
                                        && let Some(u) = char::from_u32(code)
                                    {
                                        out.push(u);
                                    }
                                }
                            }
                            other => out.push(other),
                        }
                    }
                    other => out.push(other),
                }
            }
            (out, idx)
        }

        const CLASSIC_LABEL_LIMIT: usize = 32; // VALUE_AT (34) - LABEL_AT (2) in menu.rs
        let ru_json = include_str!("../../../../locales/ru.json");
        let messages_at = ru_json.find("\"messages\"").expect("messages object");
        let mut idx = messages_at + ru_json[messages_at..].find('{').expect("{") + 1;
        let mut labels = HashMap::new();
        while idx < ru_json.len() {
            let rest = &ru_json[idx..];
            let trimmed = rest.trim_start();
            idx += rest.len() - trimmed.len();
            if ru_json.as_bytes().get(idx) == Some(&b'}') {
                break;
            }
            if ru_json.as_bytes().get(idx) == Some(&b'"') {
                let (key, next) = unescape_json_str(ru_json, idx + 1);
                idx = next;
                let after_colon = ru_json[idx..].find(':').expect(":");
                idx += after_colon + 1;
                let after_ws = &ru_json[idx..];
                let ws_len = after_ws.len() - after_ws.trim_start().len();
                idx += ws_len + 1;
                let (val, next) = unescape_json_str(ru_json, idx);
                idx = next;
                if (key.starts_with("setting.") && key.ends_with(".label"))
                    || matches!(
                        key.as_str(),
                        "look.menu_style.label" | "look.share.export.label" | "recommend.row.label" | "look.share.import.label"
                    )
                {
                    labels.insert(key, val);
                }
            } else {
                idx += ru_json[idx..].chars().next().map_or(1, char::len_utf8);
            }
        }

        for def in crate::settings::SETTINGS {
            let key = format!("setting.{}.label", def.key);
            let label = labels.get(&key).unwrap_or_else(|| panic!("missing {key}"));
            let width = larp_core::i18n::display_width(label);
            assert!(width < CLASSIC_LABEL_LIMIT, "{key} ({label:?}) is {width} columns >= {CLASSIC_LABEL_LIMIT}");
        }
        for (key, label) in &labels {
            let width = larp_core::i18n::display_width(label);
            assert!(width < CLASSIC_LABEL_LIMIT, "{key} ({label:?}) is {width} columns >= {CLASSIC_LABEL_LIMIT}");
        }
        assert!(larp_core::i18n::display_width("Транспорт с высокой детализацией") >= CLASSIC_LABEL_LIMIT);
        assert!(larp_core::i18n::display_width("Полное разрешение тумана и облаков") >= CLASSIC_LABEL_LIMIT);
    }

    /// Every locale's file, the pending one too, by its name.
    const LOCALES: [(&str, &str); 12] = [
        ("de", include_str!("../../../../locales/de.json")),
        ("en", include_str!("../../../../locales/en.json")),
        ("es", include_str!("../../../../locales/es.json")),
        ("fr", include_str!("../../../../locales/fr.json")),
        ("it", include_str!("../../../../locales/it.json")),
        ("pl", include_str!("../../../../locales/pl.json")),
        ("pt-BR", include_str!("../../../../locales/pt-BR.json")),
        ("ru", include_str!("../../../../locales/ru.json")),
        ("tr", include_str!("../../../../locales/tr.json")),
        ("zh-CN", include_str!("../../../../locales/zh-CN.json")),
        ("zh-TW", include_str!("../../../../locales/zh-TW.json")),
        ("fa", include_str!("../../../../locales/pending/fa.json")),
    ];

    /// The message `key` of a locale's file, one message a line.
    fn message<'a>(json: &'a str, key: &str) -> &'a str {
        let start = format!("\"{key}\": \"");
        json.lines()
            .find_map(|line| line.trim_start().strip_prefix(&start))
            .and_then(|rest| rest.trim_end_matches(',').strip_suffix('"'))
            .unwrap_or_else(|| panic!("no {key}"))
    }

    #[test]
    fn the_menu_s_language_row_says_in_every_locale_that_it_is_the_menu_s() {
        for (locale, json) in LOCALES {
            let (label, menu) = (message(json, "setting.language.label").to_lowercase(), match locale {
                "ru" => "меню",
                "tr" => "menü",
                "zh-CN" => "菜单",
                "zh-TW" => "選單",
                "fa" => "منو",
                "es" => "menú",
                "de" => "menü",
                _ => "menu",
            });
            assert!(label.contains(menu), "{locale}: {label:?}");
        }
    }

    /// Players look for the row by this word, which is the same in every language.
    #[test]
    fn the_sync_interval_row_says_vsync_in_every_locale() {
        for (locale, json) in LOCALES {
            let label = message(json, "setting.sync_interval.label");
            assert!(label.contains("VSync"), "{locale}: {label:?}");
        }
    }

    /// #5116: the faster painting paints what the pixel at a time did.
    #[test]
    fn background_rows_are_the_gradient_at_every_pixel() {
        for (w, h) in [(64, 36), (300, 701), (1280, 720)] {
            let mut px = vec![0u8; (w * h * 4) as usize];
            background(&mut px, w, h, 204);
            let (fw, fh) = ((w - 1) as f32, (h - 1) as f32);
            for y in 0..h {
                let t = y as f32 / fh;
                let (l, r) = (mix_rgb(BACK_TL, BACK_BL, t), mix_rgb(BACK_TR, BACK_BR, t));
                for x in 0..w {
                    let col = mix_rgb(l, r, x as f32 / fw);
                    let i = ((y * w + x) * 4) as usize;
                    assert_eq!(px[i..i + 4], [col.2, col.1, col.0, 204], "{w}x{h} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn rect_fills_as_each_pixel_put() {
        let (w, h) = (40, 24);
        // Whole and part pixels at the edges, opaque and see-through, solid or not, and off
        // the canvas.
        let rects = [
            (0.0, 0.0, 40.0, 24.0, 1.0),
            (2.3, 1.6, 30.7, 20.2, 1.0),
            (-5.5, 3.0, 12.25, 9.75, 1.0),
            (4.0, 4.0, 4.6, 30.0, 1.0),
            (1.5, 2.5, 38.5, 21.5, 0.6),
            (10.0, 10.0, 20.0, 12.0, 1.7),
        ];
        for solid in [false, true] {
            for (x0, y0, x1, y1, a) in rects {
                let start: Vec<u8> = (0..w * h * 4).map(|i| (i * 37 % 251) as u8).collect();
                let mut c = Canvas::new(w as u32, h as u32, Typography::Default).unwrap();
                c.px().copy_from_slice(&start);
                c.rect(x0, y0, x1, y1, PINK, a, solid);
                let mut want = start.clone();
                for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(h) {
                    let cy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).clamp(0.0, 1.0);
                    for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(w) {
                        let cx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).clamp(0.0, 1.0);
                        let (a, i) = ((a * cx * cy).min(1.0), ((y * w + x) * 4) as usize);
                        if a <= 0.0 {
                            continue;
                        }
                        let p = &mut want[i..i + 4];
                        (p[0], p[1], p[2]) = (mix(p[0], PINK.2, a), mix(p[1], PINK.1, a), mix(p[2], PINK.0, a));
                        if solid {
                            let old = if p[3] == 0 { 255.0 } else { f32::from(p[3]) };
                            p[3] = (old + (255.0 - old) * a).round().clamp(1.0, 255.0) as u8;
                        }
                    }
                }
                assert!(c.px() == want.as_slice(), "rect {x0},{y0} to {x1},{y1} at {a}, solid {solid}");
            }
        }
    }

    #[test]
    fn finish_gives_rgba_with_gdi_letters_solid() {
        let mut c = Canvas::new(3, 1, Typography::Default).unwrap();
        c.px().copy_from_slice(&[1, 2, 3, 0, 10, 20, 30, 204, 7, 8, 9, 255]);
        assert_eq!(c.finish(), [[3, 2, 1, 255], [30, 20, 10, 204], [9, 8, 7, 255]]);
        // The same pixels one byte off a word: the byte path gives the same.
        let mut bytes = vec![0u8; 13];
        bytes[1..].copy_from_slice(&[1, 2, 3, 0, 10, 20, 30, 204, 7, 8, 9, 255]);
        let off = &bytes[1..];
        assert_ne!(off.as_ptr() as usize % 4, 0, "the slice is meant to be off a word");
        assert_eq!(to_rgba(off), [[3, 2, 1, 255], [30, 20, 10, 204], [9, 8, 7, 255]]);
    }

    #[test]
    fn the_reset_question_paints_over_all_of_the_menu() {
        // What it covers is not painted under it: it is opaque everywhere.
        let (_, _, px) = paint(&sample(true), 640, 360).unwrap();
        assert!(px.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn moving_up_from_the_bottom_moves_the_highlight_inside_the_list() {
        use crate::settings::{Opt, SETTINGS, file};
        let mut state = State {
            path: Default::default(),
            file: file::File::parse(""),
            opts: SETTINGS.iter().map(|def| Opt {
                def, wanted: None, running: None, queued: None, title: None, held: None, env: None,
            }).collect(),
            menu: Default::default(),
            manager: None,
            live: false,
            applied: false,
        };
        // Up from the first Display option is the foot, and up again the last option.
        act_on(&mut state, UP);
        act_on(&mut state, UP);
        let last = view(&mut state);
        assert_eq!(last.layout.bounds[last.picked].1 - last.layout.scroll, HEIGHT);
        act_on(&mut state, UP);
        let up = view(&mut state);
        assert!(up.picked < last.picked);
        assert_eq!(up.layout.scroll, last.layout.scroll);
        assert!(up.layout.bounds[up.picked].1 - up.layout.scroll < HEIGHT);

        act_on(&mut state, NEXT_PAGE);
        assert_eq!(view(&mut state).layout.scroll, 0.0);
        act_on(&mut state, PREV_PAGE);
        let back = view(&mut state);
        assert_eq!((back.picked, back.layout.scroll), (up.picked, up.layout.scroll));
    }

    /// A row the small-card profile holds shows the profile's value, not the
    /// player's, and no press changes it: the note says what to switch off.
    #[test]
    fn a_row_the_small_card_profile_holds_shows_its_value_and_does_not_change() {
        use crate::settings::{Opt, SETTINGS, file, small_card};
        let mut state = State {
            path: Default::default(),
            file: file::File::parse(""),
            opts: SETTINGS.iter().map(|def| {
                let own = (def.key == "texture_detail").then_some(0);
                Opt { def, wanted: own, running: own, queued: None, title: None, held: None, env: None }
            }).collect(),
            menu: Default::default(),
            manager: None,
            live: false,
            applied: false,
        };
        small_card::hold(&mut state.opts);
        let o = state.opts.iter().position(|o| o.def.key == "texture_detail").unwrap();
        let all = tabs(&state);
        let (tab, row) = all.iter().enumerate()
            .find_map(|(i, tab)| Some((i, rows(tab).iter().position(|item| *item == Item::Opt(o))?)))
            .expect("the row has a place");
        state.menu.look.tab = tab;
        state.menu.look.row = vec![0; all.len()];
        state.menu.look.row[tab] = row;
        for press in [CONFIRM, RIGHT, LEFT, RESET] {
            act_on(&mut state, press);
            assert_eq!(state.menu.note.as_deref(), Some(t("menu.note.fixed_by_small_card")), "{press}");
            assert_eq!((state.opts[o].wanted, state.menu.look.choosing), (Some(0), None), "{press}");
        }
        let v = view(&mut state);
        let two_down = capital(&state.opts[o].display_text(Some(2)));
        let shown = matches!(&v.lines[v.picked], Line::Row(Row { value, dim: true, .. }) if *value == two_down);
        assert!(shown, "the profile's value, greyed");
        assert!(v.help.options.iter().any(|(text, chosen)| *chosen && *text == two_down));
        assert!(v.help.notes.iter().any(|n| n.contains(t("menu.note.fixed_by_small_card"))), "{:?}", v.help.notes);
    }

    /// The panel is hidden behind the menu, except while a row changes what it looks like.
    /// The test starts itself again: whether it shows is the process's, and every other test
    /// that draws or closes a menu says it anew.
    #[test]
    fn the_performance_panel_shows_over_the_menu_only_on_its_own_rows() {
        use larp_gpu::overlay::panel_over_menu;
        const ALONE: &str = "F10_PANEL_TEST_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().expect("named test"), "--nocapture"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&result.stdout) + String::from_utf8_lossy(&result.stderr);
            assert!(result.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let mut s = state_in(std::path::Path::new(""));
        s.menu.open = true;
        let all = tabs(&s);
        s.menu.look.row = vec![0; all.len()];
        let mut own = Vec::new();
        for (tab, rows) in all.iter().map(rows).enumerate() {
            s.menu.look.tab = tab;
            for (row, item) in rows.into_iter().enumerate() {
                s.menu.look.row[tab] = row;
                menu::refresh(&mut s);
                if panel_over_menu() {
                    let Item::Start(i) = item else { panic!("tab {tab}, row {row}") };
                    own.push((tab, row, super::super::extra::STARTS[i].key));
                }
            }
        }
        let keys: Vec<_> = own.iter().map(|o| o.2).collect();
        let section = ["panel_shown", "perf_overlay", "panel_small_detail", "panel_corner", "panel_scale", "panel_opacity", "panel_color"];
        assert_eq!(keys, section);

        let (tab, row, _) = own[3];
        let mut at = |tab: usize, row: usize| {
            s.menu.look.tab = tab;
            s.menu.look.row[tab] = row;
            menu::refresh(&mut s);
            panel_over_menu()
        };
        assert!(at(tab, row));
        assert!(!at(tab, 0), "another row");
        assert!(at(tab, row));
        assert!(!at(tab + 1, 0), "another tab");
        assert!(at(tab, row));
        s.menu.look.ask = Some(Ask::Reset(Reset::Tab));
        menu::refresh(&mut s);
        assert!(!panel_over_menu(), "the question is read");
        s.menu.look.ask = None;
        menu::refresh(&mut s);
        assert!(panel_over_menu());
        menu::close(&mut s);
        assert!(!panel_over_menu(), "the next time F10 opens it starts hidden");
    }

    /// The test starts itself again, as a confirmed quit ends the process: only the hooks
    /// write the file (removing the crash marker is one of them in `larp run`).
    #[test]
    fn quit_asks_first_and_then_ends_the_title_through_its_orderly_shutdown() {
        use crate::modules::lifecycle::{on_orderly_shutdown, title_ending};
        const HOOK_FILE: &str = "F10_QUIT_TEST_HOOK_FILE";
        let Some(file) = std::env::var_os(HOOK_FILE).map(std::path::PathBuf::from) else {
            let file = std::env::temp_dir().join(format!("larp-f10-quit-{}", std::process::id()));
            let _ = std::fs::remove_file(&file);
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().expect("named test"), "--nocapture"])
                .env(HOOK_FILE, &file)
                .output()
                .unwrap();
            let hooks = std::fs::read_to_string(&file);
            let _ = std::fs::remove_file(&file);
            let said = String::from_utf8_lossy(&result.stderr);
            assert_eq!(result.status.code(), Some(0), "{said}");
            assert_eq!(hooks.expect("the hooks ran before the end"), "ran", "{said}");
            return;
        };
        on_orderly_shutdown(Box::new(move || std::fs::write(file, "ran").expect("the hook's file")));
        let mut s = State {
            path: std::path::PathBuf::new(), file: super::super::file::File::parse(""),
            opts: Vec::new(), menu: menu::Menu::default(), manager: None, live: false, applied: false,
        };
        let tab = tabs(&s).iter().position(|t| t.name == "look.tab.config").expect("the tab");
        s.menu.look.tab = tab;
        let row = |s: &State, item| rows(&tabs(s)[tab]).iter().position(|&i| i == item).expect("a row of it");
        let (restart, quit) = (row(&s, Item::Restart), row(&s, Item::Quit));
        let asked = Some(t("look.quit.again").to_owned());
        s.menu.look.row = vec![0; tab + 1];
        s.menu.look.row[tab] = restart;
        act_on(&mut s, CONFIRM);
        assert_eq!(s.menu.note.as_deref(), Some(t("look.restart.again")));
        s.menu.look.row[tab] = quit;
        act_on(&mut s, CONFIRM);
        assert_eq!(s.menu.note, asked, "the question of another row does not confirm this one");
        for other in [LEFT, RIGHT, RESET, UP] {
            s.menu.look.row[tab] = quit;
            act_on(&mut s, other);
            assert_eq!(s.menu.note, None, "any other press takes the question back");
            s.menu.look.row[tab] = quit;
            act_on(&mut s, CONFIRM);
            assert_eq!(s.menu.note, asked);
        }
        assert!(!title_ending());
        act_on(&mut s, CONFIRM);
        // The process ends from here on; only a quit that does not work gets to the exit below.
        std::thread::sleep(std::time::Duration::from_secs(60));
        std::process::exit(3);
    }

    #[test]
    fn the_dlss_preset_row_is_kept_for_the_next_start() {
        use super::super::extra::{fixed, start};
        let i = start("dlss_preset").expect("a start option");
        if fixed(i) {
            return; // LARP_DLSS_PRESET set where the tests run: the row is fixed
        }
        let dir = std::env::temp_dir().join(format!("larp-look-dlss-preset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = State {
            path: dir.join("settings.ini"), file: super::super::file::File::parse(""),
            opts: Vec::new(), menu: menu::Menu::default(), manager: None, live: false, applied: false,
        };
        let tab = tabs_with(&s, true).into_iter().find(|tab| tab.name == "look.tab.upscaling").expect("upscaling tab");
        let shown = rows(&tab).contains(&Item::Start(i));
        let mut kept = Vec::new();
        for to in [3, 0] {
            set_to(&mut s, Item::Start(i), to);
            kept.push((values_of(&s, &Item::Start(i)), menu::value(&s, "dlss_preset")));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(shown, "the row is in the Upscaling tab");
        assert_eq!(kept, [(Some((5, 3)), Some("L".to_owned())), (Some((5, 0)), None)]);
    }

    #[test]
    fn scrolling_up_keeps_the_heading_with_its_first_row() {
        let mut lines = vec![row("option", Control::Choice); 24];
        lines[9] = Line::Heading("section".into());
        let bottom = laid_out(&lines, 23, 0.0);
        let up = laid_out(&lines, 10, bottom.scroll);
        assert!(bottom.scroll > 0.0);
        assert!(up.bounds[9].0 >= up.scroll);
        let short = laid_out(&lines[..3], 2, up.scroll);
        assert_eq!(short.scroll, 0.0);
    }

    #[test]
    fn the_game_language_row_is_kept_for_the_next_start() {
        use super::super::extra::{STARTS, fixed, live_now, start};
        let i = start("game_language").expect("a start option");
        if fixed(i) {
            return; // LARP_GAME_LANGUAGE set where the tests run: the row is fixed
        }
        let dir = std::env::temp_dir().join(format!("larp-look-game-language-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = State {
            path: dir.join("settings.ini"), file: super::super::file::File::parse(""),
            opts: Vec::new(), menu: menu::Menu::default(), manager: None, live: false, applied: false,
        };
        let tab = tabs(&s).into_iter().find(|tab| tab.name == "look.tab.display").expect("display tab");
        let shown = rows(&tab).contains(&Item::Start(i));
        let mexican = STARTS[i].values.iter().position(|v| v.0 == "es-MX").expect("es-MX");
        let mut kept = Vec::new();
        for to in [mexican, 0] {
            set_to(&mut s, Item::Start(i), to);
            kept.push(menu::value(&s, "game_language"));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(shown, "the row is in the Display tab");
        assert!(!live_now(&STARTS[i]), "the title asks for its language once, at its start");
        assert_eq!(kept, [Some("es-MX".to_owned()), None]);
    }

    /// A choice whose name is wider than the help, as frame generation's
    /// default is: it goes on in the next line and moves the ones below it.
    #[test]
    fn a_long_choice_goes_on_in_the_next_line() {
        let (left, _, right, _) = Frame::new(100, 1920, 1080).help;
        let marker = left as usize + 28;
        let painted = |first: &str, choosing| {
            let mut v = sample(false);
            v.help.options = vec![(first.into(), true), ("b".into(), false)];
            v.choosing = choosing;
            let (w, h, px) = paint(&v, 1920, 1080).expect("painted");
            assert_eq!((w, h), (1920, 1080));
            px
        };
        let long = "Default (Larp): DLSS where the card has it, else FSR, and one more name here";
        for choosing in [None, Some(0)] {
            let (short, long) = (painted("a", choosing), painted(long, choosing));
            let differ = |x: std::ops::Range<usize>, y: std::ops::Range<usize>| {
                y.into_iter().any(|y| short[y * 1920..][x.clone()] != long[y * 1920..][x.clone()])
            };
            assert!(differ(left as usize..right as usize, 0..1080), "the choice is painted");
            assert!(!differ(right as usize..1920, 0..1080), "past the help's right edge");
        }
        let (one, two) = (painted("a", Some(0)), painted(long, Some(0)));
        // The mark at the left of the choice picked is as high as its lines.
        let marked = |px: &[[u8; 4]], plain: &[[u8; 4]]| (0..1080).filter(|y| px[y * 1920 + marker] != plain[y * 1920 + marker]).count();
        let (one, two) = (marked(&one, &painted("a", None)), marked(&two, &painted(long, None)));
        assert!(one >= 25 && two >= 2 * one - 2, "{one} rows for one line, {two} for two");
    }

    /// How a row stands in this run is said between its description and its
    /// values: a list of them that fills the help leaves a note no room.
    #[test]
    fn a_rows_status_stands_above_its_options() {
        let (left, _, right, _) = Frame::new(100, 1920, 1080).help;
        let painted = |status: &str, default: &str, options: &str, note: &str, values: usize| {
            let mut v = sample(false);
            v.help.status = Some(status.into());
            v.help.default = Some(default.into());
            v.help.options = (0..values).map(|i| (format!("value {i}"), i == 0)).collect();
            v.help.notes = vec![format!("\t{note}")];
            v.words.options = options.into();
            paint(&v, 1920, 1080).expect("painted").2
        };
        // The rows of the help in which two pictures differ.
        let rows = |a: &[[u8; 4]], b: &[[u8; 4]]| -> Vec<usize> {
            let help = left as usize..right as usize;
            (0..1080).filter(|y| a[y * 1920..][help.clone()] != b[y * 1920..][help.clone()]).collect()
        };
        let base = painted("status", "default", "options", "note", 7);
        let parts = [
            ("status", rows(&base, &painted("STATUS", "default", "options", "note", 7))),
            ("default", rows(&base, &painted("status", "DEFAULT", "options", "note", 7))),
            ("heading", rows(&base, &painted("status", "default", "OPTIONS", "note", 7))),
            ("note", rows(&base, &painted("status", "default", "options", "NOTE", 7))),
        ];
        for (what, at) in &parts {
            assert!(!at.is_empty(), "the {what} is painted");
        }
        for pair in parts.windows(2) {
            assert!(pair[0].1.last() < pair[1].1.first(), "{pair:?}");
        }
        let full = painted("status", "default", "options", "note", 60);
        assert!(!rows(&full, &painted("STATUS", "default", "options", "note", 60)).is_empty());
        assert!(rows(&full, &painted("status", "default", "options", "NOTE", 60)).is_empty());
    }

    #[test]
    fn a_short_card_keeps_the_status_and_the_choice_under_the_cursor() {
        let painted = |status: &str, choice: &str| {
            let mut v = sample(false);
            v.size = 200;
            v.help.text = "A long description that fills the card. ".repeat(12);
            v.help.status = Some(status.into());
            v.help.options.push((choice.into(), false));
            v.choosing = Some(2);
            paint(&v, 1920, 1080).expect("painted").2
        };
        let base = painted("status", "choice");
        assert!(base != painted("STATUS", "choice"));
        assert!(base != painted("status", "CHOICE"));
    }

    /// The console's row says what runs now where the status is.
    #[test]
    fn the_console_row_has_its_status_and_no_note_of_it() {
        let s = state_in(std::path::Path::new(""));
        let help = help_of(&s, Item::Console, &[]);
        assert!(help.status.is_some_and(|status| status.contains("Xbox Series")));
        assert!(help.notes.iter().all(|note| !note.contains("Xbox Series")), "{:?}", help.notes);
    }

    #[test]
    fn paints() {
        for ask in [false, true] {
            let (w, h, px) = paint(&sample(ask), 1280, 720).expect("painted");
            assert_eq!(px.len(), (w * h) as usize);
            assert!(px.iter().any(|p| p[3] == 255));
        }
        // The background is see-through.
        let (_, _, px) = paint(&sample(false), 1280, 720).unwrap();
        assert!(px.iter().any(|p| p[3] == 204));
    }

    /// The native key page: a row at its defaults, one changed and picked, and
    /// one that waits for its second key.
    fn key_sample() -> View {
        let mut v = binding_sample(false);
        let row = |label: &str, cells: [&str; 2], changed, button, waiting| Line::Keys {
            label: label.to_owned(),
            cells: cells.map(str::to_owned),
            changed,
            button,
            waiting,
        };
        v.lines = vec![
            Line::Scene(t("bindings.scene.onfoot").into()),
            Line::Heading(t("bindings.category.movement").into()),
            row("Forward", ["W", "Up"], false, 0, None),
            row("Jump", ["Space", ""], true, 2, None),
            row("Reload", ["WheelDown", "Mouse5"], true, 1, Some(1)),
        ];
        v.picked = 3;
        v.layout = laid_out(&v.lines, v.picked, 0.0);
        v
    }

    #[test]
    fn paints_the_native_key_rows() {
        let v = key_sample();
        let other = View { picked: 2, ..v.clone() };
        for (w, h) in [(1280, 720), (1920, 1080)] {
            let (_, _, pixels) = paint(&v, w, h).expect("key page");
            assert_eq!(pixels.len(), (w * h) as usize);
            let (_, _, elsewhere) = paint(&other, w, h).expect("key page");
            assert!(pixels != elsewhere, "the row picked shows");
        }
    }

    #[test]
    fn key_buttons_move_over_the_two_keys_and_restore() {
        assert_eq!(key_button(0, false, RIGHT), 1);
        assert_eq!(key_button(1, false, RIGHT), 1, "no Restore on an unchanged row");
        assert_eq!(key_button(1, true, RIGHT), 2);
        assert_eq!(key_button(2, true, LEFT), 1);
        assert_eq!(key_button(0, true, LEFT), 0);
        assert_eq!(key_button(2, false, 0), 1);
    }

    fn binding_sample(capturing: bool) -> View {
        let mut v = sample(false);
        v.bindings = true;
        v.typography = Typography::for_language(larp_core::i18n::language());
        v.title = t("look.title").into();
        v.tabs = ["look.tab.display", "look.tab.controls", "bindings.tab", "look.tab.memory"].map(|key| t(key).into()).to_vec();
        v.tab = 2;
        v.lines = vec![Line::Scene(t("bindings.scene.onfoot").into()), Line::Heading(t("bindings.category.movement").into())];
        for r in super::super::bindings::ROWS.iter().filter(|r| r.scene == "bindings.scene.onfoot") {
            let slot_mode = r.supports_alternates();
            let (primary, alternate, alternate_enabled) = if slot_mode {
                r.slots_with(|i| crate::modules::gameinput::actions::binding_default(i).into())
            } else {
                (String::new(), String::new(), false)
            };
            let is_capturing = capturing && r.double_tap;
            let value = if slot_mode {
                format!("{}: {}  {}: {}", t("bindings.primary"), primary, t("bindings.alternate"), alternate)
            } else if is_capturing {
                String::new()
            } else {
                r.display_with(|i| if r.double_tap { "K".into() } else { crate::modules::gameinput::actions::binding_default(i).into() })
            };
            v.lines.push(Line::Binding {
                label: t(r.label).into(), value, changed: r.double_tap, button: 0,
                capturing: is_capturing, slot_mode, alternate_enabled,
            });
        }
        v.picked = 6;
        v.layout = laid_out(&v.lines, v.picked, 0.0);
        v.help = Help {
            notes: ["bindings.help.navigate", "bindings.help.change", "bindings.help.restore", "bindings.help.cancel", "bindings.help.clear", "bindings.help.sprint"]
                .map(|key| format!("\t{}", t(key)))
                .to_vec(),
            ..Help::new(
                t("bindings.action.sprint"),
                format!("{} / {}", t("bindings.scene.onfoot"), t("bindings.category.movement")),
            )
        };
        v.foot_note = capturing.then(|| t("bindings.listening").into());
        v.words.buttons[0] = (t("bindings.foot.rows").into(), 'U');
        v.words.buttons[1] = (t("bindings.foot.buttons").into(), 'L');
        v
    }

    #[test]
    fn paints_binding_rows_with_modified_and_capture_states() {
        for capture in [false, true] {
            for size in [100, 140] {
                let mut v = binding_sample(capture);
                v.size = size;
                for (w, h) in [(1280, 720), (1920, 1080)] {
                    let (_, _, pixels) = paint(&v, w, h).expect("binding page");
                    assert_eq!(pixels.len(), (w * h) as usize);
                }
            }
        }
    }

    #[test]
    #[ignore = "writes binding UI previews outside the repository"]
    fn binding_pictures() {
        let dir = std::env::temp_dir().join("larp-binding-shots");
        std::fs::create_dir_all(&dir).unwrap();
        larp_core::i18n::initialize(None);
        for capture in [false, true] {
            for size in [100, 140] {
                let mut v = binding_sample(capture);
                v.size = size;
                let (_, _, px) = paint(&v, 1920, 1080).unwrap();
                let mut ppm = b"P6\n1920 1080\n255\n".to_vec();
                for p in px { ppm.extend_from_slice(&p[..3]); }
                let name = format!("bindings-{}-{}-{size}.ppm", larp_core::i18n::language(), if capture { "capture" } else { "changed" });
                std::fs::write(std::path::Path::new(&dir).join(name), ppm).unwrap();
            }
        }
    }

    #[test]
    fn the_tab_shown_is_solid_on_a_see_through_background() {
        let mut v = sample(false);
        (v.tab, v.see) = (0, 80);
        let (w, _, px) = paint(&v, 1920, 1080).expect("painted");
        // Inside the first tab, left of its name.
        let f = Frame::new(100, 1920, 1080);
        let at = (f.tabs as u32 * w + (f.left + 48.0) as u32) as usize;
        assert_eq!(px[at], [PINK.0, PINK.1, PINK.2, 255]);
    }

    /// How long a painting takes at the window sizes players use (#5116: at 4K it was the
    /// most of a present), and a checksum of each picture, so a faster painting can be
    /// shown to paint the same pixels. `cargo test --release -p larp-hle paint_times -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement; run in release with --nocapture"]
    fn paint_times() {
        use std::hash::{Hash, Hasher};
        for (w, h) in [(1920, 1080), (2560, 1440), (3840, 2160), (3440, 1440)] {
            for ask in [false, true] {
                let v = sample(ask);
                let mut times: Vec<f64> = (0..15)
                    .map(|_| {
                        let at = std::time::Instant::now();
                        std::hint::black_box(paint(&v, w, h));
                        at.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                times.sort_by(f64::total_cmp);
                let (_, _, px) = paint(&v, w, h).unwrap();
                let mut sum = std::collections::hash_map::DefaultHasher::new();
                px.hash(&mut sum);
                println!("{w}x{h} ask_reset={ask}: median {:.2} ms, best {:.2} ms, checksum {:016x}", times[7], times[0], sum.finish());
            }
        }
    }

    /// Pictures of every tab in the folder `LARP_MENU_SHOTS`, at `LARP_MENU_SHOT_SIZE`
    /// (`2560x1440`) and the menu's size `LARP_MENU_SHOT_SCALE` (percent).
    #[test]
    #[ignore = "writes pictures; run with LARP_MENU_SHOTS"]
    fn tab_pictures() {
        let Some(dir) = std::env::var_os("LARP_MENU_SHOTS").map(std::path::PathBuf::from) else { return };
        let var = |name: &str| std::env::var(name).ok();
        let (w, h) = var("LARP_MENU_SHOT_SIZE")
            .and_then(|s| s.split_once('x').map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap())))
            .unwrap_or((1920, 1080));
        let percent = var("LARP_MENU_SHOT_SCALE").map_or(SIZE_DEFAULT, |s| s.parse().unwrap());
        larp_core::i18n::initialize(var("LARP_MENU_SHOT_LANGUAGE").as_deref());
        let own = std::env::temp_dir().join(format!("larp-look-shots-{}", std::process::id()));
        std::fs::create_dir_all(&own).unwrap();
        *OUTPUT.lock().unwrap() = (w, h);
        let mut s = state_in(&own);
        // The game's own values as a log has them: "resolution=1920x1080, taa=2".
        for (key, text) in var("LARP_MENU_SHOT_VALUES").iter().flat_map(|v| v.split(", ")).filter_map(|v| v.split_once('=')) {
            if let Some(opt) = s.opts.iter_mut().find(|o| o.def.key == key) {
                let choice = opt.def.choices.iter().find(|c| c.text == text);
                opt.title = choice.map(|c| c.value).or_else(|| text.parse().ok());
            }
        }
        set_size(&mut s, percent);
        for (key, to) in [("upscaler", 1), ("texture_detail", 1), ("vignette", 0), ("upscaler_sharpening", 4)] {
            let item = item(&s, key);
            set_to(&mut s, item, to);
        }
        for advanced in [false, true] {
            set_to(&mut s, Item::Advanced, usize::from(advanced));
            let all = tabs(&s);
            s.menu.look.row = vec![0; all.len()];
            for (i, tab) in all.iter().enumerate() {
                if advanced && !rows(tab).contains(&Item::Advanced) {
                    continue;
                }
                s.menu.look.tab = i;
                // The third row, or the first advanced one with its heading in sight.
                let list = rows(tab);
                s.menu.look.row[i] = match list.iter().position(|x| *x == Item::Advanced) {
                    Some(at) if advanced => (at + 6).min(list.len() - 1),
                    _ => 2.min(list.len() - 1),
                };
                let name = format!("{i}-{}{}.ppm", tab.name.rsplit('.').next().unwrap(), if advanced { "-advanced" } else { "" });
                let mut v = view(&mut s);
                // There is no game here to change.
                v.help.notes.retain(|n| n != t("menu.status.no_hooks"));
                save_picture(&v, (w, h), dir.join(name));
            }
        }
        // Changes that wait, the cursor on the foot, and the questions.
        set_to(&mut s, Item::Advanced, 0);
        for pad in [false, true] {
            draft::discard(&mut s);
            let hdr = item(&s, "vignette");
            let detail = item(&s, "texture_detail");
            go_to(&mut s, detail);
            draft::edit(&mut s, |s| {
                set_to(s, hdr, 1);
                for key in ["texture_detail", "global_illumination_quality"] {
                    let it = item(s, key);
                    let (to, _) = others(s, &it);
                    set_to(s, it, to);
                }
            });
            s.menu.look.pad = pad;
            let kind = if pad { "pad" } else { "keys" };
            save_picture(&view(&mut s), (w, h), dir.join(format!("foot-{kind}-waiting.ppm")));
            s.menu.look.foot = Some(FOOT_APPLY);
            save_picture(&view(&mut s), (w, h), dir.join(format!("foot-{kind}-picked.ppm")));
            s.menu.look.foot = None;
            for (name, ask) in [("unsaved", Ask::Unsaved(After::Close)), ("discard", Ask::Discard), ("restart", Ask::Restart(None))] {
                s.menu.look.ask = Some(ask);
                save_picture(&view(&mut s), (w, h), dir.join(format!("ask-{kind}-{name}.ppm")));
            }
            s.menu.look.ask = None;
        }
        let _ = std::fs::remove_dir_all(own);
    }

    #[test]
    #[ignore = "writes a picture; run with LARP_MENU_SHOT"]
    fn look_picture_russian() {
        let Some(path) = std::env::var_os("LARP_MENU_SHOT") else { return };
        save_picture(&russian_sample(), (1920, 1080), path.into());
    }

    fn save_picture(view: &View, (w, h): (u32, u32), path: std::path::PathBuf) {
        let (w, h, px) = paint(view, w, h).unwrap();
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for p in px {
            ppm.extend_from_slice(&p[..3]);
        }
        std::fs::write(path, ppm).unwrap();
    }
}
