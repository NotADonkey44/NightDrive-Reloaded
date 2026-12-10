# Night Drive

Night Drive is a Windows launcher for the [larp](https://github.com/larpcity/larp) compatibility layer. It pairs an easy setup and settings interface with the runtime, so an Xbox Series title runs natively on Windows from files you supply.

larp is not an Xbox 360-style emulator and it does not recompile the title ahead of time. It runs the console executable directly and supplies the Xbox system API surface the title imports — `xgameruntime.dll`, `xmem.dll` and `d3d12_xs.dll` — on top of Direct3D 12, translating the console's **D3D12** command stream, shaders and memory model to their PC equivalents. The launcher handles setup, profiles, display settings, upscaler and frame-generation choices, and graphics preparation so a first launch does not stall on shader and pipeline compilation.

**This repository contains no game files, code or assets.** You need your own lawfully acquired copy of the title. Night Drive is an independent compatibility project: it is not a game, a game launcher service, or a source of game content, and it is not affiliated with, endorsed by, or sponsored by any game's developer or publisher, or with NVIDIA. See [COMMUNITY-POLICY.md](COMMUNITY-POLICY.md).

## Not a stock larp build

Night Drive is **not a 1:1 match with upstream larp**, and it is not meant to be. The launcher and the runtime ship together, and the runtime carries Night Drive's own fixes and enhancements alongside upstream larp pull requests that have not been merged, where they measurably help this build.

On the runtime side that means, among other things: preparation that runs in the background without a title window, choosing which recorded pipeline list a play session loads, a ray-tracing switch for troubleshooting, and the LOD setting actually holding the value you asked for. On the launcher side it means the rebinding interface, the NVIDIA shader heap control, and profiles and caches that stay apart from each other. The upstream pull requests carried on top are listed in full, with their commit heads, in [vendor/larp-upstream.md](vendor/larp-upstream.md).

That has been the pattern from the start. Night Drive began from Marvisak's VIctory: we took it, started fixing it ourselves, and pulled in the pull requests upstream was not taking when they had a positive effect on our build. The same continues with larp, and will continue with whatever comes next.

The practical consequence is worth knowing when you go looking for answers: where Night Drive's behaviour and larp's own documentation disagree, the documentation here describes what you will actually see.

## What you get

| | |
| --- | --- |
| **Runs the title natively** | Not an emulator and not a recompiler. The console executable runs directly against Direct3D 12. |
| **Controls you can rebind** | 44 actions across five groups, with press-to-bind capture, conflict detection, alternative bindings and profiles. |
| **Stability fix for NVIDIA** | Raises the driver's shader heap from 512 MiB to 1 or 2 GiB through the driver's own profile, which removes a known long-session crash. |
| **Graphics prepared before you play** | Builds shaders and pipelines from your installed title files so the first minutes in a new scene are not spent compiling. |
| **Self-contained launcher** | One executable. No .NET runtime to install, nothing written outside its own folders. |
| **Your saves kept intact** | Copies an existing save without touching the original, and keeps profiles and caches separate. |

## Get started

1. Extract the launcher package into its own folder. Keep the `runtime` folder beside `VictoryLauncher.exe`.
2. Open `VictoryLauncher.exe`. Choose **Find my game…** and select the folder containing the title's `game_scarlett_master.exe`.
3. In **Play options**, choose a preset or set your console model, output resolution, render scale, and window mode independently.
4. Choose **Play now**, or open **Smoother play** to prepare shaders and pipelines before playing.

### What it needs

Windows 10 or 11 on x64. An NVIDIA, AMD or Intel GPU with Direct3D 12 support — the runtime targets **D3D12** feature level 12_0 and up. The launcher is self-contained, so no .NET runtime needs installing. Nothing is installed system-wide: the launcher, its runtime, and your settings and graphics caches live in their own folders.

The title calls into `xgameruntime.dll`, `xmem.dll` and `d3d12_xs.dll`; the runtime provides those from its own modules rather than from a console, and reaches the host GPU through Direct3D 12. DLSS, FSR and DittoSR need their vendor components and matching hardware.

## Launcher features

| Area | What you can do |
| --- | --- |
| **Play** | One **Play now** button, plus **Make it smoother** when you would rather prepare graphics first. A folder card reads whether the folder you picked is a title folder before you launch. |
| **Play options** | Use Quality, Balanced, or Lower memory, or save your own profile. Choose windowed or borderless fullscreen, an upscaler, a frame-rate target, and frame generation. |
| **Settings** | Configure HDR, NVIDIA Reflex, streaming and GPU memory budgets, decompression workers, and input. Every option can go back to the build's recommended value on its own. |
| **Controls** | Rebind the keyboard keys and mouse buttons the title uses. See [Controls](#controls) below. |
| **Smoother play** | Build shaders from the installed title or an extracted folder. Choose **Known startup**, **Slow and known**, or **All recorded** pipelines. Play loads the selected list when available; **All recorded** requires successful preparation first. |
| **Saves and profiles** | Copy an existing save without modifying the original. Import compatible display and input choices from older Night Drive profiles. Saves, profiles, and graphics caches are kept separately. |
| **Activity** | Review everything this session has done, and open the session folder for logs. |

DLSS, FSR, and DittoSR require their corresponding vendor components and compatible hardware. The title's own upscaler is also available. See the [launcher guide](tools/launcher/README.md) for setup and graphics preparation.

Play and graphics preparation download and verify dependencies from their publishers as needed. The launcher package does not include vendor runtimes or SDK binaries.

## Controls

The **Controls** tab lists every action the title responds to, grouped as **On foot**, **Vehicles**, **Camera & menus**, **Weapons & puzzles** and **Aircraft**. That is 44 actions, and each row says what the action does in play and which controller button it corresponds to, so you can match the pad layout you already know.

- Click a key to arm it, then press any key or mouse button to bind it.
- **Escape** cancels without changing anything. **Delete** or **Backspace** clears the binding.
- Use **+** to add an alternative binding for the same action, up to three per action.
- **↺** resets a single action to the Classic PC default.
- **Use Classic PC layout** restores the recommended keyboard layout. **Clear all bindings** empties them.
- **Save as profile…** and **Load profile…** store and restore your own layouts.

Bindings are written per action into the title folder's `controls.ini`, so they survive launcher updates and are shared with the runtime's own `F10` menu. Editing any binding switches the layout to **Custom**, which is shown on the Layout card.

A key bound to more than one action is flagged on the page, and both actions are named. Some overlaps are intended — flight controls and on-foot movement legitimately share keys because they never apply at the same time — and the warning distinguishes those from real conflicts.

## Performance

Frame rate depends heavily on the scene, so the figure below is context rather than a promise: it comes from one PC, at 2560×1440 with DLSS Quality and frame generation on, and other hardware will differ.

**Test machine:** RTX 5070 Ti (16 GB), Ryzen 9 5900XT, 32 GB RAM, Windows 11.

| What you see | On this PC |
| --- | --- |
| Frame rate while playing | **25–40 fps**, and holding steady across a wide range of settings |
| GPU load | **81–89% busy** once in a scene, about 50% while a scene loads |
| Draw calls | **2,500–10,700 per frame** |
| Video memory in use | 8,330 MB of a 15,227 MB budget |
| Stalls once graphics are prepared | **None** |

### Resolution and console model change how it looks, not how fast it runs

Dropping to Series S, lowering the output to 720p and turning ray tracing off all landed in the same range on this machine. The limiting factor is the work the CPU submits each frame, so a faster graphics card does not lift it on its own.

Practically, that means the resolution and console-model settings are ways to change how the scene looks and how much video memory it needs, rather than ways to raise the frame rate.

### Frame generation

Frame generation is the setting that clearly raises what you see on screen, because it adds frames between the ones the title draws.

The in-game panel (**FPS display** under Play options, or **F9** in play) reports the title's own rate, and the rate frame generation presents at in brackets after it. The runtime's log file records only the first of those, so a generated session will read lower in the log than it looks in play.

## Stability: the NVIDIA shader heap

larp keeps compiled pipeline code in an NVIDIA driver shader heap that is **512 MiB by default**. In long sessions that heap fills, and the driver removes the device — the title closes with `0x887A0005` and a "device removed" message. That failure sends most people looking for a fix in the first place.

Night Drive fixes it at the driver level. The **Settings** page has a *Shader heap* card, shown only when an NVIDIA card is present, that reads the current value and offers **1024 MiB** or **2048 MiB**. It writes through the driver's own profile store, so the change is visible in the NVIDIA control panel and applies to this title only.

The write needs administrator rights; the driver refuses it otherwise, so the card raises the Windows UAC prompt itself rather than asking you to open a terminal. Reading the current value needs no privileges.

The card tells you plainly when the heap is still too small for long sessions, and confirms when the larger one is in use.

## Screenshots

These are Night Drive's own interface, captured from the launcher itself. No game footage is included, so nothing here needs a copy of the title to look at.

| | |
|:---:|:---:|
|[![The Play page](docs/images/play.png)](docs/images/play.png)|[![The Controls page](docs/images/controls.png)](docs/images/controls.png)|
|**Play** — one button, and a folder it has already checked|**Controls** — every action, press any key to rebind, conflicts flagged|
|[![The Settings page](docs/images/settings.png)](docs/images/settings.png)|[![The Smoother play page](docs/images/smoother.png)](docs/images/smoother.png)|
|**Settings** — including the NVIDIA shader heap card|**Smoother play** — build graphics ahead of time|

## Documentation

- [Community compatibility and rights notice](COMMUNITY-POLICY.md)
- [Launcher guide](tools/launcher/README.md)
- [Build and package Night Drive](docs/release-packaging.md)
- [larp runtime settings](https://github.com/larpcity/larp/blob/14bd1def88ef495f4ecf000cbee1b0f1259baf42/docs/environment-variables.md)
- [Asset policy](docs/asset-policy.md)

## Credits

### Upstream foundations

- **CNF** (`larp` commit `1c2a608`, `GPL-3.0-or-later`) — the original `larp` base, preserved
  untouched by larp on its [`stock-original`](https://github.com/larpcity/larp/tree/stock-original)
  branch. Night Drive’s runtime lineage begins here.
- **[larp](https://github.com/larpcity/larp)** and its contributors (`GPL-3.0-or-later`) — the renderer,
  shader compiler, ray-tracing implementation, frame-generation integration and upscaler
  support that Night Drive runs on. Night Drive tracks upstream `main` and carries a small
  integration patch on top, recorded in [vendor/larp-upstream.md](vendor/larp-upstream.md).
- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and contributors
  (`GPL-3.0-or-later`) — the launcher and integration lineage Night Drive forked from.
- **[Darner](https://github.com/tyr0nsur/Darner)** and contributors (`GPL-3.0-or-later`) — DualSense HID,
  button prompts, `nv-profile`, HDR10, exposure, AMD `amdxc64` fixes, phone audio, direct mouse
  camera, and the Z-ROX controller hold.
- **[XCL](https://github.com/ivall/xcl)** by ivall and contributors (`GPL-2.0-only`) — behavioural
  reference.

### Upstream pull requests carried by Night Drive

These are open upstream `larp` pull requests that larp has not merged. Night Drive carries
them so the fixes and speedups reach players without waiting on review. **The work is the
authors’**; Night Drive resolved conflicts and carried it forward. Each one is listed with
its measured effect in [vendor/larp-upstream.md](vendor/larp-upstream.md).

| Pull request | Author | What it does |
|---|---|---|
| [#666](https://github.com/larpcity/larp/pull/666) | [snakeed](https://github.com/snakeed) | BCPack SWAR block rebuild and per-thread history rings on top of #1881 |
| [#716](https://github.com/larpcity/larp/pull/716) | [java1202](https://github.com/java1202) | Indirect-light gather split four ways instead of two, so 4K at Ultra Quality or Native no longer leaves stale tiles |
| [#1025](https://github.com/larpcity/larp/pull/1025) | [SteamEngineAmur](https://github.com/SteamEngineAmur) | Scoped eviction replaces the whole-set retain scan, with one batched lock instead of a per-entry one |
| [#1209](https://github.com/larpcity/larp/pull/1209) | [vanya890](https://github.com/vanya890) | Avoids duplicate View keys in the descriptor index |
| [#1509](https://github.com/larpcity/larp/pull/1509) | [yarraklar](https://github.com/yarraklar) | Coalesces contiguous rawBufferLoad.f32 and folds provably bounded UMin clamps — exact and vendor-agnostic |
| [#1555](https://github.com/larpcity/larp/pull/1555) | [eyyun](https://github.com/eyyun) | TLS cache for large-buffer shadows, a lock-free by_object counting filter and an O(1) full-buffer skip |
| [#1881](https://github.com/larpcity/larp/pull/1881) | [scratchyone](https://github.com/scratchyone) | AVX2 SIMD rANS BCPack decompression |
| [#2088](https://github.com/larpcity/larp/pull/2088) | [Yoshi-233](https://github.com/Yoshi-233) | Initialises shader decode slots only as control flow reaches them |
| [#2165](https://github.com/larpcity/larp/pull/2165) | [vanya890](https://github.com/vanya890) | Removes a per-draw heap allocation on the rectangle path |
| [#2252](https://github.com/larpcity/larp/pull/2252) | [Kisanae](https://github.com/Kisanae) | Indexes the recording watch set with 1 MiB spatial buckets: 15.7 ms to 2.07 ms per frame |
| [#2420](https://github.com/larpcity/larp/pull/2420) | [BrandonCasa](https://github.com/BrandonCasa) | Backs the depth UAV allocation on first use, reclaiming 193 MiB |
| [#2458](https://github.com/larpcity/larp/pull/2458) | [larping-clanker](https://github.com/larping-clanker) | Splits XMA audio decoding across two workers partitioned by slot index |
| [#2774](https://github.com/larpcity/larp/pull/2774) | [Luislariosss](https://github.com/Luislariosss) | Makes upload heaps ahead of the scene, so a 128 MiB CreateHeap never lands mid-frame |
| [#3043](https://github.com/larpcity/larp/pull/3043) | [lixonik](https://github.com/lixonik) | Removes about 6,000 COM AddRef/Release pairs and four GetGPUVirtualAddress calls per frame |
| [#3092](https://github.com/larpcity/larp/pull/3092) | [muffincobra](https://github.com/muffincobra) | Makes each mip handle’s host texture ahead of use, on its own thread |
| [#3100](https://github.com/larpcity/larp/pull/3100) | [vanya890](https://github.com/vanya890) | Caps idle draw-state retention at 128 instead of 1024 |
| [#3362](https://github.com/larpcity/larp/pull/3362) | [moistman7](https://github.com/moistman7) | Removes the title’s camera turn limit, which starved motion vectors during fast turns |
| [#3527](https://github.com/larpcity/larp/pull/3527) | [BeegSchmooze](https://github.com/BeegSchmooze) | Releases fire and aim when the button-up went to another window |
| [#3582](https://github.com/larpcity/larp/pull/3582) | [BeegSchmooze](https://github.com/BeegSchmooze) | Keeps the object-detail hold following the object_detail_distance setting |
| [#3629](https://github.com/larpcity/larp/pull/3629) | [byburak3525](https://github.com/byburak3525) | Keeps zlib-only DirectStorage results in the decoded-result store instead of inflating again |
| [#3756](https://github.com/larpcity/larp/pull/3756) | [Altroo](https://github.com/Altroo) | Removes temporary allocations from FSR and DittoSR dispatch bookkeeping |
| [#3867](https://github.com/larpcity/larp/pull/3867) | [BeegSchmooze](https://github.com/BeegSchmooze) | The frame-generation size warning names a resolution LARP_RESOLUTION accepts |
| [#3899](https://github.com/larpcity/larp/pull/3899) | [BeegSchmooze](https://github.com/BeegSchmooze) | Keeps the warm manifest when larp’s own folder variables change |
| [#4212](https://github.com/larpcity/larp/pull/4212) | [sagita88123](https://github.com/sagita88123) | Inlines the 4-byte `TableSlab` allocator in `draw::State`, removing a per-draw allocation |
| [#4234](https://github.com/larpcity/larp/pull/4234) | [sagita88123](https://github.com/sagita88123) | Pre-casts pipeline `IUnknown` holds and batches `HostList::keep`: 147.8 to 31.4 us per list |
| [#4241](https://github.com/larpcity/larp/pull/4241) | [sagita88123](https://github.com/sagita88123) | Deduplicates and batches read-only texture `SHADER_READ` transitions: 19.1 to 5.8 ns per read |
| [#4316](https://github.com/larpcity/larp/pull/4316) | [ilovetoscam](https://github.com/ilovetoscam) | Writes DXIL bitcode straight to bytes instead of through a temporary buffer |
| [#4404](https://github.com/larpcity/larp/pull/4404) | [RodriMora](https://github.com/RodriMora) | O(1) `seen` lookup and wave-batched barriers in `Host::mips_send`, plus two mips correctness fixes |
| [#4448](https://github.com/larpcity/larp/pull/4448) | [owsware](https://github.com/owsware) | Releases the mip lock before reading upload memory |
| [#4914](https://github.com/larpcity/larp/pull/4914) | [tevanc14](https://github.com/tevanc14) | Intermediate command-list scratch chunk: 56.1 to 43.9 MiB of scratch |
| [#5664](https://github.com/larpcity/larp/pull/5664) | [kdima8398-ctrl](https://github.com/kdima8398-ctrl) | Claims the heap-pass frame before `WHOLE_PASS` so sibling recording threads stop stalling. Upstream merged it after this pin, so our port is what ships |

A pull request is removed from this list once upstream merges it, because from then on the
credit belongs in the upstream project. If you authored one of these and would rather not be
named, open an issue and it will be removed.

### Earlier Night Drive builds

Earlier Night Drive builds incorporated work from
[VIctory-NVIDIA](https://codeberg.org/TrustNo1-Coder/VIctory-NVIDIA),
[VIctory-SandBar](https://github.com/SandBar-developer/VIctory-SandBar),
[VIctory-Hydra](https://github.com/ToLIManl/VIctory-Hydra),
[foxhound](https://github.com/readmet3xt-lab/foxhound),
[fxceless/victory-fork](https://github.com/fxceless/victory-fork),
[VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX),
[cool_fox](https://github.com/codec-d/cool_fox),
[DexNom/VIctory](https://github.com/DexNom/VIctory), and
[VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD), as well as Kelvaroq’s fork,
Neptune, and the contributors credited by those projects.
[VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) inspired SandBar’s memory model.

### Testing

[DueTonight](https://github.com/DueTonight) and [mikan123pro](https://github.com/mikan123pro)
contributed upstream save-sharing testing.

## License

Night Drive and larp are licensed under GPL-3.0-or-later. See [LICENSE](LICENSE), the larp licence and upstream notices, and the [asset policy](docs/asset-policy.md) for exceptions. Vendor components are subject to their respective licences.
