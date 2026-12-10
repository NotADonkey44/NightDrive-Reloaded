// Optional native Windows DirectStorage bridge. It only reads into CPU memory.
// The caller owns input handles and buffers until each synchronous call returns.
#include <windows.h>
#include <dstorage.h>
#include <wrl/client.h>
#include <memory>
#include <vector>
#include <new>
#include <atomic>
#include <cstring>
#include <array>
#include <condition_variable>
#include <mutex>
using Microsoft::WRL::ComPtr;

struct FileContext { ComPtr<IDStorageFile> file; };
struct ThreadQueue {
    ComPtr<IDStorageQueue1> queue;
    ComPtr<IDStorageStatusArray> status;
    HANDLE completion = nullptr;

    ~ThreadQueue() {
        if (completion) CloseHandle(completion);
    }
};
static ComPtr<IDStorageFactory> factory() { static ComPtr<IDStorageFactory> singleton = [](){ ComPtr<IDStorageFactory> f; if (FAILED(DStorageGetFactory(IID_PPV_ARGS(&f)))) f.Reset(); return f; }(); return singleton; }
static thread_local std::array<std::unique_ptr<ThreadQueue>, 3> queues;
static std::atomic<bool> native_disabled{false};
static std::atomic<unsigned> active_reads{0};
static std::atomic<unsigned long long> active_bytes{0};
static constexpr unsigned MAX_BATCH = 16;
static_assert(2 * MAX_BATCH + 1 <= DSTORAGE_MIN_QUEUE_CAPACITY);
static constexpr unsigned MAX_REQUEST_BYTES = 16u * 1024u * 1024u;
static constexpr unsigned long long MAX_STAGING_BYTES = 64ull * 1024ull * 1024ull;
#ifdef VICTORY_DS_TEST_OBSERVE
static std::atomic<unsigned long long> peak_bytes{0};
static std::atomic<unsigned> peak_slots{0};
#endif
// Payload bytes the bridge copied out of staging, and payload bytes it handed
// over in place. A grouped decode that copied nothing shows up here as
// `copied` staying put while `leased` grows by the request size. Always counted,
// so the counter is right whichever entry point ran; only exported by a build
// with VICTORY_DS_TEST_OBSERVE.
static std::atomic<unsigned long long> copied_bytes{0};
static std::atomic<unsigned long long> leased_bytes{0};
#ifdef VICTORY_DS_TEST_OBSERVE
template<class T> static void mark_peak(std::atomic<T>& peak, T value) {
    auto old = peak.load(std::memory_order_relaxed);
    while (old < value && !peak.compare_exchange_weak(old, value, std::memory_order_relaxed)) {}
}
#endif
// Values are process-wide, initialized once. Invalid/out-of-range values use
// the old defaults. The aggregate budget remains fixed for every slot count.
static unsigned env_unsigned(const wchar_t* name, unsigned fallback, unsigned low, unsigned high) {
    wchar_t value[24]{};
    const DWORD n = GetEnvironmentVariableW(name, value, 24);
    if (!n || n >= 24) return fallback;
    unsigned number = 0;
    for (DWORD i = 0; i < n; ++i) {
        if (value[i] < L'0' || value[i] > L'9') return fallback;
        const unsigned digit = unsigned(value[i] - L'0');
        if (number > (high - digit) / 10u) return fallback;
        number = number * 10u + digit;
    }
    return number >= low && number <= high ? number : fallback;
}
static unsigned slot_limit() { static const unsigned value = env_unsigned(L"VICTORY_DSTORAGE_NATIVE_SLOTS", 4, 1, 16); return value; }
static unsigned slot_wait_ms() { static const unsigned value = env_unsigned(L"VICTORY_DSTORAGE_NATIVE_WAIT_MS", 0, 0, 20); return value; }
// Optional runtime diagnostic ABI. Old callers can ignore this export.
extern "C" __declspec(dllexport) void __stdcall victory_ds_get_limits(UINT32* slots, UINT32* wait_ms, UINT64* staging_bytes) noexcept {
    if (slots) *slots = slot_limit();
    if (wait_ms) *wait_ms = slot_wait_ms();
    if (staging_bytes) *staging_bytes = MAX_STAGING_BYTES;
}
#ifdef VICTORY_DS_TEST_OBSERVE
extern "C" __declspec(dllexport) unsigned __stdcall victory_ds_test_slot_limit() { return slot_limit(); }
extern "C" __declspec(dllexport) unsigned __stdcall victory_ds_test_wait_ms() { return slot_wait_ms(); }
extern "C" __declspec(dllexport) unsigned __stdcall victory_ds_test_peak_slots() { return peak_slots.load(); }
extern "C" __declspec(dllexport) unsigned long long __stdcall victory_ds_test_peak_bytes() { return peak_bytes.load(); }
extern "C" __declspec(dllexport) unsigned long long __stdcall victory_ds_test_copied_bytes() { return copied_bytes.load(); }
extern "C" __declspec(dllexport) unsigned long long __stdcall victory_ds_test_leased_bytes() { return leased_bytes.load(); }
#endif
// The concurrency slot and the byte charge are separate on purpose. A call
// that completes normally gives its slot back at once but may keep its bytes
// charged: a completed-buffer lease stays bridge-owned, and account for, until
// the decoder in the caller has finished reading it.
static bool acquire_slot() {
    unsigned slots = active_reads.load(std::memory_order_relaxed);
    do { if (slots >= slot_limit()) return false; }
    while (!active_reads.compare_exchange_weak(slots, slots + 1, std::memory_order_acq_rel));
#ifdef VICTORY_DS_TEST_OBSERVE
    mark_peak(peak_slots, active_reads.load(std::memory_order_relaxed));
#endif
    return true;
}
static void release_slot() { active_reads.fetch_sub(1, std::memory_order_release); }
static bool charge_bytes(unsigned size) {
    auto bytes = active_bytes.load(std::memory_order_relaxed);
    do { if (bytes > MAX_STAGING_BYTES - size) return false; }
    while (!active_bytes.compare_exchange_weak(bytes, bytes + size, std::memory_order_acq_rel));
#ifdef VICTORY_DS_TEST_OBSERVE
    mark_peak(peak_bytes, bytes + size);
#endif
    return true;
}
static void uncharge_bytes(unsigned size) { active_bytes.fetch_sub(size, std::memory_order_release); }
// Gives the call's concurrency slot back however the call ends.
struct SlotGuard { ~SlotGuard() { release_slot(); } };
// Holds a byte charge until it is let go here, or handed to a lease that will.
struct ChargeGuard {
    unsigned size;
    bool held = true;
    ~ChargeGuard() { if (held) uncharge_bytes(size); }
    void let_go() { held = false; }
};
static ThreadQueue* thread_queue(unsigned priority_class) {
    auto& existing = queues[priority_class];
    if (existing) return existing.get();
    auto f=factory(); if (!f) return nullptr;
    auto q=std::make_unique<ThreadQueue>();
    DSTORAGE_QUEUE_DESC desc{}; desc.SourceType=DSTORAGE_REQUEST_SOURCE_FILE;
    desc.Capacity=DSTORAGE_MIN_QUEUE_CAPACITY; desc.Priority=static_cast<DSTORAGE_PRIORITY>(int(priority_class) - 1);
    desc.Name="victory-native-read";
    if (FAILED(f->CreateQueue(&desc,IID_PPV_ARGS(&q->queue)))) return nullptr;
    if (FAILED(f->CreateStatusArray(MAX_BATCH,"victory-native-status",IID_PPV_ARGS(&q->status)))) return nullptr;
    q->completion = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!q->completion) return nullptr;

    existing=std::move(q); return existing.get();
}
static bool same_file(const BY_HANDLE_FILE_INFORMATION& a, const BY_HANDLE_FILE_INFORMATION& b) {
    return a.dwVolumeSerialNumber==b.dwVolumeSerialNumber && a.nFileIndexHigh==b.nFileIndexHigh && a.nFileIndexLow==b.nFileIndexLow;
}
// Open by the actual existing handle's final path, and fail closed if it was
// replaced/renamed while reopened. Rust retains the original handle for fallback.
extern "C" __declspec(dllexport) HRESULT __stdcall victory_ds_open(HANDLE handle, void** result) noexcept {
 try {
    if (!result || !handle || handle==INVALID_HANDLE_VALUE) return E_INVALIDARG;
    *result=nullptr;
    if (native_disabled.load(std::memory_order_acquire)) return E_ABORT;
    BY_HANDLE_FILE_INFORMATION original{}; if(!GetFileInformationByHandle(handle,&original)) return HRESULT_FROM_WIN32(GetLastError());
    auto chars=GetFinalPathNameByHandleW(handle,nullptr,0,FILE_NAME_NORMALIZED);
    if(!chars || chars>32767) return E_FAIL;
    std::vector<wchar_t> path(chars+1);
    auto got=GetFinalPathNameByHandleW(handle,path.data(),static_cast<DWORD>(path.size()),FILE_NAME_NORMALIZED);
    if(!got || got>=path.size()) return E_FAIL;
    auto f=factory(); if(!f) return E_FAIL;
    auto ctx=std::make_unique<FileContext>();
    auto hr=f->OpenFile(path.data(),IID_PPV_ARGS(&ctx->file)); if(FAILED(hr)) return hr;
    BY_HANDLE_FILE_INFORMATION reopened{}; hr=ctx->file->GetFileInformation(&reopened);
    if(FAILED(hr) || !same_file(original,reopened)) return E_FAIL;
    *result=ctx.release(); return S_OK;
 } catch (...) { return E_OUTOFMEMORY; }
}
// A request writes only to bridge-owned staging, never to the caller. If it
// times out, move the entire queue, file reference, and staging into a leaked
// quarantine allocation: driver access remains valid even after fallback and
// during process shutdown. The OS reclaims this memory when the process ends.
//
// The same allocation is the completed-buffer lease a decoder reads from
// directly. Its byte charge stays with it for as long as anyone still holds it,
// so the global staging budget keeps counting backing that is really live
// rather than only backing that is momentarily in flight.
struct Pending {
    std::unique_ptr<ThreadQueue> queue;
    std::array<ComPtr<IDStorageFile>, MAX_BATCH> files;
    std::unique_ptr<unsigned char[]> bytes;
    unsigned charged = 0;
    std::atomic<unsigned> lease_refs{0};
    ~Pending() {
        if (charged) uncharge_bytes(charged);
    }
    // One lease holder is done with this staging. The last one frees it, which
    // gives its bytes back to the budget.
    void let_go() {
        if (lease_refs.fetch_sub(1, std::memory_order_acq_rel) == 1) delete this;
    }
};
#ifndef VICTORY_DS_TIMEOUT_MS
#define VICTORY_DS_TIMEOUT_MS 5000
#endif
struct BatchRead {
    void* context;
    void* output;
    UINT64 offset;
    UINT32 size;
};

