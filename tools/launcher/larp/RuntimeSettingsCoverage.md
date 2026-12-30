# Runtime settings catalog coverage

`tools/launcher/larp/RuntimeSettingsCatalog.cs` is a typed catalogue of larp runtime
switches offered on the launcher's Graphics, Audio and Performance pages. This file
records where each entry's option values and numeric bounds come from, and what was
deliberately left out.

Pinned runtime: `vendor/larp` at larp `989b83495`. Existing launcher controls retain their profile keys; newer runtime options not listed here remain available through the in-game settings.

## How the catalogue is built

- **Unset by default.** Every option entry starts with `Automatic|` (an empty
  value). The launcher only writes a variable into the launch environment when a
  person picks a non-default option, so larp's own default stands until then.
- **Option values are parser-grounded.** Each option's value is a word or number the
  named reader accepts. Switches read through `larp_core::switch` accept the on words
  `1/on/true/yes` and the off words `0/off/false/no`, so they are offered as `On|1`
  and `Off|0`. Readers that accept only one exact value (for example `LARP_DS_TRIGGER_RUMBLE`,
  which takes only `wall`, or `LARP_EXPERIMENTAL_VIRTUAL_HUD`, which takes only `1`)
  get an explicit single-value list instead of a fake on/off pair.
- **Numeric bounds are parser bounds.** `Min`/`Max` are the range the reader clamps to
  or refuses outside. `Integer` is `false` for the nine entries whose reader parses a
  float (`parse::<f32>`/`f64`), so the editor accepts a decimal.
- **Bitmasks stay numeric.** `LARP_SHADER_OPT` is offered as a numeric 0-8191 field
  (the mask of every bit the parser recognises) with the bit meanings in its
  description, not as a fake enum of arbitrary combinations.
- **Excluded keys.** Already-owned launcher keys, file and folder paths, safe-mode and
  process wiring, and test/build switches are not in the catalogue; see the exclusions
  section.

## Validation

`RuntimeSettingsCatalog.Validate()` is called by the launcher self test before any
control is built. It throws on the first structural problem and checks:

1. the catalogue is non-empty;
2. every key starts with `LARP_`, has no surrounding whitespace or `|`, and is unique;
3. every page is exactly `Graphics`, `Audio` or `Performance`;
4. every entry has a group, label and description;
5. numeric entries have both `Min` and `Max`, are finite, have `Min <= Max`, have
   integer bounds when marked `Integer`, and carry no option values;
6. option entries are not marked `Integer`, have the `Automatic|` first option
   with an empty value, have `Label|value` options with non-empty unique values, and
   have at least one value besides the default.

Counts at the pinned revision: **210 entries** — Graphics 48, Audio 17, Performance 145.
24 are numeric (9 decimal, 15 integer), 188 are option lists.

## Source references

Each row names the reader in `vendor/larp` that parses the variable, as
`path:line`. Line numbers are at the pinned revision and are a starting point; the
reader's own code is the authority for the accepted values.

#### Audio — Controllers & haptics

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_DS_HAPTICS` | DualSense haptics over USB audio | options (3 values + default) | `crates/larp-hle/src/modules/gameinput/haptics.rs:562` |
| `LARP_DS_LIGHTBAR` | DualSense lightbar colour | options (6 values + default) | `crates/larp-hle/src/modules/gameinput/playstation.rs:244` |
| `LARP_DS_TOUCHPAD` | DualSense touchpad gestures | options (4 values + default) | `crates/larp-hle/src/modules/gameinput/touchpad.rs:98` |
| `LARP_DS_TRIGGERS` | DualSense adaptive triggers | options (5 values + default) | `crates/larp-hle/src/modules/gameinput/playstation.rs:150` |
| `LARP_DS_TRIGGER_RUMBLE` | Trigger rumble style | options (1 value + default) | `crates/larp-hle/src/modules/gameinput/playstation.rs:467` |
| `LARP_DS_TRIGGER_STRENGTH` | Adaptive trigger intensity | options (4 values + default) | `crates/larp-hle/src/modules/gameinput/playstation.rs:371` |
| `LARP_DUALSENSE` | Native PlayStation HID | options (3 values + default) | `crates/larp-hle/src/modules/gameinput/playstation.rs:1311` |
| `LARP_HAPTICS_GAIN_DB` | Haptics gain (dB) | -24..24 (decimal) | `crates/larp-hle/src/modules/gameinput/haptics.rs:252` |
| `LARP_HAPTICS_LOG` | Log haptics mixer levels | options (2 values + default) | `crates/larp-hle/src/modules/gameinput/haptics.rs:574` |
| `LARP_PAD_EFFECTS_LOG` | Log adaptive trigger transitions | options (2 values + default) | `crates/larp-hle/src/modules/gameinput/playstation.rs:640` |
| `LARP_PAD_TAPS` | Keep quick pad presses | options (2 values + default) | `crates/larp-hle/src/modules/gameinput/taps.rs:135` |

#### Audio — Mixing

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_AUDIO_LOCK` | Keep the audio heap in the working set | options (2 values + default) | `crates/larp-hle/src/modules/audio.rs:253` |
| `LARP_DSP_REVERB` | Convolution reverb | options (2 values + default) | `crates/larp-hle/src/modules/dsp.rs:47` |

#### Audio — Threads & timing

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_SOUND_PACERS` | Audio pacer registrations | 1..16 (integer) | `crates/larp-hle/src/modules/waits.rs:59` |
| `LARP_SOUND_THREADS` | Pro Audio MMCSS class | options (2 values + default) | `crates/larp-hle/src/modules/audio.rs:1641` |

#### Audio — Voices & XMA

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_XMA_PRIORITY` | XMA worker priority offset | -2..2 (integer) | `crates/larp-hle/src/modules/audio.rs:2313` |
| `LARP_XMA_WORKERS` | XMA decoder workers | options (2 values + default) | `crates/larp-hle/src/modules/audio.rs:2325` |

