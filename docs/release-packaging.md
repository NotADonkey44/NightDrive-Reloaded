# Build and package Night Drive

## Source lineage

Night Drive forked directly from Marvisak’s original VIctory project. Its Windows launcher uses the [larp runtime](https://github.com/larpcity/larp). Earlier Night Drive versions incorporated work from VIctory-NVIDIA, VIctory-SandBar, VIctory-Hydra, and Darner. See the [credits](../README.md#credits) for attribution.

## Build the runtime

The [larp runtime source in this repository](../vendor/larp) is based on [larp `v1.3.0`](https://github.com/larpcity/larp/tree/f2d29fea48a920b608c2e750d25ebfe06e0288c2) with [upstream `main`](https://github.com/larpcity/larp/tree/14bd1def88ef495f4ecf000cbee1b0f1259baf42) merged on top, and a set of unmerged upstream pull requests carried as well, the correctness set from earlier releases plus a performance set ([#1509, #2088, #2774, #3092, #4448, #3753, #1025, #1555, #1209, #716, #2165, #2252, #2420, #3043, #3100, #3362, #3527, #3582, #3867, #3899, #3756, #3629, #2458, #666](../vendor/larp-upstream.md); the merge is recorded in `vendor/larp` itself, which is authoritative). Four have landed upstream since being carried (#3062, #3772, #4477, #5664). #5664 merged after this pin, so the port in the tree is what this release ships. It already includes Night Drive’s [runtime integration patch](../tools/launcher/larp-preparation.patch.txt); do not apply it again. Follow larp’s Windows build requirements and use its Cargo workspace:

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

Keep the launcher, its matching runtime and applicable licence notices together. Name the release assets `VictoryLauncher-NightDrive.zip` and `VictoryLauncher-NightDrive-source.zip`. The companion source archive must contain the exact launcher and runtime source, including the corresponding source for any bundled replacement shaders. Provide the source archive checksum in `SOURCE.txt` and the launcher payload checksums in `SHA256SUMS.txt`.

Never package game executables, title DLLs, archives or assets, original game shader containers, translated game shader caches, driver pipeline caches, private recipe backups, personal profiles, saves, screenshots, or logs. See the [asset policy](asset-policy.md) for the source repository’s rules.