// Submits `count` reads into one bridge-owned staging buffer and awaits their
// completion. `reads[i].output` is ignored here: this call never writes caller
// memory, which is what lets a lease hand the staging over instead of copying
// it. On S_OK every request has a final HRESULT in `statuses` and `out` holds
// the staging, charged against the budget until it is destroyed or leased.
// On failure `out` is empty, and `quarantined` says whether the allocation was
// retained for driver safety instead of being freed.
static HRESULT read_into_staging(const BatchRead* reads, HRESULT* statuses, unsigned count,
                                 UINT32 priority_class, std::unique_ptr<Pending>& out,
                                 bool& quarantined) {
    out.reset();
    quarantined = false;
    if (!reads || !statuses || !count || count > MAX_BATCH || priority_class >= queues.size())
        return E_INVALIDARG;
    unsigned total = 0;
    for (unsigned i = 0; i < count; ++i) {
        const auto& r = reads[i];
        if (!r.context || !r.size || r.offset > UINT64_MAX - r.size) return E_INVALIDARG;
        if (r.size > MAX_REQUEST_BYTES || r.size > MAX_STAGING_BYTES - total) return E_OUTOFMEMORY;
        total += r.size;
    }
    if (native_disabled.load(std::memory_order_acquire)) return E_ABORT;
    const ULONGLONG slot_deadline = GetTickCount64() + slot_wait_ms();
    while (!acquire_slot()) {
        if (native_disabled.load(std::memory_order_acquire)) return E_ABORT;
        if (GetTickCount64() >= slot_deadline) return HRESULT_FROM_WIN32(ERROR_BUSY);
        Sleep(1);
    }
    // The concurrency slot covers the call. The byte charge is handed on to the
    // staging allocation, and outlives the slot when that staging is leased.
    const SlotGuard slot;
    // The budget being full is saturation, exactly as a full slot is: report it
    // as busy so the caller takes its ordinary Win32 fallback instead of an
    // error. This is the contract the counters and the fixtures expect.
    if (!charge_bytes(total)) return HRESULT_FROM_WIN32(ERROR_BUSY);
    ChargeGuard charge{total};
    if (native_disabled.load(std::memory_order_acquire)) return E_ABORT;
    ThreadQueue* t = nullptr;
    std::unique_ptr<Pending> pending;
    try {
        t = thread_queue(priority_class);
        if (!t) return E_FAIL;
        pending = std::make_unique<Pending>();
        // The runtime fully writes each successful destination before anyone
        // reads it; do not pre-touch and zero every page of the batch.
        pending->bytes.reset(new unsigned char[total]);
        for (unsigned i = 0; i < count; ++i)
            pending->files[i] = static_cast<FileContext*>(reads[i].context)->file;
    } catch (...) { return E_OUTOFMEMORY; }
    unsigned at = 0;
    for (unsigned i = 0; i < count; ++i) {
        const auto& read = reads[i];
        DSTORAGE_REQUEST r{};
        r.Options.SourceType = DSTORAGE_REQUEST_SOURCE_FILE;
        r.Options.DestinationType = DSTORAGE_REQUEST_DESTINATION_MEMORY;
        r.Options.CompressionFormat = DSTORAGE_COMPRESSION_FORMAT_NONE;
        r.Source.File.Source = pending->files[i].Get();
        r.Source.File.Offset = read.offset;
        r.Source.File.Size = read.size;
        r.Destination.Memory.Buffer = pending->bytes.get() + at;
        r.Destination.Memory.Size = read.size;
        t->queue->EnqueueRequest(&r);
        t->queue->EnqueueStatus(t->status.Get(), i);
        at += read.size;
    }
    t->queue->EnqueueSetEvent(t->completion);
    t->queue->Submit();
#if defined(VICTORY_DS_TEST_STALL)
    Sleep(VICTORY_DS_TIMEOUT_MS);
    const DWORD result = WAIT_TIMEOUT;
#else
    const DWORD result = WaitForSingleObject(t->completion, VICTORY_DS_TIMEOUT_MS);
#endif
    HRESULT hr = result == WAIT_FAILED ? HRESULT_FROM_WIN32(GetLastError())
                                      : HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    if (result == WAIT_OBJECT_0) {
        std::array<HRESULT, MAX_BATCH> results;
        bool complete = true;
        for (unsigned i = 0; i < count; ++i) {
            results[i] = t->status->GetHResult(i);
            complete &= results[i] != E_PENDING;
        }
        if (complete) {
            for (unsigned i = 0; i < count; ++i) statuses[i] = results[i];
            charge.let_go();
            pending->charged = total;
            out = std::move(pending);
            return S_OK;
        }
        hr = E_PENDING;
    }
    // Retain the event as well as the queue and data if native completion was
    // not verified. A timeout or failed wait cannot cancel a pending write, so
    // the bytes stay charged and nothing is handed back.
    native_disabled.store(true, std::memory_order_release);
    pending->queue = std::move(queues[priority_class]);
    charge.let_go();
    pending->charged = total;
    quarantined = true;
    (void)pending.release();
    return hr;
}