#### Graphics — Display

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_BORDERLESS_COMPOSED` | Borderless: keep DWM composed flip | options (2 values + default) | `crates/larp-gpu/src/host.rs:41494` |
| `LARP_BORDERLESS_EXACT` | Borderless: cover the whole monitor | options (2 values + default) | `crates/larp-gpu/src/host.rs:41496` |
| `LARP_DARK_TITLE` | Dark title bar | options (3 values + default) | `crates/larp-hle/src/modules/theme.rs:61` |
| `LARP_EXPERIMENTAL_VIRTUAL_HUD` | Ultrawide virtual HUD layout | options (1 value + default) | `crates/larp-gpu/src/hud_layout.rs:42` |
| `LARP_HUD_PLACEMENT` | Radar placement on ultrawide | options (2 values + default) | `crates/larp-game/src/settings.rs:626` |
| `LARP_HUD_SCALE` | Radar scale (experimental ultrawide) | options (21 values + default) | `crates/larp-game/src/settings.rs:636` |
| `LARP_NO_LETTERBOX` | Cutscene letterbox bars | options (3 values + default) | `apps/larp/src/letterbox.rs:105` |
| `LARP_PHOTO_SAVE` | Save photo mode pictures | options (2 values + default) | `crates/larp-hle/src/modules/photos.rs:56` |
| `LARP_SKIP_INTRO` | Skip the intro movie | options (2 values + default) | `crates/larp-hle/src/modules/bink.rs:146` |

#### Graphics — Image quality

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_CROWD_DENSITY` | Pedestrian density | 0,5..1 (decimal) | `crates/larp-hle/src/population.rs:32` |
| `LARP_DEPTH_OF_FIELD` | Depth of field | options (2 values + default) | `apps/larp/src/translate.rs:1297` |
| `LARP_EXPOSURE` | Exposure offset (EV) | -2..2 (decimal) | `crates/larp-game/src/settings.rs:646` |
| `LARP_GI_PROBE_LIMIT` | Per-setting GI probe spacing | options (2 values + default) | `crates/larp-hle/src/gi_probe_spacing.rs:26` |
| `LARP_HAIR_SUN_SHADOWS` | Hair lit by the sun | options (2 values + default) | `crates/larp-hle/src/hair_shadows.rs:20` |
| `LARP_HDR_MAX_NITS` | HDR peak brightness (nits) | 200..10000 (decimal) | `crates/larp-gpu/src/hdr.rs:365` |
| `LARP_HDR_PAPER_WHITE` | HDR interface brightness (nits) | 80..500 (decimal) | `crates/larp-gpu/src/hdr.rs:284` |
| `LARP_HEAT_HAZE` | Heat haze | options (2 values + default) | `crates/larp-shader/src/emit/by_hash.rs:117` |
| `LARP_LAMP_CONTACT_SHADOWS` | Lamp contact shadows | options (2 values + default) | `apps/larp/src/run.rs:1268` |
| `LARP_LOD_DITHER` | Object LOD fade dither | options (3 values + default) | `crates/larp-shader/src/emit/mod.rs:1538` |
| `LARP_REFLECTION_TILE_LISTS` | Reflection tile lists | options (2 values + default) | `crates/larp-hle/src/reflection_tiles.rs:32` |
| `LARP_SHADOW_BY_DRAWING` | Shadow maps by drawing | options (2 values + default) | `apps/larp/src/shadow_drawing.rs:142` |
| `LARP_SHADOW_SHARPNESS` | Shadow sharpness (%) | 0..100 (decimal) | `crates/larp-game/src/settings.rs:596` |
| `LARP_SHARPENING` | Upscaler sharpening | 0..1 (decimal) | `crates/larp-game/src/settings.rs:586` |
| `LARP_TRAFFIC_DENSITY` | Traffic density | 0,5..1 (decimal) | `crates/larp-hle/src/population.rs:33` |
| `LARP_WATER_DISTURBER_ORDER` | Water disturber ordering | options (3 values + default) | `crates/larp-hle/src/water_order.rs:79` |
| `LARP_WEATHER_FIX` | Stuck weather fix | options (2 values + default) | `crates/larp-game/src/settings.rs:1107` |
| `LARP_WEATHER_RAIN_SKY` | Rain sky for calendar rain types | options (2 values + default) | `crates/larp-game/src/settings.rs:1119` |

#### Graphics — Ray tracing

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_DROP_UNBUILT_RT` | Drop draws on unbuilt ray-tracing structures | options (2 values + default) | `crates/larp-gpu/src/rt.rs:1982` |
| `LARP_RR_WATER` | Ray Reconstruction water reflections | options (2 values + default) | `crates/larp-gpu/src/rr/water.rs:32` |

#### Graphics — Textures & memory

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_ALIAS_HEAP_MAX_MB` | Alias pool heap limit (MB) | 0..1048576 (integer) | `crates/larp-gpu/src/poolheap.rs:2108` |
| `LARP_ALIAS_INIT` | Discard alias targets at first use | options (2 values + default) | `crates/larp-gpu/src/poolheap.rs:502` |
| `LARP_ALIAS_SHARE` | Share alias pool host memory | options (2 values + default) | `crates/larp-gpu/src/cardmem.rs:2154` |
| `LARP_ALIAS_WAITS` | Alias pool barriers between members | options (2 values + default) | `crates/larp-gpu/src/barriers.rs:5431` |
| `LARP_CVV` | CPU-visible VRAM (NVIDIA) | options (2 values + default) | `crates/larp-gpu/src/nvapi.rs:111` |
| `LARP_SMALL_CARD` | Small graphics card profile | options (2 values + default) | `crates/larp-game/src/settings.rs:746` |
| `LARP_TEXHEAP_FIT` | Fit textures into the smallest free space | options (2 values + default) | `crates/larp-gpu/src/texheap.rs:850` |
| `LARP_TEXHEAP_MB` | Placed-texture heap size (MiB) | options (6 values + default) | `crates/larp-gpu/src/texheap.rs:836` |
| `LARP_UMA` | Force the UMA memory model | options (2 values + default) | `crates/larp-gpu/src/host.rs:9087` |
| `LARP_VRAM_RESERVE` | Keep video memory resident | options (2 values + default) | `crates/larp-gpu/src/cardmem.rs:593` |

