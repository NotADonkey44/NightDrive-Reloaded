using System;
using System.Collections.Generic;

// Source-grounded default display text for the runtime switches on the
// Graphics, Audio and Performance pages (RuntimeSettingsCatalog, 212 keys).
//
// Value(key) answers one question: when a person leaves a control at "Runtime
// default", the launcher writes no variable to the launch environment, so
// what does larp do then? Every label below is read from the reader in
// vendor/larp that parses the variable (the file is named beside it), not
// from the launcher's catalogue prose or from a guess.
//
// Two things about the real defaults this file exists to get right:
//   * Switches are not all off by default. A reader that tests for an off
//     word (larp_core::switch::asked(..) == Some(false), or an on-word-only
//     exact match on some other word) is ON unless told otherwise; a reader
//     that tests for an on word (larp_core::switch::on, exact_on(.., "1")) is
//     OFF unless asked for. Each entry's comment names which applies.
//   * The runtime's fast-defaults set (apps/larp/src/fast_defaults.rs) writes
//     a value for 20 of these switches at the start of a normal run, before
//     any reader looks: 6 shader switches (Part::Shaders, also kept after one
//     crash) and 14 submission switches (Part::All). The labels below are the
//     effective default of a normal launch with LARP_FAST_DEFAULTS left at its
//     own default (on, switch::asked_in(..).unwrap_or(true)). Safe Mode and a
//     start after a crash can leave them at the reader's own default instead:
//     one crash keeps only the six shader defaults; two crashes keep none.
//     See fast_defaults.rs "Part"; labels describe normal launch policy.
//
// A label such as "Automatic (hardware dependent)" is the runtime's own
// policy where the default depends on the GPU, CPU, RAM, Wine or the title's
// own setting rather than being one fixed word. Null means there is no
// grounded answer for that key, so the caller decides what to show (for
// example the last run's value).
internal static class SettingDefaults {
    static readonly Dictionary<string,string> Defaults=new(StringComparer.Ordinal) {
        // dstorage.rs set_staging_buffer_size: no override preserves the title's request.
        {"LARP_DSTORAGE_STAGING_MB","Title request (32 MiB on the supported title)"},
        // dstorage.rs STARTED: CPU/RAM cap, then at most four on UMA.
        {"LARP_DSTORAGE_WORKERS","Automatic (CPU, RAM and GPU dependent)"},
        // Night Drive mips.rs ahead-budget parser.
        {"LARP_NIGHTDRIVE_MIPS_AHEAD_MIB","64 MiB"},
        {"--stream-budget","Automatic (title and available memory)"},
        {"--card-budget","Automatic (GPU memory budget)"},
        // ==================================================================
        // Graphics: display, image quality, upscaling, ray tracing, textures
        // ==================================================================
        // larp-game Target::HudScale layer_default() "100%" (crates/larp-game/src/settings.rs).
        {"LARP_HUD_SCALE","100%"},
        // theme.rs Mode::parse: unset -> Auto (follows the Windows app theme).
        {"LARP_DARK_TITLE","Auto (follows Windows theme)"},
        // host.rs Borderless: switch::on, off unless LARP_NO_TEARING or an oversized output composes.
        {"LARP_BORDERLESS_COMPOSED","Off"},
        // host.rs Borderless.exact: switch::on.
        {"LARP_BORDERLESS_EXACT","Off"},
        // bink.rs parse_mode: Off unless LARP_SKIP_BINK asks for a mode; switch::on here.
        {"LARP_SKIP_INTRO","Off"},
        // letterbox.rs resolve_mode: unset -> Mode::Auto (applies on ultrawide outputs only).
        {"LARP_NO_LETTERBOX","Auto (ultrawide only)"},
        // hud_layout.rs virtual_hud_said: only the exact value "1" enables it.
        {"LARP_EXPERIMENTAL_VIRTUAL_HUD","Off"},
        // photos.rs switched_on: switch::asked_in(..).unwrap_or(true).
        {"LARP_PHOTO_SAVE","On"},
        // larp-game Target::HudPlacement layer_default() "centered".
        {"LARP_HUD_PLACEMENT","Centered"},
        // larp-game Target::Exposure layer_default() "0.0 EV".
        {"LARP_EXPOSURE","0 EV"},
        // hdr.rs: env_max_nits unset -> None -> the display's own EDID peak (mouse over the layer default).
        {"LARP_HDR_MAX_NITS","Display's own (EDID)"},
        // hdr.rs env_paper_white: unset -> 150.0 nits (layer default "150 nits").
        {"LARP_HDR_PAPER_WHITE","150 nits"},
        // larp-game Target::Sharpening layer_default() "0.2".
        {"LARP_SHARPENING","0.2"},
        // larp-game Target::ShadowSharpness layer_default() "off".
        {"LARP_SHADOW_SHARPNESS","Off"},
        // dof.rs: asked(..) == Some(false) leaves out the blur; unset keeps it.
        {"LARP_DEPTH_OF_FIELD","On"},
        // by_hash.rs heat_haze_left_out: unset keeps the title's haze.
        {"LARP_HEAT_HAZE","On"},
        // by_hash.rs lamp_contact_shadows_left_out: unset keeps the title's picture; only an off word leaves them out.
        {"LARP_LAMP_CONTACT_SHADOWS","On"},
        // hair_shadows.rs start(): unset patches (retail 1.0.2.1 build only).
        {"LARP_HAIR_SUN_SHADOWS","On (supported game versions)"},
        // reflection_tiles.rs start(): unset patches (retail 1.0.2.1 build only).
        {"LARP_REFLECTION_TILE_LISTS","On (supported game versions)"},
        // gi_probe_spacing.rs start(): unset patches (retail 1.0.2.1 build only).
        {"LARP_GI_PROBE_LIMIT","On (supported game versions)"},
        // shadow_drawing.rs: switch::on.
        {"LARP_SHADOW_BY_DRAWING","Off"},
        // emit/mod.rs LodDither::read: empty -> Kept (the title's LOD fade is kept).
        {"LARP_LOD_DITHER","Title's fade kept"},
        // larp-game Target::WeatherFix layer_default() "off".
        {"LARP_WEATHER_FIX","Off"},
        // larp-game Target::WeatherRainSky layer_default() "off".
        {"LARP_WEATHER_RAIN_SKY","Off"},
        // water_order.rs asked_mode: unset -> Mode::Off.
        {"LARP_WATER_DISTURBER_ORDER","Off"},
        // population.rs share(None): no hook, the title's own density (1.0).
        {"LARP_CROWD_DENSITY","1.0 (game's own)"},
        // population.rs share(None): no hook, the title's own density (1.0); small card profile may lower it.
        {"LARP_TRAFFIC_DENSITY","1.0 (game's own)"},
        // dlss.rs preset_override: none -> default_preset(arch, quality) (depends on GPU and mode).
        {"LARP_DLSS_PRESET","Automatic (by GPU and mode)"},
        // larp-game Target::Stabilise layer_default() "on".
        {"LARP_DLSS_STABILISE","On"},
        // dlss.rs bias_mask_wanted: unset and any non-off word mean on.
        {"LARP_DLSS_BIAS_MASK","On"},
        // dlss.rs parse_negate_jitter: only the word "negate".
        {"LARP_DLSS_JITTER","Off"},
        // dlss.rs: switch::on.
        {"LARP_DLSS_LOG","Off"},
        // dlss.rs: switch::asked(..).unwrap_or(true).
        {"LARP_UPSCALER_CAMERA","On"},
        // dlss.rs waits_for_start_on: live unless native Windows AMD (waits for the next start).
        {"LARP_UPSCALER_LIVE","Automatic (waits for start on AMD Windows)"},
        // hle/settings.rs: switch::exact_on("1").
        {"LARP_ALLOW_TAA_OFF","Off"},
        // host.rs: switch::on.
        {"LARP_ALLOW_NO_RT","Off"},
        // rr/water.rs setting(): switch::asked_in(..).unwrap_or(false).
        {"LARP_RR_WATER","Off"},
        // rt.rs leaves_out_for: unset -> on only for the endless ray-tracing program on AMD, not Wine.
        {"LARP_DROP_UNBUILT_RT","Automatic (on for AMD Windows)"},
        // nvapi.rs cvv_asked: ASKED starts false.
        {"LARP_CVV","Off"},
        // larp-game Target::SmallCard layer_default() "off".
        {"LARP_SMALL_CARD","Off"},
        // texheap.rs block_for(card memory): 64 MiB, or 32 MiB under 10 GiB VRAM.
        {"LARP_TEXHEAP_MB","Automatic (32 MiB under 10 GiB VRAM, else 64 MiB)"},
        // texheap.rs asked_fit: only an on word enables it.
        {"LARP_TEXHEAP_FIT","Off"},
        // poolheap.rs heap_most_of(None): HEAP_MOST_MB = 512.
        {"LARP_ALIAS_HEAP_MAX_MB","512 MB"},
        // cardmem.rs parse_alias_share_override(None): None, picked by card, budget and pool size.
        {"LARP_ALIAS_SHARE","Automatic (hardware dependent)"},
        // poolheap.rs first_uses_enabled: switch::asked_in(..).unwrap_or(false).
        {"LARP_ALIAS_INIT","Off"},
        // barriers.rs: switch::asked(..).unwrap_or(true).
        {"LARP_ALIAS_WAITS","On"},
        // cardmem.rs vram_reserve_for: off unless asked.
        {"LARP_VRAM_RESERVE","Off"},
        // host.rs: switch::asked(None) leaves detection to D3D12/Wine.
        {"LARP_UMA","Automatic (detected from D3D12/Wine)"},

        // ==================================================================
        // Audio: processing, voices, scheduling, controller audio routing
        // ==================================================================
        // dsp.rs: switch::asked_in(..).unwrap_or(true).
        {"LARP_DSP_REVERB","On"},
        // audio.rs: switch::on.
        {"LARP_AUDIO_LOCK","Off"},
        // audio.rs wake_decoder_impl: default_workers = 1 in production builds.
        {"LARP_XMA_WORKERS","1"},
        // audio.rs xma_priority(None, sound_threads_on): Pro Audio MMCSS class at AVRT_PRIORITY_HIGH, no offset.
        {"LARP_XMA_PRIORITY","Windows-managed audio priority"},
        // audio.rs parse_sound_threads: on unless 0/off.
        {"LARP_SOUND_THREADS","On"},
        // waits.rs pacer_places_of(None): MAX_PACER_THREADS = 6.
        {"LARP_SOUND_PACERS","6"},
        // haptics.rs parse_haptics_setting(None): Auto.
        {"LARP_DS_HAPTICS","Auto"},
        // haptics.rs gain_from_text: DEFAULT_GAIN_DB = 8.0 (not 0).
        {"LARP_HAPTICS_GAIN_DB","8 dB"},
        // haptics.rs: env_flag (only 1/on/true/yes).
        {"LARP_HAPTICS_LOG","Off"},
        // taps.rs: switch::asked(..).unwrap_or(true).
        {"LARP_PAD_TAPS","On"},
        // playstation.rs: env_flag (only 1/on/true/yes).
        {"LARP_PAD_EFFECTS_LOG","Off"},
        // playstation.rs parse_trigger_setting(None): Auto.
        {"LARP_DS_TRIGGERS","Auto"},
        // playstation.rs configured_trigger_intensity / ps5_trigger Intensity::parse(None): Strong.
        {"LARP_DS_TRIGGER_STRENGTH","Strong"},
        // playstation.rs parse_wall_mode: only "wall"; unset is the dynamic vibration (28-80 Hz).
        {"LARP_DS_TRIGGER_RUMBLE","Dynamic vibration (28-80 Hz)"},
        // touchpad.rs parse_mode(None): Full.
        {"LARP_DS_TOUCHPAD","Auto (full)"},
        // playstation.rs configured_lightbar: None, follows the title's live light bar.
        {"LARP_DS_LIGHTBAR","Follows the title"},
        // playstation.rs parse_dualsense_mode(None): Mode::Auto.
        {"LARP_DUALSENSE","Auto"},

        // ==================================================================
        // Performance: pacing, generation, memory, storage, compilation,
        // scheduling, submission, diagnostics, the runtime's own panel
        // ==================================================================
        // reflex.rs parse_sleep_enabled: on unless an off word.
        {"LARP_REFLEX_SLEEP","On"},
        // reflex.rs min_queue_requested: switch::asked(..).unwrap_or(false).
        {"LARP_REFLEX_MIN_QUEUE","Off"},
        // reflex/cpu_limit.rs: switch::exact_on("auto").
        {"LARP_REFLEX_CPU_SLEEP","Off"},
        // larp-game Target::AntiLag2 layer_default() "off".
        {"LARP_ANTILAG2","Off"},
        // fsrfg.rs parse_proxy_setting: opt-in (default off); AMD on native Windows only.
        {"LARP_FSR_PROXY","Off"},
        // fsrfg.rs parse_proxy_ui_setting: on unless an off word.
        {"LARP_FSR_PROXY_UI","On"},
        // slfg.rs asks_streamline / prefer(): NGX by default, Streamline only when named (or picked for the MFG Unlocker).
        {"LARP_FG_BACKEND","NGX (larp's own)"},
        // hudless.rs: on unless an off word.
        {"LARP_FG_HUDLESS","On"},
        // dlssfg.rs pace_from_made_value: switch::asked_in(..).unwrap_or(true).
        {"LARP_FG_PACE_MADE","On"},
        // dlssfg.rs even_steps_value: switch::asked_in(..).unwrap_or(true).
        {"LARP_FG_EVEN_STEPS","On"},
        // dlssfg.rs midframe_default: on where the graphics queue count is read (vkd3d-proton), else off.
        {"LARP_FG_MIDFRAME","Automatic (on under Wine/Proton)"},
        // fgcar/mod.rs: switch::on (opt-in).
        {"LARP_FG_CAR_FIX","Off"},
        // fgcar/mod.rs: switch::on (opt-in).
        {"LARP_FG_EDGE_FIX","Off"},
        // hudless.rs: switch::asked_in(..).unwrap_or(false).
        {"LARP_FG_HUDLESS_LAZY","Off"},
        // dlssfg.rs picture_reuse_value: switch::asked_in(..).unwrap_or(false).
        {"LARP_FG_PICTURE_REUSE","Off"},
        // dlssfg.rs: switch::asked(..).unwrap_or(false).
        {"LARP_FG_PARKED_MVFG_TRIM","Off"},
        // dlssfg.rs: switch::asked(..).unwrap_or(false).
        {"LARP_FG_ASIDE_RETIRE","Off"},
        // slfg.rs: switch::asked(..).unwrap_or(true).
        {"LARP_SL_UI","On"},
        // slfg.rs: switch::on.
        {"LARP_SL_PRESENT_QUEUE","Off"},
        // slfg.rs: switch::asked(..).unwrap_or(false).
        {"LARP_SL_UI_IDLE_SPARES","Off"},
        // slfg.rs: switch::asked(..).unwrap_or(false).
        {"LARP_SL_INPUT_IDLE_TRIM","Off"},
        // dlssfg.rs: switch::on.
        {"LARP_SLFG_NO_CAMERA","Off"},
        // slfg.rs: unset -> 4.
        {"LARP_SL_BUFFERS","4"},
        // slfg.rs: only the exact value 0 skips the signature check; unset verifies.
        {"LARP_STREAMLINE_VERIFY","Verify"},
        // host.rs swap_buffers: BUFFERS = 2, or 3 on a Wine UMA host with frame generation.
        {"LARP_SWAP_BUFFERS","2 (3 on Wine UMA with frame generation)"},
        // cardmem.rs pool_headroom_for: 224 MB on a 6-10 GB AMD card on native Windows, else 0.
        {"LARP_POOL_HEADROOM_MB","Automatic (224 MB on 6-10 GB AMD Windows)"},
        // host.rs host_ram_floor_from(None): 768.
        {"LARP_HOST_RAM_FLOOR_MB","768 MB"},
        // pager.rs elastic_asked: switch::asked(..).unwrap_or(true).
        {"LARP_STREAM_ELASTIC","On"},
        // hooks.rs stream_stop: patches unless an off word.
        {"LARP_STREAM_STOP","On"},
        // lod_governor.rs mode_of(None): Mode::Auto (small cards only).
        {"LARP_LOD_GOVERNOR","Automatic (small cards only)"},
        // mips.rs: switch::on (not in the fast-defaults set on purpose).
        {"LARP_MIP_AHEAD_PRESSURE","Off"},
        // heaps.rs compact_card_heaps: switch::on.
        {"LARP_COMPACT_CARD_HEAPS","Off"},
        // heaps.rs geometry_heaps: switch::asked(..).unwrap_or(false).
        {"LARP_GEOMETRY_HEAPS","Off"},
        // heaps.rs: word_in("0"/"1") == "1"; unset is off.
        {"LARP_CARD_SPLIT","Off"},
        // shadow.rs: switch::on.
        {"LARP_UMA_SINGLE_COPY","Off"},
        // host.rs: switch::on (and a UMA host).
        {"LARP_INLINE_SMALL_COPIES","Off"},
        // host.rs: switch::on.
        {"LARP_SWEEP_SETTLE","Off"},
        // staging.rs: switch::asked(..).unwrap_or(false).
        {"LARP_STAGING_CARD_CAP","Off"},
        // memory.rs: only the trimmed value "1".
        {"LARP_MEMORY_ORPHANS","Off"},
        // texture.rs: switch::asked(..).unwrap_or(false).
        {"LARP_ALIAS_THROUGH_IDLE_TRIM","Off"},
        // host.rs bind_spare_trim_value: switch::asked_in(..).unwrap_or(false).
        {"LARP_BIND_SPARE_TRIM","Off"},
        // pieces.rs: switch::asked_in(..).unwrap_or(false).
        {"LARP_GEOMETRY_EMPTY_TRIM","Off"},
        // heaps.rs: switch::asked_in(..).unwrap_or(true).
        {"LARP_LOCAL_SPARE_PRESSURE_TRIM","On"},
        // sparse.rs: switch::on.
        {"LARP_SPARSE_IDLE_FULL_CARD","Off"},
        // overlay/card.rs: switch::on.
        {"LARP_OVERLAY_CARD_COPY","Off"},
        // overlay/card.rs trim_value: switch::asked_in(..).unwrap_or(false).
        {"LARP_OVERLAY_CARD_IDLE_TRIM","Off"},
        // sharpen.rs: switch::asked(..) == Some(true).
        {"LARP_NIS_IDLE_COPY_TRIM","Off"},
        // stabilise.rs: switch::asked_in(..).unwrap_or(false).
        {"LARP_STABILISE_LAZY_HISTORY","Off"},
        // rr/convert.rs: switch::asked(..) == Some(true).
        {"LARP_RR_IDLE_GUIDES_TRIM","Off"},
        // rr/hit.rs: switch::asked(..).unwrap_or(false).
        {"LARP_RR_HIT_IDLE_TRIM","Off"},
        // archive_cache.rs open_archive: unset follows the DirectStorage past-cache policy.
        {"LARP_ARCHIVE_CACHE","Automatic (follows DirectStorage policy)"},
        // read_again.rs on(): switch::asked(..) != Some(false).
        {"LARP_READ_AGAIN","On"},
        // dstorage/past_cache.rs wanted: on under 22 GiB of RAM, never under Wine.
        {"LARP_DSTORAGE_DIRECT","Automatic (on under 22 GiB RAM, not Wine)"},
        // dstorage/joined.rs: switch::asked(..).unwrap_or(true).
        {"LARP_DSTORAGE_JOIN_READS","On"},
        // dstorage/drive_wait.rs: switch::asked(..).unwrap_or_else(|| !on_wine()).
        {"LARP_DSTORAGE_READ_PRIORITY","On (off under Wine)"},
        // dstorage.rs env_switch_enabled: switch::asked(..) == Some(true).
        {"LARP_DSTORAGE_POLL_WAIT","Off"},
        // dstorage.rs env_switch_enabled: switch::asked(..) == Some(true).
        {"LARP_DSTORAGE_RESOURCE_RETRY","Off"},
        // dstorage.rs env_switch_enabled: switch::asked(..) == Some(true).
        {"LARP_DSTORAGE_BARRIER_PRIO","Off"},
        // dstorage/store.rs: switch::on.
        {"LARP_DSTORAGE_CACHE_ZLIB","Off"},
        // dstorage/store.rs: switch::asked(..) == Some(true) (diagnostics builds only).
        {"LARP_DSTORAGE_CACHE_CHECK","Off"},
        // fast_defaults.rs: switch::asked_in(..).unwrap_or(true); the set is applied at start.
        {"LARP_FAST_DEFAULTS","On"},
        // fast_defaults.rs SHADERS sets "1279" at a normal start; reader alone (emit/mod.rs parse_shader_opt) defaults to opt::DEFAULT = 127.
        {"LARP_SHADER_OPT","1279"},
        // fast_defaults.rs SHADERS sets "1"; emit/mod.rs alone defaults off (switch::asked(..).unwrap_or(false)).
        {"LARP_SHADER_D2","On"},
        // emit/mod.rs: switch::asked(..).unwrap_or(false).
        {"LARP_SHADER_STRUCT_LIFT","Off"},
        // fast_defaults.rs SHADERS sets "1"; lower.rs alone defaults off and only takes effect on NVIDIA hosts.
        {"LARP_FAST_BUF_ADDR","On (NVIDIA hosts)"},
        // fast_defaults.rs SHADERS sets "1"; shader_replace.rs alone defaults off (only the exact text "1").
        {"LARP_FAST_REPLACE","On"},
        // fast_defaults.rs SHADERS sets "1"; lower.rs value_on alone defaults off.
        {"LARP_USER_DATA_DENSE","On"},
        // fast_defaults.rs SHADERS sets "1"; lower.rs value_on alone defaults off.
        {"LARP_USER_TABLE_WORDS","On"},
        // emit/mod.rs LoopFold::read(None): Off.
        {"LARP_LOOP_FOLD","Off"},
        // fast_defaults.rs RUNTIME sets "flush"; placement.rs alone defaults to keep.
        {"LARP_DENORMALS","Flush to zero"},
        // host.rs barycentrics_emulation: emulated only where the GPU lacks SV_Barycentrics.
        {"LARP_EMULATE_BARYCENTRICS","Automatic (hardware dependent)"},
        // pipeline/make.rs glass_skipped: left out only on native Windows AMD when unset.
        {"LARP_AMD_GLASS_PREPASS","Automatic (off on native Windows AMD)"},
        // pipeline/host.rs conservative_left_out: left out on Windows RDNA 3 for the cable mesh when unset.
        {"LARP_MESH_CONSERVATIVE","Automatic (hardware dependent)"},
        // cullfirst.rs: switch::asked_in(..).unwrap_or(true).
        {"LARP_CULL_FIRST","On"},
        // host.rs background_work_off: off on Intel, on elsewhere.
        {"LARP_D3D12_BACKGROUND","Automatic (off on Intel, on elsewhere)"},
        // pipeline/refill.rs: switch::asked(..).unwrap_or(true).
        {"LARP_DRIVER_CACHE_FILL","On"},
        // drivercache.rs Early::read: unset -> Beside (background early check).
        {"LARP_DRIVER_CACHE_EARLY","Early (background)"},
        // drivercache.rs decide: off unless an explicit on word (auto is off too).
        {"LARP_DRIVER_CACHE_TRIM","Off"},
        // framereset.rs: switch::asked(..).unwrap_or(true).
        {"LARP_RESET_GUARD","On"},
        // pipeline/manifest.rs parse_mode: On unless an off word or verify.
        {"LARP_WARM_MANIFEST","On"},
        // run.rs keep_graphics_pipelines: only the settings.ini value "on" when the variable is unset.
        {"LARP_KEEP_GRAPHICS_PIPELINES","Off (unless the settings file sets on)"},
        // pipeline/make.rs parse_keep_drawn_pipelines: on unless an off word (and not a preload run).
        {"LARP_KEEP_DRAWN_PIPELINES","On"},
        // pipeline/make.rs parse_keep_world_load: asked.unwrap_or(true).
        {"LARP_KEEP_WORLD_LOAD","On"},
        // pipeline/blobs.rs blobs_switch: on unless 0/off.
        {"LARP_PIPELINE_BLOBS","On"},
        // pipeline/blobs.rs: switch::exact_on("1").
        {"LARP_PIPELINE_PACKS","Off"},
        // pipeline/make.rs preload_card_tenths_for: 6 on AMD Windows, 0 elsewhere.
        {"LARP_PRELOAD_CARD_TENTHS","Automatic (6 on AMD Windows, else 0)"},
        // pipeline/make.rs worker_stack: 64 MiB under Wine, the platform default elsewhere.
        {"LARP_WORKER_STACK_MB","Automatic (64 MB under Wine, else platform default)"},
        // pipeline/make.rs parse_quad_variant_wait: only the trimmed value "1".
        {"LARP_QUAD_VARIANT_WAIT","Off"},
        // pipeline/make.rs: switch::exact_on("1").
        {"LARP_PIPELINE_HOT_HISTORY","Off"},
        // pipeline/make.rs parse_title_compile_limit: asked.unwrap_or(true).
        {"LARP_TITLE_COMPILE_LIMIT","On"},
        // pipeline/make.rs guard_for: WINDOWS_AMD_DEFAULTS is false, so unset is off on Windows.
        {"LARP_COMPILER_GUARD","Off"},
        // pipeline/make.rs warm_bad_disabled: read unless the switch is an off word.
        {"LARP_WARM_BAD","On"},
        // work_queue.rs low_cpu_guard_for: on at 8 or fewer logical processors.
        {"LARP_LOW_CPU_GUARD","Automatic (on at 8 or fewer logical processors)"},
        // placement.rs: switch::asked(..) == Some(true).
        {"LARP_BACKGROUND_QUIET","Off"},
        // placement.rs parse_background: None unless switched on.
        {"LARP_BACKGROUND_EFFICIENT","Off"},
        // placement.rs: switch::asked(..) == Some(true).
        {"LARP_SHADOW_HYBRID_WORKERS","Off"},
        // pipeline/make.rs: switch::on, plus background::pipelines() (off unless an efficient-core background was opted in).
        {"LARP_BOOST_BUSY_WORKERS","Off"},
        // placement.rs parse_mode(None): Mode::Fast.
        {"LARP_CORES","Fast cores"},
        // list/thin.rs threads_in: cpus - 2 clamped to 1..10 (or ..8 above 12 logical CPUs).
        {"LARP_THIN_THREADS","Automatic (processor dependent)"},
        // placement.rs: switch::asked(..) != Some(false).
        {"LARP_THIN_LAYOUT","On"},
        // list/thin.rs: switch::asked(..) == Some(true).
        {"LARP_THIN_CAP_16T","Off"},
        // hooks.rs: only the word "block"; unset is one lock.
        {"LARP_TABLE_LOCKS","One lock"},
        // subrender.rs asked(most, None): the build's maximum, 8 on retail 1.0.2.1 (BUILT 5 + 5 added, capped at 8).
        {"LARP_SUBRENDER_WORKERS","Automatic (8 on the supported game version)"},
        // subrender.rs Plan::new: disabled above BUILT (5) recording threads; the default is 8, so off.
        {"LARP_ASYNC_COMPUTE","Off with the default 8 rendering workers"},
        // list/thin/merge.rs: switch::exact_on("1").
        {"LARP_MERGE_TITLE_LISTS","Off"},
        // subrender/schedule.rs: switch::word_in(..) == Some("1").
        {"LARP_REA_SCHED","Off"},
        // kernel.rs parse_title_priority_max(None): None, the title's own priorities are kept.
        {"LARP_TITLE_PRIORITY_MAX","No cap (title's own)"},
        // kernel.rs parse_title_priority_min(None): None, the title's own priorities are kept.
        {"LARP_TITLE_PRIORITY_MIN","No floor (title's own)"},
        // queues.rs parse_one_queue: switch::asked_in(..).unwrap_or(false).
        {"LARP_ONE_QUEUE","Off"},
        // fast_defaults.rs RUNTIME sets "1"; queues.rs alone falls back to a second DIRECT queue when unset.
        {"LARP_NATIVE_COMPUTE_QUEUE","On"},
        // barriers.rs: switch::on.
        {"LARP_LAZY_BARRIERS","Off"},
        // fast_defaults.rs RUNTIME sets "1"; barriers.rs alone defaults to switch::on = off.
        {"LARP_SCOPED_RT_BARRIERS","On"},
        // fast_defaults.rs RUNTIME sets "1"; barrier_compiler.rs alone is switch::on = off.
        {"LARP_BARRIER_COMPILER","On"},
        // fast_defaults.rs RUNTIME sets "1"; barriers.rs alone is switch::on = off.
        {"LARP_BATCH_COPY_BARRIERS","On"},
        // fast_defaults.rs RUNTIME sets "1"; barriers.rs alone is switch::on = off.
        {"LARP_COMPUTE_COPY_DIRECT","On"},
        // fast_defaults.rs RUNTIME sets "1"; direct_stream_ops.rs alone is switch::on = off.
        {"LARP_ASYNC_READBACK_COPY","On"},
        // fast_defaults.rs RUNTIME sets "1"; heapfeed.rs alone is asked.unwrap_or(false).
        {"LARP_ASYNC_UNBLOCK_S0","On"},
        // fast_defaults.rs RUNTIME sets "1"; queue.rs alone is asked.unwrap_or(false) (and ignored while submit-ahead is on).
        {"LARP_EARLY_PREFIX_SUBMIT","On"},
        // submitahead.rs: switch::on.
        {"LARP_SUBMIT_AHEAD","Off"},
        // fast_defaults.rs RUNTIME sets "1"; host.rs alone is asked.unwrap_or(false).
        {"LARP_EXACT_UNTOLD","On"},
        // fast_defaults.rs RUNTIME sets "auto"; list/thin/startup.rs from_word alone leaves it off.
        {"LARP_DEFER_LISTS","Auto (adapts while playing)"},
        // emit/mod.rs: switch::on.
        {"LARP_DEFER_DISCARDS","Off"},
        // host.rs narrow_rt_order_from: switch::asked_in(..).unwrap_or(true).
        {"LARP_NARROW_RT_ORDER","On"},
        // host.rs fast_bind_dirty_from: switch::asked_in(..).unwrap_or(true).
        {"LARP_FAST_BIND_DIRTY","On"},
        // dirty_upload.rs: switch::on (deliberately not in the fast-defaults set).
        {"LARP_DIRTY_UPLOAD","Off"},
        // fast_defaults.rs RUNTIME sets "1"; perf_flags.rs alone is asked_in(..).unwrap_or(false).
        {"LARP_OPT_DRAW_BIND","On"},
        // fast_defaults.rs RUNTIME sets "1"; perf_flags.rs alone is asked_in(..).unwrap_or(false).
        {"LARP_UPLOAD_SINGLEFLIGHT","On"},
        // fast_defaults.rs RUNTIME sets "1"; descriptor/host/stripes.rs mode_from alone is 0 (64 slot locks).
        {"LARP_DESCRIPTOR_STRIPES","Stripes 1"},
        // perf_flags.rs env_bool flag_on: on unless 0/off.
        {"LARP_FAST_HEAP_TABLES","On"},
        // perf_flags.rs env_bool flag_on: on unless 0/off.
        {"LARP_OPT_COPY_BATCH","On"},
        // perf_flags.rs env_bool flag_on: on unless 0/off.
        {"LARP_OPT_VIEW_MIRROR","On"},
        // perf_flags.rs env_bool flag_on: on unless 0/off.
        {"LARP_OPT_LIST_REUSE","On"},
        // perf_flags.rs env_bool flag_on: on unless 0/off.
        {"LARP_OPT_FENCE_WAIT","On"},
        // perf_flags.rs env_bool flag_on: on unless 0/off.
        {"LARP_OPT_SKIP_UNTOUCHED_LISTS","On"},
        // perf_flags.rs env_bool flag_on: on unless 0/off.
        {"LARP_OPT_RELEASE_HELD","On"},
        // perf_flags.rs hold_freed: asked.unwrap_or(host.is_amd()) - on for AMD cards.
        {"LARP_HOLD_FREED","Automatic (on for AMD cards)"},
        // perf_flags.rs env_bool flag_on: on unless 0/off.
        {"LARP_GIVE_UP_LISTS","On"},
        // perf_flags.rs record_priority_mode: unset -> 0 (the title's own priorities).
        {"LARP_OPT_RECORD_PRIORITY","Off"},
        // host.rs: switch::on.
        {"LARP_GPU_TIMING","Off"},
        // host.rs: switch::on.
        {"LARP_D3D12_DEBUG","Off"},
        // cardrecord.rs Record::of: Off unless the previous run lost the card.
        {"LARP_D3D12_DRED","Off (on the start after a device loss)"},
        // host.rs: only the exact value 1.
        {"LARP_LOG_FRAME_TIMES","Off"},
        // panels.rs percent(): 100.
        {"LARP_PANEL_SCALE","100%"},
        // panels.rs opacity(): 50.
        {"LARP_PANEL_OPACITY","50%"},
        // panels.rs corner_of(""): 0, top-left.
        {"LARP_PANEL_CORNER","Top left"},
        // panels.rs colour(): COLOURS[0], black.
        {"LARP_PANEL_COLOR","Black"},
        // panels.rs shows(): visible unless an off word.
        {"LARP_PANEL_SMALL_DETAIL","On"}
    };