// Copies each successful request out of staging. Returns how many payload bytes
// were copied, which is what a lease avoids, and counts them.
static unsigned copy_out(const Pending& pending, const BatchRead* reads,
                         const HRESULT* statuses, unsigned count) {
    unsigned at = 0, copied = 0;
    for (unsigned i = 0; i < count; ++i) {
        if (SUCCEEDED(statuses[i])) {
            std::memcpy(reads[i].output, pending.bytes.get() + at, reads[i].size);
            copied += reads[i].size;
        }
        at += reads[i].size;
    }
    if (copied) copied_bytes.fetch_add(copied, std::memory_order_relaxed);
    return copied;
}

// The caller owns the request array, outputs and contexts for the duration of
// this call. Only successful reads are copied out. An overall failure leaves
// all outputs untouched; otherwise each request has its own HRESULT.
extern "C" __declspec(dllexport) HRESULT __stdcall victory_ds_read_batch(
    const BatchRead* reads, HRESULT* statuses, UINT32 count, UINT32 priority_class) noexcept {
    if (!reads || !statuses || !count || count > MAX_BATCH) return E_INVALIDARG;
    for (unsigned i = 0; i < count; ++i)
        if (!reads[i].output) return E_INVALIDARG;
    std::unique_ptr<Pending> pending;
    bool quarantined = false;
    const HRESULT hr = read_into_staging(reads, statuses, count, priority_class, pending, quarantined);
    if (FAILED(hr)) return hr;
    copy_out(*pending, reads, statuses, count);
    return S_OK;
}