#### Graphics — Upscaling

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_ALLOW_NO_RT` | Start on a GPU without DXR | options (2 values + default) | `crates/larp-gpu/src/host.rs:8358` |
| `LARP_ALLOW_TAA_OFF` | Allow TAA off with an external upscaler | options (1 value + default) | `crates/larp-hle/src/settings.rs:74` |
| `LARP_DLSS_BIAS_MASK` | DLSS reactive mask | options (2 values + default) | `crates/larp-gpu/src/dlss.rs:2866` |
| `LARP_DLSS_JITTER` | Negate DLSS jitter | options (1 value + default) | `crates/larp-gpu/src/dlss.rs:1437` |
| `LARP_DLSS_LOG` | NGX log in play.log | options (2 values + default) | `crates/larp-gpu/src/dlss.rs:1361` |
| `LARP_DLSS_PRESET` | DLSS model preset | options (4 values + default) | `apps/larp/src/run.rs:1604` |
| `LARP_DLSS_STABILISE` | DLSS stabiliser | options (5 values + default) | `crates/larp-hle/src/settings.rs:2296` |
| `LARP_UPSCALER_CAMERA` | Send camera data to the upscaler | options (2 values + default) | `crates/larp-gpu/src/dlss.rs:2525` |
| `LARP_UPSCALER_LIVE` | Apply upscaler changes live | options (2 values + default) | `crates/larp-gpu/src/dlss.rs:295` |

#### Performance — CPU & scheduling

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_ASYNC_COMPUTE` | Async compute | options (2 values + default) | `apps/larp/src/subrender.rs:797` |
| `LARP_BACKGROUND_EFFICIENT` | Run background work on efficient cores | options (3 values + default) | `crates/larp-hle/src/modules/placement.rs:581` |
| `LARP_BACKGROUND_QUIET` | Keep driver compile threads to two cores | options (2 values + default) | `crates/larp-hle/src/modules/placement.rs:589` |
| `LARP_BOOST_BUSY_WORKERS` | Boost busy pipeline workers | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:6417` |
| `LARP_CORES` | Thread placement | options (4 values + default) | `crates/larp-hle/src/modules/placement.rs:389` |
| `LARP_LOW_CPU_GUARD` | Low-CPU guard | options (2 values + default) | `crates/larp-gpu/src/work_queue.rs:430` |
| `LARP_MERGE_TITLE_LISTS` | Merge deferred direct lists | options (2 values + default) | `crates/larp-gpu/src/list/thin/merge.rs:14` |
| `LARP_REA_SCHED` | Schedule heavy recording tasks first | options (2 values + default) | `apps/larp/src/subrender/schedule.rs:18` |
| `LARP_SHADOW_HYBRID_WORKERS` | Shadow workers on efficient cores | options (2 values + default) | `crates/larp-hle/src/modules/placement.rs:422` |
| `LARP_SUBRENDER_WORKERS` | Recording threads | options (5 values + default) | `apps/larp/src/subrender.rs:740` |
| `LARP_TABLE_LOCKS` | Global table lock granularity | options (2 values + default) | `apps/larp/src/hooks.rs:2702` |
| `LARP_THIN_CAP_16T` | Six translators on 14-16 threads | options (2 values + default) | `crates/larp-gpu/src/list/thin.rs:1140` |
| `LARP_THIN_LAYOUT` | Size translator threads by layout | options (2 values + default) | `crates/larp-hle/src/modules/placement.rs:412` |
| `LARP_THIN_THREADS` | List translator threads | 0..32 (integer) | `crates/larp-gpu/src/list/thin.rs:1139` |
| `LARP_TITLE_PRIORITY_MAX` | Title thread priority ceiling | -1..2 (integer) | `crates/larp-hle/src/modules/kernel.rs:667` |
| `LARP_TITLE_PRIORITY_MIN` | Title thread priority floor | -2..0 (integer) | `crates/larp-hle/src/modules/kernel.rs:673` |

#### Performance — Compilation

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_AMD_GLASS_PREPASS` | AMD glass prepass | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:6753` |
| `LARP_COMPILER_GUARD` | Catch driver compiler crashes | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:7008` |
| `LARP_CULL_FIRST` | Protect the culling chain | options (2 values + default) | `crates/larp-gpu/src/cullfirst.rs:60` |
| `LARP_D3D12_BACKGROUND` | D3D12 background shader work | options (2 values + default) | `crates/larp-gpu/src/host.rs:7708` |
| `LARP_DENORMALS` | Denormal handling | options (2 values + default) | `crates/larp-hle/src/modules/placement.rs:829` |
| `LARP_DRIVER_CACHE_EARLY` | Open the driver cache early | options (3 values + default) | `crates/larp-gpu/src/host.rs:10623` |
| `LARP_DRIVER_CACHE_FILL` | Look at the driver shader cache | options (2 values + default) | `crates/larp-gpu/src/pipeline/refill.rs:379` |
| `LARP_DRIVER_CACHE_TRIM` | Trim the driver shader cache | options (2 values + default) | `crates/larp-gpu/src/drivercache.rs:53` |
| `LARP_EMULATE_BARYCENTRICS` | Barycentric emulation | options (2 values + default) | `crates/larp-gpu/src/host.rs:8043` |
| `LARP_FAST_BUF_ADDR` | Fast buffer address path (NVIDIA) | options (2 values + default) | `crates/larp-shader/src/emit/lower.rs:7688` |
| `LARP_FAST_DEFAULTS` | Performance options by default | options (2 values + default) | `apps/larp/src/fast_defaults.rs:116` |
| `LARP_FAST_REPLACE` | Fast shader replacements | options (1 value + default) | `crates/larp-gpu/src/shader_replace.rs:634` |
| `LARP_KEEP_DRAWN_PIPELINES` | Keep drawn pipelines | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:850` |
| `LARP_KEEP_GRAPHICS_PIPELINES` | Keep graphics pipelines in RAM | options (2 values + default) | `apps/larp/src/run.rs:42` |
| `LARP_KEEP_WORLD_LOAD` | Keep world-load pipelines | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:3287` |
| `LARP_LOOP_FOLD` | Fold loops closed by jumps | options (3 values + default) | `crates/larp-shader/src/emit/mod.rs:317` |
| `LARP_MESH_CONSERVATIVE` | Conservative mesh rasterisation | options (2 values + default) | `crates/larp-gpu/src/pipeline/host.rs:1884` |
| `LARP_PIPELINE_BLOBS` | Use pipeline blobs | options (2 values + default) | `crates/larp-gpu/src/pipeline/blobs.rs:441` |
| `LARP_PIPELINE_HOT_HISTORY` | Remember hot pipelines | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:2947` |
| `LARP_PIPELINE_PACKS` | Pack pipeline blobs into segments | options (1 value + default) | `crates/larp-gpu/src/pipeline/blobs.rs:227` |
| `LARP_PRELOAD_CARD_TENTHS` | Preload ceiling (tenths of card budget) | 0..10 (integer) | `crates/larp-gpu/src/pipeline/make.rs:1119` |
| `LARP_QUAD_VARIANT_WAIT` | Wait for quad-mask variants | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:1665` |
| `LARP_RESET_GUARD` | Guard in-play renderer resets | options (2 values + default) | `crates/larp-gpu/src/framereset.rs:177` |
| `LARP_SHADER_D2` | D2 shader passes | options (2 values + default) | `crates/larp-shader/src/emit/mod.rs:432` |
| `LARP_SHADER_OPT` | Shader optimisation bitmask | 0..8191 (integer) | `crates/larp-shader/src/emit/mod.rs:423` |
| `LARP_SHADER_STRUCT_LIFT` | Struct lifting | options (2 values + default) | `crates/larp-shader/src/emit/mod.rs:446` |
| `LARP_TITLE_COMPILE_LIMIT` | Limit inline pipeline compiles | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:4732` |
| `LARP_USER_DATA_DENSE` | Dense user data | options (2 values + default) | `crates/larp-shader/src/emit/lower.rs:7817` |
| `LARP_USER_TABLE_WORDS` | Word-wide descriptor tables | options (2 values + default) | `crates/larp-shader/src/emit/lower.rs:7818` |
| `LARP_WARM_BAD` | Remember pipelines the driver crashed on | options (2 values + default) | `crates/larp-gpu/src/pipeline/make.rs:6844` |
| `LARP_WARM_MANIFEST` | Pipeline warm manifest | options (3 values + default) | `crates/larp-gpu/src/pipeline/manifest.rs:855` |
| `LARP_WORKER_STACK_MB` | Pipeline worker stack (MB) | 0..1024 (integer) | `crates/larp-gpu/src/pipeline/make.rs:6036` |

#### Performance — Diagnostics

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_D3D12_DEBUG` | D3D12 debug layer | options (2 values + default) | `crates/larp-gpu/src/host.rs:3435` |
| `LARP_D3D12_DRED` | Device-removed details | options (2 values + default) | `crates/larp-gpu/src/cardrecord.rs:21` |
| `LARP_GPU_TIMING` | GPU timing | options (2 values + default) | `crates/larp-gpu/src/host.rs:11648` |
| `LARP_LOG_FRAME_TIMES` | Log every frame's interval | options (2 values + default) | `crates/larp-gpu/src/host.rs:32492` |

