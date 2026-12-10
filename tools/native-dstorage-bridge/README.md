# Windows DirectStorage staging reader

> **Earlier Victory runtime:** The larp-based Night Drive launcher uses larp’s storage implementation and does not use this bridge.

Select the reader with `VICTORY_DSTORAGE_IO=windows`. The runner uses `handles` when no mode is specified. Native reads are restricted to Rust-owned `Vec` staging for compressed file sources. Native file and runtime initialization is lazy: raw-only files never open or initialize the native bridge. Raw or page-mapped guest destinations always use the original Win32 path and its guarded-memory retry behavior. Existing zlib/BCPack decoding and guest-copy logic remain in place.

For manual setup, put all three x64 DLLs next to the **runner executable**, not merely the launcher: the locally compiled `victory-dstorage-bridge.dll`, plus Microsoft's signed `dstorage.dll` and `dstoragecore.dll` from the official DirectStorage SDK 1.4.0. The bridge finds the original file's final path and checks volume and file ID after reopening. A missing bridge/runtime or completed native error falls back to Win32. The bridge's dependencies in this build are `DSTORAGE.dll` and Windows `KERNEL32.dll`.

Build with Visual Studio x64 developer tools and DirectStorage SDK 1.4.0:

```
cl /std:c++17 /EHsc /LD bridge.cpp /I <sdk>\native\include /link /LIBPATH:<sdk>\native\lib\x64 dstorage.lib /OUT:victory-dstorage-bridge.dll
cargo test --offline -j 1 -p victory-hle --lib --no-run
```

Selectively run the ignored `native_dispatch_reads_and_falls_back_on_end_of_file`, `native_dispatch_concurrent_reads_match`, and `native_only_reads_owned_compressed_source` tests with the genuine bridge and official runtime beside the test executable. Run `native_dispatch_falls_back_after_simulated_stall` in a separate process and directory containing a bridge compiled **only for the test** with `/DVICTORY_DS_TEST_STALL /DVICTORY_DS_TIMEOUT_MS=100`; never ship that test build. The guest guard test is `a_read_into_memory_guarded_for_a_moment_is_tried_again`.

At normal info level, the runtime logs successful initialization, the first successful native read, and cumulative native attempt/success/fallback and guest-Win32 counts at most approximately once per minute while storage jobs complete. Completion snapshots report native success and fallback counts at specific completed-attempt totals. See [snapshot diagnostics](SNAPSHOT_DIAGNOSTICS.md). Requests larger than 16 MiB go straight to Win32.

A native request writes to bridge-owned memory, copying to the owned Rust staging Vec only after successful completion. A status wait over five seconds disables new native opens and reads, quarantining the pending queue, file reference and staging until process exit so fallback cannot cause use-after-free. By default at most four native reads are admitted concurrently. `VICTORY_DSTORAGE_NATIVE_SLOTS` optionally accepts 1–16, and `VICTORY_DSTORAGE_NATIVE_WAIT_MS` accepts 0–20; invalid values revert to 4 and 0 respectively. Across all native requests, staging is capped at 64 MiB, with a 16 MiB maximum per request; excess/larger requests fall back to Win32. Queue/runtime overhead and caller-owned buffers are additional. The bridge waits on a queue completion event. It copies staged bytes only after status confirms a successful read. The deadline starts after submission: factory initialization, OpenFile, Submit or a broken runtime can still block. An affected file handle and pending resources remain held until exit.

## Saturation versus failures

`ERROR_BUSY` means the native concurrency slots are full and causes an ordinary Win32 fallback; its first occurrence is informational and does not suppress later error messages. The cumulative counters separate busy, timeout, abort, other errors and all fallbacks. Timeout, abort and other native errors each have an independent first-occurrence warning. E_ABORT can represent either a runtime cancellation or native shutdown after a timeout and is reported as ambiguous rather than assuming the cause.

The ignored `native_busy_does_not_hide_later_failures` test requires a test-only bridge compiled with `/DVICTORY_DS_TEST_BUSY_THEN_FAILURES`, in a separate directory. Its fake busy, error, timeout and abort sequence verifies matching Win32 fallback bytes, separate counters, and actual INFO/WARN log output in one fresh process. Never ship the injected bridge.