// Reads one range into bridge-owned staging and hands that staging back as a
// lease instead of copying it. The payload is never copied: `data` points at the
// buffer DirectStorage wrote, for `size` bytes. The lease must be released with
// victory_ds_lease_release once the caller has finished decoding from it; until
// then the bytes stay charged against the staging budget. A failed or timed-out
// read returns no lease, so a fallback can never race a pending native write.
extern "C" __declspec(dllexport) HRESULT __stdcall victory_ds_read_lease(
    void* context, UINT32 size, UINT64 offset, UINT32 priority_class,
    void** lease, const void** data) noexcept {
    if (lease) *lease = nullptr;
    if (data) *data = nullptr;
    if (!lease || !data || !context || !size) return E_INVALIDARG;
    if (size > MAX_REQUEST_BYTES) return E_OUTOFMEMORY;
    if (offset > UINT64_MAX - size) return E_INVALIDARG;
    const BatchRead read{context, nullptr, offset, size};
    HRESULT status = E_PENDING;
    std::unique_ptr<Pending> pending;
    bool quarantined = false;
    const HRESULT hr = read_into_staging(&read, &status, 1, priority_class, pending, quarantined);
    if (FAILED(hr)) return hr;
    if (FAILED(status)) return status;
    pending->lease_refs.store(1, std::memory_order_relaxed);
    leased_bytes.fetch_add(size, std::memory_order_relaxed);
    *data = pending->bytes.get();
    *lease = pending.release();
    return S_OK;
}

