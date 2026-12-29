//! A bound on the points a vehicle's level of detail goes by.
//!
//! Every frame the title adds points to a list of a vehicle's (at
//! title+0x314BC94), without a look at how many there are or whether the same
//! one is there. Once in half to one second another function (title+0x3D43BD0)
//! copies the vehicle's distance to each point, one for the picture and one
//! for each of up to six other cameras, into 256 numbers on its stack, again
//! without a look, and empties the list. While the game is paused that
//! function rests and the first goes on. Some seconds of the pause menu at a
//! high frame rate make hundreds of points, and the copy then writes over the
//! function's way back: the game ends as the menu closes.
//!
//! The list is looked at before a point is added. One as long as the reader
//! has room for is brought down to its latest different points, one fewer than
//! that ([`shorten`]). A shorter list is as the title has it.
//!
//! **Who else has the list then.** Nobody may, by the title's own code: at this
//! very place, when the list is full, it copies the points to new memory,
//! gives the old memory back and stores the new address, without a lock
//! (title+0x314BCA6 to 0x314BD12). A thread that read the list meanwhile would
//! read memory that is gone, so the title has to keep its readers away from
//! here, and the look writes the same list, on the same thread, right before
//! the title does.
//!
//! Based on the vehicle distance guard of the PengVIn authors
//! (GPL-3.0-or-later), in the form Vodka Continued gave it.

use std::sync::atomic::{AtomicU64, Ordering};

const SWITCH: &str = "LARP_DETAIL_POINTS_GUARD";
/// The BLAKE3 of the only build the offsets below are for.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// Where a point is added: mov rdx, [rsp+40h]; then [`ROOM`]; jne to
/// [`STORE_AT`], else the list gets more memory.
const ADD_AT: usize = 0x314_bc8f;
const ADD: [u8; 23] = [
    0x48, 0x8b, 0x54, 0x24, 0x40, 0x8b, 0x85, 0xcc, 0x04, 0x00, 0x00, 0x3b, 0x85, 0xc8, 0x04, 0x00, 0x00, 0x0f, 0x85,
    0xb1, 0x02, 0x00, 0x00,
];
/// mov eax, [rbp+4CCh] (how many); cmp eax, [rbp+4C8h] (room for how many).
const ROOM_AT: usize = 0x314_bc94;
const ROOM: [u8; 12] = [0x8b, 0x85, 0xcc, 0x04, 0x00, 0x00, 0x3b, 0x85, 0xc8, 0x04, 0x00, 0x00];
/// mov rdi, [rbp+4D0h] (the points); lea ecx, [rax+1]; mov eax, eax; mov
/// [rbp+4CCh], ecx; mov rcx, [rsp+0C8h]; shl rax, 5; then the point's place,
/// scale and flag are stored: 21 bytes of 32.
const STORE_AT: usize = 0x314_bf57;
const STORE: [u8; 45] = [
    0x48, 0x8b, 0xbd, 0xd0, 0x04, 0x00, 0x00, 0x8d, 0x48, 0x01, 0x89, 0xc0, 0x89, 0x8d, 0xcc, 0x04, 0x00, 0x00, 0x48,
    0x8b, 0x8c, 0x24, 0xc8, 0x00, 0x00, 0x00, 0x48, 0xc1, 0xe0, 0x05, 0xc5, 0xf8, 0x29, 0x3c, 0x07, 0xc5, 0xfa, 0x11,
    0x74, 0x07, 0x10, 0x88, 0x4c, 0x07, 0x14,
];
/// The reader has room for 100h numbers: mov qword ptr [rsp+1B8h], 100h.
const READER_AT: usize = 0x3d4_3ce7;
const READER: [u8; 12] = [0x48, 0xc7, 0x84, 0x24, 0xb8, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00];

const POINT: usize = 32;
/// The bytes of a point that say anything.
const SAID: usize = 21;
const NUMBERS: usize = 0x100;
/// The picture and the title's six places for other cameras.
const CAMERAS: usize = 7;
/// The points the reader has room for, next to the vehicle's own place.
const MOST: usize = NUMBERS / CAMERAS - 1;