## Batched file reads

`VICTORY_DSTORAGE_IO=windows-batch` selects the grouped entry point on compatible
bridges; the default `handles` and original single-read `windows` mode are
unchanged. Only owned compressed-file source reads are eligible. The existing
scheduler still admits and accounts for every job. Calls that are already
waiting at the native boundary can share a submission with others of the same
priority; there is no batching timer. Each decode, guest-page publication,
status, and fence completes through the original per-request path. On a native
error, only the affected reads fall back. The native destination stays owned by
the bridge through completion or quarantine, so fallback never races a pending
native write into a Rust output. No zlib/BCPack GPU decoding or direct texture
destinations are implemented by this mode.

Run `batch_harness.py` from an x64 Python executable located **beside** the
bridge and runtime DLLs. It checks multiple files, EOF isolation, queue reuse,
and concurrent byte parity with fewer native submissions than reads. Batch
counts are also included in the native completion snapshots (`native_grouped_submissions`
and `native_grouped_requests`). They measure completed native batch envelopes,
not frame time or usable texture latency.

## Completed-buffer ownership

`victory_ds_read_lease`, `victory_ds_read_grouped_lease` and
`victory_ds_lease_release` let a decoder read the buffer DirectStorage filled
without the bridge copying it first. `victory_ds_read_grouped_lease` is the
grouped form the decode path uses when `VICTORY_DSTORAGE_IO=windows-batch`, so a
decode still shares its submission with the other admitted requests of its
priority.

The bridge allocates the staging, submits, waits, verifies each status, and then
hands that same allocation to the caller instead of `memcpy`ing it out. The
caller must call `victory_ds_lease_release` once it has finished decoding, which
returns the bytes to the staging budget and frees the allocation. The Rust
`native_dstorage::Lease` does this in `Drop`.

Accounting is deliberately split. The concurrency slot is released when the call
returns, but the **byte charge follows the allocation** and stays against the
64 MiB staging budget for as long as the lease is live. So a leased buffer
counts as live backing exactly as a staging buffer does, and a group of leases
cannot exceed the budget.

Failure behaves exactly as the copying path does. A timeout, a failed wait, or
an unverified status hands back no lease, leaves the caller's memory untouched,
disables the bridge, and moves the queue, file reference and staging into the
leaked quarantine. On a per-request `E_PENDING`/error HRESULT the caller falls
back to Win32 and no lease exists, so a fallback can never race a pending native
write.

A lane will not splice a copying caller and a leasing caller into one batch: the
collection loop stops at the first ticket whose mode differs, and the skipped
tickets keep their place for the next submission. Neither shape can be handed
the other's result.

A bridge that predates these three exports reports no lease capability, and the
decoder keeps the original copying path. The exports are looked up all three or
none, so a partially built DLL cannot strand staging. The one-read
`victory_ds_read` and `victory_ds_read_batch` entry points are unchanged.

Run `lease_fixture.exe` (C++, no SDK needed to build) or build
`lease_harness.rs` against the real `native_dstorage.rs` beside this bridge and
the runtime. Both check byte parity against `ReadFile`, zero payload copies
using the `victory_ds_test_copied_bytes` / `victory_ds_test_leased_bytes`
counters, and a clean failure. Those counters exist only in a bridge built with
`/DVICTORY_DS_TEST_OBSERVE`; compress the lease timeout check the same way:

```
cl /std:c++17 /EHsc /LD /DVICTORY_DS_TEST_OBSERVE /DVICTORY_DS_TEST_STALL \
   /DVICTORY_DS_TIMEOUT_MS=100 bridge.cpp /I <sdk>\native\include \
   /link /LIBPATH:<sdk>\native\lib\x64 dstorage.lib /OUT:victory-dstorage-bridge.dll
```

Never ship a `/DVICTORY_DS_TEST_*` build. See `build.local/owned-decode/validation.md`
in the local worktree for the results recorded from this change.