#### Performance — Frame generation

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_FG_ASIDE_RETIRE` | Frame generation: retire aside references | options (2 values + default) | `crates/larp-gpu/src/dlssfg.rs:2862` |
| `LARP_FG_BACKEND` | DLSS frame-generation backend | options (2 values + default) | `apps/larp/src/mods.rs:282` |
| `LARP_FG_CAR_FIX` | FSR 3 frame generation: car smear fix | options (2 values + default) | `crates/larp-gpu/src/fg_scene.rs:309` |
| `LARP_FG_EDGE_FIX` | FSR 3 frame generation: edge fade | options (2 values + default) | `crates/larp-gpu/src/fgcar/mod.rs:33` |
| `LARP_FG_EVEN_STEPS` | Even frame-generation steps | options (2 values + default) | `crates/larp-gpu/src/dlssfg.rs:6549` |
| `LARP_FG_HUDLESS` | Frame generation HUD-less capture | options (2 values + default) | `crates/larp-gpu/src/hudless.rs:51` |
| `LARP_FG_HUDLESS_LAZY` | Frame generation: lazy HUD-less captures | options (2 values + default) | `crates/larp-gpu/src/hudless.rs:304` |
| `LARP_FG_MIDFRAME` | Mid-frame GPU pacing (2x) | options (2 values + default) | `crates/larp-gpu/src/dlssfg.rs:3338` |
| `LARP_FG_PACE_MADE` | Pace generated frames from GPU completion | options (2 values + default) | `crates/larp-gpu/src/dlssfg.rs:6523` |
| `LARP_FG_PARKED_MVFG_TRIM` | Frame generation: retire parked MVFG context | options (2 values + default) | `crates/larp-gpu/src/dlssfg.rs:4568` |
| `LARP_FG_PICTURE_REUSE` | Frame generation: reuse kept pictures | options (2 values + default) | `crates/larp-gpu/src/dlssfg.rs:2375` |
| `LARP_FSR_PROXY` | FSR frame-generation swap-chain proxy | options (2 values + default) | `crates/larp-gpu/src/fsrfg.rs:679` |
| `LARP_FSR_PROXY_UI` | FSR proxy: separate UI pass | options (2 values + default) | `crates/larp-gpu/src/fsrfg.rs:694` |
| `LARP_SLFG_NO_CAMERA` | Streamline: omit the title camera | options (2 values + default) | `crates/larp-gpu/src/dlssfg.rs:7701` |
| `LARP_SL_BUFFERS` | Streamline back buffers | 2..8 (integer) | `crates/larp-gpu/src/slfg.rs:1987` |
| `LARP_SL_INPUT_IDLE_TRIM` | Streamline: trim idle input sets | options (2 values + default) | `crates/larp-gpu/src/slfg.rs:3744` |
| `LARP_SL_PRESENT_QUEUE` | Streamline: present on its own queue | options (2 values + default) | `crates/larp-gpu/src/slfg.rs:1575` |
| `LARP_SL_UI` | Streamline: recompose the interface | options (2 values + default) | `crates/larp-gpu/src/slfg.rs:1003` |
| `LARP_SL_UI_IDLE_SPARES` | Streamline: retire spare UI outputs | options (2 values + default) | `crates/larp-gpu/src/slfg.rs:3758` |
| `LARP_STREAMLINE_VERIFY` | Streamline: verify the interposer | options (2 values + default) | `crates/larp-gpu/src/slfg.rs:2084` |
| `LARP_SWAP_BUFFERS` | Swap-chain back buffers | 2..4 (integer) | `crates/larp-gpu/src/host.rs:31695` |

#### Performance — Frame pacing

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_ANTILAG2` | AMD Radeon Anti-Lag 2 | options (2 values + default) | `crates/larp-game/src/settings.rs:716` |
| `LARP_REFLEX_CPU_SLEEP` | Reflex: sleep only when the CPU limits | options (1 value + default) | `crates/larp-gpu/src/reflex/cpu_limit.rs:64` |
| `LARP_REFLEX_MIN_QUEUE` | Reflex minimum queue time | options (2 values + default) | `crates/larp-gpu/src/reflex.rs:716` |
| `LARP_REFLEX_SLEEP` | Reflex pre-tick CPU sleep | options (2 values + default) | `crates/larp-gpu/src/reflex.rs:736` |

