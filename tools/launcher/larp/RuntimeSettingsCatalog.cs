using System;
using System.Collections.Generic;
using System.Linq;

// Typed catalogue of larp runtime switches offered on the Graphics, Audio and
// Performance pages, on top of the controls LarpLauncher.cs already builds by
// hand. Every entry names a variable that a reader in vendor/larp actually
// reads: option values are the words or numbers that reader accepts, and a
// numeric Min/Max is the range its own parser clamps to (never a launcher
// invention). "Automatic|" (an empty value) is always the first option,
// so nothing is written to the launch environment until a person chooses
// otherwise and larp keeps deciding its own default. Keys already owned by the
// launcher, file paths, safe-mode/process switches and test/build switches are
// deliberately absent; RuntimeSettingsCoverage.md cites the reader behind each
// entry and the reasons for the exclusions.
internal static class RuntimeSettingsCatalog {
    internal sealed class Entry {
        internal string Key,Label,Page,Group,Description;
        internal string[] Options;
        internal double? Min,Max;
        internal bool Integer;
    }

    const string Graphics="Graphics",Audio="Audio",Performance="Performance";
    const string RuntimeDefault="Automatic|";
    // On|1 and Off|0. Used where the reader parses a switch word (on words
    // 1/on/true/yes, off words 0/off/false/no). A reader that only accepts one
    // specific value gets an explicit option list instead.
    static readonly string[] OnOff={"On|1","Off|0"};

    // A switch read through larp_core::switch or the module's own equivalent.
    static Entry Sw(string key,string label,string page,string group,string description) =>
        new Entry {Key=key,Label=label,Page=page,Group=group,Description=description,Options=new[]{RuntimeDefault}.Concat(OnOff).ToArray()};
    // An enum/word reader. Each option is Label|value; the first is the
    // runtime default and carries an empty value.
    static Entry Opt(string key,string label,string page,string group,string description,params string[] options) =>
        new Entry {Key=key,Label=label,Page=page,Group=group,Description=description,Options=new[]{RuntimeDefault}.Concat(options).ToArray()};
    // A numeric reader. Min/Max are the bounds its parser clamps to; Integer
    // is false wherever the parser takes a decimal.
    static Entry Num(string key,string label,string page,string group,double min,double max,bool integer,string description) =>
        new Entry {Key=key,Label=label,Page=page,Group=group,Description=description,Min=min,Max=max,Integer=integer,Options=new string[0]};

    // 50% to 150% in steps of 5: the percentage texts HUD_SCALE accepts
    // case-insensitively (crates/larp-game/src/settings.rs).
    static Entry HudScale() {
        var options=Enumerable.Range(0,21).Select(i=>{int p=50+i*5;return p+"%|"+p+"%";}).ToArray();
        return Opt("LARP_HUD_SCALE","Radar size on ultrawide displays",Graphics,"Display",
            "Adjusts radar size on ultrawide displays. Requires the ultrawide interface layout.",
            options);
    }

