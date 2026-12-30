use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};

use larp_game::hooks::BufferRequest;

const UNPAUSED_CLOCK_MS: u32 = 0xA94_3768;
const BUFFER_MODULE: u32 = 0x764_A92C;
const DEADLINE: usize = 4;
const CONSOLE_FRAMES_PER_SECOND: u32 = 30;

/// What only the title's saves ask with (three requests of its save module, one of a saved
/// picture): this category and this many frames.
const SAVE_CATEGORY: u16 = 0x29;
const SAVE_FRAMES: u32 = 100;
/// How long a save waits for its memory. The console's 3.33 s are not enough on a PC whose
/// processor the title keeps busy: the memory is handed out behind all that is streamed in just
/// then. The time is after the qfv contributors' `save_wait.rs` (GPL-3.0-or-later).
const SAVE_WAIT_MS: u32 = 15_000;

static TITLE: AtomicUsize = AtomicUsize::new(0);
static WARNED: AtomicBool = AtomicBool::new(false);

fn enabled_from(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::asked_in("LARP_BUFFER_DEADLINE", value).unwrap_or(true)
}

/// Whether the default-on, rollbackable save-buffer deadline hook is enabled.
pub(super) fn enabled() -> bool {
    enabled_from(std::env::var_os("LARP_BUFFER_DEADLINE").as_deref())
}

fn address(rva: u32) -> usize {
    // The matching Release store publishes the mapped image before detoured calls can run.
    TITLE.load(Acquire) + rva as usize
}

macro_rules! title {
    ($rva:literal, fn($($argument:ty),*) $(-> $answer:ty)?) => {
        std::mem::transmute::<usize, unsafe extern "system" fn($($argument),*) $(-> $answer)?>(address($rva))
    };
}

/// Installs the verified save-buffer detours before the title's threads start.
pub(super) fn install(hash: &str, base: usize) -> Result<(), larp_loader::DetourError> {
    let Some(BufferRequest {
        request: writer,
        expired: reader,
    }) = larp_game::hooks::hooks(hash).and_then(|hooks| hooks.buffer_request)
    else {
        tracing::debug!(
            "title buffer deadlines: not available for this build; keep the title's frame-based timeout"
        );
        return Ok(());
    };
    if base == 0 {
        tracing::warn!("title buffer deadlines: image base is null; not installed");
        return Ok(());
    }
    for f in [&writer, &reader] {
        let Some(at) = base.checked_add(f.rva) else {
            tracing::warn!(
                rva = f.rva,
                "title buffer deadlines: entry address overflow; not installed"
            );
            return Ok(());
        };
        let bytes =
            // SAFETY: `base` is the mapped image for `hash`; this static descriptor's RVA and
            // entry length are within that exact build's image.
            unsafe { std::slice::from_raw_parts(at as *const u8, f.entry.len()) };
        if bytes != f.entry {
            tracing::warn!(
                rva = f.rva,
                "title buffer deadlines: entry mismatch; still counted in frames"
            );
            return Ok(());
        }
    }
    // Publish the mapped base only after both hook prologues have passed validation.
    TITLE.store(base, Release);
    // SAFETY: The exact image hash and both function prologues were checked above;
    // installation runs before `spawn_main`, so no title thread can enter these hooks yet.
    unsafe {
        larp_loader::replace(
            base + writer.rva,
            writer.entry,
            request as *const () as usize,
        )?;
        larp_loader::replace(
            base + reader.rva,
            reader.entry,
            expired as *const () as usize,
        )?;
    }
    tracing::info!("title buffer deadlines: counted in milliseconds");
    Ok(())
}

fn now() -> u32 {
    // SAFETY: `TITLE` is published only for the supported mapped image; this RVA is its u32 unpaused-clock global.
    unsafe { (address(UNPAUSED_CLOCK_MS) as *const u32).read_volatile() }
}

/// How long a request may wait: a save [`SAVE_WAIT_MS`], any other what its `frames` take on the
/// console. The title sets only the lower half of `category`.
fn allowed_ms(category: u32, frames: u32) -> u32 {
    if is_save(category, frames) {
        return SAVE_WAIT_MS;
    }
    (u64::from(frames) * 1000 / u64::from(CONSOLE_FRAMES_PER_SECOND)).min(0x7FFF_FFFF) as u32
}

fn is_save(category: u32, frames: u32) -> bool {
    (category as u16, frames) == (SAVE_CATEGORY, SAVE_FRAMES)
}

// The expiry hook sees only the handle and deadline. Remember the five
// save requests by value, never following a saved address. An evicted
// entry can only miss a notice, never change a deadline.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Wait {
    address: usize,
    deadline: u32,
}

#[derive(Default)]
struct SaveWaits([Wait; 5]);