#### Performance — GPU submission

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_ASYNC_READBACK_COPY` | Async readback copies | options (2 values + default) | `crates/larp-gpu/src/direct_stream_ops.rs:226` |
| `LARP_ASYNC_UNBLOCK_S0` | Async unblock on wait S0 | options (2 values + default) | `crates/larp-gpu/src/heapfeed.rs:243` |
| `LARP_BARRIER_COMPILER` | Barrier compiler | options (2 values + default) | `crates/larp-gpu/src/barrier_compiler.rs:15` |
| `LARP_BATCH_COPY_BARRIERS` | Batch copy barriers | options (2 values + default) | `crates/larp-gpu/src/barriers.rs:2550` |
| `LARP_COMPUTE_COPY_DIRECT` | Compute and copy direct path | options (2 values + default) | `crates/larp-gpu/src/barriers.rs:2555` |
| `LARP_DEFER_DISCARDS` | Defer pixel discards | options (2 values + default) | `crates/larp-shader/src/emit/mod.rs:603` |
| `LARP_DEFER_LISTS` | Translate title lists on our threads | options (3 values + default) | `crates/larp-gpu/src/list/thin.rs:124` |
| `LARP_DESCRIPTOR_STRIPES` | Descriptor write locks | options (3 values + default) | `crates/larp-gpu/src/descriptor/host.rs:1371` |
| `LARP_DIRTY_UPLOAD` | Dirty upload region tracking | options (2 values + default) | `crates/larp-gpu/src/dirty_upload.rs:16` |
| `LARP_EARLY_PREFIX_SUBMIT` | Inline prefix submits | options (2 values + default) | `crates/larp-gpu/src/queue.rs:997` |
| `LARP_EXACT_UNTOLD` | Exact untold bookkeeping | options (2 values + default) | `crates/larp-gpu/src/host.rs:18427` |
| `LARP_FAST_BIND_DIRTY` | Dirty-bit bind fast path | options (2 values + default) | `crates/larp-gpu/src/host.rs:18235` |
| `LARP_FAST_HEAP_TABLES` | Heap-table cache | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:48` |
| `LARP_GIVE_UP_LISTS` | Stop holding for an unsubmitted list | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:118` |
| `LARP_HOLD_FREED` | Hold freed GPU memory until earlier lists retire | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:102` |
| `LARP_LAZY_BARRIERS` | Lazy barrier tracking | options (2 values + default) | `crates/larp-gpu/src/barriers.rs:2920` |
| `LARP_NARROW_RT_ORDER` | Narrow ray-tracing ordering | options (2 values + default) | `crates/larp-gpu/src/host.rs:18254` |
| `LARP_NATIVE_COMPUTE_QUEUE` | Native async compute queue | options (2 values + default) | `crates/larp-gpu/src/queues.rs:80` |
| `LARP_ONE_QUEUE` | Share one submission queue | options (2 values + default) | `crates/larp-gpu/src/queues.rs:120` |
| `LARP_OPT_COPY_BATCH` | Batch upload copies | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:58` |
| `LARP_OPT_DRAW_BIND` | Draw and descriptor bind fast paths | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:160` |
| `LARP_OPT_FENCE_WAIT` | Detour the title's fence wait | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:141` |
| `LARP_OPT_LIST_REUSE` | Reuse released command lists | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:87` |
| `LARP_OPT_RECORD_PRIORITY` | Title recording thread priority | options (3 values + default) | `crates/larp-gpu/src/perf_flags.rs:199` |
| `LARP_OPT_RELEASE_HELD` | Non-blocking held release | options (2 values + default) | `crates/larp-gpu/src/ab.rs:428` |
| `LARP_OPT_SKIP_UNTOUCHED_LISTS` | Skip untouched lists | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:149` |
| `LARP_OPT_VIEW_MIRROR` | Descriptor view mirror | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:81` |
| `LARP_SCOPED_RT_BARRIERS` | Scoped ray-tracing barriers | options (2 values + default) | `crates/larp-gpu/src/barriers.rs:3725` |
| `LARP_SUBMIT_AHEAD` | Submit ahead on its own thread | options (2 values + default) | `crates/larp-gpu/src/queue.rs:2404` |
| `LARP_UPLOAD_SINGLEFLIGHT` | Single-maker upload coalescing | options (2 values + default) | `crates/larp-gpu/src/perf_flags.rs:67` |

#### Performance — Memory & streaming

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_ALIAS_THROUGH_IDLE_TRIM` | Trim idle through-memory | options (2 values + default) | `crates/larp-gpu/src/texture.rs:129` |
| `LARP_BIND_SPARE_TRIM` | Trim idle bind spares | options (2 values + default) | `crates/larp-gpu/src/host.rs:12354` |
| `LARP_CARD_SPLIT` | Split ray-tracing scratch heaps | options (2 values + default) | `crates/larp-gpu/src/heaps.rs:532` |
| `LARP_COMPACT_CARD_HEAPS` | Smaller card heaps on small budgets | options (2 values + default) | `crates/larp-gpu/src/heaps.rs:190` |
| `LARP_GEOMETRY_EMPTY_TRIM` | Trim empty geometry allocations | options (2 values + default) | `crates/larp-gpu/src/pieces.rs:1542` |
| `LARP_GEOMETRY_HEAPS` | Separate geometry heaps | options (2 values + default) | `crates/larp-gpu/src/heaps.rs:183` |
| `LARP_HOST_RAM_FLOOR_MB` | Host RAM floor for shadow copies (MB) | 0..67108864 (integer) | `crates/larp-gpu/src/host.rs:3253` |
| `LARP_INLINE_SMALL_COPIES` | Inline small UMA copies | options (2 values + default) | `crates/larp-gpu/src/host.rs:21380` |
| `LARP_LOCAL_SPARE_PRESSURE_TRIM` | Trim spare local memory under pressure | options (2 values + default) | `crates/larp-gpu/src/heaps.rs:458` |
| `LARP_LOD_GOVERNOR` | Object detail governor frame rate | 20..240 (decimal) | `crates/larp-gpu/src/lod_governor.rs:73` |
| `LARP_MEMORY_ORPHANS` | Free abandoned allocations | options (2 values + default) | `crates/larp-gpu/src/memory.rs:363` |
| `LARP_MIP_AHEAD_PRESSURE` | Mip workers ahead under pressure | options (2 values + default) | `crates/larp-gpu/src/mips.rs:1024` |
| `LARP_NIS_IDLE_COPY_TRIM` | Retire the idle NIS sharpening copy | options (2 values + default) | `crates/larp-gpu/src/sharpen.rs:432` |
| `LARP_OVERLAY_CARD_COPY` | Keep overlay pictures on the card | options (2 values + default) | `crates/larp-gpu/src/overlay/card.rs:30` |
| `LARP_OVERLAY_CARD_IDLE_TRIM` | Retire idle overlay card copies | options (2 values + default) | `crates/larp-gpu/src/overlay/card.rs:37` |
| `LARP_POOL_HEADROOM_MB` | Streaming pool headroom (MB) | 0..2048 (integer) | `crates/larp-gpu/src/cardmem.rs:1146` |
| `LARP_RR_HIT_IDLE_TRIM` | Retire idle Ray Reconstruction hit caches | options (2 values + default) | `crates/larp-gpu/src/rr/hit.rs:517` |
| `LARP_RR_IDLE_GUIDES_TRIM` | Retire idle Ray Reconstruction guides | options (2 values + default) | `crates/larp-gpu/src/rr/convert.rs:1300` |
| `LARP_SPARSE_IDLE_FULL_CARD` | Retire idle sparse buffers on a full card | options (2 values + default) | `crates/larp-gpu/src/sparse.rs:98` |
| `LARP_STABILISE_LAZY_HISTORY` | Lazy DLSS stabiliser history | options (2 values + default) | `crates/larp-gpu/src/stabilise.rs:430` |
| `LARP_STAGING_CARD_CAP` | Cap card-mapped staging on small budgets | options (2 values + default) | `crates/larp-gpu/src/staging.rs:114` |
| `LARP_STREAM_ELASTIC` | Elastic streaming budget | options (2 values + default) | `crates/larp-gpu/src/pager.rs:2555` |
| `LARP_STREAM_STOP` | Skip the title's streaming stop | options (2 values + default) | `apps/larp/src/hooks.rs:2358` |
| `LARP_SWEEP_SETTLE` | Space upload sweeps behind flights | options (2 values + default) | `crates/larp-gpu/src/host.rs:21387` |
| `LARP_UMA_SINGLE_COPY` | UMA: single upload copy | options (2 values + default) | `crates/larp-gpu/src/shadow.rs:598` |

