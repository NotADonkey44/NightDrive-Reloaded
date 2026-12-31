# Night Drive

Night Drive is a Windows launcher for the [larp](https://git.larpcity.xyz/larpcity/larp) compatibility layer. It pairs an easy setup and settings interface with the runtime, so an Xbox Series title runs natively on Windows from files you supply.

larp is not an Xbox 360-style emulator and it does not recompile the title ahead of time. It runs the console executable directly and supplies the Xbox system API surface the title imports — `xgameruntime.dll`, `xmem.dll` and `d3d12_xs.dll` — on top of Direct3D 12, translating the console's **D3D12** command stream, shaders and memory model to their PC equivalents. The launcher handles setup, profiles, display settings, upscaler and frame-generation choices, and graphics preparation to reduce first-use shader and pipeline compilation stalls.

**This repository contains no game files, code or assets.** You need your own lawfully acquired copy of the title. Night Drive is an independent compatibility project: it is not a game, a game launcher service, or a source of game content, and it is not affiliated with, endorsed by, or sponsored by any game's developer or publisher, or with NVIDIA. See [COMMUNITY-POLICY.md](COMMUNITY-POLICY.md).

## Not a stock larp build

Night Drive is **not a 1:1 match with upstream larp**, and it is not meant to be. The launcher and the runtime ship together, and the runtime carries Night Drive's own fixes and enhancements alongside upstream larp pull requests that have not been merged, where they measurably help this build.

On the runtime side that means, among other things: preparation that runs in the background without a title window, choosing which recorded pipeline list a play session loads, a ray-tracing switch for troubleshooting, and the LOD setting actually holding the value you asked for. On the launcher side it means the rebinding interface, the NVIDIA shader heap control, and profiles and caches that stay apart from each other. The carried contributions, source references, and upstream replacements are recorded in [vendor/larp-upstream.md](vendor/larp-upstream.md).

That has been the pattern from the start. Night Drive began from Marvisak's VIctory: we took it, started fixing it ourselves, and pulled in the pull requests upstream was not taking when they had a positive effect on our build. The same continues with larp, and will continue with whatever comes next.

The practical consequence is worth knowing when you go looking for answers: where Night Drive's behaviour and larp's own documentation disagree, the documentation here describes what you will actually see.

## What you get

| | |
| --- | --- |
| **Runs the title natively** | Not an emulator and not a recompiler. The console executable runs directly against Direct3D 12. |
| **Mod support and management** | A dedicated Mods tab for native DLL/ASI mods, optional VISE plugins and Luau scripts. Search and filter installed files, enable or disable multiple mods, and remove files with recoverable backups. See [mod setup](#mods-and-vise). |
| **Grouped settings and profiles** | Dedicated Graphics, Audio, and Performance pages with searchable groups, supported enum choices and validated numeric controls. Import saved in-game graphics choices and keep them in launcher profiles. |
| **Controls you can rebind** | 44 actions across five groups, with press-to-bind capture, conflict detection, alternative bindings and profiles. |
| **Stability fix for NVIDIA** | Raises the driver's shader heap from 512 MiB to 1 or 2 GiB through the driver's own profile, which removes a known long-session crash. |
| **Graphics prepared before you play** | Build shaders and pipelines ahead of play. A progress card shows the current stage, completed counts and percentage when available, with an activity indicator while work is being discovered. |
| **Self-contained launcher** | No .NET runtime to install. Keep the matching runtime folder beside the launcher; dependencies and user data are managed separately. |
| **Your saves kept intact** | Copies an existing save without touching the original, and keeps profiles and caches separate. |

## Get started

1. Extract the launcher package into its own folder. Keep the `runtime` folder beside `VictoryLauncher.exe`.
2. Open `VictoryLauncher.exe`. Choose **Find my title…** or **Browse…** and select the folder containing the title's `game_scarlett_master.exe`.
3. Open **Launcher → Profiles** to choose a preset. Use **Graphics**, **Audio**, and **Performance** to configure their grouped settings. Additional overrides stay at runtime or in-game defaults until selected.
4. Choose **Play now**, or open **Preparation** to prepare shaders and pipelines before playing.

### What it needs

Windows 10 or 11 on x64. An NVIDIA, AMD or Intel GPU with Direct3D 12 support — the runtime targets **D3D12** feature level 12_0 and up. The launcher is self-contained, so no .NET runtime needs installing. Required publisher components are downloaded and verified as needed. Optional NVIDIA driver-profile changes are separate and require administrator approval.

The title calls into `xgameruntime.dll`, `xmem.dll` and `d3d12_xs.dll`; the runtime provides those from its own modules rather than from a console, and reaches the host GPU through Direct3D 12. DLSS, FSR and DittoSR need their vendor components and matching hardware.

## Launcher features

| Area | What you can do |
| --- | --- |
| **Play** | Start with **Play now**, open **Mods** directly, or choose **Prepare graphics**. The banner fills the available space while the title folder and save tools stay below it. |
| **Graphics** | Grouped display, upscaling, image quality, lighting, shadows, textures, effects and ray-tracing controls. Import recognized F10 settings into a profile; unrelated in-game settings stay intact. |
| **Audio** | Mixing, voices, audio timing, controller audio and optional diagnostics, with the runtime's defaults preserved unless overridden. |
| **Performance** | Frame pacing and generation, memory, streaming, storage, GPU submission, CPU scheduling, pipeline compilation, diagnostics and the NVIDIA shader heap control. |
| **Launcher** | Apply Quality, Balanced or Lower memory presets, save/load profiles, and manage input preferences. All settings pages share one Apply and profile system. |
| **Mods** | Manage native DLL/ASI mods, VISE plugins, and Luau scripts in one installed-file list. Search, filter, inspect enabled/disabled states, select multiple files, and remove files with recoverable backups. See [mod setup](#mods-and-vise). |
| **Controls** | Rebind the keyboard keys and mouse buttons the title uses. See [Controls](#controls) below. |
| **Preparation** | Build shaders from the installed title or an extracted folder. Select pipeline scope under **Performance → Compilation**. Play loads the selected list when available; **All recorded** requires successful preparation first. **Queue when created** starts compiling new pipelines earlier after the initial world load; it can reduce first-use waits but may increase background work. |
| **Saves and profiles** | In **Play → Saves**, back up your progress to a `.ndsave` file or restore it. Restore keeps the saves it replaces in a recovery backup in the session folder. You can still copy saves from an older session. Save backups don’t include profiles, settings, or graphics caches. |
| **Activity** | Follow shader and pipeline preparation with a progress card, review session messages, and open the session folder for logs. |

DLSS, FSR, and DittoSR require their corresponding vendor components and compatible hardware. The title's own upscaler is also available. See the [launcher guide](tools/launcher/README.md) for setup and graphics preparation.

Play and graphics preparation download and verify dependencies from their publishers as needed. The launcher package does not include vendor runtimes or SDK binaries.

## Mods and VISE

Open the **Mods** tab, or use the **Mods** shortcut beside **Play now**.

- **Native mods:** use **Add native mods…** for trusted `.dll` or `.asi` files. Open the native mods folder when a mod also needs accompanying files.
- **VISE:** obtain the official Windows Runner Bundle from [VISE releases](https://github.com/letilav0/VISE/releases/latest), extract it into a separate folder, and choose **Install / update VISE…**. The launcher verifies the bundle's checksums, reports installation progress, and preserves existing settings and custom files across runtime updates. VISE is optional and is not bundled with Night Drive.
- **Plugins and scripts:** after installing VISE, use **Add VISE plugins…** or **Add Luau scripts…**. Luau scripts also require VISE's `vise-luau.asi` plugin to be enabled.
- **Manage installed files:** search and filter by type or state, select files, then **Enable selected**, **Disable selected**, or **Remove selected…**. Removal keeps recoverable copies and leaves accompanying settings and data intact.

Loader switches and file states are separate: an enabled file is available for the next Play launch, not a guarantee that it has attached successfully. Enable the relevant loader and apply settings before Play. Close the title before installing or changing mods; graphics preparation runs without either loader.

Only install mods you trust—they execute code with your Windows account's access. VODKA is a separate launcher, not a Night Drive dependency. Mods that require VODKA-specific hooks or a particular runtime build may not be compatible. Follow each mod author's requirements. See the [full mod guide](tools/launcher/README.md#mods-and-vise) for setup and file management.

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

Performance depends on the scene, CPU, GPU, drivers, and selected settings. Graphics preparation reduces first-use compilation work, but it cannot guarantee a stall-free session or prepare every pipeline a new scene may encounter.

Resolution and render scale can reduce GPU work; they may have less effect when recording or submitting commands is the limiting factor. Compare settings in the same scene rather than treating one frame-rate figure as representative of the whole title.

Presets default to **DittoSR upscaling with 2× DLSS frame generation**, which requires compatible NVIDIA hardware. Other upscalers and frame generators remain selectable, and saved profiles keep their explicit choices.

### Frame generation

Frame generation is the setting that clearly raises what you see on screen, because it adds frames between the ones the title draws.

The in-game panel (**FPS display** under **Performance → Frame pacing**, or **F9** in play) reports the title's own rate, and the rate frame generation presents at in brackets after it. The runtime's log file records only the first of those, so a generated session will read lower in the log than it looks in play.

### Audio

Audio crackling or skipping can still occur during heavy frame drops. Audio handling has been improved, but this is not a guarantee of uninterrupted sound in every scene.

Diagnostic recording is **off by default**. For troubleshooting, open **Audio → Diagnostics** to enable audio processing reports or record Windows audio events. These do not record sound content. Leave diagnostic recording and detailed performance logging off for normal play; saved profiles retain your explicit choices.

## Stability: the NVIDIA shader heap

larp keeps compiled pipeline code in an NVIDIA driver shader heap that is **512 MiB by default**. In long sessions that heap fills, and the driver removes the device — the title closes with `0x887A0005` and a "device removed" message. That failure sends most people looking for a fix in the first place.

Night Drive fixes it at the driver level. **Performance → Driver** has a *Shader heap* card, shown only when an NVIDIA card is present, that reads the current value and offers **1024 MiB** or **2048 MiB**. It writes through the driver's own profile store, so the change is visible in the NVIDIA control panel and applies to this title only.

The write needs administrator rights; the driver refuses it otherwise, so the card raises the Windows UAC prompt itself rather than asking you to open a terminal. Reading the current value needs no privileges.

The card tells you plainly when the heap is still too small for long sessions, and confirms when the larger one is in use.

## Screenshots

These are Night Drive's own interface, captured from the launcher itself. No game footage is included, so nothing here needs a copy of the title to look at.

The screenshots below show the earlier layout; the current Graphics, Audio, Performance and Launcher navigation is described above.

| | |
|---|---|
|[![The Play page](docs/images/play.png)](docs/images/play.png)|[![The Controls page](docs/images/controls.png)](docs/images/controls.png)|
|**Play** — one button, and a folder it has already checked|**Controls** — every action, press any key to rebind, conflicts flagged|
|[![The Settings page](docs/images/settings.png)](docs/images/settings.png)|[![The Smoother play page](docs/images/smoother.png)](docs/images/smoother.png)|
|**Settings** — including the NVIDIA shader heap card|**Smoother play** — build graphics ahead of time|

## Documentation

- [Community compatibility and rights notice](COMMUNITY-POLICY.md)
- [Launcher guide](tools/launcher/README.md)
- [Build and package Night Drive](docs/release-packaging.md)
- [larp runtime settings](https://git.larpcity.xyz/larpcity/larp/src/commit/989b834956470a50ac24864e9414e63c8f294b34/docs/environment-variables.md)
- [Asset policy](docs/asset-policy.md)

## Credits

### Upstream foundations

- **CNF** (`larp` commit `1c2a608`, `GPL-3.0-or-later`) — the original `larp` base, preserved
  untouched by larp on its [`stock-original`](https://github.com/larpcity/larp/tree/stock-original)
  branch. Night Drive’s runtime lineage begins here.
- **[larp](https://git.larpcity.xyz/larpcity/larp)** and its contributors (`GPL-3.0-or-later`) — the renderer,
  shader compiler, ray-tracing implementation, frame-generation integration and upscaler
  support that Night Drive runs on. Night Drive tracks upstream `main` and carries a small
  integration patch on top, recorded in [vendor/larp-upstream.md](vendor/larp-upstream.md).
- **[VISE](https://github.com/letilav0/VISE)** by letilav0 and contributors (`MIT`) — optional script extender, plugin framework and installer. Night Drive integrates its published loader and installer interfaces; VISE binaries are installed separately by the user and are not bundled here.
- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and contributors
  (`GPL-3.0-or-later`) — the launcher and integration lineage Night Drive forked from.
- **[Darner](https://github.com/tyr0nsur/Darner)** and contributors (`GPL-3.0-or-later`) — DualSense HID,
  button prompts, `nv-profile`, HDR10, exposure, AMD `amdxc64` fixes, phone audio, direct mouse
  camera, and the Z-ROX controller hold.
- **[XCL](https://github.com/ivall/xcl)** by ivall and contributors (`GPL-2.0-only`) — behavioural
  reference.

### Upstream pull requests carried by Night Drive

Night Drive carries the following `larp` patches separately from its upstream pin. **The work is the authors’**; Night Drive adapts it to this build. See the [upstream ledger](vendor/larp-upstream.md) for the pin and work now supplied by upstream.

| Pull request | Author | What it does |
|---|---|---|
| [#1209](https://github.com/larpcity/larp/pull/1209) | [vanya890](https://github.com/vanya890) | Avoids duplicate View keys in the descriptor index |
| [#1555](https://github.com/larpcity/larp/pull/1555) | [eyyun](https://github.com/eyyun) | Caches large-buffer lookups and avoids unnecessary object-index locks; larp now supplies the fragmented-buffer search optimization |
| [#2165](https://github.com/larpcity/larp/pull/2165) | [vanya890](https://github.com/vanya890) | Removes a per-draw heap allocation on the rectangle path |
| [#2774](https://github.com/larpcity/larp/pull/2774) | [Luislariosss](https://github.com/Luislariosss) | Makes upload heaps ahead of the scene, so a 128 MiB CreateHeap never lands mid-frame |
| [#3043](https://github.com/larpcity/larp/pull/3043) | [lixonik](https://github.com/lixonik) | Removes about 6,000 COM AddRef/Release pairs and four GetGPUVirtualAddress calls per frame |
| [#3527](https://github.com/larpcity/larp/pull/3527) | [BeegSchmooze](https://github.com/BeegSchmooze) | Releases fire and aim when the button-up went to another window |
| [#3582](https://github.com/larpcity/larp/pull/3582) | [BeegSchmooze](https://github.com/BeegSchmooze) | Keeps the object-detail hold following the object_detail_distance setting |
| [#4212](https://github.com/larpcity/larp/pull/4212) | [sagita88123](https://github.com/sagita88123) | Inlines the 4-byte `TableSlab` allocator in `draw::State`, removing a per-draw allocation |
| [#4234](https://github.com/larpcity/larp/pull/4234) | [sagita88123](https://github.com/sagita88123) | Pre-casts pipeline `IUnknown` holds and batches `HostList::keep`: 147.8 to 31.4 us per list |
| [#4241](https://github.com/larpcity/larp/pull/4241) | [sagita88123](https://github.com/sagita88123) | Deduplicates and batches read-only texture `SHADER_READ` transitions: 19.1 to 5.8 ns per read |
| [#3092](https://github.com/larpcity/larp/pull/3092) | [muffincobra](https://github.com/muffincobra) | Bounds the textures made ahead of the mip drain by count and size, so a burst of large streamed textures is not queued whole |
| [#6390](https://github.com/larpcity/larp/pull/6390) | [Yahiake](https://github.com/Yahiake) | Caps the in-play pipeline-compiler workers at 2 and retires the excess on a phase transition |
| [#6472](https://github.com/larpcity/larp/pull/6472) | [mihalij](https://github.com/mihalij) | Shares exact packed-index decodes within a ray-tracing batch |
| [#6086](https://github.com/larpcity/larp/pull/6086) | [RedactedMule](https://github.com/RedactedMule) | Gates residency priority on the local memory budget: on at 7 GiB and above, off below |
| [#5631](https://git.larpcity.xyz/larpcity/larp/pulls/5631) | [vezlin1](https://github.com/vezlin1) | Prioritizes ray traversal speed when building static bottom-level acceleration structures |

Upstream's mip worker pool replaces #3092's original worker; #3092's separate queue budget is still carried and is recorded in the [upstream ledger](vendor/larp-upstream.md).

Upstream now supplies #2420 (as #721, `LARP_LAZY_DEPTH_TWIN`), #3362 (as #800, the same SAS port), #3629 (as #1025, `LARP_DSTORAGE_CACHE_ZLIB`) and replaces #3100 with its own retained draw-state memory bound (#418); those rows have moved off this table. #4241 is partly supplied by upstream #726 (staged-SRV deduplication) while Night Drive's `SHADER_READ` batching is still carried. See the [upstream ledger](vendor/larp-upstream.md).

This table lists patches carried separately, including closed PRs whose changes are still
included here. Work supplied by the pinned larp revision is recorded in the upstream ledger.
If you authored one of these and would rather not be named, open an issue and it will be removed.

### Additional runtime contributions

Night Drive’s earlier asynchronous texture residency port ([LarpCity #6357](https://git.larpcity.xyz/larpcity/larp/issues/6357)) was adapted from [MorizBrasco’s AMER](https://github.com/MorizBrasco/amer/blob/ba2798174330159677355362f2ca96ac16aa736a/crates/larp-gpu/src/async_residency.rs) and [iPixzl’s original change](https://github.com/iPixzl/larp/commit/a0267cf). Larp now supplies asynchronous texture residency and protection for re-requested textures ([#6358](https://git.larpcity.xyz/larpcity/larp/issues/6358)); Night Drive preserves the corresponding profile choices. The memory-pressure pipeline admission change ([#6356](https://git.larpcity.xyz/larpcity/larp/issues/6356)) remains adapted from AMER’s work. See the [upstream ledger](vendor/larp-upstream.md) for source references and integration details.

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
