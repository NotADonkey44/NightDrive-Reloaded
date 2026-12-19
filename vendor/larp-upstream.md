# Vendored larp runtime

Night Drive uses larp [`6213361c`](https://git.larpcity.xyz/larpcity/larp/src/commit/6213361c57eae132ef876c73580fd073169d2e6c) with local integration and carried patches. The committed `vendor/larp` tree is the corresponding source; the [reconstruction recipe](../tools/launcher/larp-reconstruction/recipe.json) records the pinned upstream tree, separately applied changes, and the cumulative layer with the remaining ports and Night Drive integration.

## Carried separately

The [credits table](../README.md#upstream-pull-requests-carried-by-night-drive) lists the carried patches and their authors: `#1209`, `#1555`, `#2165`, `#2420`, `#2458`, `#2774`, `#3043`, `#3092`, `#3100`, `#3362`, `#3527`, `#3582`, `#3629`, `#4212`, `#4234`, `#4241`, `#5404`, `#6086`, `#6390`, `#6472`, `#5631`.

LarpCity forge `#5631` (originally GitHub `#5498` by vezlin1) is carried from head `c4778cccdfb99db6aad15c0208e6d0395742bf56`.

The recorder-owned draw state and scratch cursor from larp `#196` and the bind-buffer recycling from `#217` are shared with Night Drive's descriptor slabs, packed-shift memo, and batched resource holds. Upload pre-reservation remains separate from upstream's optional demand-triggered heap preparation (`#220`). The mip-ahead worker pool observes upstream's commit-pressure checks (`#258`) as well as Night Drive's count and byte limits. The two XMA workers use upstream's thread-denormal setting.

## Additional carried changes

- [LarpCity #6357](https://git.larpcity.xyz/larpcity/larp/issues/6357): opt-in asynchronous residency for committed read-only textures on native Windows. Adapted from [AMER's async residency](https://github.com/MorizBrasco/amer/blob/ba2798174330159677355362f2ca96ac16aa736a/crates/larp-gpu/src/async_residency.rs) and [iPixzl's original change](https://github.com/iPixzl/larp/commit/a0267cf).

- [LarpCity #6356](https://git.larpcity.xyz/larpcity/larp/issues/6356): pipeline admission under low commit headroom, adapted from [AMER `0bb8a92`](https://github.com/MorizBrasco/amer/commit/0bb8a92f1d593a83cd79d1cb9243d357c0495103). Uses larp's existing pressure signal and preserves the in-play worker limit.
- [LarpCity #6355](https://git.larpcity.xyz/larpcity/larp/issues/6355): streamed read-buffer reuse, adapted from [AMER `83f6d1d`](https://github.com/MorizBrasco/amer/commit/83f6d1d5d3c3d1e81c41c523462b7e2f4f99bd02), which credits VODKA. The test setting preserves zero initialization and releases idle buffers under pressure.
- [LarpCity #6358](https://git.larpcity.xyz/larpcity/larp/issues/6358): bounded eviction preference for re-requested textures, adapted from [AMER's `keptagain`](https://github.com/MorizBrasco/amer/blob/ba2798174330159677355362f2ca96ac16aa736a/crates/larp-gpu/src/keptagain.rs), derived from larp-dilih #61. The test setting does not change memory ceilings.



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
| `#2252` | Replaced by the upstream range watch index (`a89c914`). |
| `#6315` | The proposal by [AidenCB](https://github.com/AidenCB) is covered by upstream's bounded background writer (`92a9e40`, `1304d86`), including dropped-write reporting and cache-entry integrity checks. |
| `#6604` | Upstream supplies optimized clear values and the per-mip clear path (`#154`) for existing render targets. Night Drive retains copy-based zero-fill for UAV-only pooled textures and does not add render-target flags to them. |

Upstream `#3330` splits submissions at terminal texture accesses; Night Drive retains its on-demand depth UAV backing. Upload-heap pre-reservation preserves upstream's retry behavior. The launcher keeps recipe import and export independent of the preparation scope.

The warm manifest fingerprints shader and pipeline sources and build configuration while remaining independent of cache and replacement folder locations. Rectangle expansion keeps precomputed input ranges and uses upstream's release-safe deferred reads. The descriptor index keeps one canonical copy of each view and uses upstream's second-chance eviction for ownerless views.

The `v1.3.1` tag was reviewed separately. Its HDR warning and CPU recommendation patches are already present; its FOV controls, recommendations, residency priority, session diagnostics, shader-worker deduplication, and frame-generation warning are supplied by `main` in corresponding or newer forms. No separate release-branch patches were applied.
