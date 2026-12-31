# Night Drive 0.2.0

A more coherent launcher, clearer graphics preparation, and an updated compatibility runtime.

## Highlights

- **Dedicated Graphics, Audio and Performance pages.** Related settings are grouped into searchable tabs, with dropdowns for choices and validated number inputs. Advanced tuning stays out of the way until you need it, while your configured overrides remain visible.
- **One profile system across settings.** Quality, Balanced and Lower memory presets, saved profiles and imported in-game graphics choices work with the redesigned pages. Applying a graphics preset keeps your mod choices and cache location.
- **Visible preparation progress.** Shader building, file scanning and pipeline preparation show their current stage and completed counts. A percentage appears when the total is known; an activity indicator covers discovery and component downloads. Failed preparation is clearly distinguished from success.
- **A proper Mods page.** Manage native DLL/ASI mods, optional VISE plugins and Luau scripts in one list. Search and filter by type or state, enable or disable selected files, and remove mods with recoverable backups. The Play page includes a Mods shortcut.
- **Improved audio handling.** Updated decoding and audio-thread handling remain active with diagnostic recording turned off.
- **Updated larp runtime.** Includes newer graphics, streaming, compilation and audio changes alongside Night Drive's applicable integrations and carried contributions.

## Defaults and upgrading

- All presets use DittoSR upscaling with 2× DLSS frame generation by default. DLSS frame generation requires compatible NVIDIA hardware; other choices remain available.
- Audio diagnostic recording and detailed timing logs are off by default. Existing profiles retain choices you explicitly saved. Troubleshooting controls are under **Audio → Diagnostics** and **Performance → Diagnostics**.
- Extract the launcher package into its own folder and keep its matching `runtime` folder beside `VictoryLauncher.exe`. Profiles, saves and caches are managed separately from the package.
- Open **Preparation** to build shaders and prepare pipelines for your selected settings. Preparing graphics reduces first-use compilation work; it cannot cover every new scene in advance.
- VISE remains optional and is not bundled. Install its official Windows Runner Bundle through the Mods page, then add compatible plugins or scripts. Only install mods you trust.

## Updating from Preview 29

Extract the new package into its own folder and keep `runtime` beside `VictoryLauncher.exe`. Keep your existing saves, profiles, recipe catalogs and caches; do not delete them. Open **Preparation** and run **Prepare pipelines** once before Play, using your selected profile, because the runtime and replacement shaders have changed since Preview 29.

If you already prepared graphics with the matching 0.2.0 test build and the same settings, you can keep that prepared cache. Saved profiles retain explicitly enabled diagnostics; turn those options off under **Audio → Diagnostics** and **Performance → Diagnostics** for normal play.

## Known limitations

- Audio crackling or skipping may still occur in scenes with heavy frame drops.
- Performance and compatibility depend on the title, scene, hardware, drivers and selected settings. Preparation does not guarantee stall-free play.
- An enabled mod is available for the next launch, not a guarantee it has attached successfully. Mods that require another launcher's hooks or a particular runtime build may not work.

Video playback limitations remain unchanged. See the [launcher guide](../tools/launcher/README.md) for setup, profiles, graphics preparation and mod management, and the [credits](../README.md#credits) for the projects and carried contributions behind Night Drive. No game files or proprietary vendor components are included.