    // The fixed default display label for a RuntimeSettingsCatalog key, or null
    // when the key has no grounded default recorded here.
    internal static string Value(string key) {
        if(string.IsNullOrEmpty(key))return null;
        return Defaults.TryGetValue(key,out var value)?value:null;
    }
    internal static bool FastPolicy(string key)=>key is "LARP_FAST_BUF_ADDR" or "LARP_FAST_REPLACE" or "LARP_SHADER_D2" or "LARP_SHADER_OPT" or "LARP_USER_DATA_DENSE" or "LARP_USER_TABLE_WORDS" or "LARP_ASYNC_READBACK_COPY" or "LARP_ASYNC_UNBLOCK_S0" or "LARP_BARRIER_COMPILER" or "LARP_BATCH_COPY_BARRIERS" or "LARP_COMPUTE_COPY_DIRECT" or "LARP_DEFER_LISTS" or "LARP_DENORMALS" or "LARP_DESCRIPTOR_STRIPES" or "LARP_EARLY_PREFIX_SUBMIT" or "LARP_EXACT_UNTOLD" or "LARP_NATIVE_COMPUTE_QUEUE" or "LARP_OPT_DRAW_BIND" or "LARP_SCOPED_RT_BARRIERS" or "LARP_UPLOAD_SINGLEFLIGHT";
}