#### Performance — Performance panel

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_PANEL_COLOR` | Runtime panel colour | options (10 values + default) | `apps/larp/src/run.rs:1420` |
| `LARP_PANEL_CORNER` | Runtime panel corner | options (5 values + default) | `apps/larp/src/run.rs:1410` |
| `LARP_PANEL_OPACITY` | Runtime panel opacity (%) | 0..100 (integer) | `apps/larp/src/run.rs:1417` |
| `LARP_PANEL_SCALE` | Runtime panel scale (%) | 50..200 (integer) | `apps/larp/src/run.rs:1419` |
| `LARP_PANEL_SMALL_DETAIL` | Small panel detail line | options (2 values + default) | `apps/larp/src/run.rs:1418` |

#### Performance — Storage

| Key | Label | Type | Reader (vendor/larp) |
|---|---|---|---|
| `LARP_ARCHIVE_CACHE` | Read archives through Windows' cache | options (2 values + default) | `crates/larp-hle/src/modules/files/archive_cache.rs:36` |
| `LARP_DSTORAGE_BARRIER_PRIO` | Favour realtime DirectStorage reads | options (2 values + default) | `crates/larp-hle/src/modules/dstorage.rs:569` |
| `LARP_DSTORAGE_CACHE_CHECK` | Verify cache hits | options (2 values + default) | `crates/larp-hle/src/modules/dstorage/store.rs:55` |
| `LARP_DSTORAGE_CACHE_ZLIB` | zlib-only decoded cache | options (2 values + default) | `crates/larp-hle/src/modules/dstorage/store.rs:297` |
| `LARP_DSTORAGE_DIRECT` | Read files past the Windows cache | options (2 values + default) | `crates/larp-hle/src/modules/dstorage/past_cache.rs:45` |
| `LARP_DSTORAGE_JOIN_READS` | Join waiting DirectStorage reads | options (2 values + default) | `crates/larp-hle/src/modules/dstorage/joined.rs:35` |
| `LARP_DSTORAGE_POLL_WAIT` | Yield a polling DirectStorage thread | options (2 values + default) | `crates/larp-hle/src/modules/dstorage/poll_wait.rs:35` |
| `LARP_DSTORAGE_READ_PRIORITY` | Raise a waiting DirectStorage worker | options (2 values + default) | `crates/larp-hle/src/modules/dstorage/drive_wait.rs:31` |
| `LARP_DSTORAGE_RESOURCE_RETRY` | Retry transient DirectStorage errors | options (2 values + default) | `crates/larp-hle/src/modules/dstorage.rs:2300` |
| `LARP_READ_AGAIN` | Retry empty file reads | options (2 values + default) | `crates/larp-hle/src/modules/files/read_again.rs:38` |
## Exclusions

### Keys the launcher already owns

`LarpLauncher.cs` builds these by hand (`Choice`, `NumericChoice` and the constants
that wrap them). They are not repeated in the catalogue; the supervisor moves them
onto the new pages unchanged.

`LARP_RESOLUTION`, `LARP_DISPLAY_MODE`, `LARP_NO_TEARING`, `LARP_UPSCALER`,
`LARP_UPSCALER_SCALE`, `console`, `LARP_NIGHTDRIVE_DISABLE_DXR`, `LARP_FRAME_RATE`,
`LARP_PERF_OVERLAY`, `LARP_FRAME_GENERATION`, `LARP_FRAME_GENERATOR`, `LARP_HDR`,
`LARP_REFLEX`, `--stream-budget`, `--card-budget`, `LARP_DSTORAGE_WORKERS`,
`LARP_DSTORAGE_STAGING_MB`, `LARP_CONTROLS`, `LARP_PROMPTS`, `controller-backend`,
`LARP_PRELOAD_THREADS`, `pipeline-scope`, `play-pipeline-queue`, `LARP_TEXTURE_DETAIL`,
`LARP_BYTE_VIEWS`, `LARP_TEXTURE_AT_CACHE`, `LARP_NIGHTDRIVE_MIPS_READ_POOL`,
`LARP_NIGHTDRIVE_MIPS_AHEAD_MIB`, `LARP_NIGHTDRIVE_ASYNC_TEXTURE_RESIDENCY`,
`LARP_NIGHTDRIVE_MIPS_KEEP_REUSED`, `LARP_SKIP_BINK`, `LARP_DRAW_TIMES`,
`LARP_CARD_TIMES`, `LARP_NO_MODS`, `nightdrive-vise`, `cache-folder`.

### File and folder paths

Variables that name a file or folder are not launcher settings in this catalogue:
`LARP_CACHE_DIR`, `LARP_DATA_DIR`, `LARP_PIPELINE_CACHE_DIR`, `LARP_SHADER_REPLACE`,
`LARP_DLSS_PATH`, `LARP_FSR_PATH`, `LARP_DITTOSR_PATH`, `LARP_STREAMLINE_DIR`,
`LARP_STREAMLINE_LOG`, `LARP_SDL_PATH`, `LARP_CONTROLS_INI`, `LARP_BINDINGS_INI`,
`LARP_KEYMAP_FILE`, `LARP_GAME_DIR`, `LARP_MFG_UNLOCKER_DLL`, `LARP_XMA_DUMP`,
`LARP_ZONE_TRACE`, `LARP_CAPTURE`, `LARP_CAPTURE_FRAMES`, `LARP_CAPTURE_WORLD`,
`LARP_CAPTURE_WORLD_EVERY`, `LARP_AFTERMATH_PATH`, `LARP_INPUT_SCRIPT`,
`LARP_CENSUS_DIR`, `LARP_CENSUS_OUT`, `LARP_PIX`, `LARP_RECORD`, `LARP_DUMP_TARGETS`.
`LARP_HOME` is dead and `LARP_CACHE_DIR` is set by `Plan()`.

### Safe-mode, process and crash wiring

The launcher manages these itself and they must not be user-facing options:
`LARP_SAFE_MODE`, `LARP_SAFE_STRICT`, `LARP_SAFE_MODE_RUN_ID`, `LARP_NO_MODS`,
`LARP_PRELOAD`, `LARP_PRELOAD_THREADS`, `LARP_NIGHTDRIVE_BACKGROUND_PREP`,
`LARP_NIGHTDRIVE_PIPELINE_LIST`, `LARP_NIGHTDRIVE_SHADER_SOURCE`,
`LARP_NIGHTDRIVE_SHADERS_ONLY`, `LARP_NIGHTDRIVE_EARLY_PLAY_QUEUE`,
`LARP_PREWARM_LIST_ONLY`, `LARP_CLEAN_EXIT`, `LARP_SESSION_WATCH`, `LARP_CRASH_DUMP`,
`LARP_CRASH_DUMP_INSIDE`, `LARP_HOST_NAME`, `LARP_RELAUNCHED_FROM`,
`LARP_FAST_DEFAULTS_GIVEN`, `LARP_OPEN_SETTINGS`, `LARP_PAUSE_SETTINGS`,
`LARP_AGILITY`, `LARP_LOG`, `LARP_NAME_OBJECTS`.

### Test, build and diagnostics-only scaffolding

Selectors and build metadata that a player must never be offered:
`LARP_BUILD*`, `LARP_COMMIT*`, `LARP_RUSTC_VERSION`, every `LARP_TEST_*`,
`LARP_SWITCH_TEST_*`, `LARP_METER_TEST_*`, `LARP_XTASKQUEUE_*`, `LARP_LIST_BENCH_*`,
`LARP_MENU_SHOT*`, `LARP_PANEL_PICTURES`, `LARP_PAD_SECONDS`, `LARP_XMA_REFERENCE`,
`LARP_XMA_STREAMS`, `LARP_ROOT`, `LARP_OLD_CP`, `LARP_TRACY_FINE`, `LARP_TRACY_WAIT`,
`LARP_ZONE_TRACE_MAX_BYTES`, `LARP_ZONE_TRACE_MAX_SECONDS`, `LARP_SYNTHETIC_CATALOG_MMAP`,
`LARP_BENCH_ROUTE`, `LARP_BENCH_ROUNDS`, `LARP_BENCH_SECS`, `LARP_COMMITTED_RT_PLACED_TEST`,
`LARP_TEST_DEBUG_LAYER_CHILD`, `LARP_TEST_GBV`, `LARP_TEST_PROMOTED_CHILD`,
`LARP_TEST_TEXHEAP_BLOCK_MIB`, `LARP_VOICE_LOG`, `LARP_OWNED_COPY_STATS`,
`LARP_LOG_GEOMETRY_HEAPS`, `LARP_LOG_MEMORY_MAP`, `LARP_RAW_RAY_COUNTERS`,
`LARP_RT_COUNTS`, `LARP_CAPTURE_FULL`, `LARP_DUMP_DRAW_BYTES`, `LARP_EMIT_DUMP`,
`LARP_SHADER_SAVE`, `LARP_SHADER_NAMES`, `LARP_STACKS`, `LARP_STACKS_AT_KILL`,
`LARP_ALIAS_POOL_DUMP`, `LARP_ASK_WHY`, `LARP_RECORD_SET_GUARD`, `LARP_LDS_WAVE_FENCE`,
`LARP_FOLD_COUNT_TEST`, `LARP_HEAP_CHECK`, `LARP_KEPT_CHECK`, `LARP_VIEW_LIMIT`,
`LARP_STALL_S`, `LARP_WATCH_PICKS`, `LARP_LIVE_TEXHEAP_COMPACTION`, `LARP_DXC_JOBS`.

### Verified but not offered in this pass

These are real runtime switches, but their env parsers take values this launcher's
controls cannot express yet, or their scope is outside the three pages:

- **Hex or free text only**: `LARP_DS_LIGHTBAR` hex colours (a list of the named
  colours is offered instead), `LARP_SHADER_OPT` hex form (decimal is offered).
- **Versions/paths**: `LARP_FSR_FG_VERSION`, `LARP_STREAMLINE_LOG`.
- **Input and controls** (the Controls page owns these): `LARP_MOUSE_SENS`,
  `LARP_MOUSE_INVERT_Y`, `LARP_WHEEL_SCROLL_INVERT`, `LARP_VEHICLE_AUTO_CENTER`,
  `LARP_KEYBOARD_DRIVING`, `LARP_KEY_CACHE`, `LARP_NATIVE_KBM`, `LARP_PROMPT_ROUTE_MS`,
  `LARP_MOUSE_LOOK_HOLD_MS`, `LARP_MINIGAME_MOUSE_GAIN`, `LARP_TRIGGER_PRESSURE`,
  `LARP_NATIVE_REEL_MOUSE`, `LARP_CARRY_ON_R`, `LARP_NATIVE_FLIGHT_MOUSE*`,
  `LARP_MOUSE_CAMERA*`, `LARP_MOUSE_RAW_THREAD`, `LARP_WALK_KEY`, `LARP_WALK_SCALE`,
  `LARP_LMB_MELEE`, `LARP_ADS_SENS`, `LARP_STICK_DRAG_RANGE`, `LARP_FLIGHT_MOUSE`,
  `LARP_SMOOTH_STEERING`, `LARP_SMOOTH_THROTTLE`, `LARP_MAP_MOUSE`, `LARP_MENU_HOVER`,
  `LARP_MAP_DRAG_SENS`, `LARP_MAP_DRAG_INVERT`, `LARP_MAP_WHEEL_INVERT`,
  `LARP_WHEEL_RADIAL_PANELS`, `LARP_FIRST_PERSON`, `LARP_FP_PORT`, `LARP_TRAINER`.
- **Language and logging**: `LARP_LANGUAGE`, `LARP_GAME_LANGUAGE`, `LARP_NO_ADVISOR`,
  `LARP_TITLE_WATCHDOG`.
- **Mods**: `LARP_MFG_UNLOCKER`, `LARP_MFG_UNLOCKER_DLL`.
- **Diagnostics built only or capture**: `LARP_VOICE_LOG`, `LARP_AFTERMATH`,
  `LARP_PIX_MARKERS`, `LARP_DIAG_CHECKS`, `LARP_D3D12_GBV`, `LARP_COMMIT_PRESS*`.
- **Narrow or superseded**: `LARP_ULTRAWIDE_LETTERBOX` (alias for `LARP_NO_LETTERBOX`,
  which is offered).

### Values deliberately narrowed

- `LARP_DLSS_PRESET`: the parser accepts `A`-`O` and `0`-`15`, but NVIDIA marks
  `A`-`I`, `N` and `O` as removed or reverting to the default, so only `J`-`M` are
  offered, matching the in-game row (`crates/larp-hle/src/settings/extra.rs`).
- `LARP_SUBRENDER_WORKERS`: offered as `auto` and `5`-`8`. The parser clamps to the
  build's ceiling of 8 (`apps/larp/src/subrender.rs`, `BUILT` plus `MAX_ADDED`).
- `LARP_EXPOSURE`, `LARP_SHARPENING`, `LARP_SHADOW_SHARPNESS`: the readers also accept
  the word `off`; the numeric range covers `0` (and for exposure the 0 EV point).
- `LARP_WEATHER_RAIN_SKY`: the variable also accepts a weather type number `2`-`167`;
  the option list offers `On` (base sky) and `Off` only.
- `LARP_PANEL_SCALE`: offered as 50-200 (the parser clamp) rather than the in-game
  row's 50-150 presets, because the env override accepts the full range.

### Known limits

- The catalogue is declarative. Nothing in this file writes to the environment; the
  launcher's `LauncherSettingsLayout` turns `Entries` into controls and `Plan()`
  forwards `LARP_*` choices to the runtime.
- `LARP_NIGHTDRIVE_MIPS_READ_POOL`, `LARP_NIGHTDRIVE_MIPS_AHEAD_MIB`,
  `LARP_NIGHTDRIVE_ASYNC_TEXTURE_RESIDENCY`, `LARP_NIGHTDRIVE_MIPS_KEEP_REUSED`
  and `LARP_BYTE_VIEWS` keep their existing launcher entries and are not duplicated.
  The obsolete `LARP_TEXTURE_AT_CACHE` control was removed: no reader exists in the
  pinned runtime. Older profiles containing it continue to load; that key is ignored.
- The separate generated `TitleSettingsCatalog` includes 91 file-backed graphics
  settings from `larp-game/src/settings.rs`. Their values are written to the title's
  settings file, not invented environment variables. Empty choices preserve the
  existing in-game setting; `default` explicitly selects the title default.
- `LARP_HOST_RAM_FLOOR_MB` is capped at `1<<26` MB by its parser; that is the
  bound recorded here even though no machine will reach it.
