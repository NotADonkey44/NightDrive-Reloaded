# Releases — which one do I download?

Find [LarpCity releases on GitHub](https://github.com/larpcitybackup/larp/releases) or [the mirror](https://git.larpcity.xyz/larpcity/larp/releases). The window title shows your installed version.

## Channels

Choose the stable release for your system and graphics card. Choose a pre-release only if you want to test it. On Linux, use the Linux build for every card.

## Files in each release

From **v1.4.2**, the same FULL zip works for a first install and an update. Match the end of the filename.

| Filename ends in | Platform |
|---|---|
| `-windows-FULL.zip` | Windows NVIDIA |
| `-windows-amd-FULL.zip` | Windows AMD Radeon |
| `-windows-arc-FULL.zip` | Windows Intel Arc |
| `-linux-FULL.zip` | Linux / Proton |
| `SHA256SUMS.txt` | SHA-256 checksums for the four zips |

For a first install, extract the zip to an empty folder outside the game folder. Open `Larp` and follow the [Windows](setup-and-quickstart.md) or [Linux](linux.md#playing-a-release-package) instructions. The package includes the runtimes and replacement shaders. You supply your own game files.

## Updating without recompiling shaders

- **Launcher** — Close the game. In **Versions**, press **Switch to** for the new version. Use **Repair** to reinstall the current one. If the launcher installed your copy, update through it to keep its version and rollback records current.
- **By hand** — Close the game and launcher. Extract the matching FULL zip into the folder **containing** `Larp`. For `D:\Games\Larp`, choose `D:\Games`. Merge the folders and replace program files. If you renamed your folder, copy the contents of the zip's `Larp` folder into it. Avoid `Larp/Larp`.

Your saves, settings, controls, mods and cache stay in place. The first start creates `options.ini` from `options.example.ini` only if missing. Linux also keeps `linux/launch.ini`. Edit your own files, since updates replace the examples, scripts, DLLs and shipped shaders. Keep your cache even when the release notes say some shaders will rebuild.

**Older downloads** may contain live settings. For a version before v1.4.2, follow that release's instructions instead of unpacking its FULL zip over a working folder.

Since **v1.1.7 (PR #376)**, native Windows pipeline blobs are stored per adapter, driver version, and PIX mode (`cache\pipelines\blobs-windows-v1-<adapter>-<driver>-plain`), so driver updates automatically start a clean cache folder without colliding with older driver blobs. You can also relocate `cache\pipelines` to another drive with `LARP_PIPELINE_CACHE_DIR` or `pipeline_cache_dir` in `settings.ini` (**#512**).

**Release policy (from v1.3.0):** shader changes are no longer held back for "Cache: NONE" / "Cache: FULL" windows. Since v1.3.0 the shader cache key is scoped: each translated program is keyed only by the translator code it actually runs, so an update re-translates only what it changed. Shader PRs merge to `main` as they are ready, and every release's notes say roughly how many programs re-translate and how many pipelines rebuild on the first start. A minor version (`v1.X.0`) is used for changes that touch every pipeline (the root signature, static samplers) or the cache format. Every release still goes out as a pre-release first, is checked with the `larp translate --jobs 8` benchmark (no slowdown), and gets about a day of testing before it is marked Latest.

## Shader/pipeline cache label (in every release's notes)

Every release states, right under its title, what updating from the previous release does to your cache — so you can skip an update if you don't want to recompile:

| Label | Meaning |
|---|---|
| **NONE** | No shader/pipeline recompile. Drop-in `larp.exe` update; cached CPU translations (`cache\shaders\`) and driver PSO blobs (`cache\pipelines\blobs-*`) stay valid, and any warm-manifest rebuild reuses those caches without re-translating DXIL or recompiling driver PSOs. |
| **PARTIAL** | Only affected shaders and/or pipelines invalidate and rebuild (for example, per-hash rule changes, scoped subsystem edits, replacement-shader updates, or localized pipeline/descriptor changes). Unaffected shaders in `cache\shaders\` and unaffected driver PSO blobs in `cache\pipelines\blobs-*` are reused. |
| **FULL** | Core shader-translator/optimizer code, global shader-cache settings (such as descriptor view-heap limits or `shader_cache::build()`), or global pipeline state/root-signature hashing changed, causing cached CPU translations (`cache\shaders\`) and/or all driver PSO blobs (`cache\pipelines\blobs-*`) to miss on first launch. Where translated DXIL bytes do not change, existing driver PSO blobs keyed by DXIL bytes are still reused. Keep your `cache\` folder — it is invalidated automatically, deleting it changes nothing. |

The cache boundary is defined by `crates/larp-shader/src/lib.rs`: `sources()`
feeds the global translator input, while `aux_sources()` is excluded from that
hash. A test-only edit confined to a separate `aux_sources()` file (for
example, `emit/buffer_tests.rs`) is **NONE**. An inline test edit inside a file
listed by `sources()` (for example, an inline `#[cfg(test)]` block in
`emit/lower.rs`) changes the hashed file bytes and is **FULL**, even when
production code is unchanged. The special geometry-source cases for
`emit/rect.rs` and `emit/bary_gs.rs` follow the specific cache classifications
below. This is the canonical cache-effect explanation; `CONTRIBUTING.md`
requires review of any shader-crate edit, not automatic invalidation.

The label is per file when a release ships different builds (e.g. the NVIDIA zip can be **NONE** while the Linux zip in the same release is **FULL**). Maintainers:

- Check `git diff <prev-tag>..<tag> -- crates/larp-shader crates/larp-gpu/src/shader_cache.rs crates/larp-gpu/src/shader_replace.rs crates/larp-gpu/src/pipeline crates/larp-gpu/src/descriptor shaders`:
  - **NONE**: no runtime shader/pipeline code or cache-key inputs changed — including non-translator edits, runtime-only GPU/HLE/input changes, tests, a package version bump (not in the translator key since #3099), or edits strictly inside `larp_shader::aux_sources()` (`emit/buffer_tests.rs`, `emit/host.rs`, `emit/validator.rs`, `emit/partial_wave_tests.rs`, `emit/tail_tests.rs`, `ir/tests.rs`, and `emit/rect.rs` / `emit/bary_gs.rs` when the geometry shader they emit is unchanged).
  - **PARTIAL**: changes are confined to scoped subsystems (`larp_shader::scoped_sources()`), per-hash data tables (`emit/by_hash/*.rs`, `emit/sites/table.rs`), `emit/rect.rs` when `rect_list_gs`'s emitted DXIL changes (invalidating only rectangle-list PSO blobs while `cache\shaders\` stays valid), `shaders/replace/`, `shader_replace.rs`, or localized `pipeline/` / `descriptor/` changes that do not alter `shader_cache::build()` or every pipeline's blob key.
  - **FULL**: core translator/optimizer sources in `larp_shader::sources()`, `crates/larp-gpu/src/shader_cache.rs`, descriptor view-heap limits (`view_heap_limit()` / `view_title_limit()` in `crates/larp-shader/src/emit/shader.rs`, set from `crates/larp-gpu/src/descriptor/host.rs`), or global pipeline root-signature/state hashing affecting all `blobs-*` keys changed.

Re-translating is not the same as rebuilding pipelines: a pipeline is only rebuilt when its translated DXIL or its blob name changes (root signature, static sampler places, a blob-name generation). Compare the release's DXIL with the previous tag's (`larp translate --jobs 1` with `LARP_EMIT_DUMP=<dir>`) and say how many pipelines rebuild; "0" when the DXIL is byte-identical and blob names are unchanged.

## Verifying a download

Compare the entry for your zip in `SHA256SUMS.txt` with `Get-FileHash .\the-file.zip -Algorithm SHA256` in PowerShell or `sha256sum the-file.zip` on Linux.

### Preparing the four downloads (maintainers)

Stage only the four FULL builds with the existing platform filenames, bundled templates and Linux executable permissions. Run `python tools/release/full_only.py STAGED NEW_OUTPUT` with Python 3.11 or later. The command reads the staged FULL zips recursively and writes a new directory. Publish only the four finished zips and `SHA256SUMS.txt` from that directory together. The staging copies still contain live settings paths.

### Release integrity check (maintainers)

Anyone with write access can edit a published mutable release, including replacing its assets. GitHub immutable releases cannot be changed and are skipped. The manifest records every asset SHA-256 for each mutable release in this repository. A changed, added or removed asset on a recorded release fails the check and opens or updates an issue. Assets the API returns no digest for are warning-only.

Keep immutable releases enabled for new releases. If a release is published mutable, a release manager adds its lines to .github/release-checksums.txt in a PR to main. Generate tab-separated rows from this repository with: gh api "repos/larpcitybackup/larp/releases/tags/$TAG" --jq '.tag_name as $t | .assets[] | [$t, .name, .digest] | @tsv'

The manifest is repository-specific: do not copy historical checksums from larpcity/larp into this mirror. A mutable release without recorded lines is reported as unrecorded but does not fail the check. For an intended re-upload, update the corresponding manifest line after verification.
