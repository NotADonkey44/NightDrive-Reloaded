# Vendored larp runtime

Night Drive uses larp [`989b83495`](https://git.larpcity.xyz/larpcity/larp/src/commit/989b834956470a50ac24864e9414e63c8f294b34) with local integration and carried patches. The committed `vendor/larp` tree is the corresponding source; the [reconstruction recipe](../tools/launcher/larp-reconstruction/recipe.json) records the pinned upstream tree, separately applied changes, and the cumulative layer with the remaining ports and Night Drive integration.

## Changes at this pin

This pin includes the earlier XMA input-order and decoder-wake repairs, plus dedicated Opus-decoding and reverb-processing worker pools. It also brings ray-tracing overlap-scan optimizations, texture-barrier and depth-copy corrections, updated memory retirement and compilation admission, shader fixes, and XeSS support. Night Drive continues to use its own WPF launcher, preset selection, mod manager, and player-facing settings.

Night Drive distinguishes explicitly identified audio feeders from inferred clock threads. Inferred clocks require sustained low per-thread CPU use, exclude known main/job/worker threads, and are reassessed at Sleep boundaries. Successful PCM/Opus output can also identify a feeder, without requiring XMA reads; known main and general-purpose worker threads remain excluded. Processing summaries distinguish command duration, gaps between commands, errors and empty output (which can be legitimate chunk buffering), not Windows endpoint underruns. Withdrawing inference never removes an explicit feeder's registration. Windows task revocation is performed by the registered thread; a thread that stops calling Sleep is reassessed when it returns. Passive decoder, mixer and late-wake reports require `LARP_AUDIO_DIAGNOSTICS=1`; disabling those reports does not disable audio feeder recognition or playback improvements.

Night Drive retains its pipeline preparation and early-queue paths, descriptor slabs and memoization, and texture-preparation count and configurable byte budgets. Larp now supplies asynchronous texture residency (`af6a6c38b`, with per-request fences and view waits) and second-chance protection for re-requested textures (`96925a5e9`). The corresponding Night Drive profile keys are compatibility aliases to those implementations; an explicit larp setting takes precedence. The old asynchronous-residency alias remains native-Windows-only. The graphics and compute submission wrappers share larp’s residency ordering rather than inserting duplicate waits. Night Drive’s compiler retirement still limits the default in-play pool to two workers, while retaining larp’s current hardware-specific safety limits.

The `#6604` UAV-only zero-fill back-out remains: those pooled textures are initialized by copies without adding render-target flags. Upstream's `LARP_LEAN_POOL_VOLUMES` flag only changes the clear-based allocation route, so it has no effect on that backed-out route in Night Drive. The input prompt hook uses a full-region fingerprint check rather than storing its long expected byte sequence; its displaced-hook bytes and validation scope are unchanged.

## Carried separately

The [credits table](../README.md#upstream-pull-requests-carried-by-night-drive) lists the carried patches and their authors: `#1209`, `#1555`, `#2165`, `#2774`, `#3043`, `#3092`, `#3527`, `#3582`, `#4212`, `#4234`, `#4241`, `#6086`, `#6390`, `#6472`, `#5631`.

LarpCity forge `#5631` (originally GitHub `#5498` by vezlin1) is carried from head `c4778cccdfb99db6aad15c0208e6d0395742bf56`.

The recorder-owned draw state and scratch cursor from larp `#196` and the bind-buffer recycling from `#217` are shared with Night Drive's descriptor slabs, packed-shift memo, and batched resource holds. Upload pre-reservation remains separate from upstream's optional demand-triggered heap preparation (`#220`). The mip-ahead worker pool observes upstream's commit-pressure checks (`#258`) as well as Night Drive's count and byte limits. The two XMA workers use upstream's thread-denormal setting.

## Additional carried changes

- [LarpCity #6357](https://git.larpcity.xyz/larpcity/larp/issues/6357): now supplied by larp’s asynchronous residency implementation. Night Drive’s earlier port was adapted from [AMER's async residency](https://github.com/MorizBrasco/amer/blob/ba2798174330159677355362f2ca96ac16aa736a/crates/larp-gpu/src/async_residency.rs) and [iPixzl's original change](https://github.com/iPixzl/larp/commit/a0267cf).

- [LarpCity #6356](https://git.larpcity.xyz/larpcity/larp/issues/6356): pipeline admission under low commit headroom, adapted from [AMER `0bb8a92`](https://github.com/MorizBrasco/amer/commit/0bb8a92f1d593a83cd79d1cb9243d357c0495103). Uses larp's existing pressure signal and preserves the in-play worker limit.
- [LarpCity #6358](https://git.larpcity.xyz/larpcity/larp/issues/6358): now supplied by larp’s second-chance texture protection. Night Drive’s earlier bounded eviction preference was adapted from [AMER's `keptagain`](https://github.com/MorizBrasco/amer/blob/ba2798174330159677355362f2ca96ac16aa736a/crates/larp-gpu/src/keptagain.rs), derived from larp-dilih #61. The test setting does not change memory ceilings.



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
| `#2458` | Supplied by upstream [#395](https://git.larpcity.xyz/larpcity/larp/pull/395) (`a5bb04c9`), which credits larping-clanker: the two XMA decoder workers, per-slot partitions, wake protocol and tests are upstream's now. |
| LarpCity `#6355` | Supplied by upstream [#469](https://git.larpcity.xyz/larpcity/larp/pull/469) (`ef87ad57`), whose `ReadPool` bounds and zero-fills reused buffers and releases them under commit pressure. Night Drive keeps its own `LARP_NIGHTDRIVE_MIPS_READ_POOL` switch only to turn the pool off for A/B or back-out; unset reads as on. |
| `#6315` | The proposal by [AidenCB](https://github.com/AidenCB) is covered by upstream's bounded background writer (`92a9e40`, `1304d86`), including dropped-write reporting and cache-entry integrity checks. |
| `#6604` | Upstream supplies optimized clear values and the per-mip clear path (`#154`) for existing render targets. Night Drive retains copy-based zero-fill for UAV-only pooled textures and does not add render-target flags to them. |
| `#5404` | Supplied by upstream [#404](https://git.larpcity.xyz/larpcity/larp/pull/404) (`afdc891cc`), split out of the same patch by the same author: a copy's buffer is placed in a reused 128 MiB card heap, committed only when it does not fit. Night Drive carries no local copy of it now. |
| `#2420` | Supplied by upstream [#721](https://git.larpcity.xyz/larpcity/larp/pull/721) (`f2baaff60`) as `LARP_LAZY_DEPTH_TWIN`. Night Drive keeps the switch **on by default**, the behaviour carried #2420 gave, since the twin has been deferred here since the port. |
| `#3362` | Supplied by upstream [#800](https://git.larpcity.xyz/larpcity/larp/pull/800) (`98cf5b3f1`), the same SAS CNF port. Upstream flips the default to *keep* the title's limit unless `LARP_TURN_LIMIT=0`; Night Drive keeps it lifted unless an on word asks, so players see no silent change. |
| `#3629` | Supplied by upstream [#1025](https://git.larpcity.xyz/larpcity/larp/pull/1025) (`c8a6e9985`) as `LARP_DSTORAGE_CACHE_ZLIB`, off by default and bounding the index at `MAX_ENTRIES`. Night Drive carries no local copy of the caching. |
| `#3100` | Replaced by upstream [#418](https://git.larpcity.xyz/larpcity/larp/pull/418) (`fa80397a2`), which bounds retained draw-state memory by payload bytes (`SPARE_STATES_PAYLOAD_BYTES_MOST`) rather than the 128-state count Night Drive carried. |
| `#4241` | Upstream [#726](https://git.larpcity.xyz/larpcity/larp/pull/726) (`1a991a0b3`) supplies staged-SRV deduplication (`SrvUse::record`). Night Drive's `HostList::uses_shader_read_batch` batching is still in the tree beside it and should be reconciled with upstream's next. |

Upstream `#3330` splits submissions at terminal texture accesses; Night Drive retains its on-demand depth UAV backing. Upload-heap pre-reservation preserves upstream's retry behavior. The launcher keeps recipe import and export independent of the preparation scope.

The warm manifest fingerprints shader and pipeline sources and build configuration while remaining independent of cache and replacement folder locations. Rectangle expansion keeps precomputed input ranges and uses upstream's release-safe deferred reads. The descriptor index keeps one canonical copy of each view and uses upstream's second-chance eviction for ownerless views.

The `v1.3.1` tag was reviewed separately. Its HDR warning and CPU recommendation patches are already present; its FOV controls, recommendations, residency priority, session diagnostics, shader-worker deduplication, and frame-generation warning are supplied by `main` in corresponding or newer forms. No separate release-branch patches were applied.
