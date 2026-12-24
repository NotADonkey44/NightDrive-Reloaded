# Night Drive launcher

Night Drive uses the [larp runtime](https://github.com/larpcity/larp) on Windows. The launcher manages profiles, graphics preparation, and local saves; larp provides the renderer, shader compiler, ray tracing, upscaling, and file streaming.

## Getting started

1. Keep the `runtime` folder beside `VictoryLauncher.exe`. Open the launcher and select the folder containing `game_scarlett_master.exe`.
2. In **Play options**, pick a preset and select **Use this preset**, or set your preferences directly.
3. Choose **Play now** to start the title. To prepare graphics ahead of time, choose **Make it smoother** or open **Smoother play**.

Choose **Choose save history…** to select a previous Night Drive save, or **Copy existing save…** to browse to a save folder. Both copy into an empty launcher session without changing the original. **Activity** shows setup and runtime output as it arrives. Choose **Open session logs** for the complete logs.

## Runtime setup

On first use, Play and graphics preparation download the Microsoft Agility SDK and any upscaling or frame-generation components needed by your settings. **Settings → Input → Controller backend** can install SDL controller support; the Windows backend does not download SDL. Automatic graphics settings can prepare more than one backend when the runtime may choose between them.

Night Drive verifies the downloads before installing them in your local Windows profile and reuses verified files on subsequent runs. The launcher package is not modified. If the system needs the x64 Microsoft Visual C++ Redistributable, Night Drive directs you to Microsoft instead of installing a system component silently.

On first run, the Play page guides you to graphics preparation after you select the title folder. You can also choose **Play** without preparing graphics first.

## Controls and advanced settings

Open **F10 → Controls** in the title to edit bindings or select a control layout. **Settings → Input** can import and export larp binding files. Importing backs up existing bindings before replacing them. Launcher graphics presets do not reset your keys.

**Settings → Expert settings** lets you search for advanced controls by name or runtime key. Supported choices apply to both Play and graphics preparation. The launcher manages paths, dependency selection, and preparation commands separately.

**Mip-worker byte budget** sets how much estimated texture data the mip workers can prepare ahead. The default is **64 MiB** and at most **256 textures** can be queued or in progress regardless of the byte setting. Work that does not fit uses normal streaming. This is not a total VRAM limit. Changing the budget takes effect on the next launch and does not require preparing pipelines again on the same runtime.

## Profiles and display

- **Quality** selects Series X, 1440p output, DittoSR Quality, a 120 FPS target, borderless fullscreen, and HDR. It uses **Slow and known pipelines** and a 384 MB storage staging buffer, with automatic decompression threads. The three Expert texture streaming and residency options are enabled in this preset; async residency is experimental and can be switched off in Expert settings.
- **Balanced** selects Series X, 1080p output, and Balanced render scale.
- Both **Quality** and **Balanced** default to NVIDIA Reflex off and **Cache texture address lookups** off.
- **Lower memory — Series S** selects Series S and 1080p output.
- All presets default to **DittoSR upscaling** and **2× DLSS frame generation** (requires compatible NVIDIA hardware). Explicit choices in saved profiles are preserved; choose **Use this preset** to adopt the new defaults.

**Active settings** shows the matching preset, or **Custom** if the applied settings differ from all three. Choosing or resetting a preset does not change the cache folder.

Window mode, output resolution, and render scale are separate controls. Choose **Windowed** or **Borderless fullscreen**. Render scale applies when using a runtime upscaler, rather than the title’s own upscaler. DLSS, FSR, and DittoSR require compatible hardware and their respective runtime components.

Under **Play options → Display & graphics**, choose a frame-rate target or **Effectively uncapped (1,000 FPS target)**. The **FPS display** defaults to Compact; Detailed and Off are also available. Press **F9** in-game to toggle the performance panel. **Hardware ray tracing** is on by default. Turning it off is for troubleshooting: larp skips hardware ray-tracing work rather than substituting a software renderer, so lighting or reflections can be missing and some scenes may not load correctly.

Use **Save profile…** and **Load profile…** to keep multiple configurations. Compatible controls can also be imported from earlier Night Drive profiles. The older **1080p to 1440p** option imports as 1440p output; the render scale is selected separately. Older runtime-specific settings do not carry over. Loading a profile does not change the selected game folder or its saves.

## Graphics preparation

All built-in presets default to **DittoSR** and **New pipelines during Play → Queue when created**. Existing saved choices are respected. Early queueing starts after the initial world load and does not expand the startup preparation list.

In **Smoother play → Graphics files**, use **Build from game files** or **Build from extracted folder…** to populate larp’s shader cache without a pipeline catalog.

For a local recipe catalog, choose a **Preparation scope**:

| Scope | Recipes selected |
| --- | --- |
| **Known startup pipelines** | The startup shortlist. |
| **Slow and known pipelines** | The shortlist plus recorded slow pipelines. |
| **All recorded pipelines** | The complete recorded catalog. This may take significantly longer. |

**Build shaders only** translates the shader inputs for the selected scope. **Prepare pipelines** builds the selected pipelines. These tasks run in the background without opening a game window; follow progress in **Activity**. **Check queue size** counts recipes in that scope, not just entries missing from the compiled cache. Keep the scope selected to load it at startup. **All recorded** requires a successful **Prepare pipelines** run with this launcher and the current settings and catalog. Until then, or if the selected catalog is unavailable, Play uses **Known startup**. New pipelines can still compile on first use.

Use **Export recipes…** to save all recorded scopes. Choose a **shareable pack** (`.vlarp`) for pipeline recipes without shader files, or a **private backup** (`.ndrecipes`) to keep the local shader inputs as well. Do not share private backups.

Use **Import recipes…** to open either format. For an older backup folder or a [converted catalog](../../docs/larp-runtime.md), select its `created-pipelines.bin`. Shareable packs resolve shader inputs from your installation before any recipes are installed. Import adds recipes to their original scopes without replacing compiled graphics or requiring an empty session. Then choose a scope and use **Prepare pipelines**.

## Memory and streaming

The title streaming budget and GPU memory budget are separate. Leave them at **Runtime default** unless you want to override the corresponding budget. **Decompression threads** defaults to **Automatic**. The **Storage staging buffer** controls the amount of memory available to stage streaming data. These same selections apply to Play and graphics preparation.

See [build and packaging](../../docs/release-packaging.md) for runtime components, source, and package verification.
