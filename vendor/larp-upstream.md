# Vendored larp runtime

Night Drive uses larp [`45e647c0`](https://git.larpcity.xyz/larpcity/larp/src/commit/45e647c04d8e3b5189309cc3b8ce9d0af6e5355e) with local integration and carried patches. The committed `vendor/larp` tree is the corresponding source; the [reconstruction recipe](../tools/launcher/larp-reconstruction/recipe.json) records the pinned upstream tree, the separately applied PRs, and the cumulative layer with the remaining ports and Night Drive integration.

## Carried separately

The [credits table](../README.md#upstream-pull-requests-carried-by-night-drive) lists the carried patches and their authors: `#1209`, `#1555`, `#2165`, `#2252`, `#2420`, `#2458`, `#2774`, `#3043`, `#3092`, `#3100`, `#3362`, `#3527`, `#3582`, `#3629`, `#4212`, `#4234`, `#4241`, `#5404`, `#6086`, `#6390`, `#6472`, `#5631`.

LarpCity forge `#5631` (originally GitHub `#5498` by vezlin1) is carried from head `c4778cccdfb99db6aad15c0208e6d0395742bf56`.


## Supplied by upstream or replaced

| Work | Disposition at this pin |
| --- | --- |
| `#716`, `#1025`, `#3062`, `#3772`, `#3899`, `#4477`, `#5664` | Supplied by larp. Night Drive retains its additional path-independent shader replacement and pipeline manifest identity. |
| `#6458`, `#6555`, `#6482` | Supplied upstream with this pin (`41ad499`, `fad4e5d`, `485281a`). Night Drive carries no local copy of them. |
| `#4404` | Supplied by upstream `4321006b`. Our `MipsStep`/`emit_mips_waves` rewrite, the linear-scan threshold and the wave batching are upstream’s now; Night Drive carries no local copy of it. Upstream also added an empty-steps guard and its own tests. |
| `#2088`, `#3756`, `#4448` | Supplied by `59c31ead`, `d5d83e63`, and `13d9b4f1`, respectively. |
| `#3867` | Superseded by upstream `#5951`. |
| `#3753` | Replaced by upstream `#936` (`60cf468e`). |
| `#4914` | Replaced by upstream's aligned scratch allocator. Night Drive still reserves complete descriptor slabs before subdividing them. |
| `#666` and `#1881` | Earlier BCPack variants are not shipped. Upstream `#3784` replaces the `#4764` decoder with `fast-bcpack`; the earlier backend-specific tests no longer apply. |
| `#5518` | The missing-page-only modulo is already present through `eba0bf25`. |
| `#4316` | Supplied by upstream `f2cb0c1d`, with the nested-block byte-layout regression test. |
| `#1509` | Upstream provides raw-load coalescing and bounded UMin folding. The previous pin retained only a local description of the optimizer flags; the current pin uses upstream's flag assignments. |
| `#6457`, `#6797` | Upstream's mip worker pool replaces the original single worker. Night Drive retains #3092's reservation for up to 256 textures and 64 MiB of work queued or being prepared. |
| `#6852` | Supplied by LarpCity [#100](https://git.larpcity.xyz/larpcity/larp/pulls/100), with updated card-budget sampling and commit-pressure trimming. The mip worker queue budget remains separate. |
| `#6604` | Included in the upstream pin at `d0457dd`, but reverted locally to retain the copy-based zero-fill for pooled UAV textures. |

Upstream `#3330` splits submissions at terminal texture accesses; Night Drive retains its on-demand depth UAV backing. Upload-heap pre-reservation preserves upstream's retry behavior. The launcher keeps recipe import and export independent of the preparation scope.

The warm manifest fingerprints shader and pipeline sources and build configuration while remaining independent of cache and replacement folder locations. Rectangle expansion keeps precomputed input ranges and uses upstream's release-safe deferred reads. The descriptor index keeps one canonical copy of each view and uses upstream's second-chance eviction for ownerless views.

The `v1.3.1` tag was reviewed separately. Its HDR warning and CPU recommendation patches are already present; its FOV controls, recommendations, residency priority, session diagnostics, shader-worker deduplication, and frame-generation warning are supplied by `main` in corresponding or newer forms. No separate release-branch patches were applied.
