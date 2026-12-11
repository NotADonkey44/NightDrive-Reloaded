# larp source

The runtime workspace in `larp/` is based on [larp `v1.3.0`](https://github.com/larpcity/larp/tree/f2d29fea48a920b608c2e750d25ebfe06e0288c2) with [upstream `main`](https://github.com/larpcity/larp/tree/14bd1def88ef495f4ecf000cbee1b0f1259baf42) merged on top, then the unmerged pull requests listed below, then Night Drive's [runtime integration patch](../tools/launcher/larp-preparation.patch.txt) applied last. The upstream revision and patch are recorded separately so updates can be compared against the same upstream baseline.

**Both upstream sides are still needed.** `v1.3.0` and `main` had diverged by thirteen commits one way and sixteen the other at the `v1.3.0` bump, so both were merged rather than one chosen. This bump adds upstream `main` `e9ff69c1`, thirty commits on from the previous pin `b020a17f`, on top of that combined baseline. The `v1.3.1` release-candidate tags are deliberately **not** used: `main` carried 139 commits `v1.3.1-rc.3` lacked, against 32 the other way.

## Current pin

The comparison branch includes larp [`3bd694ac`](https://github.com/larpcity/larp/tree/3bd694ac6c02faa6c41365a827ec89f997c7b80a). Upstream `#5951` replaces the local `#3867` warning; `#3330` splits submission scopes at terminal texture accesses while retaining Night Drive's on-demand depth UAV backing. The production lowering proposed by `#5518` is already present in the baseline through `eba0bf25`; no additional translator change is needed.

## Previous pin: `2447376c`

The cumulative test branch uses larp [`2447376c`](https://github.com/larpcity/larp/tree/2447376c3800e553599b5b6ec4f2ad8c5fa2e3d9), 127 commits beyond the matched A baseline. The vendored tree remains the source of record.

- Upstream provides `#2088` (decode-slot allocation), `#3756` (stack dispatch tables), `#4448` (mip lock release), `#1642` (same-frame pipeline waits) and `#1945` (mapped catalogs).
- `#4764` supplies the CPU-dispatched BCPack decoder and scalar fallback. The earlier local BC1/BC4 packing variant remains on the A baseline; it is not layered over this decoder.
- Night Drive retains the descriptor slab reservation fix, the content-based shader replacement identity, private and portable recipe transfer, and upload heap pre-reservation. Upstream demand allocations retain the new out-of-memory cooldown and retry behavior.

## Previous pin: `e04f8f0a`

The vendored runtime includes larp `main` through [`e04f8f0a`](https://github.com/larpcity/larp/tree/e04f8f0a108ae3a6e666ea76eb5fa9ef39d7bfad), applied to the Night Drive tree previously based on `14bd1def`. The committed vendored tree is the cumulative source; this is not a stock larp build.

- `#716`, `#1025`, `#3899` and `#5664` are included upstream at this pin. Night Drive's additional path-independent shader replacement and pipeline manifest identity remains separate.
- Upstream's aligned scratch spans replace the separate `#4914` chunk-growth port. Night Drive's `#4212` descriptor table slab reserves its full capacity from that allocator before suballocating.
- The BCPack decoder and table file follow the new upstream format. Night Drive's optional SWAR index packing covers the BC1/BC4 packing stages, not the full earlier `#666`/`#1881` implementation.

## Previous pin: `14bd1def`

**`14bd1def`** (`14bd1def88ef495f4ecf000cbee1b0f1259baf42`), thirty commits on from `e9ff69c1`, followed by seven approved pull
requests. Nothing was superseded by the upstream move itself: all 25 carried numbers were
checked against `1847d32a..14bd1def` and none had landed. Two then needed handling:

| Change | Detail |
|---|---|
| **#3753 dropped** | Upstream `#936` (`60cf468e`) rewrote `heapfeed.rs` to do the same job — bridges gaps from title memory, honours `cards_own`, and adds budget caps, OOM handling, order preservation and span clipping ours lacked. Taking upstream's file whole removed our copy, so the README and ledger rows are gone. Proof: `GAP_MOST`/`pad_fillable` absent, `COALESCE_GAP` present nine times. |
| **#5664 upgraded** | Upstream merged it in `7605b88d` at 17:56Z, *after* this pin, so the hand-merge is what ships. Verified present in `crates/larp-gpu/src/draw.rs` (eight `WHOLE_PASS` references). Drop it at the next bump and confirm upstream's copy is the one present. |
| **Seven added** | #4212, #4234, #4241, #4316, #4404, #4914, #5664 — approved upstream, none touching our twelve integration files. |

Correction to the section below: it says nothing was superseded at `e9ff69c1`. That held
for **that** bump. The following `1847d32a` bump brought upstream `#936`, which replaced
our `#3753`, and our copy was dropped rather than merged. Do not restore `#3753`.

## How this tree is reproduced

Three layers, in this order:

1. Upstream `v1.3.0` with upstream `main` (`14bd1def`) merged on top.
2. The unmerged pull requests below, committed over that.
3. Night Drive's integration patch, 12 files, applied last.

Step 1 merges upstream `main` `e9ff69c1` onto the `v1.3.0` baseline `f2d29fea`. Steps 1–2 were done in a scratch clone and the result was committed into `vendor/larp`, so `vendor/larp` itself is the authoritative record of the merge; there is no separately published merge commit to follow.

**The integration patch alone does not reproduce `vendor/larp`.** It carries Night Drive's own integration layer only. The pull-request ports are committed directly into `vendor/larp` and are not in the patch, so comparing "upstream baseline plus patch" against `vendor/larp` will show those ported files as differing. That is expected, not drift. Verify the patch by applying it to the clean merged baseline and checking it applies with no conflict, and verify the ports by the marker checks below.

## Open upstream pull requests carried on top

These larp pull requests are applied that have **not** been merged upstream. They are commits layered over the merged upstream baseline, not part of the integration patch — the patch stays exactly our own changes.

### Landed upstream during this bump

Two carried pull requests were merged by upstream and were dropped from the carry list:

| PR | Landed as | Note |
|---|---|---|
| [#3062](https://github.com/larpcity/larp/pull/3062) | `fa933920` | The manifest identifies D3D12 modules by content, not size and timestamp. Its test now ships upstream; our copy was removed to avoid a duplicate. |
| [#3772](https://github.com/larpcity/larp/pull/3772) | `ee28f114` | Diagnostic switches stay out of the warm manifest identity. `RUNTIME_ONLY` upstream is now 19 entries, the same as ours. |

### Upstream main e9ff69c1 (1.3.1 line, not yet released)

Thirty commits on from `b020a17f`. Four are performance work and the rest are correctness.

| Commit | What it does |
|---|---|
| `b0d219e6` #5499 | Streamed geometry buffers are committed whole in VRAM on cards with 14 GiB or more, instead of streamed in pieces |
| `6ba21c8a` #5497 | Read-only layer root SRVs marked `DATA_STATIC_WHILE_SET_AT_EXECUTE`, so the driver stops re-validating them |
| `0605797f` #5399 | Upload buffer retirement deduplicated and `slots_showing` batched into one registry lock per drain |
| `4f8d3968` #5401 | AMD root signatures put constants first and deny stages a pipeline does not use |

Correctness worth naming: `06f513b8` orders cross-queue ray-tracing writes, `86ae4598` validates `PERFORM_UPDATE`, `7d8c67e1` barriers the destination AS before `rt::copied`, `e221ce2a` reads stream shader bytecode unaligned, `45a1509f` retains DStorage file references across queued reads, and `e9ff69c1` lets typed buffer views reach 4 KiB past their last element.

**Two of these are fixes to code we carry as pull requests.** `f22954ef` #5504 publishes heap pass completion after recording refreshes, and `db1f46be` #5470 retires removed and replaced shadows outside `BUFFERS.write()`. Both were read against our #2774 and #4477 ports before merging; neither supersedes our work.

**The `v1.3.1` release-candidate tags are not a target.** `v1.3.1-rc.3` (`e142346e`) and `main` have diverged hard: `main` carries 139 commits the tag lacks, the tag carries 32 `main` lacks, and `main` is not an ancestor of the tag. Taking the tag would drop 139 commits. `main` was taken instead. Once a stable `v1.3.1` is cut off current `main` it will contain both sides and can be a single clean target.

**Nothing was superseded.** All 25 carried pull request numbers were checked against `b020a17f..e9ff69c1`: none had landed.

#### How this bump was installed, and why

Applied as a **diff over exactly the 43 files upstream changed**, not by copying a merged tree. A file upstream never touched therefore cannot be modified, because it is not in the diff. That is the direct guard against the `b020a17f` bump's failure, where copying a tree silently reverted eleven files holding hand-ported pull requests.

Verified afterwards by taking **every line this tree adds over pristine upstream** and confirming it still exists post-merge: 963 lines across the ten colliding files, zero lost.

One conflict, in `texevents.rs`. Upstream `0605797f` (#5399) replaces `slots_showing` with a batching `slots_showing_batch` and appends a test module at the end of the file, which our #3092 `Early` work had moved. Upstream's production hunks applied; its test module was appended by hand.

#### A bug in our own port that upstream's new tests caught

`#2774`'s `prereserve` made six upload heaps at host start through `create()`, and `create()` counts every heap into the **per-frame** `host objects made` counter. The first logged frame therefore reported `10.2` heaps where it made 10, attributed to `heaps.rs:294`. That counter exists to report what a frame allocates so it can be reduced, so a heap made once before any frame does not belong in it. `crate::made::at` is now skipped for speculative heaps. The ten `host::meter_tests` tests then pass; they had been failing silently in the previous release.

### Approved pull requests added after the merge

These landed after the `e9ff69c1` merge and had to be adapted, because their bases predate the 100 upstream commits.

| PR | Head commit | What it does |
|---|---|---|
| [#3756](https://github.com/larpcity/larp/pull/3756) | `14bcf808` | Keeps the FSR and DittoSR dispatch tables on the stack instead of allocating per dispatch: resource slots, transitions and missing slots are fixed arrays, and `REQUIRED` now includes the output slot. Allocations 3 → 0, CPU 158 → 42 ns in the "all seven transition" case. **Adapted**: the PR calls `resource::host_side`, but upstream replaced it with `host_copy` (the #2420 change its own body mentions), so the call site was changed to `host_copy`. |
| [#3629](https://github.com/larpcity/larp/pull/3629) | `feaad808` | Keeps zlib-only DirectStorage results in the decoded-result store, not just BCPack ones, so a repeated zlib request is a read and a copy instead of another inflate. `dstorage inflate` 76 → 26 ms and `dstorage read` 142 → 75 ms of worker time per frame when driving. **Merged keeping both sides**: upstream added `KEEP_FREE`/`LOOK_EVERY` at the same anchor this adds `MAX_ENTRIES`; both are wanted. |
| [#2458](https://github.com/larpcity/larp/pull/2458) | `326a5f47` | Splits XMA voice decoding across two workers partitioned by slot index, with each worker's own wake flags and a clean fallback to one worker on partial spawn failure. Min fps 12.5 → 15.2 on the author's route. **Merged by hand, not concatenated**: the PR replaces `wake_decoder()` wholesale, so the single-worker function had to be deleted rather than kept alongside. Its doc comment also claimed the GPU helpers run *above* normal, which upstream changed to *below*; upstream's wording was kept and pluralised. |
| [#666](https://github.com/larpcity/larp/pull/666) | `7861e58d` | BCPack SWAR block rebuild and per-thread history rings on top of #1881's lanes, plus a reference implementation and test suite. Merged clean. |

### Performance set (this baseline)

| PR | Head commit | What it does |
|---|---|---|
| [#2774](https://github.com/larpcity/larp/pull/2774) | `29962453` | `LARP_UPLOAD_PRERESERVE`: makes N upload heaps once as the host starts and stops `put_back` releasing one while that would leave fewer than N, so a 128 MiB `CreateHeap` (50–80 ms in the queue) never lands mid-scene. **Hand-ported**: upstream replaced the `BTreeMap`-backed `Free` API it was written against, so `create()` was extracted, `prereserve()`/`install()`/`put_in()` added, and `put_back` gained the floor. Night Drive defaults it to 6 heaps (768 MiB) and logs that it engaged; `LARP_UPLOAD_PRERESERVE=0` restores the old behaviour. |
| [#3092](https://github.com/larpcity/larp/pull/3092) | `852b9063` | Makes each mip handle's host texture ahead of use on one thread instead of the submit thread. Host texture making 15.5 → 2.8 ms thread time; per-texture p99 2.98 → 0.40 ms. |
| [#4448](https://github.com/larpcity/larp/pull/4448) | `4e24501e` | Releases the mip lock before reading upload memory. A 206 ms unsent image read had been overlapping a 238 ms present gap. |
| [#3753](https://github.com/larpcity/larp/pull/3753) | `0e44baa3` | Fills heapfeed staging pad/gaps so small copies coalesce. Fed-heap copies per frame 6057 → 4392. |
| [#1025](https://github.com/larpcity/larp/pull/1025) | `d6310f96` | Replaces the `O(|H|×|F|)` `Held::retain` scan with scoped eviction, zero-allocation `for_each_missing()`, capacity reuse on generation rollover and a single batched `mark_batch` lock. |
| [#1555](https://github.com/larpcity/larp/pull/1555) | `9cf111e0` | TLS cache for large-buffer shadows, a lock-free `by_object` counting filter and an O(1) full-buffer skip in `pieces.rs`. The filter replaces a `Mutex<FastMap>` 686.54 ms → 2.31 ms. |
| [#1209](https://github.com/larpcity/larp/pull/1209) | `0fcc4210` | Avoids duplicate `View` keys in the descriptor index. |
| [#4477](https://github.com/larpcity/larp/pull/4477) | `60f20131` | **Landed upstream** in `25234f61` (2026-12-09T14:02Z), which is inside our pin. Replaces the title fence wait’s spin with a short spin then `WaitOnAddress`. On the author’s card: 1% low 3.94 → 4.83 fps, p99 55.10 → 46.48 ms. Our hand port is superseded by upstream’s implementation and the tree carries exactly one copy — verified by counting `WaitOnAddress` in `crates/larp-gpu/src/fence.rs`, which must be two: the `GetProcAddress` and its doc comment. No longer a carried PR; kept here for history and credited upstream rather than in our README. |
| [#1509](https://github.com/larpcity/larp/pull/1509) | `6bebddbc` | Coalesces contiguous `rawBufferLoad.f32` and folds provably bounded `UMin` clamps, all exact and vendor-agnostic. `UMin` count −40.9%, DXIL bytes −3.4%. **Its `merge()` call sites were adapted** to upstream's newer `(passes, effects)` signature. |
| [#2088](https://github.com/larpcity/larp/pull/2088) | `518fbb88` | Initializes shader decode slots only as control flow reaches them. **This is the one most easily lost by an update.** Its change lives in `crates/larp-shader/src/gfx10/mod.rs` alongside a test that measures decode allocation. Upstream has never touched that file, so a careless overwrite from a merged tree silently reverts it, the test still exists and still runs, and it then fails with `allocation grew with the suffix at target 1` (294952 against 1212456 bytes). If that test fails after an update, this port is the cause and the file must be restored from the previous tree. |
| [#3883](https://github.com/larpcity/larp/pull/3883) | on `main` | Retypes bitcast-only float phis and folds float bitcast selects. Arrived with upstream `main`, not carried separately. |

### Correctness and the earlier performance set (from Preview 13–15)

| PR | Head commit | What it does |
|---|---|---|
| [#716](https://github.com/larpcity/larp/pull/716) | `b1f4a6a5` | Splits the indirect-light gather four ways. The two-way split allowed 131,070 groups, which 4K at Ultra Quality or Native exceeds, leaving stale tiles. `SPLIT = 4`. |
| [#3527](https://github.com/larpcity/larp/pull/3527) | `fc6096ad` | Releases fire and aim when the button-up went to another window, instead of staying held until the next click. |
| [#3867](https://github.com/larpcity/larp/pull/3867) | `b7b2e0a1` | The frame-generation oversize warning names a resolution `LARP_RESOLUTION` accepts, not one it refuses. |
| [#3899](https://github.com/larpcity/larp/pull/3899) | `3c1ce1a8` | Keeps the warm manifest when the path variables change, and logs that the manifest was rebuilt instead of replacing it silently. |
| [#3582](https://github.com/larpcity/larp/pull/3582) | `a5c1d55e` | The object-detail hold read a key renamed to `object_detail_distance` upstream, so it never ran. A test now fails if the key stops existing. |
| [#3362](https://github.com/larpcity/larp/pull/3362) | `fd42489b` | Removes the title's camera turn limit, which starved motion vectors during fast turns and produced doubled silhouettes with frame generation. `LARP_TURN_LIMIT=1` restores it. |
| [#2252](https://github.com/larpcity/larp/pull/2252) | `b0b6e2ba` | Replaces a per-pass full scan over the recording watch set with 1 MiB buckets, plus a `seen_watches` set so a watch touched by two ranges is returned once. `between lists` 15.7 → 2.07 ms. **Re-ported twice**: upstream made `Picks` generic, so the bucketing works over `Picks<T>`. The `seen_watches` clearing and the single-range fast path are both load-bearing — removing either fails `slots_meeting` tests. |
| [#2165](https://github.com/larpcity/larp/pull/2165) | `c8ac3d3e` | Removes a per-draw heap allocation on the rectangle path by reusing the input layout index. |
| [#2420](https://github.com/larpcity/larp/pull/2420) | `f0e3a7b1` | Backs the depth UAV allocation on first use instead of up front, reclaiming 193 MiB. |
| [#3043](https://github.com/larpcity/larp/pull/3043) | `9d7c2f4e` | Removes about 6,000 COM `AddRef`/`Release` pairs and four `GetGPUVirtualAddress()` calls per frame. |
| [#3100](https://github.com/larpcity/larp/pull/3100) | `4a8c9e2d` | Caps idle draw-state retention at 128 instead of 1024. |

## Verifying a bump

After updating, check these before trusting the tree. All are cheap and each has caught a real regression.

1. **Compile with zero warnings.** `cargo build --locked --release -p larp` from `vendor/larp`.
2. **The ports are present by name.** `upload heaps pre-reserved`, `LARP_UPLOAD_PRERESERVE`, `LARP_OPT_FENCE_WAIT`, `input_ranges` in `draw.rs`, `seen_watches.clear` in `draw.rs`, and the decode-slot loop in `gfx10/mod.rs`.
3. **The integration is present by name.** Seven switches (`LARP_NIGHTDRIVE_*`, `LARP_PREWARM_LIST_ONLY`, `LARP_KEEP_WORLD_LOAD`) and eight functions (`background_preparation`, `prewarm_list_only`, `nightdrive_*`, `title_window_styles`, `container_bytes`, `list_bytes`).
4. **The patch applies to the clean merged baseline with no conflict** — not that it reconstructs `vendor/larp`, which it does not and never did.
5. **The shader set.** `target/shader-replace` is compiled from the HLSL sources by `dxc`; a commit that only rewrites the Rust translator changes runtime translation and leaves those 243 files byte-identical. Check `.dxil` files when judging re-warm cost, since `.views` and `.interface` metadata can differ for a newer `dxc` without changing pipeline identity.
6. **The built binary has no local paths** — search for the build machine's user folder and the checkout path.

## A trap worth remembering

Copying a merged upstream tree over `vendor/larp` wholesale **destroys the hand-ported pull requests**, because they exist only in our tree and upstream never touched many of those files. During the `e9ff69c1` bump this silently reverted eight files: `descriptor.rs`, `finals.rs`, `heapfeed.rs`, `mips.rs`, `pieces.rs`, `staging.rs`, `texevents.rs` and `shader/gfx10/mod.rs`, plus three more (`heaps.rs`, `host.rs`, `perf_flags.rs`). The tree still compiled and most tests still passed, so only the marker checks and the `decode_allocations` test caught it.

When installing a merged tree, compare every file against the previous commit and restore any file that upstream did not genuinely change. A file upstream never touched must never differ from its previous committed version.
