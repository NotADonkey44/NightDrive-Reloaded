//! What decides whether the processor can write into the graphics card's
//! memory directly: the size of the card's window (Resizable BAR), and
//! Windows' Developer Mode, without which a Windows before 11 24H2 keeps
//! such memory from a program.

/// The first build of Windows that gives it to every program (11 24H2).
pub const CARD_MEMORY_FROM_BUILD: u32 = 26_100;
/// A card without Resizable BAR shows this much of its memory, or less.
const PLAIN_WINDOW: u64 = 256 << 20;

/// Whether a card whose largest window has `bytes` has Resizable BAR on.
pub fn resizable_bar(bytes: u64) -> bool {
    bytes > PLAIN_WINDOW
}

/// Whether Windows' Developer Mode is on.
#[cfg(windows)]
pub fn developer_mode() -> Option<bool> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    let (mut on, mut size) = (0u32, 4u32);
    // SAFETY: constant names; a u32 and its size to fill.
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows_sys::w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModelUnlock"),
            windows_sys::w!("AllowDevelopmentWithoutDevLicense"),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut on).cast(),
            &mut size,
        )
    };
    match read {
        ERROR_SUCCESS => Some(on != 0),
        // Never switched on.
        ERROR_FILE_NOT_FOUND => Some(false),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn developer_mode() -> Option<bool> {
    None
}

/// The largest window of each present card, by name. An unreadable window
/// still counts towards a shared name. Empty under Wine, which lacks
/// `CM_Get_First_Log_Conf`, or if we cannot identify every card.
#[cfg(windows)]
pub fn card_windows() -> Vec<(String, Option<u64>)> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_GETIDLIST_FILTER_CLASS, CM_GETIDLIST_FILTER_PRESENT, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW,
        CR_SUCCESS,
    };
    if crate::wine::on_wine() {
        return Vec::new();
    }
    // The class of display adapters.
    let class = windows_sys::w!("{4d36e968-e325-11ce-bfc1-08002be10318}");
    let flags = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let mut len = 0u32;
    // SAFETY: a constant name and a u32 to fill; then a buffer of the length given.
    let ids = unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut len, class, flags) != CR_SUCCESS {
            return Vec::new();
        }
        let mut ids = vec![0u16; len as usize];
        if CM_Get_Device_ID_ListW(class, ids.as_mut_ptr(), len, flags) != CR_SUCCESS {
            return Vec::new();
        }
        ids
    };
    named_windows(&ids, card_name, largest_window)
}

/// No Windows adapter information on this platform.
#[cfg(not(windows))]
pub fn card_windows() -> Vec<(String, Option<u64>)> {
    Vec::new()
}

/// The window in bytes, only when one adapter has this name and its range is known.
pub fn unique_card_window(card: &str, windows: &[(String, Option<u64>)]) -> Option<u64> {
    let mut matches = windows.iter().filter(|(name, _)| name == card);
    let (_, window) = matches.next()?;
    if matches.next().is_some() { None } else { *window }
}

#[cfg(any(windows, test))]
fn named_windows(
    ids: &[u16],
    identify: impl Fn(&[u16]) -> Option<(String, u32)>,
    window: impl Fn(u32) -> Option<u64>,
) -> Vec<(String, Option<u64>)> {
    let mut cards = Vec::new();
    for id in ids.split(|&c| c == 0).filter(|id| !id.is_empty()) {
        // Without a name we cannot establish uniqueness for any other card.
        let Some((name, device)) = identify(id) else { return Vec::new() };
        cards.push((name, window(device)));
    }
    cards
}

#[cfg(windows)]
fn card_name(id: &[u16]) -> Option<(String, u32)> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_DRP_DEVICEDESC, CM_Get_DevNode_Registry_PropertyW, CM_LOCATE_DEVNODE_NORMAL,
        CM_Locate_DevNodeW, CR_SUCCESS,
    };
    let id: Vec<u16> = id.iter().copied().chain([0]).collect();
    let mut device = 0u32;
    let mut name = [0u16; 256];
    let mut size = size_of_val(&name) as u32;
    // SAFETY: a name ended by 0, places to fill, and a buffer with its size in bytes.
    unsafe {
        if CM_Locate_DevNodeW(&mut device, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS
            || CM_Get_DevNode_Registry_PropertyW(
                device,
                CM_DRP_DEVICEDESC,
                std::ptr::null_mut(),
                name.as_mut_ptr().cast(),
                &mut size,
                0,
            ) != CR_SUCCESS
        {
            return None;
        }
    }
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    (len != 0).then(|| (String::from_utf16_lossy(&name[..len]), device))
}

