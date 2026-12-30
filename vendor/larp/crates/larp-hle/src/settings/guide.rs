//! What the menu says of an option beside its description: how much of the
//! PC it can take.
//!
//! The levels are estimates from what each option makes the game or larp do,
//! not measurements, and the menu calls them that. They say how much the
//! option can move the load between its lowest and its highest value.

use Impact::{High, Low, Medium, None as No};

/// How much an option can move the load on one part of the PC.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Impact {
    None,
    Low,
    Medium,
    High,
}

impl Impact {
    /// The message with its name.
    pub(super) fn key(self) -> &'static str {
        match self {
            No => "look.impact.none",
            Low => "look.impact.low",
            Medium => "look.impact.medium",
            High => "look.impact.high",
        }
    }
}

/// The load of one option on the graphics card, the processor and the card's memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Load {
    pub(super) gpu: Impact,
    pub(super) cpu: Impact,
    pub(super) memory: Impact,
}

const fn load(gpu: Impact, cpu: Impact, memory: Impact) -> Load {
    Load { gpu, cpu, memory }
}

/// Each graphics option's load, by the key of its row (`console`, `heap` and
/// the like for rows that are no option of the file).
const LOADS: &[(&str, Load)] = &[
    ("console", load(High, Low, High)),
    ("graphics_preset", load(High, No, High)),
    ("high_end_preset", load(High, Medium, Medium)),
    ("small_card", load(High, Medium, High)),
    ("resolution", load(High, No, High)),
    ("frame_rate", load(High, High, No)),
    ("background_fps", load(High, High, No)),
    ("tearing", load(No, No, Low)),
    ("stretch", load(No, No, No)),
    ("gamma", load(No, No, No)),
    ("exposure", load(No, No, No)),
    ("hdr", load(Low, No, Low)),
    // Upscaling and frames.
    ("upscaler", load(High, No, Low)),
    ("upscaler_mode", load(High, No, Medium)),
    ("upscaler_sharpening", load(Low, No, No)),
    ("upscaler_stabilise", load(Low, No, No)),
    ("ray_reconstruction", load(Medium, No, Medium)),
    ("dlss_preset", load(Medium, No, Low)),
    ("scaling_mode", load(High, No, Medium)),
    ("taa", load(Low, No, No)),
    ("frame_generation", load(Medium, Low, Medium)),
    ("frame_generator", load(Medium, Low, Medium)),
    ("fg_backend", load(Low, Low, No)),
    ("mfg_unlocker", load(Medium, No, Low)),
    ("reflex", load(Low, Low, No)),
    ("antilag2", load(Low, Low, No)),
    // Light and reflections.
    ("global_illumination_quality", load(High, Low, Medium)),
    ("reflection_quality", load(High, Low, Medium)),
    ("lighting_quality", load(Medium, No, No)),
    ("mirror_quality", load(Medium, Low, Medium)),
    ("ssro_sample_count", load(Medium, No, No)),
    ("subsurface_scatter_quality", load(Low, No, No)),
    ("alpha_transmission", load(Low, No, No)),
    ("bvh_quality", load(Medium, Medium, Medium)),
    ("timecycle_quality", load(Low, No, No)),
    ("lamp_contact_shadows", load(Low, No, No)),
    // Shadows.
    ("directional_shadow_quality", load(Medium, Low, Medium)),
    ("rt_directional_shadows", load(High, Low, Low)),
    ("shadow_sharpness", load(No, No, No)),
    ("local_shadow_quality", load(Medium, Low, Medium)),
    ("lamp_shadow_reach", load(Medium, Low, No)),
    ("rt_local_shadows", load(High, Low, Low)),
    ("rt_dynamic_shadows", load(Medium, Low, Low)),
    ("rt_lod_light_shadows", load(Medium, No, No)),
    ("directional_screen_space_shadow_quality", load(Medium, No, No)),
    ("shadow_soft_shadows", load(Medium, No, No)),
    ("shadow_long_shadows", load(Low, No, No)),
    ("shadow_grass_shadows", load(Medium, Low, No)),
    ("shadow_particle_shadows", load(Low, No, No)),
    ("shadow_alpha_shadow_quality", load(Medium, No, No)),
    ("shadow_alpha_tinted_shadows", load(Low, No, No)),
    ("world_height_shadow_quality", load(Low, No, No)),
    // Textures.
    ("texture_detail", load(Low, No, High)),
    ("texture_upgrades_a_frame", load(Low, Low, Medium)),
    ("texture_streaming_quality", load(Low, Low, Medium)),
    ("texture_level_bias", load(Low, No, Low)),
    ("decoration_texture_shift", load(Low, No, Medium)),
    ("people_texture_limit", load(No, No, Medium)),
    ("people_props_texture_limit", load(No, No, Medium)),
    ("vehicle_texture_limit", load(No, No, Medium)),
    ("weapon_texture_limit", load(No, No, Low)),
    ("pom_quality", load(Medium, No, No)),
    ("decal_quality", load(Low, No, Low)),
    ("texture_distance_all", load(Low, No, High)),
    ("texture_distance_high_mat", load(Low, No, Medium)),
    ("texture_distance_medium_mat", load(Low, No, Medium)),
    ("texture_distance_low_mat", load(Low, No, Medium)),
    ("texture_distance_buildings", load(Low, No, Medium)),
    ("texture_distance_objects", load(Low, No, Medium)),
    ("texture_distance_hd_models", load(Low, No, Medium)),
    ("texture_distance_lone_hd", load(Low, No, Medium)),
    ("texture_distance_distant", load(Low, No, Medium)),
    ("texture_distance_far_1", load(Low, No, Medium)),
    ("texture_distance_far_2", load(Low, No, Medium)),
    ("texture_distance_far_3", load(Low, No, Medium)),
    ("texture_distance_far_4", load(Low, No, Medium)),
    // Distance and detail.
    ("draw_scale", load(High, Medium, Medium)),
    ("object_detail_distance", load(Medium, Medium, Medium)),
    ("grass_lod", load(Medium, Low, Low)),
    ("small_cull_threshold", load(Medium, Medium, Low)),
    ("tree_quality", load(Medium, Low, Medium)),
    ("tree_tessellation_enabled", load(Medium, No, No)),
    ("tessellation", load(Medium, No, No)),
    ("imposter_quality", load(Low, No, Medium)),
    ("vehicle_hd_count", load(Medium, Low, Medium)),
    ("vehicle_lod_bias", load(Medium, Low, Medium)),
    ("damage_models_enabled", load(No, Low, Medium)),
    // Hair, fur and particles.
    ("hair_simulation_quality", load(Medium, No, Low)),
    ("hair_gpu_memory_budget", load(Low, No, Medium)),
    ("fur_display_quality", load(Medium, No, No)),
    ("particle_quality", load(Medium, Medium, Low)),
    ("deepsurface_quality", load(Medium, Low, Low)),
    // Water and volumetrics.
    ("water_quality", load(Medium, No, Low)),
    ("water_lighting_quality", load(Medium, No, No)),
    ("water_reflection_ssr", load(Medium, No, No)),
    ("water_reflection_res_x", load(Medium, No, Low)),
    ("water_reflection_res_y", load(Medium, No, Low)),
    ("water_simulation_quality", load(Medium, Low, Low)),
    ("water_surface_wave_sim_quality", load(Medium, Low, Low)),
    ("water_tessellation_quality", load(Medium, No, No)),
    ("volumetrics_quality", load(High, No, Low)),
    ("volumetrics_lighting_quality", load(Medium, No, Low)),
    ("volumetrics_raymarch_resolution_unclamped", load(High, No, Low)),
    // Post-processing.
    ("motion_blur", load(Low, No, No)),
    ("motion_blur_limit", load(Low, No, No)),
    ("motion_blur_scale", load(Low, No, No)),
    ("vignette", load(No, No, No)),
    ("screen_gradient", load(No, No, No)),
    ("film_grain", load(No, No, No)),
    ("lens_flares", load(Low, No, No)),
    ("color_filter", load(No, No, No)),
    ("lens_flares_screen_res_div_exponent", load(Low, No, No)),
    ("heat_haze", load(Low, No, No)),
    ("depth_of_field", load(Low, No, No)),
    // The game's renderer.
    ("transfer_queues_enabled", load(No, Low, No)),
    ("vrs_enabled", load(Low, No, No)),
    ("map_msaa", load(Low, No, Low)),
    // Memory.
    ("stream_budget", load(No, Low, High)),
    ("card_budget", load(Low, Low, High)),
    ("nvapi_cvv", load(Low, Low, Low)),
];

/// The load of the row `key`; none for a row that has nothing to do with speed.
pub(super) fn load_of(key: &str) -> Option<Load> {
    LOADS.iter().find(|(k, _)| *k == key).map(|&(_, load)| load)
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_game::settings::{Page, SETTINGS};

    /// Every graphics option of the game says what it costs, and no line is
    /// left for an option that is gone (`larp_game::settings::RETIRED_KEYS`).
    #[test]
    fn every_advanced_option_has_a_load() {
        for s in SETTINGS.iter().filter(|s| s.page == Page::Untested) {
            assert!(load_of(s.key).is_some(), "{}", s.key);
        }
        for key in larp_game::settings::RETIRED_KEYS {
            assert!(load_of(key).is_none(), "{key} is gone");
        }
        let rows = ["console"];
        for (i, (key, _)) in LOADS.iter().enumerate() {
            let known = SETTINGS.iter().any(|s| s.key == *key) || super::super::extra::start(key).is_some() || rows.contains(key);
            assert!(known, "{key} is no row");
            assert!(LOADS[..i].iter().all(|(k, _)| k != key), "{key} twice");
        }
    }
}