/// In place of [`ROOM`], with the vehicle's part in `rbp`. The code after it
/// goes by `eax` and the flags of the compare. `rdx` was loaded just before,
/// and every other general register a call may change is kept too, with the
/// low halves of `xmm0` to `xmm5`. The upper halves need not be: the title's
/// function uses whole vector registers in two places, a copy near its start
/// and one near its end (title+0x314B3C1 and 0x314C3B8), loads each right
/// before it stores it, and comes here in between.
#[unsafe(naked)]
extern "system" fn room() {
    core::arch::naked_asm!(
        "cmp dword ptr [rbp + 0x4cc], {most}",
        "jae 2f",
        "3:",
        "mov eax, [rbp + 0x4cc]",
        "cmp eax, [rbp + 0x4c8]",
        "ret",
        "2:",
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "sub rsp, 0x88",
        "movups [rsp + 0x20], xmm0",
        "movups [rsp + 0x30], xmm1",
        "movups [rsp + 0x40], xmm2",
        "movups [rsp + 0x50], xmm3",
        "movups [rsp + 0x60], xmm4",
        "movups [rsp + 0x70], xmm5",
        "mov rcx, rbp",
        "call {full}",
        "movups xmm0, [rsp + 0x20]",
        "movups xmm1, [rsp + 0x30]",
        "movups xmm2, [rsp + 0x40]",
        "movups xmm3, [rsp + 0x50]",
        "movups xmm4, [rsp + 0x60]",
        "movups xmm5, [rsp + 0x70]",
        "add rsp, 0x88",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "jmp 3b",
        most = const MOST,
        full = sym full,
    )
}

/// The list of a vehicle's part, as the title has it 4C8h into it.
#[repr(C)]
struct List {
    room: u32,
    count: u32,
    points: *mut [u8; POINT],
}

const _: () = {
    use std::mem::offset_of;
    // The title's reads in `ROOM` and `STORE`: 4C8h, 4CCh and 4D0h.
    assert!(offset_of!(List, room) == ROOM[8] as usize - 0xc8 && offset_of!(List, count) == ROOM[2] as usize - 0xc8);
    assert!(offset_of!(List, points) == STORE[3] as usize - 0xc8 && size_of::<List>() == 16);
};

/// A list with [`MOST`] points or more, to which one is about to be added.
extern "system" fn full(part: *mut u8) {
    // SAFETY: the title's vehicle part; the title adds to this list next, on
    // this thread, and its points up to the count are there.
    let (count, kept) = unsafe {
        let list = &mut *part.add(0x4c8).cast::<List>();
        let count = list.count;
        if list.points.is_null() || count > list.room {
            return;
        }
        list.count = shorten(std::slice::from_raw_parts_mut(list.points, count as usize)) as u32;
        (count, list.count)
    };
    static TIMES: AtomicU64 = AtomicU64::new(0);
    // Relaxed: only a count.
    let n = TIMES.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::info!("vehicle detail: a list of {count} points was cut to its latest {kept} ({n} times so far)");
    }
}

/// Brings the latest different points to the front, in their order, one fewer
/// than [`MOST`] at the most. Gives how many they are.
fn shorten(points: &mut [[u8; POINT]]) -> usize {
    let mut kept = [[0; POINT]; MOST - 1];
    let mut first = kept.len();
    for point in points.iter().rev() {
        if kept[first..].iter().any(|k| k[..SAID] == point[..SAID]) {
            continue;
        }
        first -= 1;
        kept[first] = *point;
        if first == 0 {
            break;
        }
    }
    let kept = &kept[first..];
    points[..kept.len()].copy_from_slice(kept);
    kept.len()
}

