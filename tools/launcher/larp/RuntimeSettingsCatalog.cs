using System;
using System.Collections.Generic;
using System.Linq;

// Typed catalogue of larp runtime switches offered on the Graphics, Audio and
// Performance pages, on top of the controls LarpLauncher.cs already builds by
// hand. Every entry names a variable that a reader in vendor/larp actually
// reads: option values are the words or numbers that reader accepts, and a
// numeric Min/Max is the range its own parser clamps to (never a launcher
// invention). "Runtime default|" (an empty value) is always the first option,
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
    const string RuntimeDefault="Runtime default|";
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
        return Opt("LARP_HUD_SCALE","Radar scale (experimental ultrawide)",Graphics,"Display",
            "Radar size on native ultrawide output, anchored at the bottom left. The parser matches the percentage texts exactly (50% to 150% in steps of 5) and warns on anything else. Needs the virtual ultrawide HUD layout to show.",
            options);
    }

    internal static readonly Entry[] Entries={
        // ==================================================================
        // Graphics: display, image quality, upscaling, ray tracing, textures
        // ==================================================================
        Opt("LARP_DARK_TITLE","Dark title bar",Graphics,"Display",
            "Applies the Windows 10/11 dark title bar: 1 forces it, 0 turns it off, auto follows the system theme. Any other text also falls back to auto. Cosmetic only; a wrong value cannot break a launch.", "Auto|auto","Dark|1","Off|0"),
        Sw("LARP_BORDERLESS_COMPOSED","Borderless: keep DWM composed flip",Graphics,"Display",
            "Keeps the borderless window one pixel shorter than its monitor (and topmost) so DWM stays in composed flip. Costs about a frame of latency just like the launcher's screen-tearing control, so leave both at Runtime default unless chasing a flip problem."),
        Sw("LARP_BORDERLESS_EXACT","Borderless: cover the whole monitor",Graphics,"Display",
            "Never trims that pixel, even when the composed option or the screen-tearing control is set. Ignored under Wine. Leave at Runtime default unless you are diagnosing a flip or tearing issue."),
        Sw("LARP_SKIP_INTRO","Skip the intro movie",Graphics,"Display",
            "Skips the 4K, 450-frame intro movie and goes straight to the menu. No later movie is skipped (that is the launcher's own video control)."),
        Opt("LARP_NO_LETTERBOX","Cutscene letterbox bars",Graphics,"Display",
            "Removes the black bars on cutscenes. Auto removes them only when the output is wider than 16:9, On forces it at any size, Off keeps the title's bars. The patch is applied only when the title build matches its expected bytes; otherwise nothing changes.", "Auto|auto","On (any aspect)|1","Off|0"),
        Opt("LARP_EXPERIMENTAL_VIRTUAL_HUD","Ultrawide virtual HUD layout",Graphics,"Display",
            "Virtual HUD layout on Series X for native ultrawide output (3440x1440, 3840x1200, 5120x1440). Only the exact value 1 enables it; anything else leaves it off. Does nothing at 16:10 or 16:9. Experimental, off unless asked for.", "On|1"),
        Sw("LARP_PHOTO_SAVE","Save photo mode pictures",Graphics,"Display",
            "Lets the title's photo-mode shutter write a PNG into the Pictures folder. Off makes photo mode report that the picture could not be saved. Runtime-only; nothing is added to the cache or the save folder."),
        HudScale(),
        Opt("LARP_HUD_PLACEMENT","Radar placement on ultrawide",Graphics,"Display",
            "Radar placement on native ultrawide output: centred, or pinned to the screen edges. Not applied at 16:10 or 16:9 sizes. Applied live, so a wrong choice is easy to undo.", "Centered|centered","Screen edges|screen edges"),

        Num("LARP_EXPOSURE","Exposure offset (EV)",Graphics,"Image quality",-2.0,2.0,false,
            "Live brightness offset for the finished picture, -2.0 to +2.0 EV (the runtime also accepts the word off for 0). Applied immediately while playing. Outside the range the reader keeps the default rather than clamping, which is why this control bounds the field."),
        Num("LARP_HDR_MAX_NITS","HDR peak brightness (nits)",Graphics,"Image quality",200.0,10000.0,false,
            "Peak luminance reported to the title in HDR10 mode, overriding the display's EDID. The parser clamps a float to 200-10000. Only matters while HDR is on, and it is read at the next start."),
        Num("LARP_HDR_PAPER_WHITE","HDR interface brightness (nits)",Graphics,"Image quality",80.0,500.0,false,
            "SDR HUD and menu paper-white brightness while HDR10 is on. The parser clamps to 80-500 nits. Read at the next start unless also changed from the in-game menu."),
        Num("LARP_SHARPENING","Upscaler sharpening",Graphics,"Image quality",0.0,1.0,false,
            "Sharpening strength of the upscaled picture, 0 (off) to 1; the runtime also accepts the word off for 0. Applies under FSR and DLSS (NVIDIA Image Scaling); ignored with the title's own upscaler and on frames Ray Reconstruction upscales."),
        Num("LARP_SHADOW_SHARPNESS","Shadow sharpness (%)",Graphics,"Image quality",0.0,100.0,false,
            "Narrows the sun's angular reach for Cascade 0 shadows on an exponential 1x-100x curve (50% is 10x, 100% is 100x). The runtime also accepts off and a trailing percent sign; 0 leaves shadows as the title draws them. Applied live, zero GPU cost."),
        Sw("LARP_DEPTH_OF_FIELD","Depth of field",Graphics,"Image quality",
            "The title's depth-of-field blur in play and cutscenes. Off translates the blur out so the whole picture stays in focus; On keeps the title's blur. Part of the shader cache key, so a change can retranslate; read at the start."),
        Sw("LARP_HEAT_HAZE","Heat haze",Graphics,"Image quality",
            "Off translates the heat-haze programs with their own no-haze path; On keeps the title's haze. Part of the shader cache key. Turn it off to compare a suspected smearing problem, nothing else."),
        Sw("LARP_LAMP_CONTACT_SHADOWS","Lamp contact shadows",Graphics,"Image quality",
            "Off translates the lamp contact-shadow march out; On keeps it. Part of the shader cache key. The in-game row also has an auto value; this variable only takes an explicit on or off word."),
        Sw("LARP_HAIR_SUN_SHADOWS","Hair lit by the sun",Graphics,"Image quality",
            "Off leaves the title's own hair lighting; On applies the runtime patch that always treats sun-lit hair as hair (retail 1.0.2.1 only). Applied at the next start and only on the matching build."),
        Sw("LARP_REFLECTION_TILE_LISTS","Reflection tile lists",Graphics,"Image quality",
            "Keeps the reflections' second tile list on its own buffers when reflections are recreated. Off leaves the title's original behaviour. Retail 1.0.2.1 only; does nothing on another build."),
        Sw("LARP_GI_PROBE_LIMIT","Per-setting GI probe spacing",Graphics,"Image quality",
            "Gives every global-illumination setting its own probe spacing (retail 1.0.2.1 only). Off leaves the game's own spacing after a quality change. Build-gated; nothing happens elsewhere."),
        Sw("LARP_SHADOW_BY_DRAWING","Shadow maps by drawing",Graphics,"Image quality",
            "Replaces the title's shadow store path with the draw-based one (retail 1.0.2.1 only). If only half the patch can be placed the runtime refuses to start the title, so leave this at Runtime default unless you are testing that path."),
        Opt("LARP_LOD_DITHER","Object LOD fade dither",Graphics,"Image quality",
            "All leaves the LOD fade out of every program that has it. Off translates the known fade programs without it, which is the workaround for RX 7000 device hangs. On keeps the title's fade. A mistyped value keeps the fade. Part of the shader cache key.", "All|all","Off (leave fade out)|0","On (keep fade)|1"),
        Sw("LARP_WEATHER_FIX","Stuck weather fix",Graphics,"Image quality",
            "Experimental fix for the title's stuck weather (clears expired holds and script weather locks). Retail 1.0.2.1 only and only when every checked byte matches; otherwise one log line and nothing changes."),
        Opt("LARP_WEATHER_RAIN_SKY","Rain sky for calendar rain types",Graphics,"Image quality",
            "Gives rain-named weather types the sky of the base type of their name so their rain is visible. On uses the base sky, Off disables it. The variable also accepts a weather type number 2-167 to borrow one preset, which this list cannot express. Build-gated to 1.0.2.1; read at the start.", "On (base sky)|1","Off|0"),
        Opt("LARP_WATER_DISTURBER_ORDER","Water disturber ordering",Graphics,"Image quality",
            "Experimental fix for foam and ripples dropping out and doubling frame to frame. On applies the ordering; Probe only counts how the passes fall around the rotation without changing the picture; Off leaves the title's code alone. Build-gated to 1.0.2.1; read at the start.", "On|1","Probe (count only)|probe","Off|0"),
        Num("LARP_CROWD_DENSITY","Pedestrian density",Graphics,"Image quality",0.5,1.0,false,
            "How many people are in the city, 0.5 to 1.0 (1.0 is the game's own density). Values above 1 change nothing; below 0.5 are clamped. Missions that wait for passers-by can stall; if one does, unset this and reload the last save. Build-gated; read at the start."),
        Num("LARP_TRAFFIC_DENSITY","Traffic density",Graphics,"Image quality",0.5,1.0,false,
            "Cars on the road and parked, 0.5 to 1.0 (1.0 is the game's own density). Same clamping and the same mission hazard as pedestrian density: an activity that expects a parked car may not find one. Build-gated; read at the start."),

        Opt("LARP_DLSS_PRESET","DLSS model preset",Graphics,"Upscaling",
            "Render-preset hint asked of DLSS. The parser accepts A-O or 0-15 (0 asks the DLL default), but NVIDIA's SDK marks A-I, N and O as removed or reverting to the default, so only J-M are offered here, the same letters the in-game row offers. Read once at NGX start; restart to change.", "J|J","K|K","L|L","M|M"),
        Opt("LARP_DLSS_STABILISE","DLSS stabiliser",Graphics,"Upscaling",
            "Removes the fine stipple the half-size ray-traced reflections and shadows leave in DLSS's picture. Notch removes alternating-pixel patterns, Temporal blends reprojected history, On (the default) does both, Strong does both with looser thresholds. Live; not run under FSR, DittoSR or Ray Reconstruction.", "Off|off","Notch|notch","Temporal|temporal","On|on","Strong|strong"),
        Sw("LARP_DLSS_BIAS_MASK","DLSS reactive mask",Graphics,"Upscaling",
            "Gives DLSS the title's reactive mask so it drops history at reflections, particles and thin edges. Off turns the mask off; the reader treats unset and any non-off value as on. Read once at the first DLSS evaluation."),
        Opt("LARP_DLSS_JITTER","Negate DLSS jitter",Graphics,"Upscaling",
            "Feeds the DLSS jitter negated. The only value the reader accepts is the word negate; anything else is ignored and logged. Diagnostic for jitter-related ghosting; leave at Runtime default normally.", "Negate|negate"),
        Sw("LARP_DLSS_LOG","NGX log in play.log",Graphics,"Upscaling",
            "Includes NVIDIA NGX library messages in play.log at info level, even in ordinary release builds. Verbose; only while diagnosing DLSS."),
        Sw("LARP_UPSCALER_CAMERA","Send camera data to the upscaler",Graphics,"Upscaling",
            "Passes the camera's near and far planes and vertical FOV to the DLSS/FSR path every frame. Off stops that. NVIDIA DLSS does not use them; OptiScaler's frame generation does. Read once at the start."),
        Sw("LARP_UPSCALER_LIVE","Apply upscaler changes live",Graphics,"Upscaling",
            "Whether an upscaler or upscaler mode changed in the in-game menu is taken while playing. The runtime defaults this off on AMD under Windows (a device loss was recorded there) and on elsewhere. Off keeps the change for the next start. Takes effect on restart."),
        Opt("LARP_ALLOW_TAA_OFF","Allow TAA off with an external upscaler",Graphics,"Upscaling",
            "Lets the title's own temporal jitter be turned off while an external upscaler answers. Only the exact value 1 enables it. Remove this override only when the upscalers no longer need the title's jitter; not for normal play.", "On|1"),
        Sw("LARP_ALLOW_NO_RT","Start on a GPU without DXR",Graphics,"Upscaling",
            "On lets the title start on a GPU with no DirectX ray tracing instead of stopping with exit code 78. Expect stalls or a crash in 3D scenes; it does not get past the separate mesh-shader requirement."),

        Sw("LARP_RR_WATER","Ray Reconstruction water reflections",Graphics,"Ray tracing",
            "With Ray Reconstruction on, uses the current frame's water surface for visible reflections. The reader defaults it off. Restart to change. Experimental opt-in."),
        Sw("LARP_DROP_UNBUILT_RT","Drop draws on unbuilt ray-tracing structures",Graphics,"Ray tracing",
            "On leaves out draws whose ray-tracing structure has not been built yet instead of waiting for it (the runtime's default on AMD Windows). Off makes every such draw wait. Can remove draw hitches or leave geometry missing."),

        Sw("LARP_CVV","CPU-visible VRAM (NVIDIA)",Graphics,"Textures & memory",
            "Opt-in NVAPI CPU-visible VRAM for NVIDIA cards with expanded BAR1 when GPU_UPLOAD is unavailable. After four consecutive fallbacks it switches itself off for the run. Read at device start."),
        Sw("LARP_SMALL_CARD","Small graphics card profile",Graphics,"Textures & memory",
            "For 6 GB cards and below: runs as Series S at 720p, texture detail two levels down, 80% draw distance and half the traffic, ignoring the console switch. Your own settings are kept and return when it is off. Read at the next start."),
        Opt("LARP_TEXHEAP_MB","Placed-texture heap size (MiB)",Graphics,"Textures & memory",
            "Size of the heaps placed textures are cut from. The parser accepts only a power of two from 8 to 256 MiB; any other number is ignored and the runtime default (32 below 10 GiB of VRAM, else 64) is used. A smaller heap leaves less card memory stranded.", "8 MiB|8","16 MiB|16","32 MiB|32","64 MiB|64","128 MiB|128","256 MiB|256"),
        Sw("LARP_TEXHEAP_FIT","Fit textures into the smallest free space",Graphics,"Textures & memory",
            "Asks the allocator to place each texture in the smallest free gap instead of the next heap. Off keeps the default placement. Only an on word enables it."),
        Num("LARP_ALIAS_HEAP_MAX_MB","Alias pool heap limit (MB)",Graphics,"Textures & memory",0.0,1048576.0,true,
            "Largest heap the shared render-target alias pool is placed in. 0 means one heap of any size; otherwise the parser clamps to 64-1,048,576 MB and rounds down to its alignment. Only matters where alias sharing is on. Takes effect on restart."),
        Sw("LARP_ALIAS_SHARE","Share alias pool host memory",Graphics,"Textures & memory",
            "Lets host copies of the render-target alias pool share memory (saves about 1-2.5 GiB of VRAM). The runtime picks its default by card, budget and pool size; On forces sharing, Off gives every target its own memory. Sharing has caused colour fringing at water edges and blocks on Series S."),
        Sw("LARP_ALIAS_INIT","Discard alias targets at first use",Graphics,"Textures & memory",
            "Discards each shared alias-pool texture once ahead of its first submission. Experimental: textures that share a page can overwrite each other, which is wrong pixels or worse. Runtime default is off; only an on word enables it."),
        Sw("LARP_ALIAS_WAITS","Alias pool barriers between members",Graphics,"Textures & memory",
            "Adds a barrier where a shared alias-pool target starts with none, so one member's writes cannot land in the next. Off passes the title's own barriers through. Only matters where alias sharing is on. Takes effect on restart."),
        Sw("LARP_VRAM_RESERVE","Keep video memory resident",Graphics,"Textures & memory",
            "On asks Windows to keep the game's card memory resident. Off leaves the default policy. Only does something in builds that include the path; read once at device start."),
        Sw("LARP_UMA","Force the UMA memory model",Graphics,"Textures & memory",
            "Overrides unified-memory detection (On forces UMA, Off forces discrete). Unset lets the runtime decide from D3D12 or Wine. Forcing the wrong model mis-sizes the memory budgets; only for bisecting."),

        // ==================================================================
        // Audio: processing, voices, scheduling, controller audio routing
        // ==================================================================
        Sw("LARP_DSP_REVERB","Convolution reverb",Audio,"Mixing",
            "On runs the CPU convolution reverb. Off bypasses it and passes dry input through with the DSP command's gain ramp, which changes the sound; only useful for comparing audio stutter."),
        Sw("LARP_AUDIO_LOCK","Keep the audio heap in the working set",Audio,"Mixing",
            "Holds the title's audio input and rings in the process working set so Windows does not trim them mid-play. Off leaves normal trimming. Read once when the audio heap is created."),
        Opt("LARP_XMA_WORKERS","XMA decoder workers",Audio,"Voices & XMA",
            "Decoder workers for XMA voices: 1 (the runtime's production default) or 2. Only 1 or 2 is accepted; anything else warns and keeps the default. Read once when the first voice is enabled; restart to change.", "1 worker|1","2 workers|2"),
        Num("LARP_XMA_PRIORITY","XMA worker priority offset",Audio,"Voices & XMA",-2.0,2.0,true,
            "Windows priority offset for the XMA decoder workers, -2 to 2 (0 is normal). The parser clamps an integer to that range; an invalid or empty value warns and uses offset 1 without MMCSS. Setting this at all also bypasses the Pro Audio MMCSS registration. Read once when the first voice is enabled."),
        Sw("LARP_SOUND_THREADS","Pro Audio MMCSS class",Audio,"Threads & timing",
            "Lets the XMA decoder join Windows' Pro Audio MMCSS class. The reader disables MMCSS only for the exact value 0 or the word off; any other value, unset included, leaves it on."),
        Num("LARP_SOUND_PACERS","Audio pacer registrations",Audio,"Threads & timing",1.0,16.0,true,
            "Maximum inferred audio-clock registrations allowed into the sound scheduling class. The parser clamps a count to 1-16 and uses its own default (6) when unset; a low-CPU safety rule still applies on top. Read once. Tuning only; not a sound-quality control."),
        Opt("LARP_DS_HAPTICS","DualSense haptics over USB audio",Audio,"Controllers & haptics",
            "Routes the title's PadHaptics submix to the DualSense actuator channels over WASAPI. Auto starts it when a PlayStation pad is connected, On forces it, Off disables the hook. Requires native PlayStation HID (the launcher's own controller backend). Read at start.", "Auto|auto","On|1","Off|0"),
        Num("LARP_HAPTICS_GAIN_DB","Haptics gain (dB)",Audio,"Controllers & haptics",-24.0,24.0,false,
            "Gain in dB applied to the USB actuator stream. The parser clamps to -24..+24 dB and treats a non-numeric value as the default 8 dB; the strength is linear in dB, so +24 is about 16x. Only matters while DualSense haptics is active."),
        Sw("LARP_HAPTICS_LOG","Log haptics mixer levels",Audio,"Controllers & haptics",
            "Logs PadHaptics mixer frame rates, drops and peak levels every five seconds. Verbose; only while diagnosing dropped haptic frames."),
        Sw("LARP_PAD_TAPS","Keep quick pad presses",Audio,"Controllers & haptics",
            "On catches a pad button or trigger pressed and released between two reads of the game and shows it to the next read, so a quick press is not lost on a long frame. Off leaves the game seeing only what is held at the moment it reads. On unless given an off word."),
        Sw("LARP_PAD_EFFECTS_LOG","Log adaptive trigger transitions",Audio,"Controllers & haptics",
            "Logs PlayStation adaptive-trigger state transitions, such as the R2 vehicle throttle notch. Verbose diagnostics for one feature only."),
        Opt("LARP_DS_TRIGGERS","DualSense adaptive triggers",Audio,"Controllers & haptics",
            "Adaptive triggers, dynamic light bar and the PS5 rumble curve on a PlayStation pad. Auto enables them while a pad is connected, On forces them, Off disables every hook, Test applies a fixed strong trigger and Demo runs the PS5 preset demo. Needs native PlayStation HID (the launcher's controller backend); build 1.0.2.1 for the full feature set.", "Auto|auto","On|1","Off|0","Test pattern|2","Preset demo|3"),
        Opt("LARP_DS_TRIGGER_STRENGTH","Adaptive trigger intensity",Audio,"Controllers & haptics",
            "Force intensity scaling of PlayStation adaptive triggers, matching the console's trigger effect setting. Also adjustable live from the in-game Controls menu, where a live change wins; this variable supplies the starting value. Unknown words fall to Strong.", "Strong|strong","Medium|medium","Weak|weak","Off|off"),
        Opt("LARP_DS_TRIGGER_RUMBLE","Trigger rumble style",Audio,"Controllers & haptics",
            "How scalar trigger rumble is sent to a DualSense. The runtime's default is dynamic vibration (28-80 Hz); the word wall swaps it for rigid feedback. The reader accepts only the word wall; anything else keeps the dynamic style.", "Wall (rigid)|wall"),
        Opt("LARP_DS_TOUCHPAD","DualSense touchpad gestures",Audio,"Controllers & haptics",
            "Capacitive touchpad features over native HID: Auto enables map pan, pinch and gameplay swipe, Map keeps map navigation only, Split also maps right-half clicks to Menu, and Off disables the gestures (the physical click still works). Unknown words read as the full mode.", "Auto (full)|auto","Off|0","Map only|map","Split clicks|split"),
        Opt("LARP_DS_LIGHTBAR","DualSense lightbar colour",Audio,"Controllers & haptics",
            "Overrides the DualSense LED with a fixed colour, or Off to switch the LED off. Unset follows the title's live light bar. The variable also takes a hex colour such as #RRGGBB, which this list cannot express.", "Off|off","Blue|blue","Red|red","Amber|amber","Magenta|magenta","White|white"),
        Opt("LARP_DUALSENSE","Native PlayStation HID",Audio,"Controllers & haptics",
            "Auto reads Sony HID alongside SDL or XInput, Both (1) keeps both routes, Off disables native PlayStation HID and leaves pads to SDL or XInput. Turning it off also turns off the trigger, haptics and touchpad hooks that rely on it.", "Auto|auto","Both|1","Off|0"),

        // ==================================================================
        // Performance: pacing, generation, memory, storage, compilation,
        // scheduling, submission, diagnostics, the runtime's own panel
        // ==================================================================
        Sw("LARP_REFLEX_SLEEP","Reflex pre-tick CPU sleep",Performance,"Frame pacing",
            "Whether the driver's pre-tick Reflex sleep is called. Off skips it and also lets frames queue ahead: more throughput, more frame-time jitter and several milliseconds of extra queue latency. Not a free win; leave on unless measuring."),
        Sw("LARP_REFLEX_MIN_QUEUE","Reflex minimum queue time",Performance,"Frame pacing",
            "Requests minimum queue time in native NVAPI Reflex sleep mode. An A/B test switch; has no effect on Streamline."),
        Opt("LARP_REFLEX_CPU_SLEEP","Reflex: sleep only when the CPU limits",Performance,"Frame pacing",
            "Opt-in: auto leaves out the driver's sleep before a game tick and turns low latency off while the processor limits the frame rate, judged from the driver's last frames. Only the exact word auto enables it; unset, absent or an off word keeps it off. Native Reflex On only, never with frame generation or Streamline.", "Auto|auto"),
        Sw("LARP_ANTILAG2","AMD Radeon Anti-Lag 2",Performance,"Frame pacing",
            "AMD driver low-latency pacing; AMD cards only, and off while frame generation runs. The in-game menu also toggles it live."),

        Sw("LARP_FSR_PROXY","FSR frame-generation swap-chain proxy",Performance,"Frame generation",
            "Opt-in native Windows AMD FidelityFX swap-chain frame-generation proxy; ignored on non-AMD GPUs and under Wine. Only an on word enables it. Experimental; the manual pacer is the default."),
        Sw("LARP_FSR_PROXY_UI","FSR proxy: separate UI pass",Performance,"Frame generation",
            "When the FSR proxy is on, uses AMD's separate UI composition pass for overlay planes. On unless given an off word. Only relevant with the FSR proxy enabled."),
        Opt("LARP_FG_BACKEND","DLSS frame-generation backend",Performance,"Frame generation",
            "ngx is larp's own path (Windows and Wine alike); streamline is NVIDIA Streamline, which owns the queue and swap chain. The reader also accepts the short alias sl. Streamline needs its files; if any is missing the runtime warns and presents plainly. Setting this variable always wins over the automatic pick.", "NGX (larp's own)|ngx","Streamline|streamline"),
        Sw("LARP_FG_HUDLESS","Frame generation HUD-less capture",Performance,"Frame generation",
            "Captures the frame before the UI composite so generated frames exclude the title's interface. Off disables that capture; unset and any non-off value mean on. Set off only if the capture misbehaves."),
        Sw("LARP_FG_PACE_MADE","Pace generated frames from GPU completion",Performance,"Frame generation",
            "Paces the shown frames from when the GPU made the first generated one instead of from the title's present. Off restores the old timing; a value the parser does not recognise keeps the default (on)."),
        Sw("LARP_FG_EVEN_STEPS","Even frame-generation steps",Performance,"Frame generation",
            "Shows the first generated picture no sooner than three quarters of a step after the title's last one, so an early title frame does not bunch frames up. Off shows it at once. Unset or unknown keeps the default (on)."),
        Sw("LARP_FG_MIDFRAME","Mid-frame GPU pacing (2x)",Performance,"Frame generation",
            "Closed-loop GPU-midpoint pacing for 2x frame generation on the host graphics queue. The runtime defaults it on under Wine/Proton and off on native Windows; On forces it on, Off disables it. Other values keep the default with a warning."),
        Sw("LARP_FG_CAR_FIX","FSR 3 frame generation: car smear fix",Performance,"Frame generation",
            "FSR 3.1 frame generation only: puts patched builds of two AMD passes in place so the player's car and its shadow stop smearing on the road. Costs about 0.9 ms a frame at 1440p with the car in view. Needs the shipped FSR DLL; read once at start."),
        Sw("LARP_FG_EDGE_FIX","FSR 3 frame generation: edge fade",Performance,"Frame generation",
            "FSR 3.1 only: fades the generated picture to the newer one at the picture edges while the camera moves. Independent of the car fix and needs the same AMD file. In the runtime's own test scene the band sat further from the true picture, so it stays opt-in."),
        Sw("LARP_FG_HUDLESS_LAZY","Frame generation: lazy HUD-less captures",Performance,"Frame generation",
            "Manual frame generation only: allocates HUD-less colour captures as needed instead of the eager four-slot pool. Read once; only an on word enables it and Safe Mode forces it off. Experimental."),
        Sw("LARP_FG_PICTURE_REUSE","Frame generation: reuse kept pictures",Performance,"Frame generation",
            "Reuses compatible kept or generated pictures when manual frame generation rebuilds its picture set. No reuse across resolution or format changes. Read once per run; only an explicit on word enables it. Experimental."),
        Sw("LARP_FG_PARKED_MVFG_TRIM","Frame generation: retire parked MVFG context",Performance,"Frame generation",
            "Under local GPU pressure, releases a cached manual MVFG context after the FSR proxy successfully presents a new frame and old references retired. Runtime-only; Safe Mode forces it off. Experimental."),
        Sw("LARP_FG_ASIDE_RETIRE","Frame generation: retire aside references",Performance,"Frame generation",
            "Under memory pressure, releases only fence-completed retired references on plain presents of a manual-MVFG presenter. No change to the active cache or fallback. Runtime-only; Safe Mode forces it off. Experimental."),
        Sw("LARP_SL_UI","Streamline: recompose the interface",Performance,"Frame generation",
            "Streamline backend only: hands the interface to DLSS-G as its own UI colour and alpha pair so it is not warped with the scene. Each toggle makes DLSS-G rebuild its resources (about a 0.6 s standstill), so the runtime holds the choice. On unless given an off word."),
        Sw("LARP_SL_PRESENT_QUEUE","Streamline: present on its own queue",Performance,"Frame generation",
            "Streamline backend only: the swap chain presents on a direct queue of its own so frame generation no longer holds the frames' queue. Off keeps the single queue. Off by default until it has run on the target cards."),
        Sw("LARP_SL_UI_IDLE_SPARES","Streamline: retire spare UI outputs",Performance,"Frame generation",
            "Under GPU pressure, keeps one Streamline UI output ring member and retires surplus after 120 clean presents. Only an on word enables it; Safe Mode forces it off. Runtime-only experiment."),
        Sw("LARP_SL_INPUT_IDLE_TRIM","Streamline: trim idle input sets",Performance,"Frame generation",
            "Experimental, dedicated Streamline presenting queue only: retires old tag holds and at most one input set a second after five seconds of presents without frame generation. Safe Mode and crash recovery force it off. Read at restart."),
        Sw("LARP_SLFG_NO_CAMERA","Streamline: omit the title camera",Performance,"Frame generation",
            "Streamline backend only: gives DLSS-G identity transforms and a camera at the origin instead of the title's. For comparing only; a driven car's bumper and wheels can flicker in generated frames with it."),
        Num("LARP_SL_BUFFERS","Streamline back buffers",Performance,"Frame generation",2.0,8.0,true,
            "Back buffers of the swap chain while Streamline owns it. The parser accepts 2-8 and falls back to 4 for any other value. Streamline backend only."),
        Opt("LARP_STREAMLINE_VERIFY","Streamline: verify the interposer",Performance,"Frame generation",
            "Authenticode signature check of sl.interposer.dll before it is loaded. The runtime skips the check only for the exact value 0; anything else verifies. Streamline backend only.", "Verify|1","Skip check|0"),
        Num("LARP_SWAP_BUFFERS","Swap-chain back buffers",Performance,"Frame generation",2.0,4.0,true,
            "Back buffers when Streamline does not own the swap chain. The parser accepts 2-4 and warns and ignores a value outside it. 3 avoids back-buffer stalls on Wine UMA with frame generation; 2 is the normal default."),

        Num("LARP_POOL_HEADROOM_MB","Streaming pool headroom (MB)",Performance,"Memory & streaming",0.0,2048.0,true,
            "Room the automatic streaming budget leaves under the card's target. The parser reads an unsigned integer of MB and caps it at 2048 MiB; 0 leaves none. Without this the runtime decides by card (an AMD 8 GB default). Runtime-only."),
        Num("LARP_HOST_RAM_FLOOR_MB","Host RAM floor for shadow copies (MB)",Performance,"Memory & streaming",0.0,67108864.0,true,
            "Least free physical RAM before a new card-side shadow copy may be made; below it copies stay on the host. 0 turns the floor off. The parser reads an unsigned integer and caps it at 1<<26 MB. Unset uses 768 MB."),
        Sw("LARP_STREAM_ELASTIC","Elastic streaming budget",Performance,"Memory & streaming",
            "Lets an automatically lowered streaming budget rise again (32 MB a frame) while the card has room, and settle back after 300 calm frames. Off keeps the budget where it starts. Runtime-only, no cache effect."),
        Sw("LARP_STREAM_STOP","Skip the title's streaming stop",Performance,"Memory & streaming",
            "On sends the title on past its own debugger stop when streaming stalls. Off lets the title end the run there. Title build 1.0.2.1 only, runtime-only."),
        Num("LARP_LOD_GOVERNOR","Object detail governor frame rate",Performance,"Memory & streaming",20.0,240.0,false,
            "Frame rate the object-detail governor also watches: under streaming pressure it shortens the object detail distance down to 75% of yours. The parser accepts a frame rate of 20-240; 0 or an off word disables the governor and unset leaves it automatic (small cards only). Values outside the range warn and switch it off, which this control's bounds prevent."),
        Sw("LARP_MIP_AHEAD_PRESSURE","Mip workers ahead under pressure",Performance,"Memory & streaming",
            "Lets the mip workers work ahead while the card is under pressure. Off keeps the ordinary pacing. Runtime-only."),
        Sw("LARP_COMPACT_CARD_HEAPS","Smaller card heaps on small budgets",Performance,"Memory & streaming",
            "Uses the smaller card and brief heap size on cards below the spare budget. Off keeps the normal heap size. Takes effect at device start."),
        Sw("LARP_GEOMETRY_HEAPS","Separate geometry heaps",Performance,"Memory & streaming",
            "Puts geometry buffers in their own heaps. Off keeps the shared layout. Read once at start."),
        Sw("LARP_CARD_SPLIT","Split ray-tracing scratch heaps",Performance,"Memory & streaming",
            "Places ray-tracing scratch, decoded inputs and instance arrays in separate 128 MiB device-local heaps allocated on demand. Off keeps the pooled layout. Only 0 or 1 is accepted."),
        Sw("LARP_UMA_SINGLE_COPY","UMA: single upload copy",Performance,"Memory & streaming",
            "UMA hosts only: skips creating separate mirrored GPU shadow buffers and keeps CPU-written uploads where they are. Off keeps the mirror copies. Experimental; not yet ordered against the copy and compute queues."),
        Sw("LARP_INLINE_SMALL_COPIES","Inline small UMA copies",Performance,"Memory & streaming",
            "UMA hosts only: inlines a graphics-queue submission for small copies. Off keeps the separate copy. Experimental and not yet ordered against the other queues."),
        Sw("LARP_SWEEP_SETTLE","Space upload sweeps behind flights",Performance,"Memory & streaming",
            "Spaces upload-page sweeps 5 s apart while flights are in the air instead of 1 s. Off keeps the shorter spacing. Experimental."),
        Sw("LARP_STAGING_CARD_CAP","Cap card-mapped staging on small budgets",Performance,"Memory & streaming",
            "Limits card-mapped staging to one standard arena on small effective budgets. An off value restores ordinary staging and idle retirement; On caps without changing idle retirement. Linux/Proton policy experiment."),
        Sw("LARP_MEMORY_ORPHANS","Free abandoned allocations",Performance,"Memory & streaming",
            "Only the exact value 1 enables it: frees allocations whose owners are gone but which a submission may still read, tracked so they are freed at the next retirement point. A wrong value cannot turn it on."),
        Sw("LARP_ALIAS_THROUGH_IDLE_TRIM","Trim idle through-memory",Performance,"Memory & streaming",
            "Under pressure, lets go of idle alias-pool through-memory. Only an on word enables it; unknown values leave it off. Runtime-only experiment."),
        Sw("LARP_BIND_SPARE_TRIM","Trim idle bind spares",Performance,"Memory & streaming",
            "Under pressure, releases unused bind spares. Only an on word enables it; unknown values leave it off. Runtime-only experiment."),
        Sw("LARP_GEOMETRY_EMPTY_TRIM","Trim empty geometry allocations",Performance,"Memory & streaming",
            "Lets go of empty geometry allocations under pressure. Only an on word enables it; unknown values leave it off. Runtime-only experiment."),
        Sw("LARP_LOCAL_SPARE_PRESSURE_TRIM","Trim spare local memory under pressure",Performance,"Memory & streaming",
            "Trims local spare memory while the card is over its target; unset means on. Off keeps the spares for reuse. Runtime-only."),
        Sw("LARP_SPARSE_IDLE_FULL_CARD","Retire idle sparse buffers on a full card",Performance,"Memory & streaming",
            "Lets the runtime hold idle sparse buffers only while the card is not full. Off keeps them. Runtime-only."),
        Sw("LARP_OVERLAY_CARD_COPY","Keep overlay pictures on the card",Performance,"Memory & streaming",
            "Keeps a card copy of the runtime's overlay pictures so its panel is not rebuilt for the GPU every frame. Off copies from the host. Opt-in."),
        Sw("LARP_OVERLAY_CARD_IDLE_TRIM","Retire idle overlay card copies",Performance,"Memory & streaming",
            "Retires idle duplicate card copies of overlay pictures. Only an on word enables it; unknown values leave it off. Experimental and separate from the copy opt-in."),
        Sw("LARP_NIS_IDLE_COPY_TRIM","Retire the idle NIS sharpening copy",Performance,"Memory & streaming",
            "Under GPU pressure, retires the full-resolution sharpening copy (DLSS with NVIDIA Image Scaling) after 120 frames without acquisition. Only an on word enables it; Safe Mode disables it. Experimental."),
        Sw("LARP_STABILISE_LAZY_HISTORY","Lazy DLSS stabiliser history",Performance,"Memory & streaming",
            "With one shared submission queue, allocates the second stabiliser history surface only on the first temporal pass. Off keeps the eager pair. Only an on word enables it; Safe Mode forces it off."),
        Sw("LARP_RR_IDLE_GUIDES_TRIM","Retire idle Ray Reconstruction guides",Performance,"Memory & streaming",
            "Retires unused Ready Ray Reconstruction guide sets after 120 frames without a request, only under card-memory pressure. Only an on word enables it; Safe Mode disables it. Runtime-only."),
        Sw("LARP_RR_HIT_IDLE_TRIM","Retire idle Ray Reconstruction hit caches",Performance,"Memory & streaming",
            "Under memory debt on a small card, lets go of idle reflection hit and owner snapshot pairs after five seconds. Only an on word enables it; Safe Mode forces it off. Runtime-only."),

        Sw("LARP_ARCHIVE_CACHE","Read archives through Windows' cache",Performance,"Storage",
            "On reads archive files through Windows' file cache; Off reads them as the title asks. Unset keeps the runtime's default. Only affects the file layer, not the DirectStorage cache."),
        Sw("LARP_READ_AGAIN","Retry empty file reads",Performance,"Storage",
            "Treats a read that brings no bytes or errors 38/87 the way the title does (end of file) and retries as the runtime decides. Off disables the retry. On unless given an off word."),
        Sw("LARP_DSTORAGE_DIRECT","Read files past the Windows cache",Performance,"Storage",
            "On reads the title's files past Windows' file cache (the runtime's choice on PCs with less than 24 GB of RAM), Off reads through it, unset decides from RAM and Wine. Only affects files a DirectStorage worker reads."),
        Sw("LARP_DSTORAGE_JOIN_READS","Join waiting DirectStorage reads",Performance,"Storage",
            "When more reads wait than there are workers, a worker also takes reads that lie beside the one it is already doing. Off leaves them queued. On unless given an off word."),
        Sw("LARP_DSTORAGE_READ_PRIORITY","Raise a waiting DirectStorage worker",Performance,"Storage",
            "A DirectStorage worker stands at ABOVE_NORMAL while it waits for the drive. Off leaves its priority alone. Defaults on, and off under Wine."),
        Sw("LARP_DSTORAGE_POLL_WAIT","Yield a polling DirectStorage thread",Performance,"Storage",
            "Experimental: a low-priority title thread that polls an unfinished read status repeatedly yields its core. Only an on word enables it; unknown values leave it off."),
        Sw("LARP_DSTORAGE_RESOURCE_RETRY","Retry transient DirectStorage errors",Performance,"Storage",
            "Extends the existing file-read retry to six transient Windows resource errors. Only an on word enables it; unknown values leave it off. Experimental."),
        Sw("LARP_DSTORAGE_BARRIER_PRIO","Favour realtime DirectStorage reads",Performance,"Storage",
            "Experimental: favours fitting realtime queue fronts in the last reads before a polled status. Only an on word enables it; unknown values leave it off."),
        Sw("LARP_DSTORAGE_CACHE_ZLIB","zlib-only decoded cache",Performance,"Storage",
            "File-backed zlib-only caching of decoded results, with a bounded in-memory index. Off keeps the ordinary cache. Experimental."),
        Sw("LARP_DSTORAGE_CACHE_CHECK","Verify cache hits",Performance,"Storage",
            "Diagnostics builds only: decodes a cache hit as well and compares it. Only an on word enables it; release builds ignore it. Turn off for normal play."),

        Sw("LARP_FAST_DEFAULTS","Performance options by default",Performance,"Compilation",
            "The set of performance switches the runtime turns on for you at start (fast paths, shader options, barrier compilers and the rest). Off leaves all of them at their older defaults; a variable you set yourself is never overwritten. The runtime still trims this set after a crash."),
        Num("LARP_SHADER_OPT","Shader optimisation bitmask",Performance,"Compilation",0.0,8191.0,true,
            "Bitmask of shader translation passes, masked by the parser to the bits it knows (0-8191). Bits: 1 dead code, 2 constant fold, 4 reuse, 8 branch facts, 16 loads, 32 first-lane, 64 fixed reads, 128 handle hoist, 256 loop motion, 512 guarded demand, 1024 native f16, 2048 diamonds, 4096 sinking. The variable also takes 0x hex, which this numeric field cannot; enter the decimal value. Part of the shader cache key."),
        Sw("LARP_SHADER_D2","D2 shader passes",Performance,"Compilation",
            "Turns the D2 pass on. Off leaves it out. Off by default unless the performance-defaults set asks for it. Part of the shader cache key."),
        Sw("LARP_SHADER_STRUCT_LIFT","Struct lifting",Performance,"Compilation",
            "Lifts struct-typed shader operations during translation. Off leaves them as lowered. Off by default. Part of the shader cache key."),
        Sw("LARP_FAST_BUF_ADDR","Fast buffer address path (NVIDIA)",Performance,"Compilation",
            "Lets NVIDIA raw loads share shifted addresses or clamp before adding. Only takes effect on NVIDIA hosts; off keeps the safe path. Part of the shader cache key."),
        Opt("LARP_FAST_REPLACE","Fast shader replacements",Performance,"Compilation",
            "Uses the fast variants of the replacement shaders. The reader requires the exact text 1 (not on or true) and logs anything else as off. Part of the shader cache key.", "On|1"),
        Sw("LARP_USER_DATA_DENSE","Dense user data",Performance,"Compilation",
            "Translates user-data push constants in the dense form. Off keeps the sparse form. Part of the shader cache key."),
        Sw("LARP_USER_TABLE_WORDS","Word-wide descriptor tables",Performance,"Compilation",
            "Uses word-wide writes when filling descriptor tables. Off keeps the narrower form. Part of the shader cache key."),
        Opt("LARP_LOOP_FOLD","Fold loops closed by jumps",Performance,"Compilation",
            "Folds a loop closed by jumps back so it meets its iteration limit at its own way out instead of hanging the lane. Barriers folds non-pixel programs with a barrier, All folds every program with a loop, Off leaves loops alone. Empty or unknown keeps it off. Part of the shader cache key.", "Barriers|barriers","All|all","Off|0"),
        Opt("LARP_DENORMALS","Denormal handling",Performance,"Compilation",
            "Flush turns denormal inputs to zero (the performance-defaults value); Keep leaves them as the hardware gives them. Unknown words fall to Keep. Part of the shader cache key.", "Flush to zero|flush","Keep|keep"),
        Opt("LARP_EMULATE_BARYCENTRICS","Barycentric emulation",Performance,"Compilation",
            "Emulates SV_Barycentrics for GPUs that lack it (GTX 10, RDNA 1 on Windows, Arc A) through a geometry stage. On forces it for comparison, Off disables the fallback, unset lets the GPU decide. Part of the shader cache key.", "On|1","Off|0"),
        Sw("LARP_AMD_GLASS_PREPASS","AMD glass prepass",Performance,"Compilation",
            "On keeps the breakable-glass shader on every card; Off leaves it out everywhere (an amdxc64 crash workaround on native Windows AMD). Unset lets the runtime decide, leaving it out only on native Windows AMD. Part of the shader cache key."),
        Sw("LARP_MESH_CONSERVATIVE","Conservative mesh rasterisation",Performance,"Compilation",
            "Conservative rasterisation in mesh pipelines that ask for it. On keeps it everywhere; Off leaves it out (a workaround for power-line hangs on RX 7000). Unset lets the runtime decide by card. Part of the shader cache key."),
        Sw("LARP_CULL_FIRST","Protect the culling chain",Performance,"Compilation",
            "Keeps dependent depth-pyramid and culling pipelines from being skipped and waits for them instead of dropping the first draw. On unless given an off word; only turn it off for diagnostics."),
        Sw("LARP_D3D12_BACKGROUND","D3D12 background shader work",Performance,"Compilation",
            "Switches the D3D12 runtime's background shader work off (Off) or on (On). Unset uses the runtime's own default, which is off on Intel cards under Windows and on elsewhere. On means background compile threads exist; combine with the quiet setting to limit them."),
        Sw("LARP_DRIVER_CACHE_FILL","Look at the driver shader cache",Performance,"Compilation",
            "Lets the runtime inspect the driver's own shader cache after pipelines are made. Off skips that. On unless given an off word. Skipped under Wine and when the compiler guard is on."),
        Opt("LARP_DRIVER_CACHE_EARLY","Open the driver cache early",Performance,"Compilation",
            "Wait holds the start until the driver's cache file has been read; Early opens it on its own thread beside the title's start; Off lets the driver open it at its first lookup. Unset reads as Early.", "Wait for the cache|wait","Early (background)|1","Off|0"),
        Opt("LARP_DRIVER_CACHE_TRIM","Trim the driver shader cache",Performance,"Compilation",
            "On trims the mapped NVIDIA DXCache views from the working set every 60 s and after pipeline bursts; Off leaves them resident. The runtime treats auto as off; only an explicit on value turns it on.", "On|1","Off|0"),
        Sw("LARP_RESET_GUARD","Guard in-play renderer resets",Performance,"Compilation",
            "On makes in-game changes that rebuild renderer resources wait for the render thread while everything is in place. Off applies them at once, which has ended the game on record. On unless given an off word."),
        Opt("LARP_WARM_MANIFEST","Pipeline warm manifest",Performance,"Compilation",
            "Keeps per-identity warm manifests of what a prepared pipeline run built. Verify checks the manifest entries against the blobs on disk and replaces mismatches. Off (or any off word) leaves the manifest unread. The runtime clears this itself while recovering from a crash.", "On|1","Verify|verify","Off|0"),
        Opt("LARP_KEEP_GRAPHICS_PIPELINES","Keep graphics pipelines in RAM",Performance,"Compilation",
            "Keeps warmed graphics pipelines in system RAM to shorten first-use hitches. Only sensible with 64 GB or more of RAM. The parser accepts exactly 1 or 0; any other text warns and leaves it off.", "On|1","Off|0"),
        Sw("LARP_KEEP_DRAWN_PIPELINES","Keep drawn pipelines",Performance,"Compilation",
            "Keeps pipelines the title drew with after their first use. Off lets them go. On unless given an off word; ignored while a preload run is asked for."),
        Sw("LARP_KEEP_WORLD_LOAD","Keep world-load pipelines",Performance,"Compilation",
            "Keeps the pipelines the initial world load made. On unless given an off word."),
        Sw("LARP_PIPELINE_BLOBS","Use pipeline blobs",Performance,"Compilation",
            "On loads compiled pipeline blobs from the cache; Off makes every pipeline anew, which is much slower at first use. Unset and any non-off value keep blobs on."),
        Opt("LARP_PIPELINE_PACKS","Pack pipeline blobs into segments",Performance,"Compilation",
            "Stores pipeline blobs in packed segments instead of one file each. Only the exact value 1 enables it; any other value leaves it off. Experimental storage layout.", "On|1"),
        Num("LARP_PRELOAD_CARD_TENTHS","Preload ceiling (tenths of card budget)",Performance,"Compilation",0.0,10.0,true,
            "Ceiling for background pipeline compilation as tenths of the card's memory budget; 0 means no ceiling. The parser accepts 0-10 and warns and keeps the runtime default for anything else (6 on AMD Windows, 0 elsewhere). Runtime only."),
        Num("LARP_WORKER_STACK_MB","Pipeline worker stack (MB)",Performance,"Compilation",0.0,1024.0,true,
            "Reserved stack size of the pipeline worker threads. 0 leaves the platform default; other values are capped at 1024 MB. Only reserved, not committed, so a large value costs address space rather than RAM. The default is already 64 under Wine."),
        Sw("LARP_QUAD_VARIANT_WAIT","Wait for quad-mask variants",Performance,"Compilation",
            "Makes draws wait for their quad-mask variant being made instead of skipping them. Only the exact value 1 enables it; read once. Off keeps the ordinary wait path."),
        Sw("LARP_PIPELINE_HOT_HISTORY","Remember hot pipelines",Performance,"Compilation",
            "Keeps a history of frequently used pipelines so their compilation is prioritised. Only the exact value 1 enables it. Opt-in."),
        Sw("LARP_TITLE_COMPILE_LIMIT","Limit inline pipeline compiles",Performance,"Compilation",
            "Limits title threads to at most one concurrent inline graphics pipeline compile, leaving the second urgent reserve to the worker threads. On unless given an off word."),
        Sw("LARP_COMPILER_GUARD","Catch driver compiler crashes",Performance,"Compilation",
            "Catches access violations inside the D3D12 driver compiler while a pipeline worker compiles and starts a replacement worker; the failing pipeline is left out and listed beside the pipeline blobs. Also caps preload workers on AMD Windows. Off disables both."),
        Sw("LARP_WARM_BAD","Remember pipelines the driver crashed on",Performance,"Compilation",
            "On reads warm-bad.txt so pipelines the driver's compiler crashed on are not tried again. Off ignores the file and retries them. Empty or an unknown value keeps it on."),

        Sw("LARP_LOW_CPU_GUARD","Low-CPU guard",Performance,"CPU & scheduling",
            "Saves CPU at the card's cost: splits a submission in two so the card can start on the first half, raises the split threshold, and caps streamed-pool workers at 2. The runtime defaults it on for 8 or fewer logical processors and off above. Takes effect on restart."),
        Sw("LARP_BACKGROUND_QUIET","Keep driver compile threads to two cores",Performance,"CPU & scheduling",
            "Restricts the D3D12 runtime's own background compile threads to two processors so they do not steal time. Needs at least 8 logical processors in one group, open to the process, and background shader work on. Opt-in experiment."),
        Opt("LARP_BACKGROUND_EFFICIENT","Run background work on efficient cores",Performance,"CPU & scheduling",
            "On hybrid CPUs, unpacks compressed textures on the efficient cores in play. All also puts pipelines that no draw asked for there. Needs at least four efficient cores outside the ones the title is bound to. Off keeps the uniform placement.", "Efficient cores|1","Efficient cores + unasked pipelines|all","Off|0"),
        Sw("LARP_SHADOW_HYBRID_WORKERS","Shadow workers on efficient cores",Performance,"CPU & scheduling",
            "With the fast core placement and a complete hybrid topology, binds the wide shadow-refresh workers to the efficient cores. No effect on homogeneous CPUs. Opt-in experiment."),
        Sw("LARP_BOOST_BUSY_WORKERS","Boost busy pipeline workers",Performance,"CPU & scheduling",
            "While a title thread waits for or compiles a pipeline, temporarily raises the priority of the currently busy background pipeline workers, then lowers them again. Takes effect on restart. Opt-in."),
        Opt("LARP_CORES","Thread placement",Performance,"CPU & scheduling",
            "Where the game's threads run: Fast binds them to the better cores (an X3D CCD or performance cores), First CCD to the first CCD on symmetric multi-CCD parts, Console to one host core per console processor, None binds nothing. Read at start only.", "Fast cores|fast","First CCD|ccd","Console placement|title","No binding|free"),
        Num("LARP_THIN_THREADS","List translator threads",Performance,"CPU & scheduling",0.0,32.0,true,
            "How many threads translate the title's deferred list calls. The parser caps an explicit count at 32; 0 keeps the automatic count chosen from the processor layout. Only matters when deferred lists are on."),
        Sw("LARP_THIN_LAYOUT","Size translator threads by layout",Performance,"CPU & scheduling",
            "Lets the automatic translator count follow the processor's core layout and affinity instead of only its logical count. Off uses the plain count. On unless given an off word."),
        Sw("LARP_THIN_CAP_16T","Six translators on 14-16 threads",Performance,"CPU & scheduling",
            "Uses six translators on 14-16 logical processors when no explicit count is set, to leave room for frame recording. Off keeps the normal policy. Opt-in."),
        Opt("LARP_TABLE_LOCKS","Global table lock granularity",Performance,"CPU & scheduling",
            "One lock for all shader-block view tables, or a lock per block so threads binding different blocks do not wait for each other. With deferred lists on, the single lock is kept regardless. Unknown words keep One.", "One lock|one","Lock per block|block"),
        Opt("LARP_SUBRENDER_WORKERS","Recording threads",Performance,"CPU & scheduling",
            "Recording threads for the title's sub-render work: Auto sizes them from the fast cores, or an explicit 5-8. The runtime's ceiling for this build is 8 (5 built in plus 3 added); an invalid count warns and keeps 5. Read at start.", "Auto|auto","5|5","6|6","7|7","8|8"),
        Sw("LARP_ASYNC_COMPUTE","Async compute",Performance,"CPU & scheduling",
            "On or Off overrides whether the title's async compute switch stays on. The runtime's own default is on at five recording threads and off above five. Off can cost frame time; On above five can break the picture. Read at start."),
        Opt("LARP_MERGE_TITLE_LISTS","Merge deferred direct lists",Performance,"CPU & scheduling",
            "With deferred lists on, late submission and no list-length cut, buffers and replays adjacent guest direct lists per worker job. Needs all of those conditions; otherwise silently off. Opt-in.", "On|1","Off|0"),
        Opt("LARP_REA_SCHED","Schedule heavy recording tasks first",Performance,"CPU & scheduling",
            "Schedules heavy ready recording tasks first and splits parallel lighting and water recording. Experimental with 5-8 recording threads on the supported retail build; Off keeps the original order. Only 1 enables it.", "On|1","Off|0"),
        Num("LARP_TITLE_PRIORITY_MAX","Title thread priority ceiling",Performance,"CPU & scheduling",-1.0,2.0,true,
            "Caps the guest's SetThreadPriority requests to this Windows priority (2 highest, 0 normal, -1 below normal). The parser clamps an integer to -1..2; the variable also accepts auto or an off word, which this field cannot express. Leave at Runtime default to keep the title's own priorities."),
        Num("LARP_TITLE_PRIORITY_MIN","Title thread priority floor",Performance,"CPU & scheduling",-2.0,0.0,true,
            "Raises guest SetThreadPriority requests below this floor to it, for processors with few threads (an opt-in for -1..0). The parser clamps an integer to -2..0 and also accepts an off word, which this field cannot express. Leave at Runtime default to keep the title's own priorities."),

        Sw("LARP_ONE_QUEUE","Share one submission queue",Performance,"GPU submission",
            "Runs title compute submissions on the graphics host queue in submission order. Off keeps the separate compute queue where the build has one. Also changes how the runtime answers some barrier questions."),
        Sw("LARP_NATIVE_COMPUTE_QUEUE","Native async compute queue",Performance,"GPU submission",
            "Asks for the second host queue to be a real D3D12 compute queue while the shared-queue switch is off. Off forces the second queue to be a direct queue. Changes queue selection, not what the title submits."),
        Sw("LARP_LAZY_BARRIERS","Lazy barrier tracking",Performance,"GPU submission",
            "Defers barrier state updates until they are needed. Off keeps the eager path. Diagnostic and optimisation switch in the submission code."),
        Sw("LARP_SCOPED_RT_BARRIERS","Scoped ray-tracing barriers",Performance,"GPU submission",
            "Narrows the barrier scope used for ray-tracing work. Off widens it back. Part of the performance-defaults set, so a preset may already set it."),
        Sw("LARP_BARRIER_COMPILER","Barrier compiler",Performance,"GPU submission",
            "Lets the runtime compile barrier transitions instead of deriving them each time. Part of the performance-defaults set. Off for comparison only."),
        Sw("LARP_BATCH_COPY_BARRIERS","Batch copy barriers",Performance,"GPU submission",
            "Groups the barriers around copies. Part of the performance-defaults set. Off for comparison only."),
        Sw("LARP_COMPUTE_COPY_DIRECT","Compute and copy direct path",Performance,"GPU submission",
            "Lets copy work that a compute queue would take go straight to the direct queue. Part of the performance-defaults set. Off for comparison only."),
        Sw("LARP_ASYNC_READBACK_COPY","Async readback copies",Performance,"GPU submission",
            "Creates a dedicated copy-lane helper for readback copies. If creation fails the runtime warns once and falls back to producer lists. Off keeps the fallback path."),
        Sw("LARP_ASYNC_UNBLOCK_S0","Async unblock on wait S0",Performance,"GPU submission",
            "Lets the heap feed continue when a submission waits on S0. Unset keeps the non-async default. Part of the performance-defaults set; leave at Runtime default unless bisecting."),
        Sw("LARP_EARLY_PREFIX_SUBMIT","Inline prefix submits",Performance,"GPU submission",
            "Sends submission prefixes inline. Ignored with a warning while submit-ahead is active, so the two can look wired and still do nothing together. Off keeps the ordinary path."),
        Sw("LARP_SUBMIT_AHEAD","Submit ahead on its own thread",Performance,"GPU submission",
            "Offloads queue submissions and their signal and wait calls to a dedicated layer thread, so ExecuteCommandLists returns once host lists are detached. Needs late submission and GPU timing; otherwise the runtime warns and leaves it off. Experimental."),
        Sw("LARP_EXACT_UNTOLD","Exact untold bookkeeping",Performance,"GPU submission",
            "Only the performance-defaults set asks for this by default. Off keeps the older conservative bookkeeping. Leave at Runtime default unless comparing."),
        Opt("LARP_DEFER_LISTS","Translate title lists on our threads",Performance,"GPU submission",
            "On records the title's list calls and has threads of ours translate them. Auto measures both ways and holds the more stable one. Off (or any word the reader does not list) keeps the title's own translation. Needs idle cores. Part of the performance-defaults set.", "On|1","Auto|auto","Off|0"),
        Sw("LARP_DEFER_DISCARDS","Defer pixel discards",Performance,"GPU submission",
            "Defers pixel-shader discard calls to a single exit block, a workaround for an AMD RDNA 2 compiler miscompile. Part of the shader cache key. Off keeps discards where the title put them."),
        Sw("LARP_NARROW_RT_ORDER","Narrow ray-tracing ordering",Performance,"GPU submission",
            "Orders ray-tracing work between the two host queues only where the submissions name a common resource. Off orders every ray-tracing write against every other. On unless given an off word."),
        Sw("LARP_FAST_BIND_DIRTY","Dirty-bit bind fast path",Performance,"GPU submission",
            "Answers a draw's bind without work when nothing changed since the last bind of that stage kind. Off always performs the full bind. Runtime-only; on unless given an off word."),
        Sw("LARP_DIRTY_UPLOAD","Dirty upload region tracking",Performance,"GPU submission",
            "Compares full write closes of repeatedly uploaded buffers and uploads only the changed bytes, with a cooldown for dense buffers. Off uploads the whole buffer every time. Experimental."),
        Sw("LARP_OPT_DRAW_BIND","Draw and descriptor bind fast paths",Performance,"GPU submission",
            "Enables the draw and descriptor bind fast paths. Only an on word turns it on; unset, empty and unknown values keep it off, the unknown with a warning. The performance-defaults set asks for it on top of that."),
        Sw("LARP_UPLOAD_SINGLEFLIGHT","Single-maker upload coalescing",Performance,"GPU submission",
            "Coalesces misses to the pinned upload-ring arenas so one maker binds the pages. Off keeps the older per-caller path. Opt-in."),
        Opt("LARP_DESCRIPTOR_STRIPES","Descriptor write locks",Performance,"GPU submission",
            "Controls the locks that serialise writes to descriptor slots: 0 keeps 64 locks chosen by the low slot bits, 1 and 2 are the experimental stripe modes with wider stripe caps. Restart to change. Unrecognised values keep mode 0.", "Off (64 slot locks)|0","Stripes 1|1","Stripes 2|2"),
        Sw("LARP_FAST_HEAP_TABLES","Heap-table cache",Performance,"GPU submission",
            "Caches the list-and-heaps check in the heap-buffer and view-shift lookups. Off disables it for comparison. Takes effect on restart; on unless an off value is given."),
        Sw("LARP_OPT_COPY_BATCH","Batch upload copies",Performance,"GPU submission",
            "Unifies the small copy sends into one, sorts and coalesces contiguous copies and orders overlapping runs. Off uses the separate copy paths. Takes effect on restart."),
        Sw("LARP_OPT_VIEW_MIRROR","Descriptor view mirror",Performance,"GPU submission",
            "Skips redundant null-binding calls, shadows strides to avoid no-op flushes and keeps a lock-free buffer bitset. Off disables the mirror path. Takes effect on restart."),
        Sw("LARP_OPT_LIST_REUSE","Reuse released command lists",Performance,"GPU submission",
            "Skips the redundant clear on already-released lists and batches the spare and idle state locks. Off takes the slower reset path. Takes effect on restart."),
        Sw("LARP_OPT_FENCE_WAIT","Detour the title's fence wait",Performance,"GPU submission",
            "Replaces the title's busy-wait fence wait with the runtime's bounded version. Off lets the title spin as it did. Takes effect on restart."),
        Sw("LARP_OPT_SKIP_UNTOUCHED_LISTS","Skip untouched lists",Performance,"GPU submission",
            "Skips submitting title command lists that recorded no work. Off submits them anyway. Takes effect on restart."),
        Sw("LARP_OPT_RELEASE_HELD","Non-blocking held release",Performance,"GPU submission",
            "Skips waiting on the releasing flag during speculative releases and drops completed release-only COM owners. Off takes the contention path. Takes effect on restart."),
        Sw("LARP_HOLD_FREED","Hold freed GPU memory until earlier lists retire",Performance,"GPU submission",
            "Keeps freed textures, copies and ray-tracing structures until the lists recorded before them retire. The runtime defaults it on for AMD cards (where a freed texture still named by a list removes the device) and off elsewhere. Takes effect on restart."),
        Sw("LARP_GIVE_UP_LISTS","Stop holding for an unsubmitted list",Performance,"GPU submission",
            "Lets memory held for a list the title closed but never submits be let go after a while. Off waits forever for that list. Takes effect on restart."),
        Opt("LARP_OPT_RECORD_PRIORITY","Title recording thread priority",Performance,"GPU submission",
            "Windows only, read at the first list reset: 1 raises the threads that reset the title's command lists to highest priority; AB switches that priority at every frame-rate line; Off leaves them as the title made them. Restart to change.", "Highest|1","Switch per frame-rate line|ab","Off|0"),

        Sw("LARP_GPU_TIMING","GPU timing",Performance,"Diagnostics",
            "Asks the runtime for its GPU timing path. Off keeps it idle. Only a diagnostics build reports timings, so an ordinary release build logs nothing extra from it."),
        Sw("LARP_D3D12_DEBUG","D3D12 debug layer",Performance,"Diagnostics",
            "Turns on the D3D12 debug layer and the runtime's debug checks. Costs performance and needs the debug layer installed. Only for chasing a device or barrier problem, never for play."),
        Sw("LARP_D3D12_DRED","Device-removed details",Performance,"Diagnostics",
            "Records which command each list was on when the graphics device is lost. The runtime also turns it on for the one start after a device loss; Off refuses that, On forces it. Costs some speed."),
        Sw("LARP_LOG_FRAME_TIMES","Log every frame's interval",Performance,"Diagnostics",
            "Adds each frame's interval to the five-second frame report. Only the exact value 1 enables it; read at the first present. Verbose, so time-box it."),

        Num("LARP_PANEL_SCALE","Runtime panel scale (%)",Performance,"Performance panel",50.0,200.0,true,
            "Scales the runtime's own performance panel. The parser reads an unsigned integer of percent and clamps it to 50-200 and otherwise falls back to 100; the in-game menu only offers 50-150 in steps of 10."),
        Num("LARP_PANEL_OPACITY","Runtime panel opacity (%)",Performance,"Performance panel",0.0,100.0,true,
            "Background opacity behind the runtime's performance panel. The parser reads an unsigned integer and caps it at 100; the small-text panels get a stronger shade at the same value. Unset is 50."),
        Opt("LARP_PANEL_CORNER","Runtime panel corner",Performance,"Performance panel",
            "Which corner the runtime's performance panel sits in, or below the status bars. The parser also accepts right as an alias for top-right. It matches its names exactly and case-sensitively, so the offered values are the ones it knows; an unknown name falls back to top-left.", "Top left|top-left","Top right|top-right","Bottom left|bottom-left","Bottom right|bottom-right","Below status bars|below-status-bars"),
        Opt("LARP_PANEL_COLOR","Runtime panel colour",Performance,"Performance panel",
            "Colour preset of the runtime's performance panel background and of the accent on the medium panel. Names are matched exactly and case-sensitively; an unknown name falls back to black.", "Black|black","Plum|plum","Graphite|graphite","Navy|navy","Petrol|petrol","Forest|forest","Wine|wine","Violet|violet","Brown|brown","Midnight|midnight"),
        Sw("LARP_PANEL_SMALL_DETAIL","Small panel detail line",Performance,"Performance panel",
            "Shows the small panel's extra detail line. Only an off word (0, off, false, no) hides it; anything else leaves it visible. The in-game menu writes 0 for hidden.")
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
                if(e.Options[0]!=RuntimeDefault)throw new InvalidOperationException("Option entry must start with Runtime default| (an empty value): "+id);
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