    internal static readonly Entry[] Entries={
        // ==================================================================
        // Graphics: display, image quality, upscaling, ray tracing, textures
        // ==================================================================
        Opt("LARP_DARK_TITLE","Dark title bar",Graphics,"Display",
            "Matches the game's title bar to your Windows theme, or keeps it dark.", "Auto|auto","Dark|1","Off|0"),
        Sw("LARP_BORDERLESS_COMPOSED","Borderless desktop composition",Graphics,"Display",
            "Uses Windows desktop composition in borderless mode. This can reduce tearing but add display latency."),
        Sw("LARP_BORDERLESS_EXACT","Full-display borderless coverage",Graphics,"Display",
            "Fills the entire display in borderless mode, overriding the one-pixel composition adjustment."),
        Sw("LARP_SKIP_INTRO","Skip the intro movie",Graphics,"Display",
            "Skips the opening movie without skipping later videos."),
        Opt("LARP_NO_LETTERBOX","Cutscene letterbox bars",Graphics,"Display",
            "Removes cutscene black bars. Automatic removes them only on displays wider than 16:9.", "Auto|auto","On (any aspect)|1","Off|0"),
        Opt("LARP_EXPERIMENTAL_VIRTUAL_HUD","Ultrawide virtual HUD layout",Graphics,"Display",
            "Adapts the interface for supported ultrawide resolutions. Experimental; not used at standard aspect ratios.", "On|1"),
        Sw("LARP_PHOTO_SAVE","Save photo mode pictures",Graphics,"Display",
            "Allows photo mode to save pictures to your Pictures folder."),
        HudScale(),
        Opt("LARP_HUD_PLACEMENT","Radar placement on ultrawide",Graphics,"Display",
            "Centers the radar or places it near the display edge on ultrawide screens.", "Centered|centered","Screen edges|screen edges"),

        Num("LARP_EXPOSURE","Exposure offset (EV)",Graphics,"Image quality",-2.0,2.0,false,
            "Adjusts picture brightness from -2 to +2 exposure stops."),
        Num("LARP_HDR_MAX_NITS","HDR peak brightness (nits)",Graphics,"Image quality",200.0,10000.0,false,
            "Sets peak HDR brightness. Match this to your display's capabilities; only used with HDR enabled."),
        Num("LARP_HDR_PAPER_WHITE","HDR interface brightness (nits)",Graphics,"Image quality",80.0,500.0,false,
            "Sets the brightness of menus and other interface elements in HDR."),
        Num("LARP_SHARPENING","Upscaler sharpening",Graphics,"Image quality",0.0,1.0,false,
            "Adjusts sharpening when using DLSS or FSR. Not used with the game's upscaler or Ray Reconstruction."),
        Num("LARP_SHADOW_SHARPNESS","Shadow sharpness (%)",Graphics,"Image quality",0.0,100.0,false,
            "Makes nearby sun shadows sharper. Zero keeps the original appearance."),
        Sw("LARP_DEPTH_OF_FIELD","Depth of field",Graphics,"Image quality",
            "Keeps or removes depth-of-field blur in gameplay and cutscenes. Changing this may require graphics preparation."),
        Sw("LARP_HEAT_HAZE","Heat haze",Graphics,"Image quality",
            "Keeps or removes heat distortion. Changing this may require graphics preparation."),
        Sw("LARP_LAMP_CONTACT_SHADOWS","Lamp contact shadows",Graphics,"Image quality",
            "Keeps or removes fine shadows close to surfaces lit by lamps. Changing this may require graphics preparation."),
        Sw("LARP_HAIR_SUN_SHADOWS","Hair lit by the sun",Graphics,"Image quality",
            "Corrects sunlight on hair on supported game versions."),
        Sw("LARP_REFLECTION_TILE_LISTS","Separate reflection processing",Graphics,"Image quality",
            "Keeps reflection work separate when reflection resources are recreated. Applies only to supported game versions."),
        Sw("LARP_GI_PROBE_LIMIT","Indirect-lighting sample spacing",Graphics,"Image quality",
            "Adjusts indirect-lighting sample spacing to match the selected quality level on supported game versions."),
        Sw("LARP_SHADOW_BY_DRAWING","Alternative shadow rendering",Graphics,"Image quality",
            "Uses an alternative shadow-rendering method. Experimental; leave Automatic unless troubleshooting shadows."),
        Opt("LARP_LOD_DITHER","Detail-level transition",Graphics,"Image quality",
            "Controls the stippled transition between detail levels. Removing it can help with graphics-driver crashes but changes how objects fade.", "All|all","Off (leave fade out)|0","On (keep fade)|1"),
        Sw("LARP_WEATHER_FIX","Stuck weather fix",Graphics,"Image quality",
            "Corrects weather that remains stuck on supported game versions."),
        Opt("LARP_WEATHER_RAIN_SKY","Alternative rain-sky correction",Graphics,"Image quality",
            "Enables an alternative rain-sky correction. Experimental; applies only to supported game versions.", "On (base sky)|1","Off|0"),
        Opt("LARP_WATER_DISTURBER_ORDER","Water update ordering",Graphics,"Image quality",
            "Changes the order of water-surface updates. Experimental; use only to troubleshoot water rendering.", "On|1","Probe (count only)|probe","Off|0"),
        Num("LARP_CROWD_DENSITY","Pedestrian density",Graphics,"Image quality",0.5,1.0,false,
            "Scales pedestrian density. Lower values reduce CPU work; they do not increase the original crowd limit."),
        Num("LARP_TRAFFIC_DENSITY","Traffic density",Graphics,"Image quality",0.5,1.0,false,
            "Scales traffic density. Lower values reduce CPU work; they do not increase the original traffic limit."),

        Opt("LARP_DLSS_PRESET","DLSS model preset",Graphics,"Upscaling",
            "Selects the DLSS image-reconstruction model. Automatic chooses according to your GPU and quality mode.", "J|J","K|K","L|L","M|M"),
        Opt("LARP_DLSS_STABILISE","DLSS stabiliser",Graphics,"Upscaling",
            "Reduces fine-pattern flicker in DLSS output. Not used with FSR, DittoSR or Ray Reconstruction.", "Off|off","Notch|notch","Temporal|temporal","On|on","Strong|strong"),
        Sw("LARP_DLSS_BIAS_MASK","DLSS motion-sensitive mask",Graphics,"Upscaling",
            "Helps DLSS avoid retaining old detail around reflections, particles and thin edges."),
        Opt("LARP_DLSS_JITTER","Reverse DLSS sample offsets",Graphics,"Upscaling",
            "Reverses DLSS sample offsets. A troubleshooting option for ghosting; normally leave Automatic.", "Negate|negate"),
        Sw("LARP_DLSS_LOG","Detailed DLSS logging",Graphics,"Upscaling",
            "Adds detailed DLSS messages to the session log. Enable only while troubleshooting."),
        Sw("LARP_UPSCALER_CAMERA","Send camera data to the upscaler",Graphics,"Upscaling",
            "Supplies camera motion to the upscaler to improve reconstruction."),
        Sw("LARP_UPSCALER_LIVE","Apply upscaler changes live",Graphics,"Upscaling",
            "Allows supported upscaler changes while playing. Some changes still require a restart."),
        Opt("LARP_ALLOW_TAA_OFF","Allow TAA off with an external upscaler",Graphics,"Upscaling",
            "Allows the game's anti-aliasing to be disabled when an external upscaler is selected.", "On|1"),
        Sw("LARP_ALLOW_NO_RT","Allow unsupported ray-tracing hardware",Graphics,"Upscaling",
            "Allows startup without hardware ray tracing. Lighting or reflections may be missing, and some scenes may not work."),

        Sw("LARP_RR_WATER","Ray Reconstruction water reflections",Graphics,"Ray tracing",
            "Uses the current water surface for reflections with Ray Reconstruction. Experimental."),
        Sw("LARP_DROP_UNBUILT_RT","Skip unavailable ray-tracing work",Graphics,"Ray tracing",
            "Skips draws that depend on unavailable ray-tracing data. May avoid waiting but can leave parts of the picture missing."),

        Sw("LARP_CVV","CPU access to video memory (NVIDIA)",Graphics,"Textures & memory",
            "Allows CPU access to supported GPU memory on NVIDIA hardware. Availability depends on your GPU and driver."),
        Sw("LARP_SMALL_CARD","Small graphics card profile",Graphics,"Textures & memory",
            "Applies a lower-memory graphics configuration for GPUs with limited video memory."),
        Opt("LARP_TEXHEAP_MB","Texture allocation size (MiB)",Graphics,"Textures & memory",
            "Sets the allocation block size for textures. Smaller blocks can reduce unused video memory but increase allocation work.", "8 MiB|8","16 MiB|16","32 MiB|32","64 MiB|64","128 MiB|128","256 MiB|256"),
        Sw("LARP_TEXHEAP_FIT","Compact texture placement",Graphics,"Textures & memory",
            "Places textures in the smallest suitable free allocation to reduce wasted video memory."),
        Num("LARP_ALIAS_HEAP_MAX_MB","Shared render-target allocation limit (MB)",Graphics,"Textures & memory",0.0,1048576.0,true,
            "Limits the size of shared render-target allocation blocks. Zero allows blocks of any size."),
        Sw("LARP_ALIAS_SHARE","Shared render-target memory",Graphics,"Textures & memory",
            "Allows compatible render targets to share video memory. Advanced; changing it may affect stability."),
        Sw("LARP_ALIAS_INIT","Initialize shared render targets",Graphics,"Textures & memory",
            "Discards previous contents when a shared render target is first used."),
        Sw("LARP_ALIAS_WAITS","Shared render-target synchronization",Graphics,"Textures & memory",
            "Keeps shared render-target access ordered so one target's writes do not affect another."),
        Sw("LARP_VRAM_RESERVE","Keep video memory resident",Graphics,"Textures & memory",
            "Asks Windows to keep the game's video memory resident where supported."),
        Sw("LARP_UMA","Shared-memory GPU mode",Graphics,"Textures & memory",
            "Overrides automatic detection of shared CPU/GPU memory. Choosing the wrong model can cause incorrect memory budgets."),

        // ==================================================================
        // Audio: processing, voices, scheduling, controller audio routing
        // ==================================================================
        Sw("LARP_DSP_REVERB","Convolution reverb",Audio,"Mixing",
            "Adds convolution reverb. Turning it off changes the sound and can help isolate audio-processing cost."),
        Sw("LARP_AUDIO_LOCK","Keep audio buffers in physical memory",Audio,"Mixing",
            "Keeps audio buffers in physical memory to avoid paging during playback."),
        Opt("LARP_XMA_WORKERS","Audio decoder workers",Audio,"Audio decoding",
            "Sets the number of compressed-audio decoding workers. Changes take effect on the next launch.", "1 worker|1","2 workers|2"),
        Num("LARP_XMA_PRIORITY","Audio decoder priority",Audio,"Audio decoding",-2.0,2.0,true,
            "Adjusts audio-decoder thread priority. An explicit value replaces automatic Windows audio scheduling; zero is normal priority."),
        Sw("LARP_SOUND_THREADS","Windows audio scheduling",Audio,"Audio scheduling",
            "Lets Windows give audio workers preferential scheduling to meet playback deadlines."),
        Num("LARP_SOUND_PACERS","Audio clock thread limit",Audio,"Audio scheduling",1.0,16.0,true,
            "Limits the number of automatically identified audio-clock threads receiving preferential scheduling. This is not a sound-quality control."),
        Opt("LARP_DS_HAPTICS","DualSense USB haptics",Audio,"Controllers & haptics",
            "Sends haptic audio to a DualSense controller over USB. Requires supported native PlayStation controller input.", "Auto|auto","On|1","Off|0"),
        Num("LARP_HAPTICS_GAIN_DB","Haptics gain (dB)",Audio,"Controllers & haptics",-24.0,24.0,false,
            "Adjusts DualSense USB haptic strength. Only used when DualSense haptics is enabled."),
        Sw("LARP_HAPTICS_LOG","Haptics playback logging",Audio,"Controllers & haptics",
            "Records haptic playback timing and levels in the session log. Enable only while troubleshooting."),
        Sw("LARP_PAD_TAPS","Preserve quick controller presses",Audio,"Controllers & haptics",
            "Preserves quick button and trigger presses between game updates, especially during slow frames."),
        Sw("LARP_PAD_EFFECTS_LOG","Adaptive-trigger logging",Audio,"Controllers & haptics",
            "Records adaptive-trigger changes in the session log. Enable only while troubleshooting controller effects."),
        Opt("LARP_DS_TRIGGERS","DualSense adaptive triggers",Audio,"Controllers & haptics",
            "Enables supported DualSense trigger effects. Test and Demo play sample effects; full support depends on the game version.", "Auto|auto","On|1","Off|0","Test pattern|2","Preset demo|3"),
        Opt("LARP_DS_TRIGGER_STRENGTH","Adaptive trigger intensity",Audio,"Controllers & haptics",
            "Sets adaptive-trigger resistance. You can also change this in the game's Controls menu.", "Strong|strong","Medium|medium","Weak|weak","Off|off"),
        Opt("LARP_DS_TRIGGER_RUMBLE","Trigger rumble style",Audio,"Controllers & haptics",
            "Uses rigid resistance instead of the usual vibrating trigger feedback.", "Rigid resistance|wall"),
        Opt("LARP_DS_TOUCHPAD","DualSense touchpad gestures",Audio,"Controllers & haptics",
            "Enables map and gameplay touchpad gestures. Off disables gestures but keeps the physical touchpad click.", "Auto (full)|auto","Off|0","Map only|map","Split clicks|split"),
        Opt("LARP_DS_LIGHTBAR","DualSense lightbar colour",Audio,"Controllers & haptics",
            "Sets a fixed DualSense lightbar colour. Automatic follows the game's lighting effects.", "Off|off","Blue|blue","Red|red","Amber|amber","Magenta|magenta","White|white"),
        Opt("LARP_DUALSENSE","Native PlayStation input",Audio,"Controllers & haptics",
            "Enables native PlayStation controller input. Disabling it also disables dependent trigger, haptic and touchpad features.", "Auto|auto","Both|1","Off|0"),

        // ==================================================================
        // Performance: pacing, generation, memory, storage, compilation,
        // scheduling, submission, diagnostics, the runtime's own panel
        // ==================================================================
        Sw("LARP_REFLEX_SLEEP","NVIDIA Reflex pacing",Performance,"Frame pacing",
            "Uses NVIDIA Reflex pacing before each game update. Turning it off may increase throughput but also latency and uneven frame times."),
        Sw("LARP_REFLEX_MIN_QUEUE","Reflex minimum queue time",Performance,"Frame pacing",
            "Requests the shortest queue time from native NVIDIA Reflex. Not used with Streamline."),
        Opt("LARP_REFLEX_CPU_SLEEP","Adaptive CPU-limited Reflex pacing",Performance,"Frame pacing",
            "Reduces Reflex waiting when the CPU limits performance. Requires native Reflex, without frame generation.", "Auto|auto"),
        Sw("LARP_ANTILAG2","AMD Radeon Anti-Lag 2",Performance,"Frame pacing",
            "Enables AMD Radeon Anti-Lag 2 on supported AMD GPUs. Not used during frame generation."),

        Sw("LARP_FSR_PROXY","Alternative FSR presentation",Performance,"Frame generation",
            "Uses AMD's alternative FSR frame-generation presentation method. Experimental; Windows and AMD hardware only."),
        Sw("LARP_FSR_PROXY_UI","Separate interface with alternative FSR",Performance,"Frame generation",
            "Composes the interface separately when the alternative FSR presentation method is enabled."),
        Opt("LARP_FG_BACKEND","DLSS frame-generation backend",Performance,"Frame generation",
            "Selects the DLSS frame-generation implementation. Streamline requires its additional components.", "Native|ngx","Streamline|streamline"),
        Sw("LARP_FG_HUDLESS","Separate interface from generated frames",Performance,"Frame generation",
            "Keeps the interface separate from generated frames to reduce distortion of text and icons."),
        Sw("LARP_FG_PACE_MADE","Pace generated frames from GPU completion",Performance,"Frame generation",
            "Schedules generated frames according to GPU completion timing."),
        Sw("LARP_FG_EVEN_STEPS","Even frame-generation steps",Performance,"Frame generation",
            "Spaces generated frames evenly when a game frame arrives early."),
        Sw("LARP_FG_MIDFRAME","Mid-frame GPU pacing (2x)",Performance,"Frame generation",
            "Uses GPU midpoint timing for 2x frame generation. Experimental; availability and default behaviour vary by platform."),
        Sw("LARP_FG_CAR_FIX","FSR 3 frame generation: car smear fix",Performance,"Frame generation",
            "Reduces smearing around the player's car with FSR 3.1 frame generation. Adds GPU work and requires compatible FSR components."),
        Sw("LARP_FG_EDGE_FIX","FSR 3 frame generation: edge fade",Performance,"Frame generation",
            "Fades generated frames at moving picture edges with FSR 3.1. Experimental; may introduce edge artifacts."),
        Sw("LARP_FG_HUDLESS_LAZY","Allocate frame captures as needed",Performance,"Frame generation",
            "Allocates interface-free frame captures only when needed. Experimental; manual frame generation only."),
        Sw("LARP_FG_PICTURE_REUSE","Reuse frame-generation images",Performance,"Frame generation",
            "Reuses compatible frame-generation images to reduce allocations. Experimental."),
        Sw("LARP_FG_PARKED_MVFG_TRIM","Release inactive frame-generation context",Performance,"Frame generation",
            "Releases an inactive frame-generation context when video memory is under pressure. Experimental."),
        Sw("LARP_FG_ASIDE_RETIRE","Release completed frame-generation resources",Performance,"Frame generation",
            "Releases completed frame-generation references when memory is under pressure. Experimental."),
        Sw("LARP_SL_UI","Separate Streamline interface",Performance,"Frame generation",
            "Keeps the interface separate with Streamline frame generation. Changing this while playing may cause a brief pause."),
        Sw("LARP_SL_PRESENT_QUEUE","Separate Streamline presentation",Performance,"Frame generation",
            "Uses a separate presentation queue for Streamline. Experimental; may affect frame pacing."),
        Sw("LARP_SL_UI_IDLE_SPARES","Release spare Streamline interface images",Performance,"Frame generation",
            "Releases spare Streamline interface images under video-memory pressure. Experimental."),
        Sw("LARP_SL_INPUT_IDLE_TRIM","Release unused Streamline inputs",Performance,"Frame generation",
            "Releases unused Streamline inputs after frame generation has been inactive. Experimental; requires separate presentation."),
        Sw("LARP_SLFG_NO_CAMERA","Omit Streamline camera data",Performance,"Frame generation",
            "Omits camera data from Streamline frame generation. Troubleshooting only; can cause vehicle parts to flicker."),
        Num("LARP_SL_BUFFERS","Streamline back buffers",Performance,"Frame generation",2.0,8.0,true,
            "Sets the number of presentation buffers used by Streamline."),
        Opt("LARP_STREAMLINE_VERIFY","Verify Streamline publisher signature",Performance,"Frame generation",
            "Checks the publisher signature before loading Streamline. Keep verification enabled unless troubleshooting a trusted installation.", "Verify|1","Skip check|0"),
        Num("LARP_SWAP_BUFFERS","Swap-chain back buffers",Performance,"Frame generation",2.0,4.0,true,
            "Sets the number of presentation buffers when not using Streamline. More buffers may reduce waiting but can increase latency."),

        Num("LARP_POOL_HEADROOM_MB","Streaming pool headroom (MB)",Performance,"Memory & streaming",0.0,2048.0,true,
            "Leaves spare video memory below the automatic streaming budget. Zero leaves no extra headroom."),
        Num("LARP_HOST_RAM_FLOOR_MB","Free system-memory threshold (MB)",Performance,"Memory & streaming",0.0,67108864.0,true,
            "Sets the minimum free system memory for additional GPU-side buffer copies. Zero disables this limit."),
        Sw("LARP_STREAM_ELASTIC","Elastic streaming budget",Performance,"Memory & streaming",
            "Allows a reduced streaming budget to grow again when more video memory becomes available."),
        Sw("LARP_STREAM_STOP","Continue past streaming debug stop",Performance,"Memory & streaming",
            "Continues past the game's streaming debug stop on supported versions. Off allows that stop to end the session."),
        Num("LARP_LOD_GOVERNOR","Adaptive detail frame-rate target",Performance,"Memory & streaming",20.0,240.0,false,
            "Sets the frame-rate target used to reduce object detail under streaming pressure. Automatic applies the small-GPU policy."),
        Sw("LARP_MIP_AHEAD_PRESSURE","Prepare textures under memory pressure",Performance,"Memory & streaming",
            "Allows texture-preparation workers to continue under video-memory pressure. This can shift work away from submission but increase memory use."),
        Sw("LARP_COMPACT_CARD_HEAPS","Smaller card heaps on small budgets",Performance,"Memory & streaming",
            "Uses smaller GPU allocation blocks when the available memory budget is low."),
        Sw("LARP_GEOMETRY_HEAPS","Separate geometry heaps",Performance,"Memory & streaming",
            "Allocates geometry separately from other GPU buffers."),
        Sw("LARP_CARD_SPLIT","Split ray-tracing scratch heaps",Performance,"Memory & streaming",
            "Separates ray-tracing temporary buffers into their own GPU allocation blocks."),
        Sw("LARP_UMA_SINGLE_COPY","UMA: single upload copy",Performance,"Memory & streaming",
            "Avoids duplicate upload buffers on shared-memory GPUs. Experimental; may cause rendering problems."),
        Sw("LARP_INLINE_SMALL_COPIES","Inline small UMA copies",Performance,"Memory & streaming",
            "Submits small copies directly on shared-memory GPUs. Experimental; may cause rendering problems."),
        Sw("LARP_SWEEP_SETTLE","Reduce upload cleanup frequency",Performance,"Memory & streaming",
            "Checks completed upload allocations less frequently, reducing cleanup work while retaining memory longer."),
        Sw("LARP_STAGING_CARD_CAP","Cap card-mapped staging on small budgets",Performance,"Memory & streaming",
            "Limits GPU-mapped staging on small memory budgets. Experimental; mainly intended for Linux and Proton."),
        Sw("LARP_MEMORY_ORPHANS","Reclaim abandoned GPU allocations",Performance,"Memory & streaming",
            "Reclaims allocations after their owners disappear. Experimental; affects GPU resource lifetime."),
        Sw("LARP_ALIAS_THROUGH_IDLE_TRIM","Release idle shared render-target memory",Performance,"Memory & streaming",
            "Releases idle shared render-target memory under pressure. Experimental."),
        Sw("LARP_BIND_SPARE_TRIM","Release spare binding resources",Performance,"Memory & streaming",
            "Releases unused binding resources under memory pressure. Experimental."),
        Sw("LARP_GEOMETRY_EMPTY_TRIM","Trim empty geometry allocations",Performance,"Memory & streaming",
            "Releases empty geometry allocations under memory pressure. Experimental."),
        Sw("LARP_LOCAL_SPARE_PRESSURE_TRIM","Trim spare local memory under pressure",Performance,"Memory & streaming",
            "Releases spare GPU memory when usage exceeds the target. Off retains it for reuse."),
        Sw("LARP_SPARSE_IDLE_FULL_CARD","Release idle sparse buffers under pressure",Performance,"Memory & streaming",
            "Releases idle sparse buffers when video memory is full."),
        Sw("LARP_OVERLAY_CARD_COPY","Keep overlay pictures on the card",Performance,"Memory & streaming",
            "Keeps performance-overlay images in GPU memory to reduce repeated uploads."),
        Sw("LARP_OVERLAY_CARD_IDLE_TRIM","Retire idle overlay card copies",Performance,"Memory & streaming",
            "Releases idle GPU copies of performance-overlay images. Experimental."),
        Sw("LARP_NIS_IDLE_COPY_TRIM","Retire the idle NIS sharpening copy",Performance,"Memory & streaming",
            "Releases unused NVIDIA sharpening images under video-memory pressure. Experimental."),
        Sw("LARP_STABILISE_LAZY_HISTORY","Allocate DLSS history as needed",Performance,"Memory & streaming",
            "Allocates the second DLSS stabilization history only when needed. Experimental; requires a shared submission queue."),
        Sw("LARP_RR_IDLE_GUIDES_TRIM","Retire idle Ray Reconstruction guides",Performance,"Memory & streaming",
            "Releases unused Ray Reconstruction guide images under video-memory pressure."),
        Sw("LARP_RR_HIT_IDLE_TRIM","Release idle reflection history",Performance,"Memory & streaming",
            "Releases idle reflection-history data when a small GPU is over budget."),

        Sw("LARP_ARCHIVE_CACHE","Read archives through Windows' cache",Performance,"Storage",
            "Reads game archives through the Windows file cache. This changes file caching, not decoded texture caching."),
        Sw("LARP_READ_AGAIN","Retry empty file reads",Performance,"Storage",
            "Retries certain empty or failed reads using the game's end-of-file handling."),
        Sw("LARP_DSTORAGE_DIRECT","Read files past the Windows cache",Performance,"Storage",
            "Bypasses the Windows file cache for streaming reads. Automatic chooses according to system memory and platform."),
        Sw("LARP_DSTORAGE_JOIN_READS","Join waiting DirectStorage reads",Performance,"Storage",
            "Combines nearby queued streaming reads to reduce drive requests."),
        Sw("LARP_DSTORAGE_READ_PRIORITY","Raise a waiting DirectStorage worker",Performance,"Storage",
            "Raises the priority of streaming workers waiting for drive reads."),
        Sw("LARP_DSTORAGE_POLL_WAIT","Yield a polling DirectStorage thread",Performance,"Storage",
            "Lets repeatedly polling threads yield CPU time while a streaming read is pending. Experimental."),
        Sw("LARP_DSTORAGE_RESOURCE_RETRY","Retry transient DirectStorage errors",Performance,"Storage",
            "Retries additional temporary Windows resource errors during streaming reads. Experimental."),
        Sw("LARP_DSTORAGE_BARRIER_PRIO","Prioritize time-sensitive streaming reads",Performance,"Storage",
            "Prioritizes time-sensitive streaming reads near a polled completion point. Experimental."),
        Sw("LARP_DSTORAGE_CACHE_ZLIB","Cache decoded zlib data",Performance,"Storage",
            "Caches decoded zlib data. Experimental; affects only zlib-compressed streaming content."),
        Sw("LARP_DSTORAGE_CACHE_CHECK","Verify cache hits",Performance,"Storage",
            "Checks cached data against a fresh decode. Not available in this version."),

        Sw("LARP_FAST_DEFAULTS","Recommended performance optimizations",Performance,"Compilation",
            "Enables recommended performance optimizations. Your explicit choices take precedence; crash recovery may temporarily use more conservative settings."),
        Num("LARP_SHADER_OPT","Shader optimisation bitmask",Performance,"Compilation",0.0,8191.0,true,
            "Selects shader optimizations using a bitmask. Advanced troubleshooting only; changing this may require graphics preparation."),
        Sw("LARP_SHADER_D2","Additional shader optimization",Performance,"Compilation",
            "Enables an additional shader-optimization pass. Changing this may require graphics preparation."),
        Sw("LARP_SHADER_STRUCT_LIFT","Shader structure optimization",Performance,"Compilation",
            "Optimizes structure operations during shader compilation. Changing this may require graphics preparation."),
        Sw("LARP_FAST_BUF_ADDR","NVIDIA buffer-address optimization",Performance,"Compilation",
            "Optimizes buffer-address calculations on NVIDIA GPUs. Changing this may require graphics preparation."),
        Opt("LARP_FAST_REPLACE","Fast shader replacements",Performance,"Compilation",
            "Uses faster replacement-shader variants. Changing this may require graphics preparation.", "On|1"),
        Sw("LARP_USER_DATA_DENSE","Compact shader inputs",Performance,"Compilation",
            "Uses a more compact layout for shader input constants. Changing this may require graphics preparation."),
        Sw("LARP_USER_TABLE_WORDS","Wider descriptor-table writes",Performance,"Compilation",
            "Uses wider writes when preparing descriptor tables. Changing this may require graphics preparation."),
        Opt("LARP_LOOP_FOLD","Shader loop safety",Performance,"Compilation",
            "Rewrites selected shader loops to avoid non-terminating execution. Changing this may require graphics preparation.", "Barriers|barriers","All|all","Off|0"),
        Opt("LARP_DENORMALS","Very small shader values",Performance,"Compilation",
            "Flushes extremely small floating-point values to zero, or preserves them. Changing this may require graphics preparation.", "Flush to zero|flush","Keep|keep"),
        Opt("LARP_EMULATE_BARYCENTRICS","Barycentric emulation",Performance,"Compilation",
            "Emulates a shader feature on GPUs that lack hardware support. Automatic selects the appropriate fallback.", "On|1","Off|0"),
        Sw("LARP_AMD_GLASS_PREPASS","AMD glass prepass",Performance,"Compilation",
            "Controls the glass-rendering pass. Automatic applies the AMD driver-crash workaround where needed."),
        Sw("LARP_MESH_CONSERVATIVE","Conservative mesh rasterisation",Performance,"Compilation",
            "Controls conservative rasterization for mesh rendering. Automatic applies GPU-specific workarounds."),
        Sw("LARP_CULL_FIRST","Wait for visibility pipelines",Performance,"Compilation",
            "Waits for dependent visibility pipelines instead of skipping their first draw. Disabling this may leave objects missing."),
        Sw("LARP_D3D12_BACKGROUND","D3D12 background shader work",Performance,"Compilation",
            "Allows the graphics driver to compile shaders in the background. More background work can compete with gameplay for CPU time."),
        Sw("LARP_DRIVER_CACHE_FILL","Inspect driver shader cache",Performance,"Compilation",
            "Inspects the graphics driver's shader cache after pipeline creation."),
        Opt("LARP_DRIVER_CACHE_EARLY","Open the driver cache early",Performance,"Compilation",
            "Loads the driver cache before first use. Wait delays startup; Early loads it in the background.", "Wait for the cache|wait","Early (background)|1","Off|0"),
        Opt("LARP_DRIVER_CACHE_TRIM","Trim the driver shader cache",Performance,"Compilation",
            "Reduces the memory kept resident by NVIDIA's shader cache. This may increase paging; use only when needed.", "On|1","Off|0"),
        Sw("LARP_RESET_GUARD","Safe in-game graphics changes",Performance,"Compilation",
            "Waits for rendering to settle before applying resource-changing settings. Disabling this can cause crashes."),
        Opt("LARP_WARM_MANIFEST","Reuse preparation records",Performance,"Compilation",
            "Reuses a record of prepared pipelines. Verify also checks the corresponding cached files.", "On|1","Verify|verify","Off|0"),
        Opt("LARP_KEEP_GRAPHICS_PIPELINES","Keep graphics pipelines in RAM",Performance,"Compilation",
            "Keeps prepared graphics pipelines in system memory to reduce first-use hitches. Best suited to systems with at least 64 GB of RAM.", "On|1","Off|0"),
        Sw("LARP_KEEP_DRAWN_PIPELINES","Keep drawn pipelines",Performance,"Compilation",
            "Keeps previously used pipelines available for later frames."),
        Sw("LARP_KEEP_WORLD_LOAD","Keep world-load pipelines",Performance,"Compilation",
            "Keeps pipelines created during the initial world load."),
        Sw("LARP_PIPELINE_BLOBS","Reuse compiled pipeline cache",Performance,"Compilation",
            "Reuses cached compiled pipelines. Disabling this increases first-use compilation work."),
        Opt("LARP_PIPELINE_PACKS","Combine compiled graphics cache files",Performance,"Compilation",
            "Stores compiled pipelines together in larger cache files. Experimental.", "On|1"),
        Num("LARP_PRELOAD_CARD_TENTHS","Preload ceiling (tenths of card budget)",Performance,"Compilation",0.0,10.0,true,
            "Limits background pipeline preparation as a fraction of the video-memory budget. Zero removes the limit."),
        Num("LARP_WORKER_STACK_MB","Compiler working-space reservation (MB)",Performance,"Compilation",0.0,1024.0,true,
            "Reserves working address space for each graphics-compilation worker. This is not a limit on total compilation memory. Zero lets Windows choose; the reservation does not immediately consume that much RAM. Leave Automatic unless troubleshooting compilation failures."),
        Sw("LARP_QUAD_VARIANT_WAIT","Wait for required pipeline variants",Performance,"Compilation",
            "Waits until the required graphics programs are ready rather than skipping the objects that need them. Waiting can cause a pause; disabling this may leave parts of the picture missing."),
        Sw("LARP_PIPELINE_HOT_HISTORY","Remember hot pipelines",Performance,"Compilation",
            "Prioritizes preparation of frequently used pipelines."),
        Sw("LARP_TITLE_COMPILE_LIMIT","Limit inline pipeline compiles",Performance,"Compilation",
            "Limits simultaneous pipeline compilation on game threads to leave room for urgent background work."),
        Sw("LARP_COMPILER_GUARD","Catch driver compiler crashes",Performance,"Compilation",
            "Handles certain graphics-driver compiler crashes and avoids repeatedly compiling the failing pipeline."),
        Sw("LARP_WARM_BAD","Remember pipelines the driver crashed on",Performance,"Compilation",
            "Avoids pipelines previously associated with a driver compiler crash. Off retries them."),

        Sw("LARP_LOW_CPU_GUARD","Low-CPU guard",Performance,"CPU & scheduling",
            "Reduces CPU work on processors with fewer logical cores, at the cost of additional GPU work."),
        Sw("LARP_BACKGROUND_QUIET","Keep driver compile threads to two cores",Performance,"CPU & scheduling",
            "Limits graphics-driver background compilation to two CPU cores. Requires sufficient available cores."),
        Opt("LARP_BACKGROUND_EFFICIENT","Run background work on efficient cores",Performance,"CPU & scheduling",
            "Uses efficiency cores for texture decoding and optional background pipeline preparation on supported hybrid CPUs.", "Efficient cores|1","Efficiency cores + background pipelines|all","Off|0"),
        Sw("LARP_SHADOW_HYBRID_WORKERS","Shadow workers on efficient cores",Performance,"CPU & scheduling",
            "Places wide buffer-refresh workers on efficiency cores where available."),
        Sw("LARP_BOOST_BUSY_WORKERS","Boost busy pipeline workers",Performance,"CPU & scheduling",
            "Temporarily prioritizes active background compilation when gameplay waits for a pipeline."),
        Opt("LARP_CORES","Thread placement",Performance,"CPU & scheduling",
            "Chooses CPU core placement for game threads. Automatic uses the suitable placement for your processor.", "Fast cores|fast","First CCD|ccd","Console placement|title","No binding|free"),
        Num("LARP_THIN_THREADS","Graphics translation workers",Performance,"CPU & scheduling",0.0,32.0,true,
            "Sets worker threads for deferred graphics-command translation. Zero chooses automatically."),
        Sw("LARP_THIN_LAYOUT","Choose translation workers by CPU layout",Performance,"CPU & scheduling",
            "Chooses graphics translation workers using available cores and process affinity."),
        Sw("LARP_THIN_CAP_16T","Reserve CPU time on 14–16-thread processors",Performance,"CPU & scheduling",
            "Uses six graphics translation workers on processors with 14–16 logical threads, leaving room for game work."),
        Opt("LARP_TABLE_LOCKS","Global table lock granularity",Performance,"CPU & scheduling",
            "Shares one lock for shader-view tables or uses separate locks per block. Deferred recording can require the shared lock.", "One lock|one","Lock per block|block"),
        Opt("LARP_SUBRENDER_WORKERS","Recording threads",Performance,"CPU & scheduling",
            "Sets the number of game rendering workers. Available choices depend on the supported game version.", "Auto|auto","5|5","6|6","7|7","8|8"),
        Sw("LARP_ASYNC_COMPUTE","Async compute",Performance,"CPU & scheduling",
            "Allows compute work to overlap graphics work. Forcing it with too many rendering workers may cause visual errors."),
        Opt("LARP_MERGE_TITLE_LISTS","Merge deferred direct lists",Performance,"CPU & scheduling",
            "Combines adjacent deferred graphics lists. Requires compatible deferred-recording and submission settings.", "On|1","Off|0"),
        Opt("LARP_REA_SCHED","Schedule heavy recording tasks first",Performance,"CPU & scheduling",
            "Schedules heavier rendering tasks first. Experimental; applies only to supported game versions.", "On|1","Off|0"),
        Num("LARP_TITLE_PRIORITY_MAX","Maximum game thread priority",Performance,"CPU & scheduling",-1.0,2.0,true,
            "Limits game thread priority. Automatic keeps the game's requested priorities."),
        Num("LARP_TITLE_PRIORITY_MIN","Minimum game thread priority",Performance,"CPU & scheduling",-2.0,0.0,true,
            "Sets a minimum priority for game threads. Automatic keeps the game's requested priorities."),

        Sw("LARP_ONE_QUEUE","Share one submission queue",Performance,"GPU submission",
            "Runs compute and graphics submissions on one ordered GPU queue."),
        Sw("LARP_NATIVE_COMPUTE_QUEUE","Native async compute queue",Performance,"GPU submission",
            "Uses a dedicated compute queue when GPU queues are not shared."),
        Sw("LARP_LAZY_BARRIERS","Lazy barrier tracking",Performance,"GPU submission",
            "Updates resource synchronization state only when needed."),
        Sw("LARP_SCOPED_RT_BARRIERS","Scoped ray-tracing barriers",Performance,"GPU submission",
            "Limits ray-tracing synchronization to the required resources."),
        Sw("LARP_BARRIER_COMPILER","Barrier compiler",Performance,"GPU submission",
            "Prepares resource transitions to reduce repeated synchronization work."),
        Sw("LARP_BATCH_COPY_BARRIERS","Batch copy barriers",Performance,"GPU submission",
            "Groups resource transitions around GPU copies."),
        Sw("LARP_COMPUTE_COPY_DIRECT","Compute and copy direct path",Performance,"GPU submission",
            "Routes compatible compute-copy work through the graphics queue."),
        Sw("LARP_ASYNC_READBACK_COPY","Async readback copies",Performance,"GPU submission",
            "Uses a dedicated copy path for GPU readback where available."),
        Sw("LARP_ASYNC_UNBLOCK_S0","Continue memory feeding during GPU waits",Performance,"GPU submission",
            "Allows heap feeding to continue during a specific submission wait. Advanced troubleshooting only."),
        Sw("LARP_EARLY_PREFIX_SUBMIT","Early partial submissions",Performance,"GPU submission",
            "Sends the first part of a submission earlier. Not used with Submit ahead."),
        Sw("LARP_SUBMIT_AHEAD","Submit ahead on its own thread",Performance,"GPU submission",
            "Submits GPU work from a separate worker to reduce time spent on the calling thread. Experimental; requires compatible submission settings."),
        Sw("LARP_EXACT_UNTOLD","Precise resource tracking",Performance,"GPU submission",
            "Uses more precise tracking of resource work not explicitly declared by the game."),
        Opt("LARP_DEFER_LISTS","Graphics translation on worker threads",Performance,"GPU submission",
            "Moves graphics-command translation to workers. Automatic compares approaches and keeps the steadier one; requires spare CPU capacity.", "On|1","Auto|auto","Off|0"),
        Sw("LARP_DEFER_DISCARDS","AMD pixel-discard workaround",Performance,"GPU submission",
            "Reorders pixel discards to avoid an AMD RDNA 2 compiler issue. Changing this may require graphics preparation."),
        Sw("LARP_NARROW_RT_ORDER","Narrow ray-tracing ordering",Performance,"GPU submission",
            "Synchronizes ray-tracing work across queues only where shared resources require it."),
        Sw("LARP_FAST_BIND_DIRTY","Skip unchanged binding state",Performance,"GPU submission",
            "Skips repeated binding work when the relevant state has not changed."),
        Sw("LARP_DIRTY_UPLOAD","Dirty upload region tracking",Performance,"GPU submission",
            "Uploads only changed regions of repeatedly updated buffers. Experimental."),
        Sw("LARP_OPT_DRAW_BIND","Draw and descriptor bind fast paths",Performance,"GPU submission",
            "Avoids redundant draw and descriptor binding work."),
        Sw("LARP_UPLOAD_SINGLEFLIGHT","Combine duplicate upload requests",Performance,"GPU submission",
            "Combines simultaneous requests for the same upload allocation."),
        Opt("LARP_DESCRIPTOR_STRIPES","Descriptor write locks",Performance,"GPU submission",
            "Selects how descriptor writes are locked across threads. Advanced troubleshooting only.", "Standard locking|0","Stripes 1|1","Stripes 2|2"),
        Sw("LARP_FAST_HEAP_TABLES","Heap-table cache",Performance,"GPU submission",
            "Caches repeated checks of descriptor heaps and buffer tables."),
        Sw("LARP_OPT_COPY_BATCH","Batch upload copies",Performance,"GPU submission",
            "Combines compatible upload copies while preserving ordering of overlapping data."),
        Sw("LARP_OPT_VIEW_MIRROR","Descriptor view mirror",Performance,"GPU submission",
            "Avoids repeated descriptor updates when the view has not changed."),
        Sw("LARP_OPT_LIST_REUSE","Reuse released command lists",Performance,"GPU submission",
            "Reuses released command lists with less reset and locking work."),
        Sw("LARP_OPT_FENCE_WAIT","Reduce GPU-wait CPU spinning",Performance,"GPU submission",
            "Replaces a game busy-wait with a bounded wait to reduce CPU spinning."),
        Sw("LARP_OPT_SKIP_UNTOUCHED_LISTS","Skip untouched lists",Performance,"GPU submission",
            "Avoids submitting command lists that contain no work."),
        Sw("LARP_OPT_RELEASE_HELD","Non-blocking resource release",Performance,"GPU submission",
            "Reduces blocking when releasing completed GPU resource references."),
        Sw("LARP_HOLD_FREED","Hold freed GPU memory until earlier lists retire",Performance,"GPU submission",
            "Keeps freed GPU resources alive until earlier commands finish. Automatic applies the GPU-specific safety policy."),
        Sw("LARP_GIVE_UP_LISTS","Release memory from unused command lists",Performance,"GPU submission",
            "Eventually releases memory held for command lists that the game never submits."),
        Opt("LARP_OPT_RECORD_PRIORITY","Graphics-recording thread priority",Performance,"GPU submission",
            "Adjusts the priority of game graphics-recording threads. The alternating mode is for troubleshooting only.", "Highest|1","Alternate priority (troubleshooting)|ab","Off|0"),

        Sw("LARP_GPU_TIMING","GPU timing",Performance,"Diagnostics",
            "Enables the GPU timing path. Detailed reports require a diagnostics-enabled build."),
        Sw("LARP_D3D12_DEBUG","D3D12 debug layer",Performance,"Diagnostics",
            "Enables graphics validation for troubleshooting. Requires the Windows graphics debug layer and reduces performance."),
        Sw("LARP_D3D12_DRED","Device-removed details",Performance,"Diagnostics",
            "Collects additional graphics-device failure details for troubleshooting."),
        Sw("LARP_LOG_FRAME_TIMES","Log every frame's interval",Performance,"Diagnostics",
            "Records every frame's timing in the session log. Adds logging overhead; disable for ordinary play."),

        Num("LARP_PANEL_SCALE","Performance panel size (%)",Performance,"Performance panel",50.0,200.0,true,
            "Adjusts the size of the in-game performance panel."),
        Num("LARP_PANEL_OPACITY","Performance panel opacity (%)",Performance,"Performance panel",0.0,100.0,true,
            "Adjusts the background opacity of the in-game performance panel."),
        Opt("LARP_PANEL_CORNER","Performance panel position",Performance,"Performance panel",
            "Chooses the screen corner for the in-game performance panel.", "Top left|top-left","Top right|top-right","Bottom left|bottom-left","Bottom right|bottom-right","Below status bars|below-status-bars"),
        Opt("LARP_PANEL_COLOR","Performance panel colour",Performance,"Performance panel",
            "Chooses the background colour of the in-game performance panel.", "Black|black","Plum|plum","Graphite|graphite","Navy|navy","Petrol|petrol","Forest|forest","Wine|wine","Violet|violet","Brown|brown","Midnight|midnight"),
        Sw("LARP_PANEL_SMALL_DETAIL","Compact panel detail",Performance,"Performance panel",
            "Adds more detail to the compact in-game performance panel.")
    };