/// Places the look in the image at `base`, whose original BLAKE3 is `hash`,
/// unless `LARP_DETAIL_POINTS_GUARD=0`.
///
/// # Safety
/// The image is mapped at `base`, stays so, and no title thread runs yet.
pub unsafe fn install(hash: &str, base: usize) {
    const WITHOUT: &str = "the game may end as a long pause ends";
    if larp_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("vehicle detail: the title's code stays as it is ({SWITCH}=0); {WITHOUT}");
        return;
    }
    if hash != BUILD {
        tracing::debug!("vehicle detail: another build; {WITHOUT}");
        return;
    }
    // SAFETY: by contract, the build the offsets are for.
    match unsafe { place(base) } {
        Ok(()) => tracing::info!("hook: a vehicle's list of detail points has at most {MOST}"),
        Err(why) => tracing::warn!("vehicle detail: {why}; {WITHOUT}"),
    }
}

/// # Safety
/// The code at the offsets above from `base` is mapped, stays so, and no
/// thread runs it.
unsafe fn place(base: usize) -> Result<(), String> {
    let code: [(usize, &[u8]); 3] = [(ADD_AT, &ADD), (STORE_AT, &STORE), (READER_AT, &READER)];
    for (at, bytes) in code {
        // SAFETY: by contract.
        if unsafe { std::slice::from_raw_parts((base + at) as *const u8, bytes.len()) } != bytes {
            return Err(format!("the code at title+{at:#x} is not the code expected"));
        }
    }
    // jmp [rip+0]; the address
    let mut stub = vec![0xff, 0x25, 0, 0, 0, 0];
    stub.extend((room as *const () as u64).to_le_bytes());
    // SAFETY: two whole instructions, compared; the one jump of the function
    // near them goes behind them. `room` does what they do and keeps the rest.
    unsafe { crate::call_stub(base + ROOM_AT, &ROOM, &stub) }
        .map_err(|e| format!("title+{ROOM_AT:#x} not changed: {e}"))
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    use super::*;

    fn point(n: u32, rest: u8) -> [u8; POINT] {
        let mut p = [rest; POINT];
        p[..SAID].fill(7);
        p[..4].copy_from_slice(&n.to_le_bytes());
        p
    }

    fn numbers(points: &[[u8; POINT]]) -> Vec<u32> {
        points.iter().map(|p| u32::from_le_bytes(p[..4].try_into().unwrap())).collect()
    }

    #[test]
    fn a_full_list_and_one_point_more_fit_the_reader() {
        // The vehicle's own place, then the points, a number for each camera.
        const { assert!((1 + MOST) * CAMERAS <= NUMBERS && (2 + MOST) * CAMERAS > NUMBERS) };
        assert_eq!(ADD[5..17], ROOM);
        assert_eq!(ADD_AT + 5, ROOM_AT);
        let to = i32::from_le_bytes(ADD[19..].try_into().unwrap());
        assert_eq!((ADD_AT + ADD.len()).wrapping_add_signed(to as isize), STORE_AT);
        assert_eq!(u32::from_le_bytes(READER[8..].try_into().unwrap()) as usize, NUMBERS);
    }

    #[test]
    fn the_latest_different_points_stay_in_their_order() {
        // The same three points, over and over, with other bytes behind them.
        let mut points: Vec<_> = (0..999).map(|i| point(i % 3, i as u8)).collect();
        assert_eq!(shorten(&mut points), 3);
        assert_eq!(numbers(&points[..3]), [0, 1, 2]);
        // All different.
        let mut points: Vec<_> = (0..500).map(|i| point(i, 0)).collect();
        assert_eq!(shorten(&mut points), MOST - 1);
        assert_eq!(numbers(&points[..MOST - 1]), (500 - MOST as u32 + 1..500).collect::<Vec<_>>());
        assert_eq!(shorten(&mut []), 0);
    }

    /// The title's own code at the place, with the look in it: how many points
    /// there are after 1,000 of them, and that no register but `eax` changed.
    #[test]
    fn a_long_pause_leaves_no_more_than_the_reader_has_room_for() {
        // SAFETY: the test's own memory, never freed, laid out as the title.
        let base = unsafe {
            let base = VirtualAlloc(std::ptr::null(), 0x3d4_5000, MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            assert!(!base.is_null());
            for page in [0x314_b000, 0x3d4_3000] {
                assert!(!VirtualAlloc(base.byte_add(page), 0x1000, MEM_COMMIT, PAGE_EXECUTE_READWRITE).is_null());
            }
            base as usize
        };
        let write = |at: usize, code: &[u8]| {
            // SAFETY: inside the pages above, which nothing runs yet.
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), (base + at) as *mut u8, code.len()) };
        };
        write(STORE_AT, &STORE);
        write(READER_AT, &READER);
        write(ADD_AT, &ADD);
        // The test ends the code behind ADD's `cmp` with: setne al; pop rbp; ret
        // and enters it with: push rbp; mov rbp, rcx; mov ecx, 11h (and so on
        // for r8 to r11); the registers are looked at after.
        let end = ADD_AT + 17;
        let enter: &[u8] = &[
            0x55, 0x48, 0x83, 0xec, 0x50, 0x48, 0x89, 0x54, 0x24, 0x40, 0x48, 0x89, 0xcd, // push rbp; sub rsp, 50h; mov [rsp+40h], rdx; mov rbp, rcx
            0xb9, 0x11, 0, 0, 0, // mov ecx, 11h
            0x41, 0xb8, 0x22, 0, 0, 0, // mov r8d, 22h
            0x41, 0xbb, 0x33, 0, 0, 0, // mov r11d, 33h
        ];
        let leave: &[u8] = &[
            0x0f, 0x95, 0xc0, // setne al
            0x0f, 0xb6, 0xc0, // movzx eax, al
            0x48, 0x01, 0xc8, // add rax, rcx
            0x48, 0x01, 0xd0, // add rax, rdx
            0x4c, 0x01, 0xc0, // add rax, r8
            0x4c, 0x01, 0xd8, // add rax, r11
            0x48, 0x83, 0xc4, 0x50, 0x5d, 0xc3, // add rsp, 50h; pop rbp; ret
        ];
        write(ADD_AT - enter.len(), enter);
        // SAFETY: the code above, which nothing runs yet.
        unsafe { place(base) }.unwrap();
        write(end, leave);
        // SAFETY: the function written above.
        let add: extern "system" fn(*mut u8, u64) -> u64 =
            unsafe { std::mem::transmute(base + ADD_AT - enter.len()) };

        let mut points = vec![[0u8; POINT]; 1_000];
        let mut part = vec![0u64; 0x500 / 8];
        let part = part.as_mut_ptr().cast::<u8>();
        // SAFETY: inside `part`.
        let list = unsafe { &mut *part.add(0x4c8).cast::<List>() };
        *list = List { room: 1_000, count: 0, points: points.as_mut_ptr() };
        for n in 0..1_000u32 {
            // Room: the flags say so, and rcx, rdx, r8 and r11 are the title's.
            assert_eq!(add(part, 0x44), 1 + 0x11 + 0x22 + 0x33 + 0x44, "{n}");
            assert!((list.count as usize) < MOST);
            // SAFETY: the place the title stores to.
            unsafe { list.points.add(list.count as usize).write(point(n, 0)) };
            list.count += 1;
        }
        assert_eq!(list.count as usize, MOST);
        assert_eq!(numbers(&points[..MOST]).last(), Some(&999));
        // A list without room: the title gives it more, as before.
        *list = List { room: 4, count: 4, points: points.as_mut_ptr() };
        assert_eq!(add(part, 0x44), 0x11 + 0x22 + 0x33 + 0x44);
        assert_eq!(list.count, 4);
    }

    #[test]
    fn other_code_and_another_build_are_left_alone() {
        // SAFETY: another build's image is not read or written.
        unsafe { install("0000", 0) };
        let page = vec![0u8; 0x1000];
        // SAFETY: only read, and refused at the first look.
        let refused = unsafe { place((page.as_ptr() as usize).wrapping_sub(ADD_AT)) };
        assert!(refused.unwrap_err().contains("0x314bc8f"));
    }
}