#[cfg(windows)]
fn largest_window(device: u32) -> Option<u64> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        ALLOC_LOG_CONF, CM_Free_Log_Conf_Handle, CM_Free_Res_Des_Handle, CM_Get_First_Log_Conf,
        CM_Get_Next_Res_Des, CM_Get_Res_Des_Data, CR_NO_MORE_RES_DES, CR_SUCCESS, ResType_Mem, ResType_MemLarge,
    };
    let mut config = 0usize;
    // SAFETY: the device came from CM_Locate_DevNodeW and config receives the handle.
    if unsafe { CM_Get_First_Log_Conf(&mut config, device, ALLOC_LOG_CONF) } != CR_SUCCESS {
        return None;
    }
    let mut largest = 0;
    let mut complete = true;
    // The second kind is for ranges whose length does not fit 32 bits.
    for kind in [ResType_Mem, ResType_MemLarge] {
        let mut at = config;
        loop {
            let mut next = 0usize;
            // SAFETY: the configuration, or a range of it, both still held.
            let found = unsafe { CM_Get_Next_Res_Des(&mut next, at, kind, std::ptr::null_mut(), 0) };
            if at != config {
                // SAFETY: a range from the call before, not used again.
                unsafe { CM_Free_Res_Des_Handle(at) };
            }
            if found != CR_SUCCESS {
                complete &= found == CR_NO_MORE_RES_DES;
                break;
            }
            at = next;
            // The head of `MEM_DES` and `MEM_LARGE_DES`: count and type, first and last address.
            let mut range = [0u64; 32];
            // SAFETY: a held range; a buffer with its size in bytes.
            let read = unsafe { CM_Get_Res_Des_Data(at, range.as_mut_ptr().cast(), size_of_val(&range) as u32, 0) };
            // A missing range could have been the largest one.
            let bytes = range_len(range[1], range[2]);
            complete &= read == CR_SUCCESS && bytes != 0;
            largest = largest.max(bytes);
        }
    }
    // SAFETY: from the call above, not used again.
    unsafe { CM_Free_Log_Conf_Handle(config) };
    (complete && largest != 0).then_some(largest)
}

/// The length of a range from its first to its last address.
#[cfg_attr(not(windows), allow(dead_code))]
fn range_len(first: u64, last: u64) -> u64 {
    if last > first { (last - first).checked_add(1).unwrap_or(0) } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_of_256_mib_is_that_of_a_card_without_resizable_bar() {
        assert!(!resizable_bar(range_len(0xC000_0000, 0xCFFF_FFFF)));
        assert!(resizable_bar(range_len(0x40_0000_0000, 0x41_FFFF_FFFF)));
        assert_eq!(range_len(0, 0), 0);
        assert_eq!(range_len(5, 4), 0);
        assert_eq!(range_len(0, u64::MAX), 0);
    }

    #[test]
    fn an_unreadable_window_still_counts_as_a_second_card() {
        let cards = |ids: &[u16]| named_windows(
            ids,
            |id| (id[0] != 3).then(|| ("card".into(), u32::from(id[0]))),
            |device| (device == 1).then_some(256 << 20),
        );
        assert_eq!(unique_card_window("card", &cards(&[1, 0, 0])), Some(256 << 20));
        assert_eq!(unique_card_window("card", &cards(&[2, 0, 0])), None);
        assert!(cards(&[1, 0, 3, 0, 0]).is_empty(), "the second name is unknown");
        for ids in [[1, 0, 2, 0, 0], [2, 0, 1, 0, 0]] {
            let found = cards(&ids);
            assert_eq!(found.len(), 2);
            assert!(found.contains(&("card".into(), None)));
            assert_eq!(unique_card_window("card", &found), None);
        }
    }

    #[test]
    fn the_cards_of_this_machine_have_names_and_windows() {
        for (name, bytes) in card_windows() {
            assert!(!name.is_empty());
            let Some(bytes) = bytes else { continue };
            println!("{name}: {} MiB, Resizable BAR {}", bytes >> 20, resizable_bar(bytes));
            assert!(bytes.is_power_of_two(), "{name:?}: {bytes:#x}");
        }
        println!("Developer Mode: {:?}", developer_mode());
        assert!(!crate::wine::on_wine() || card_windows().is_empty(), "Wine is not asked");
    }
}