impl SaveWaits {
    fn request(&mut self, wait: Wait, save: bool) {
        if let Some(old) = self.0.iter_mut().find(|old| old.address == wait.address) {
            *old = Wait::default();
        }
        if save {
            let i = self.0.iter().position(|old| old.address == 0).unwrap_or(self.0.len() - 1);
            self.0[..=i].rotate_right(1);
            self.0[0] = wait;
        }
    }

    fn expired(&mut self, wait: Wait) -> bool {
        let Some(entry) = self.0.iter_mut().find(|old| **old == wait) else { return false };
        *entry = Wait::default();
        true
    }
}

static SAVES: std::sync::LazyLock<std::sync::Mutex<SaveWaits>> = std::sync::LazyLock::new(Default::default);

fn deadline_after(now: u32, category: u32, frames: u32) -> u32 {
    if frames == 0 {
        return 0;
    }
    let d = now.wrapping_add(allowed_ms(category, frames));
    if d == 0 { 1 } else { d }
}

extern "system" fn request(handle: *mut u32, bytes: u64, kind: u32, category: u32, frames: u32) {
    if handle.is_null() {
        return;
    }
    // SAFETY: This detour is installed only for the known build after its prologues are checked.
    // The title supplies a live two-dword handle; the helper RVAs belong to the same image.
    unsafe {
        title!(0x6B_9940, fn(*mut u32))(handle);
        let mut buffer = 0u32;
        title!(0x23D_5CD0, fn(*mut u32, u64, u32))(&mut buffer, bytes, kind);
        let mut object = 0u32;
        let module = (address(BUFFER_MODULE) as *const u32).read();
        title!(0x51D_0A60, fn(*mut u32, u32, u32))(&mut object, buffer, module);
        title!(0x4FE_FC40, fn(*mut u32, u32, u32))(handle, object, category);
        let deadline = deadline_after(now(), category, frames);
        SAVES.lock().unwrap_or_else(|e| e.into_inner()).request(
            Wait { address: handle as usize, deadline }, is_save(category, frames),
        );
        handle.byte_add(DEADLINE).write(deadline);
    }
}

