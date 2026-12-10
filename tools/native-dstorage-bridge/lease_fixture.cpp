// Completed-buffer lease fixture.
//
// Exercises the bridge exactly as the Rust decoder does: an OS file handle from
// the caller, the DLL loaded from an absolute path, and bytes compared against
// plain ReadFile output for the same ranges.
//
// Build (x64 developer prompt, DirectStorage SDK on the include path is not even
// needed here - only the bridge's own exports):
//   cl /std:c++17 /EHsc /O2 lease_fixture.cpp
// Run from a directory holding this build's victory-dstorage-bridge.dll plus
// Microsoft's dstorage.dll and dstoragecore.dll:
//   lease_fixture.exe [path-to-bridge-dll]
//
// The copy/lease byte counters are exported only by a bridge built with
// /DVICTORY_DS_TEST_OBSERVE. A bridge without them is reported, never silently
// treated as passing.
#include <windows.h>
#include <atomic>
#include <cstdio>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

using OpenFn = HRESULT(__stdcall*)(HANDLE, void**);
using CloseFn = void(__stdcall*)(void*);
using ReadFn = HRESULT(__stdcall*)(void*, void*, UINT32, UINT64);
using LeaseReadFn = HRESULT(__stdcall*)(void*, UINT32, UINT64, UINT32, void**, const void**);
using LeaseReleaseFn = void(__stdcall*)(void*);
using CounterFn = unsigned long long(__stdcall*)();

static int failures = 0;
static void check(bool ok, const char* what) {
    if (!ok) {
        std::printf("FAIL: %s\n", what);
        ++failures;
    }
}

template <class T> static T symbol(HMODULE module, const char* name, bool required = true) {
    auto address = GetProcAddress(module, name);
    if (!address) {
        if (required) std::printf("missing export %s\n", name), ++failures;
        return nullptr;
    }
    return reinterpret_cast<T>(address);
}

// The reference bytes: what a plain Win32 read of the same range gives.
static bool win32_bytes(HANDLE file, std::vector<unsigned char>& out, UINT64 offset) {
    OVERLAPPED overlapped{};
    overlapped.Offset = (DWORD)offset;
    overlapped.OffsetHigh = (DWORD)(offset >> 32);
    DWORD got = 0;
    if (!ReadFile(file, out.data(), (DWORD)out.size(), &got, &overlapped)) {
        if (GetLastError() != ERROR_HANDLE_EOF) return false;
    }
    return got == out.size();
}

