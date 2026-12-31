# Night Drive launcher

Night Drive brings your game, graphics and audio settings, profiles, saves, and optional mods together in one Windows launcher. Powered by [larp](https://git.larpcity.xyz/larpcity/larp).

## Getting started

1. Keep the `runtime` folder beside `VictoryLauncher.exe`. Open the launcher and select the folder containing `game_scarlett_master.exe`.
2. Open **Launcher → Profiles** to pick a preset. Use **Graphics**, **Audio**, and **Performance** for their respective settings; each page has grouped tabs and search by name.
3. Choose **Play now** to start the title. To prepare graphics ahead of time, choose **Prepare graphics** or open **Preparation**.

Choose **Choose save history…** to select a previous Night Drive save, or **Copy existing save…** to browse to a save folder. Both copy into an empty launcher session without changing the original. **Activity** shows setup and runtime output as it arrives. Choose **Open session logs** for the complete logs.

## Runtime setup

On first use, Play and graphics preparation download the Microsoft Agility SDK and any upscaling or frame-generation components needed by your settings. **Launcher → Input → Controller backend** can install SDL controller support; the Windows backend does not download SDL. Automatic graphics settings can prepare more than one backend when the runtime may choose between them.

Night Drive verifies the downloads before installing them in your local Windows profile and reuses verified files on subsequent runs. The launcher package is not modified. If the system needs the x64 Microsoft Visual C++ Redistributable, Night Drive directs you to Microsoft instead of installing a system component silently.

On first run, the Play page guides you to graphics preparation after you select the title folder. You can also choose **Play** without preparing graphics first.

## Controls and advanced settings

Open **F10 → Controls** in the title to edit bindings or select a control layout. **Launcher → Input** can import and export larp binding files. Importing backs up existing bindings before replacing them. Launcher graphics presets do not reset your keys.

Use **Graphics** for picture quality, **Audio** for sound and controller effects, and **Performance** for frame pacing, memory and background work. Each page groups related options. Search finds all settings, including those under **Show advanced tuning**. Options you have changed remain visible.

Use **?** for additional help. For numbers, type a value or use the arrows; the keyboard's Up and Down keys work too. **Automatic** shows the usual value where known, or explains what determines it. Saved in-game values are identified separately. Seeing a value does not change your settings. Some automatic settings may temporarily change after a crash.

Diagnostic recording is off by default and can reduce performance. **Audio → Diagnostics** offers audio processing reports and an optional Windows audio-event recording for the next session. Neither records sound content. Saved profiles retain any recording options you explicitly enabled; leave them off unless you are troubleshooting.

Additional settings start at **Automatic** or **Keep**, preserving your existing choices. **Import in-game graphics** brings saved F10 options into your profile. Choosing **Game default** restores that option to the game's default. Changes apply the next time you play; use F10 to adjust settings during gameplay. Night Drive keeps unrelated settings intact and backs up the settings file before changing it.

Under **Performance → Memory & streaming**, the texture-preparation budget controls how much texture data can be prepared in advance. Increasing it allows more preparation ahead of gameplay but can use more memory; it does not set your graphics card’s total memory limit. The default is **64 MiB**. Textures outside this budget still load normally when needed. Changes take effect the next time you play; you do not need to prepare graphics again just for this change.

## Profiles and display

- **Quality** selects Series X, 1440p output, DittoSR Quality, a 120 FPS target, borderless fullscreen, and HDR. It uses **Slow and known pipelines** and a 384 MB storage staging buffer, with automatic decompression threads. Find its texture loading and video-memory options under **Performance → Memory & streaming**. Experimental options are marked in their help.
- **Balanced** selects Series X, 1080p output, and Balanced render scale.
- Both **Quality** and **Balanced** default to NVIDIA Reflex off.
- **Lower memory — Series S** selects Series S and 1080p output.
- All presets default to **DittoSR upscaling** and **2× DLSS frame generation** (requires compatible NVIDIA hardware). Saved profiles keep your choices; choose **Use this preset** to apply the preset’s settings.

**Active settings** shows the matching preset, or **Custom** if the applied settings differ from all three. Choosing or resetting a preset does not change the cache folder.

Window mode, output resolution, and render scale are separate controls. Choose **Windowed** or **Borderless fullscreen**. Render scale applies to the launcher’s selected upscaler, not the game’s built-in upscaler. DLSS, FSR, and DittoSR require compatible hardware; Night Drive installs the components they need.

Under **Performance → Frame pacing**, choose a frame-rate target or **Effectively uncapped (1,000 FPS target)**. The **FPS display** defaults to Compact; Detailed and Off are also available. Press **F9** in-game to toggle the performance panel. **Hardware ray tracing** is on by default under **Graphics → Ray tracing**. Turning it off is for troubleshooting: larp skips hardware ray-tracing work rather than substituting a software renderer, so lighting or reflections can be missing and some scenes may not load correctly.

Use **Save profile…** and **Load profile…** to keep multiple configurations. Compatible controls can also be imported from earlier Night Drive profiles. The older **1080p to 1440p** option imports as 1440p output; the render scale is selected separately. Older runtime-specific settings do not carry over. Loading a profile does not change the selected game folder or its saves.

## Graphics preparation

All built-in presets default to **DittoSR** and **New pipelines during Play → Queue when created**. Existing saved choices are respected. Early queueing starts after the initial world load and does not expand the startup preparation list.

In **Preparation → Graphics files**, use **Build from title files** or **Build from extracted folder…** to prepare shaders from your game files. You can do this even if you have not played yet or imported any graphics-preparation records. Shaders are the programs that draw the game’s picture; this step prepares them without opening the game.

To prepare graphics using records collected during play or imported from a pack, choose a **Preparation scope** under **Performance → Compilation**. Pipelines combine shaders with the drawing settings a scene needs:

| Scope | Recipes selected |
| --- | --- |
| **Known startup pipelines** | The startup shortlist. |
| **Slow and known pipelines** | The shortlist plus recorded slow pipelines. |
| **All recorded pipelines** | The complete recorded catalog. This may take significantly longer. |

**Build shaders only** translates the shader inputs for the selected scope. **Prepare pipelines** builds the selected pipelines. These tasks run in the background without opening a game window. A progress card in **Preparation** and **Activity** shows the current stage and completed file, shader or pipeline counts. It displays a percentage when the total is known and an activity indicator while discovering work or downloading components. Completion is shown only when preparation succeeds; failures remain visible with details in Activity.

**Check queue size** counts recipes in that scope, not just entries missing from the compiled cache. Keep the scope selected to load it at startup. **All recorded** requires a successful **Prepare pipelines** run with this launcher and the current settings and catalog. Until then, or if the selected catalog is unavailable, Play uses **Known startup**. New pipelines can still compile on first use.

Use **Export recipes…** to save all recorded scopes. Choose a **shareable pack** (`.vlarp`) for pipeline recipes without shader files, or a **private backup** (`.ndrecipes`) to keep the local shader inputs as well. Do not share private backups.

Use **Import recipes…** to open either format. For an older backup folder or a [converted catalog](../../docs/larp-runtime.md), select its `created-pipelines.bin`. Shareable packs resolve shader inputs from your installation before any recipes are installed. Import adds recipes to their original scopes without replacing compiled graphics or requiring an empty session. Then choose a scope and use **Prepare pipelines**.

## Mods and VISE

Open the **Mods** tab. Its installed-file list shows native mods, VISE plugins and Luau scripts together, with enabled/disabled counts, type and state filters, search, and file details. Select one or several rows (Ctrl/Shift) and choose **Enable selected** or **Disable selected**. Conflicting or linked files are shown for attention, not changed automatically.

Native mods and VISE have separate loader controls above the list, so disabling native DLL / ASI mods does not disable VISE. **Enabled** in the list means a file is available for the next Play launch; it does not certify that it has loaded. Apply loader choices before Play. Graphics preparation always disables both loaders. Changing a graphics preset keeps your mod preferences.

**Remove selected…** moves the selected mod files into a recovery folder without removing accompanying settings or data. Use **Open removed-mod backups** to recover a removed file. Installation and copying report progress on the Mods tab and in Activity without freezing the window. Close the title before changing installed mods.

### Native mods

Use **Add native mods…** to copy trusted `.dll` or `.asi` files into `%LOCALAPPDATA%\larp\mods`, or open that folder to install a mod's accompanying files. This is larp's shared per-user folder, also used by other larp launchers. The installed-file list enables or disables a native mod by renaming it to or from `.off`; disabling does not delete the mod. The native-mod switch controls the next Play launch.

### VISE plugins and Luau scripts

1. Choose **VISE releases** and obtain the official **Windows Runner Bundle** from [VISE](https://github.com/letilav0/VISE/releases/latest). Extract the whole archive into a separate folder, not into your game installation.
2. Choose **Install / update VISE…** and select the extracted folder containing `vise-bundle.json`, `SHA256SUMS.txt` and `Install-VISE.cmd`.
3. Follow the installation progress in **Activity**. Night Drive checks the bundle's file hashes and runs VISE's own installer without replacing your existing settings or custom plugins.
4. Select **VISE script extender → On**, then **Apply** or **Play**. VISE's loader is copied beside the exact runtime Night Drive uses, without modifying the launcher package or game files.

Use **Add VISE plugins…** or **Add Luau scripts…** to copy trusted `.asi` or `.luau` files into VISE's configured folders. The installed-file list toggles plugins and scripts using VISE's own `.disabled` folders. **Open VISE folder** gives access to `vise.ini`, packages and accompanying mod files. Luau scripts require VISE's `vise-luau.asi` plugin. VISE settings and user files are kept separately from the per-build runtime folders so they can survive an update. Close the title before installing or changing mods.

VODKA is a different larp-based launcher, not a dependency of Night Drive. A mod advertised for VODKA may use the shared native/VISE interfaces, or may depend on VODKA-specific hooks. Follow the mod author's requirements: support for a loader is not a guarantee that every mod works with every runtime. Only install code you trust; native plugins and VISE run with your Windows account's permissions. VISE has its own optional update checks and configuration.

## Memory and streaming

The title streaming budget and GPU memory budget are separate. Leave them at **Automatic** unless you want to override the corresponding budget. **Decompression threads** defaults to **Automatic**. The **Storage staging buffer** controls the amount of memory available to stage streaming data. These same selections apply to Play and graphics preparation.

See [build and packaging](../../docs/release-packaging.md) for runtime components, source, and package verification.