extern "system" fn expired(handle: *mut u32) -> u8 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: This detour is installed only for the known build after its prologues are checked.
    // The title supplies a live two-dword handle; the helper RVA belongs to the same image.
    unsafe {
        let deadline = handle.byte_add(DEADLINE).read();
        if deadline == 0 || title!(0x553_47E0, fn(*mut u32) -> u8)(handle) != 0 {
            return 0;
        }
        let now = now();
        let overdue = now.wrapping_sub(deadline) as i32;
        if overdue <= 0 {
            return 0;
        }
        let save = SAVES.lock().unwrap_or_else(|e| e.into_inner()).expired(
            Wait { address: handle as usize, deadline },
        );
        title!(0x6B_9940, fn(*mut u32))(handle);
        if save {
            larp_hle::modules::xgamesave::save_buffer_expired();
        }
        if !WARNED.swap(true, Relaxed) {
            tracing::warn!(
                overdue_ms = overdue as u32,
                "title buffer request: gave up waiting for memory"
            );
        }
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::sync::Mutex;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
    };

    const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
    const FRAME_COUNT: u32 = 0xABB_EF44;
    /// 100 frames of another request, on the console.
    const CONSOLE_WAIT_MS: u32 = 3333;

    #[test]
    fn switch_defaults_on_and_honors_explicit_off() {
        assert!(enabled_from(None));
        assert!(enabled_from(Some(OsStr::new("on"))));
        assert!(!enabled_from(Some(OsStr::new("off"))));
    }

    #[test]
    fn supported_build_has_expected_buffer_request_prologues() {
        let request = larp_game::hooks::hooks(BUILD)
            .expect("supported build hook table")
            .buffer_request
            .expect("save-buffer descriptors");
        assert_eq!(request.request.rva, 0x142_0E90);
        assert_eq!(request.request.entry, &[0x41, 0x57, 0x41, 0x56, 0x56]);
        assert_eq!(request.expired.rva, 0x259_67D0);
        assert_eq!(request.expired.entry, &[0x56, 0x48, 0x83, 0xEC, 0x20]);
    }

    #[test]
    fn unsupported_build_skips_install() {
        assert!(install("unsupported", 0).is_ok());
    }

    #[test]
    fn null_handles_are_ignored() {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        CALLS.lock().unwrap().clear();
        let image = Image::new();
        let (request, expired) = image.placed();
        request(std::ptr::null_mut(), 64, 1, 0x29, SAVE_FRAMES);
        assert_eq!(expired(std::ptr::null_mut()), 0);
        assert!(CALLS.lock().unwrap().is_empty());
    }

    #[derive(Debug, PartialEq)]
    enum Call {
        Released,
        Created(u64, u32),
        Looked(u32, u32),
        Requested(u32, u32),
    }

    static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());
    static RESIDENT: AtomicUsize = AtomicUsize::new(0);
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn note(call: Call) {
        CALLS.lock().unwrap().push(call);
    }

    extern "system" fn release(handle: *mut u32) {
        note(Call::Released);
        // SAFETY: The test passes a live pointer to its two-dword handle.
        unsafe { handle.cast::<[u32; 2]>().write([0, 0]) };
    }

    extern "system" fn create(buffer: *mut u32, bytes: u64, kind: u32) {
        note(Call::Created(bytes, kind));
        // SAFETY: The test passes a live pointer to its stack-local buffer word.
        unsafe { buffer.write(0x51) };
    }

    extern "system" fn look(object: *mut u32, buffer: u32, module: u32) {
        note(Call::Looked(buffer, module));
        // SAFETY: The test passes a live pointer to its stack-local object word.
        unsafe { object.write(0x62) };
    }

    extern "system" fn ask(handle: *mut u32, object: u32, category: u32) {
        note(Call::Requested(object, category));
        // SAFETY: The test passes a live pointer to its stack-local handle word.
        unsafe { handle.write(object | 0x1000_0000) };
    }

    extern "system" fn resident(_: *mut u32) -> u8 {
        RESIDENT.load(Relaxed) as u8
    }

    struct Image(usize);

    impl Drop for Image {
        fn drop(&mut self) {
            // SAFETY: `self.0` is the region returned by VirtualAlloc in Image::new, released once here.
            unsafe { VirtualFree(self.0 as *mut _, 0, MEM_RELEASE) };
        }
    }

    impl Image {
        fn new() -> Self {
            const BYTES: usize = 0xABC_0000;
            // SAFETY: Reserve a private test-only image region; no pointer escapes unless allocation succeeds.
            let base = unsafe {
                VirtualAlloc(std::ptr::null(), BYTES, MEM_RESERVE, PAGE_EXECUTE_READWRITE)
            } as usize;
            assert_ne!(base, 0);
            let image = Image(base);
            for (rva, stand_in) in [
                (0x6B_9940, release as *const () as usize),
                (0x23D_5CD0, create as *const () as usize),
                (0x51D_0A60, look as *const () as usize),
                (0x4FE_FC40, ask as *const () as usize),
                (0x553_47E0, resident as *const () as usize),
            ] {
                let mut jump = vec![0xFF, 0x25, 0, 0, 0, 0];
                jump.extend(stand_in.to_le_bytes());
                image.put(rva, &jump);
            }
            image.put(BUFFER_MODULE, &7u32.to_le_bytes());
            image.put(UNPAUSED_CLOCK_MS, &0u32.to_le_bytes());
            image.put(FRAME_COUNT, &0u32.to_le_bytes());
            image
        }

        fn put(&self, rva: u32, bytes: &[u8]) {
            let at = self.0 + rva as usize;
            // SAFETY: `at` lies inside the reserved test image; VirtualAlloc commits its pages before the copy.
            unsafe {
                assert!(
                    !VirtualAlloc(
                        at as *const _,
                        bytes.len(),
                        MEM_COMMIT,
                        PAGE_EXECUTE_READWRITE
                    )
                    .is_null()
                );
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
            }
        }

        fn placed(
            &self,
        ) -> (
            extern "system" fn(*mut u32, u64, u32, u32, u32),
            extern "system" fn(*mut u32) -> u8,
        ) {
            let f = larp_game::hooks::hooks(BUILD)
                .unwrap()
                .buffer_request
                .unwrap();
            self.put(f.request.rva as u32, f.request.entry);
            self.put(f.expired.rva as u32, f.expired.entry);
            install(BUILD, self.0).unwrap();
            // SAFETY: The test image contains the verified entry bytes, and the detours match these function signatures.
            unsafe {
                (
                    std::mem::transmute(self.0 + f.request.rva),
                    std::mem::transmute(self.0 + f.expired.rva),
                )
            }
        }

        fn frame(&self, count: u32, frames_per_second: u32) -> u32 {
            let elapsed = (u64::from(count) * 1000 / u64::from(frames_per_second)) as u32;
            self.put(FRAME_COUNT, &count.to_le_bytes());
            self.put(UNPAUSED_CLOCK_MS, &elapsed.to_le_bytes());
            elapsed
        }
    }

    #[test]
    fn only_the_same_save_request_can_report_a_buffer_timeout() {
        let mut waits = SaveWaits::default();
        let a = Wait { address: 1, deadline: 20 };
        let b = Wait { address: 2, deadline: 20 };
        waits.request(a, is_save(0xabcd_0029, 100));
        waits.request(b, is_save(0x29, 100));
        assert!(!waits.expired(Wait { deadline: 21, ..a }));
        waits.request(a, is_save(0x28, 100));
        assert!(!waits.expired(a));
        assert!(waits.expired(b));
        assert!(!waits.expired(b));
    }

    #[test]
    fn a_save_waits_fifteen_seconds_and_another_request_the_console_s_time_at_every_frame_rate() {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        RESIDENT.store(0, Relaxed);
        let image = Image::new();
        let (request, expired) = image.placed();
        // (The upper half of a save's category is whatever the register held.)
        for (category, frames, wait) in [
            (0x29, SAVE_FRAMES, SAVE_WAIT_MS),
            (0xDEAD_0029, SAVE_FRAMES, SAVE_WAIT_MS),
            (0x28, SAVE_FRAMES, CONSOLE_WAIT_MS),
            (0x29, SAVE_FRAMES - 1, 3300),
        ] {
            for frames_per_second in [30, 47, 60, 120, 240] {
                let mut handle = [0u32; 2];
                image.frame(0, frames_per_second);
                request(handle.as_mut_ptr(), 1_546_697, 1, category, frames);
                let max_frames = frames_per_second * 16 + 2;
                let gave_up = (1..=max_frames)
                    .map(|count| image.frame(count, frames_per_second))
                    .find(|_| expired(handle.as_mut_ptr()) != 0)
                    .unwrap();
                let frame_ms = 1000 / frames_per_second + 1;
                assert!(
                    (wait..=wait + frame_ms).contains(&gave_up),
                    "{category:#x}, {frames} frames at {frames_per_second} fps gave up after {gave_up} ms"
                );
                assert_eq!(handle, [0, 0]);
            }
        }
    }

    #[test]
    fn wrapping_past_u32_max_still_waits_the_full_time() {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        RESIDENT.store(0, Relaxed);
        let image = Image::new();
        let (request, expired) = image.placed();
        let start = u32::MAX - 1000;
        image.put(UNPAUSED_CLOCK_MS, &start.to_le_bytes());
        let mut handle = [0u32; 2];
        request(handle.as_mut_ptr(), 64, 1, 0x29, SAVE_FRAMES);
        assert_eq!(handle[1], SAVE_WAIT_MS - 1001);
        for elapsed in [1000, 1001, SAVE_WAIT_MS - 1, SAVE_WAIT_MS] {
            image.put(
                UNPAUSED_CLOCK_MS,
                &start.wrapping_add(elapsed).to_le_bytes(),
            );
            assert_eq!(expired(handle.as_mut_ptr()), 0, "expired at {elapsed} ms");
        }
        image.put(UNPAUSED_CLOCK_MS, &start.wrapping_add(SAVE_WAIT_MS + 1).to_le_bytes());
        assert_eq!(expired(handle.as_mut_ptr()), 1);
        assert_eq!(handle, [0, 0]);
        assert_eq!(
            deadline_after(0u32.wrapping_sub(SAVE_WAIT_MS), 0x29, SAVE_FRAMES),
            1
        );
        assert_eq!(deadline_after(0, 0x28, u32::MAX), 0x7FFF_FFFF);
    }

    #[test]
    fn the_request_makes_the_title_s_calls_in_order() {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let image = Image::new();
        let (request, _) = image.placed();
        CALLS.lock().unwrap().clear();
        let mut handle = [9u32, 9];
        request(
            handle.as_mut_ptr(),
            0x1_0000_0010,
            3,
            0x29,
            SAVE_FRAMES,
        );
        assert_eq!(
            std::mem::take(&mut *CALLS.lock().unwrap()),
            [
                Call::Released,
                Call::Created(0x1_0000_0010, 3),
                Call::Looked(0x51, 7),
                Call::Requested(0x62, 0x29)
            ]
        );
        assert_eq!(handle, [0x1000_0062, SAVE_WAIT_MS]);
    }

    #[test]
    fn no_deadline_or_a_resident_buffer_never_expires() {
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let image = Image::new();
        let (request, expired) = image.placed();
        for (frames, resident) in [(0, 0), (SAVE_FRAMES, 1)] {
            let mut handle = [0u32; 2];
            RESIDENT.store(resident, Relaxed);
            image.frame(0, 60);
            request(handle.as_mut_ptr(), 64, 1, 0x29, frames);
            let held = handle;
            image.frame(1_000_000, 60);
            assert_eq!(expired(handle.as_mut_ptr()), 0);
            assert_eq!(handle, held);
        }
        RESIDENT.store(0, Relaxed);
    }
}