// Gives a completed-buffer lease back. The last release frees the staging and
// returns its bytes to the budget.
extern "C" __declspec(dllexport) void __stdcall victory_ds_lease_release(void* lease) noexcept {
    if (lease) static_cast<Pending*>(lease)->let_go();
}
extern "C" __declspec(dllexport) HRESULT __stdcall victory_ds_read(void* context, void* out, UINT32 size, UINT64 offset) noexcept {
    if (!context || (!out && size)) return E_INVALIDARG;
    if (!size) return S_OK;
#ifdef VICTORY_DS_TEST_BUSY_THEN_FAILURES
    // Test-only deterministic failure sequence; never compile this into a shipped bridge.
    static std::atomic<unsigned> injection_step{0};
    switch (injection_step.fetch_add(1, std::memory_order_relaxed)) {
    case 0: return HRESULT_FROM_WIN32(ERROR_BUSY);
    case 1: return E_FAIL;
    case 2: return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    default: return E_ABORT;
    }
#endif
    const BatchRead read{context, out, offset, size};
    HRESULT status = E_PENDING;
    const auto hr = victory_ds_read_batch(&read, &status, 1, 1);
    return FAILED(hr) ? hr : status;
}
// Only group reads already admitted by Victory's scheduler. No collection
// timer: the first caller submits immediately; only callers arriving during a
// submit can be collected for the next one. Each priority has its own lane.
// A grouped call can either copy each request out (`output`) or take a lease on
// its share of the one staging allocation. In the lease case the batch is still
// submitted once for all its tickets, so a grouped decode of several ranges
// performs exactly zero payload copies.
struct Ticket {
    BatchRead read;
    Ticket* next = nullptr;
    HRESULT status = E_PENDING;
    bool done = false;
    // Whether this caller takes its bytes in place or asks for them copied.
    // A submission carries one mode only, so a lane never mixes the two: a
    // copying caller must never be given a lease, nor a leasing caller a buffer
    // whose bytes nobody wrote.
    bool wants_lease = false;
    void* lease = nullptr;
    const void* data = nullptr;
};
struct Lane {
    std::mutex mutex;
    std::condition_variable ready;
    Ticket* head = nullptr;
    Ticket* tail = nullptr;
    bool running = false;
};
static std::array<Lane, 3> lanes;
static std::atomic<UINT64> grouped_batches{0}, grouped_reads{0};
extern "C" __declspec(dllexport) UINT64 __stdcall victory_ds_grouped_batches() noexcept {
    return grouped_batches.load(std::memory_order_relaxed);
}
extern "C" __declspec(dllexport) UINT64 __stdcall victory_ds_grouped_reads() noexcept {
    return grouped_reads.load(std::memory_order_relaxed);
}
// Does the lane work for one ticket, in either mode. Only the ticket that finds
// the lane idle submits; it collects whoever arrived before it looked, and hands
// every ticket its own result, or (in lease mode) its own share of the one
// staging allocation. A single submission therefore serves a whole grouped
// decode, and no payload byte is copied in lease mode.
static HRESULT grouped_wait(Ticket& own, bool lease_mode, UINT32 priority_class) noexcept {
    own.wants_lease = lease_mode;
    own.lease = nullptr;
    own.data = nullptr;
    auto& lane = lanes[priority_class];
    std::unique_lock<std::mutex> lock(lane.mutex);
    if (lane.tail) lane.tail->next = &own;
    else lane.head = &own;
    lane.tail = &own;
    lane.ready.wait(lock, [&] { return own.done || (!lane.running && lane.head == &own); });
    if (own.done) return own.status;
    lane.running = true;
    std::array<BatchRead, MAX_BATCH> reads;
    std::array<Ticket*, MAX_BATCH> tickets;
    std::array<HRESULT, MAX_BATCH> statuses;
    signed total = 0;
    unsigned count = 0;
    // Collect only tickets that want the same thing this submission delivers.
    // The lane is a queue of callers, not of tickets of one shape, so a copying
    // caller and a leasing caller at the same priority must not be spliced into
    // one batch: that would hand a copying caller a lease, or a leasing caller
    // bytes nobody wrote. The skipped ones stay queued for the next submission.
    while (lane.head && count < MAX_BATCH && lane.head->read.size <= MAX_STAGING_BYTES - total) {
        Ticket* ticket = lane.head;
        if (ticket->wants_lease != lease_mode) break;
        lane.head = ticket->next;
        total += ticket->read.size;
        reads[count] = ticket->read;
        tickets[count++] = ticket;
    }
    if (!lane.head) lane.tail = nullptr;
    lock.unlock();
    std::unique_ptr<Pending> pending;
    bool quarantined = false;
    const auto hr = read_into_staging(reads.data(), statuses.data(), count, priority_class,
                                      pending, quarantined);
    if (SUCCEEDED(hr)) {
        if (lease_mode) {
            // One reference per successful ticket; the allocation stays charged
            // until the last of them is released.
            unsigned leases = 0;
            for (unsigned i = 0; i < count; ++i)
                if (SUCCEEDED(statuses[i])) ++leases;
            pending->lease_refs.store(leases, std::memory_order_relaxed);
        } else {
            copy_out(*pending, reads.data(), statuses.data(), count);
        }
    }
    if (SUCCEEDED(hr)) {
        grouped_batches.fetch_add(1, std::memory_order_relaxed);
        grouped_reads.fetch_add(count, std::memory_order_relaxed);
    }
    lock.lock();
    unsigned at = 0;
    for (unsigned i = 0; i < count; ++i) {
        Ticket* ticket = tickets[i];
        if (lease_mode && SUCCEEDED(hr) && SUCCEEDED(statuses[i])) {
            ticket->data = pending->bytes.get() + at;
            ticket->lease = pending.get();
            leased_bytes.fetch_add(ticket->read.size, std::memory_order_relaxed);
        }
        ticket->status = FAILED(hr) ? hr : statuses[i];
        ticket->done = true;
        at += ticket->read.size;
    }
    // The tickets that took a lease hold this; otherwise it frees here.
    if (pending && !pending->lease_refs.load(std::memory_order_relaxed)) pending.reset();
    else if (pending) (void)pending.release();
    lane.running = false;
    lock.unlock();
    lane.ready.notify_all();
    return own.status;
}
extern "C" __declspec(dllexport) HRESULT __stdcall victory_ds_read_grouped(
    void* context, void* output, UINT32 size, UINT64 offset, UINT32 priority_class) noexcept {
    if (priority_class >= lanes.size() || !context || (!output && size)) return E_INVALIDARG;
    if (!size) return S_OK;
    if (size > MAX_REQUEST_BYTES) return E_OUTOFMEMORY;
    if (offset > UINT64_MAX - size) return E_INVALIDARG;
    if (native_disabled.load(std::memory_order_acquire)) return E_ABORT;
    Ticket own{{context, output, offset, size}};
    return grouped_wait(own, false, priority_class);
}
// The grouped entry point a decoder uses: submit with its peers, then decode
// straight out of the completed buffer instead of copying it first.
extern "C" __declspec(dllexport) HRESULT __stdcall victory_ds_read_grouped_lease(
    void* context, UINT32 size, UINT64 offset, UINT32 priority_class,
    void** lease, const void** data) noexcept {
    if (lease) *lease = nullptr;
    if (data) *data = nullptr;
    if (!lease || !data || !context) return E_INVALIDARG;
    if (!size) return S_OK;
    if (size > MAX_REQUEST_BYTES) return E_OUTOFMEMORY;
    if (offset > UINT64_MAX - size) return E_INVALIDARG;
    if (native_disabled.load(std::memory_order_acquire)) return E_ABORT;
    Ticket own{{context, nullptr, offset, size}};
    const HRESULT hr = grouped_wait(own, true, priority_class);
    if (FAILED(hr)) return hr;
    if (!own.lease) return E_ABORT;
    *lease = own.lease;
    *data = own.data;
    return S_OK;
}
extern "C" __declspec(dllexport) void __stdcall victory_ds_close(void* context) noexcept {
    delete static_cast<FileContext*>(context);
}