int main(int argc, char** argv) {
    std::string bridge = argc > 1 ? argv[1] : "victory-dstorage-bridge.dll";
    char temp[MAX_PATH]{};
    GetTempPathA(MAX_PATH, temp);
    char path[MAX_PATH]{};
    GetTempFileNameA(temp, "vl", 0, path);

    // Deterministic, non-repeating content, so a short or shifted read shows.
    const UINT32 SIZE = 4u << 20;
    std::vector<unsigned char> source(SIZE);
    for (UINT32 i = 0; i < SIZE; ++i) source[i] = (unsigned char)((i * 37 + (i >> 7) + (i >> 15)) & 0xff);
    {
        HANDLE out = CreateFileA(path, GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (out == INVALID_HANDLE_VALUE) { std::printf("cannot create %s\n", path); return 2; }
        DWORD written = 0;
        WriteFile(out, source.data(), SIZE, &written, nullptr);
        CloseHandle(out);
        check(written == SIZE, "wrote the whole source file");
    }

    HMODULE module = LoadLibraryA(bridge.c_str());
    if (!module) { std::printf("cannot load %s (error %lu)\n", bridge.c_str(), GetLastError()); return 2; }
    auto open = symbol<OpenFn>(module, "victory_ds_open");
    auto close = symbol<CloseFn>(module, "victory_ds_close");
    auto read = symbol<ReadFn>(module, "victory_ds_read");
    using GroupedCopyFn = HRESULT(__stdcall*)(void*, void*, UINT32, UINT64, UINT32);
    auto api_grouped = symbol<GroupedCopyFn>(module, "victory_ds_read_grouped");
    auto lease_read = symbol<LeaseReadFn>(module, "victory_ds_read_lease");
    auto grouped_lease = symbol<LeaseReadFn>(module, "victory_ds_read_grouped_lease");
    auto release = symbol<LeaseReleaseFn>(module, "victory_ds_lease_release");
    auto copied_of = symbol<CounterFn>(module, "victory_ds_test_copied_bytes", false);
    auto leased_of = symbol<CounterFn>(module, "victory_ds_test_leased_bytes", false);
    if (failures || !open || !close || !read || !lease_read || !grouped_lease || !release) return 2;
    if (!copied_of || !leased_of) {
        std::printf("no test counters: rebuild bridge.cpp with /DVICTORY_DS_TEST_OBSERVE (test-only)\n");
        return 2;
    }

    HANDLE file = CreateFileA(path, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr,
                             OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE) { std::printf("cannot reopen (%lu)\n", GetLastError()); return 2; }
    void* context = nullptr;
    HRESULT opened = open(file, &context);
    if (FAILED(opened) || !context) {
        std::printf("victory_ds_open hr=0x%08lx\n", opened);
        return 2;
    }

    struct Span { UINT64 at; UINT32 size; };
    const Span spans[] = {{0, 4097}, {239, 65536}, {SIZE - 8193, 8193}, {12345, 300000}};

    // --- byte parity, single-read lease ---------------------------------------
    const auto copied_before = copied_of(), leased_before = leased_of();
    for (const auto& span : spans) {
        void* held = nullptr;
        const void* data = nullptr;
        HRESULT hr = lease_read(context, span.size, span.at, 1, &held, &data);
        check(SUCCEEDED(hr) && held && data, "single-read lease returns a buffer");
        if (FAILED(hr)) continue;
        std::vector<unsigned char> expected(span.size);
        check(win32_bytes(file, expected, span.at), "Win32 reference read");
        check(std::memcmp(data, expected.data(), span.size) == 0, "single-read lease bytes match Win32");
        release(held);
    }
    // --- byte parity, grouped lease -------------------------------------------
    for (const auto& span : spans) {
        void* held = nullptr;
        const void* data = nullptr;
        HRESULT hr = grouped_lease(context, span.size, span.at, 1, &held, &data);
        check(SUCCEEDED(hr) && held && data, "grouped lease returns a buffer");
        if (FAILED(hr)) continue;
        std::vector<unsigned char> expected(span.size);
        check(win32_bytes(file, expected, span.at), "Win32 reference read");
        check(std::memcmp(data, expected.data(), span.size) == 0, "grouped lease bytes match Win32");
        release(held);
    }
    // --- grouped lease under concurrency --------------------------------------
    {
        constexpr int THREADS = 8, ROUNDS = 12;
        std::atomic<int> mismatches{0};
        std::vector<std::thread> workers;
        for (int t = 0; t < THREADS; ++t) {
            workers.emplace_back([&, t] {
                for (int i = 0; i < ROUNDS; ++i) {
                    const UINT64 at = (UINT64)(t * 131 + i * 811) % (SIZE - 8193);
                    void* held = nullptr;
                    const void* data = nullptr;
                    if (FAILED(grouped_lease(context, 8193, at, 1, &held, &data)) || !data) {
                        ++mismatches;
                        continue;
                    }
                    if (std::memcmp(data, source.data() + at, 8193) != 0) ++mismatches;
                    release(held);
                }
            });
        }
        for (auto& worker : workers) worker.join();
        check(mismatches == 0, "concurrent grouped lease bytes match the source");
    }
    // --- zero payload copies ---------------------------------------------------
    {
        const auto copied = copied_of() - copied_before;
        const auto leased = leased_of() - leased_before;
        unsigned long long expected = 0;
        for (const auto& span : spans) expected += (unsigned long long)span.size * 2;
        expected += 8193ull * 8 * 12;
        check(leased == expected,
              "every lease byte is accounted as handed over in place");
        check(copied == 0, "the lease path copied no payload bytes");
        std::printf("lease: %llu bytes decoded in place (expected %llu), %llu copied\n",
                    leased, expected, copied);
    }
    // --- native failure leaves no lease ---------------------------------------
    {
        void* held = (void*)1;
        const void* data = (const void*)1;
        HRESULT hr = lease_read(context, 4096, SIZE - 16, 1, &held, &data);
        check(FAILED(hr), "a read past end of file fails");
        check(!held && !data, "a failed read hands back no lease");
    }
    // --- the copying path still works, and is counted as a copy ---------------
    {
        const auto before = copied_of();
        std::vector<unsigned char> out(8193, 0xa5);
        check(SUCCEEDED(read(context, out.data(), (UINT32)out.size(), 4242)), "copying read succeeds");
        check(std::memcmp(out.data(), source.data() + 4242, out.size()) == 0, "copying read bytes match");
        check(copied_of() - before == 8193, "the copying entry point accounts its copy");
    }
    // --- lease charge follows the lease, and is given back --------------------
    {
        const auto leased_before_hold = leased_of();
        void* held = nullptr;
        const void* data = nullptr;
        check(SUCCEEDED(lease_read(context, 1u << 20, 0, 1, &held, &data)), "1 MiB lease succeeds");
        // Still held here: nothing may have been given back yet. A second 1 MiB
        // lease must still fit under the 64 MiB budget alongside it.
        void* second = nullptr;
        const void* more = nullptr;
        check(SUCCEEDED(lease_read(context, 1u << 20, 0, 1, &second, &more)), "a second lease fits while the first is held");
        release(second);
        release(held);
        check(leased_of() - leased_before_hold == 2ull << 20, "both leases accounted");
    }
    // --- copying and leasing callers share a priority without crossing --------
    {
        // The lane is a queue of callers of both shapes. Neither may be handed
        // the other's result: a copying caller must get real bytes in its own
        // buffer, and a leasing caller a lease whose bytes are the real ones.
        std::atomic<int> wrong{0};
        std::vector<std::thread> workers;
        for (int t = 0; t < 10; ++t) {
            workers.emplace_back([&, t] {
                for (int i = 0; i < 16; ++i) {
                    const UINT64 at = (UINT64)(t * 977 + i * 613) % (SIZE - 16384);
                    if ((t + i) % 3 == 0) {
                        std::vector<unsigned char> out(16384, 0xa5);
                        if (FAILED(api_grouped(context, out.data(), (UINT32)out.size(), at, 1))) {
                            ++wrong;
                        } else if (std::memcmp(out.data(), source.data() + at, out.size()) != 0) {
                            ++wrong;
                        }
                    } else {
                        void* held = nullptr;
                        const void* data = nullptr;
                        if (FAILED(grouped_lease(context, 16384, at, 1, &held, &data)) || !data) {
                            ++wrong;
                            continue;
                        }
                        if (std::memcmp(data, source.data() + at, 16384) != 0) ++wrong;
                        release(held);
                    }
                }
            });
        }
        for (auto& worker : workers) worker.join();
        check(wrong == 0, "copying and leasing callers at one priority both get their own correct bytes");
    }

    close(context);
    CloseHandle(file);
    DeleteFileA(path);
    if (failures) { std::printf("%d check(s) failed\n", failures); return 1; }
    std::printf("Native completed-buffer lease: byte parity, zero copies, clean failure fallback passed.\n");
    return 0;
}
