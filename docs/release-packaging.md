# Build and package Night Drive

## Source lineage

Night Drive forked directly from Marvisak’s original VIctory project. Its Windows launcher uses the [larp runtime](https://git.larpcity.xyz/larpcity/larp). Earlier Night Drive versions incorporated work from VIctory-NVIDIA, VIctory-SandBar, VIctory-Hydra, and Darner. See the [credits](../README.md#credits) for attribution.

## Build the runtime

The [vendored larp runtime](../vendor/larp) incorporates [upstream `989b83495`](https://git.larpcity.xyz/larpcity/larp/src/commit/989b834956470a50ac24864e9414e63c8f294b34) along with Night Drive’s integration and [carried patches](../vendor/larp-upstream.md). The vendored tree is authoritative and already includes the integration; do not apply any patches to it. To independently reproduce that tree, fetch the recorded upstream commit into the Night Drive checkout, then run `python tools/launcher/larp-reconstruction/verify.py`. The verifier applies the recorded layers in a temporary Git index and checks that every resulting tree matches, including file modes. The old preparation patch is a historical reference, not a reconstruction input.

Follow larp’s Windows build requirements and use its Cargo workspace:

```powershell
cargo build --manifest-path vendor/larp/Cargo.toml --locked --release -p larp
```

Cargo builds the included replacement shader sources with DirectX Shader Compiler (`dxc`); set `DXC` to its executable if needed. Use `vendor/larp/target/shader-replace` from that build, including its descriptor-heap and GPU variants. The companion source archive includes the sources and binding declarations for those replacements.

Stage `larp.exe`, larp’s licence as `LARP-LICENSE`, and the matching `shader-replace` folder outside the repository. Do not stage Microsoft, NVIDIA, AMD, or other third-party runtime dependencies for distribution. The launcher installs verified publisher downloads according to the selected settings.

## Build and verify the launcher

On Windows, run the following from the Night Drive checkout. The output must be a new package folder or a folder without a `runtime` subfolder.

```powershell
pwsh -NoProfile -File tools/launcher/larp/Build.ps1 -Output <package-folder> -Runtime <staged-larp-runtime>
```

The script builds `VictoryLauncher.exe` and copies the staged runtime into `runtime`. The old `tools/launcher/Build.ps1` and `package_release.py` target the earlier Victory runtime, not the larp package.

To verify the launcher without starting the game, run `VictoryLauncher.exe --self-test <log-file>`. Use `VictoryLauncher.exe --setup-runtime <profile-home> <log-file>` with a fresh profile folder to check publisher downloads for the selected profile. The package itself is not modified. To verify Play, first prepare the startup shortlist with the exact packaged runtime and the settings and cache that Play will use.

## Distribute the package

Keep the launcher, its matching runtime and applicable licence notices together. Name the release assets `NightDrive-Reloaded-launcher.zip` and `NightDrive-Reloaded-launcher-source.zip`. The companion source archive must contain the exact launcher and runtime source, including the corresponding source for any bundled replacement shaders. Provide the source archive checksum in `SOURCE.txt` and the launcher payload checksums in `SHA256SUMS.txt`.

Include the licence and third-party notices from the locked [`fast-bcpack` dependency](https://crates.io/crates/fast-bcpack) in the launcher archive. The version and source checksum are recorded in `vendor/larp/Cargo.lock`.

Never package game executables, title DLLs, archives or assets, original game shader containers, translated game shader caches, driver pipeline caches, private recipe backups, personal profiles, saves, screenshots, or logs. See the [asset policy](asset-policy.md) for the source repository’s rules.
