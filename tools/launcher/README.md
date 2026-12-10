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

## Profiles and display

- **Quality** selects Series X, 1440p output, and Quality render scale.
- **Balanced** selects Series X, 1080p output, and Balanced render scale.
- **Lower memory — Series S** selects Series S and 1080p output.

Window mode, output resolution, and render scale are separate controls. Choose **Windowed** or **Borderless fullscreen**. Render scale applies when using a runtime upscaler, rather than the title’s own upscaler. DLSS, FSR, and DittoSR require compatible hardware and their respective runtime components.

Under **Play options → Display & graphics**, choose a frame-rate target or **Effectively uncapped (1,000 FPS target)**. The **FPS display** defaults to Compact; Detailed and Off are also available. Press **F9** in-game to toggle the performance panel. **Hardware ray tracing** is on by default. Turning it off is for troubleshooting: larp skips hardware ray-tracing work rather than substituting a software renderer, so lighting or reflections can be missing and some scenes may not load correctly.

Use **Save profile…** and **Load profile…** to keep multiple configurations. Compatible controls can also be imported from earlier Night Drive profiles. The older **1080p to 1440p** option imports as 1440p output; the render scale is selected separately. Older runtime-specific settings do not carry over. Loading a profile does not change the selected game folder or its saves.

## Graphics preparation

In **Smoother play → Graphics files**, use **Build from game files** or **Build from extracted folder…** to populate larp’s shader cache without a pipeline catalog.

For a local recipe catalog, choose a **Preparation scope**:

| Scope | Recipes selected |
| --- | --- |
| **Known startup pipelines** | The startup shortlist. |
| **Slow and known pipelines** | The shortlist plus recorded slow pipelines. |
| **All recorded pipelines** | The complete recorded catalog. This may take significantly longer. |

**Build shaders only** translates the shader inputs for the selected scope. **Prepare pipelines** builds the selected pipelines. These tasks run in the background without opening a game window; follow progress in **Activity**. **Check queue size** counts recipes in that scope, not just entries missing from the compiled cache. Keep the scope selected to load it at startup. **All recorded** requires a successful **Prepare pipelines** run with this launcher and the current settings and catalog. Until then, or if the selected catalog is unavailable, Play uses **Known startup**. New pipelines can still compile on first use.

Use **Import pipeline recipes…** to add compatible catalogs. Import the startup catalog first; additional scopes must use the same shader inputs. **Back up recipes privately…** includes game shader inputs and is for personal use only. **Restore private recipe backup…** restores missing catalog files without overwriting existing recipes or compiled graphics. Prepared graphics files from older Night Drive runtimes are not interchangeable with larp’s compiled cache, but you can [convert recorded recipes](../../docs/larp-runtime.md) and prepare them again.

**Save shareable recipe pack…** exports the recorded scopes as a `.vlarp` file containing pipeline states and shader references, not shader code or compiled caches. **Add shareable recipe pack…** checks that your game executable matches and resolves the references from your local installation. Import requires a session without an existing recipe catalog. If any shader inputs are missing, no recipes are installed.

## Memory and streaming

The title streaming budget and GPU memory budget are separate. Leave them at **Runtime default** unless you want to override the corresponding budget. **Decompression threads** defaults to **Automatic**. The **Storage staging buffer** controls the amount of memory available to stage streaming data. These same selections apply to Play and graphics preparation.

See [build and packaging](../../docs/release-packaging.md) for runtime components, source, and package verification.