    // Source-review based checks, called by the launcher's self test. Throws
    // on the first structural problem so a bad edit is caught before any
    // control is built or any profile is written.
    internal static void Validate() {
        if(Entries==null||Entries.Length==0)throw new InvalidOperationException("Runtime settings catalog is empty.");
        var pages=new HashSet<string>(StringComparer.Ordinal){Graphics,Audio,Performance};
        var keys=new HashSet<string>(StringComparer.Ordinal);
        foreach(var e in Entries) {
            if(e==null)throw new InvalidOperationException("Catalog contains a null entry.");
            string id=e.Key??"";
            if(!id.StartsWith("LARP_",StringComparison.Ordinal))throw new InvalidOperationException("Catalog key must be a LARP_ switch: "+id);
            if(id.Length!=id.Trim().Length||id.IndexOf('|')>=0)throw new InvalidOperationException("Catalog key has surrounding space or a separator: "+id);
            if(!keys.Add(id))throw new InvalidOperationException("Duplicate catalog key: "+id);
            if(e.Page==null||!pages.Contains(e.Page))throw new InvalidOperationException("Catalog page must be Graphics, Audio or Performance: "+id);
            if(string.IsNullOrWhiteSpace(e.Group))throw new InvalidOperationException("Catalog entry has no group: "+id);
            if(string.IsNullOrWhiteSpace(e.Label))throw new InvalidOperationException("Catalog entry has no label: "+id);
            if(string.IsNullOrWhiteSpace(e.Description))throw new InvalidOperationException("Catalog entry has no description: "+id);
            bool numeric=e.Min.HasValue||e.Max.HasValue;
            if(numeric) {
                if(!e.Min.HasValue||!e.Max.HasValue)throw new InvalidOperationException("Numeric entry needs both Min and Max: "+id);
                if(double.IsNaN(e.Min.Value)||double.IsInfinity(e.Min.Value)||double.IsNaN(e.Max.Value)||double.IsInfinity(e.Max.Value))throw new InvalidOperationException("Numeric entry has a non-finite bound: "+id);
                if(e.Min.Value>e.Max.Value)throw new InvalidOperationException("Numeric entry has Min above Max: "+id);
                if(e.Integer&&(e.Min.Value!=Math.Truncate(e.Min.Value)||e.Max.Value!=Math.Truncate(e.Max.Value)))throw new InvalidOperationException("Integer entry has a fractional bound: "+id);
                if(e.Options!=null&&e.Options.Length>0)throw new InvalidOperationException("Numeric entry must not carry option values: "+id);
            } else {
                if(e.Integer)throw new InvalidOperationException("Option entry cannot be marked Integer: "+id);
                if(e.Options==null||e.Options.Length<2)throw new InvalidOperationException("Option entry needs the runtime default and at least one value: "+id);
                if(e.Options[0]!=RuntimeDefault)throw new InvalidOperationException("Option entry must start with Automatic| (an empty value): "+id);
                var values=new HashSet<string>(StringComparer.Ordinal);
                for(int i=0;i<e.Options.Length;i++) {
                    string option=e.Options[i]??"";int split=option.IndexOf('|');
                    if(split<=0||option.IndexOf('|',split+1)>=0)throw new InvalidOperationException("Option is not Label|value: "+id+" -> "+option);
                    if(string.IsNullOrWhiteSpace(option.Substring(0,split)))throw new InvalidOperationException("Option has no label: "+id);
                    string value=option.Substring(split+1);
                    if(i==0) {
                        if(value.Length!=0)throw new InvalidOperationException("The runtime default option must have an empty value: "+id);
                    } else {
                        if(value.Length==0)throw new InvalidOperationException("Option has an empty value: "+id);
                        if(!values.Add(value))throw new InvalidOperationException("Duplicate option value "+value+" in "+id);
                    }
                }
            }
        }
    }
}
