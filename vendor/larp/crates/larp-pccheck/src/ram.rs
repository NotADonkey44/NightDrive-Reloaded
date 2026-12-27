//! The speed the memory modules run at, from the tables the PC's firmware gives
//! Windows (SMBIOS).

/// The speed of the system memory, in MT/s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RamSpeed {
    /// The slowest module's speed; none runs meaningfully below its rating.
    At(u16),
    /// The slowest module below its rating (e.g. 2133 of 3200): the memory
    /// profile (XMP, EXPO) is off.
    Below { configured: u16, rated: u16 },
}

/// The speed the memory runs at, or `None` when the firmware's tables cannot
/// be read or name none.
#[cfg(windows)]
pub fn ram_speed() -> Option<RamSpeed> {
    use windows_sys::Win32::System::SystemInformation::GetSystemFirmwareTable;
    const RSMB: u32 = u32::from_be_bytes(*b"RSMB");
    // SAFETY: a null buffer of size 0 only asks for the size.
    let size = unsafe { GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0) };
    if !(16..=4 * 1024 * 1024).contains(&size) {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` is `size` writable bytes for the call.
    let got = unsafe { GetSystemFirmwareTable(RSMB, 0, buf.as_mut_ptr(), size) };
    if got < 16 || got > size {
        return None;
    }
    // RawSMBIOSData header is 8 bytes; table data starts at offset 8.
    parse_smbios_ram(&buf[8..got as usize])
}

/// The speed the memory runs at: not read outside Windows.
#[cfg(not(windows))]
pub fn ram_speed() -> Option<RamSpeed> {
    None
}

/// Parses raw SMBIOS table bytes (after the 8-byte `RawSMBIOSData` header)
/// for Type 17 (Memory Device) entries: the slowest one running meaningfully
/// below its rated speed, or else the slowest speed given at all. `None` when
/// no fitted module gives one.
#[cfg(any(windows, test))]
fn parse_smbios_ram(data: &[u8]) -> Option<RamSpeed> {
    let mut i = 0usize;
    let mut slowest: Option<u16> = None;
    let mut worst: Option<(u16, u16)> = None;
    while i + 4 <= data.len() {
        let kind = data[i];
        let len = data[i + 1] as usize;
        if len < 4 || i + len > data.len() {
            break;
        }
        // SMBIOS Type 17: Memory Device
        // Offset 0x0C: Size (u16; 0 = empty slot, 0xFFFF = unknown)
        // Offset 0x15: Speed (rated MT/s, u16)
        // Offset 0x20: Configured Memory Speed (MT/s, u16, SMBIOS 2.7+)
        if kind == 17 && len >= 0x22 {
            let mem_size = u16::from_le_bytes([data[i + 0x0C], data[i + 0x0D]]);
            let rated = u16::from_le_bytes([data[i + 0x15], data[i + 0x16]]);
            let configured = u16::from_le_bytes([data[i + 0x20], data[i + 0x21]]);
            let fitted = mem_size != 0 && mem_size != 0xFFFF;
            if fitted && (800..20000).contains(&configured) {
                slowest = Some(slowest.map_or(configured, |s| s.min(configured)));
            }
            if fitted
                && (2400..20000).contains(&rated)
                && configured >= 1600
                && configured.saturating_add(200) < rated
            {
                worst = Some(match worst {
                    Some((c, r)) if c <= configured => (c, r),
                    _ => (configured, rated),
                });
            }
        }
        // Advance past formatted area + double-NUL string section.
        let mut j = i + len;
        let mut terminated = false;
        while j + 1 < data.len() {
            if data[j] == 0 && data[j + 1] == 0 {
                j += 2;
                terminated = true;
                break;
            }
            j += 1;
        }
        if !terminated {
            break;
        }
        i = j;
    }
    match worst {
        Some((configured, rated)) => Some(RamSpeed::Below { configured, rated }),
        None => slowest.map(RamSpeed::At),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The module below its rating, as `larp.exe` warns of it.
    fn below(table: &[u8]) -> Option<(u16, u16)> {
        match parse_smbios_ram(table) {
            Some(RamSpeed::Below { configured, rated }) => Some((configured, rated)),
            _ => None,
        }
    }

    fn type17(mem_size: u16, rated: u16, configured: u16, strings: &[u8]) -> Vec<u8> {
        let mut t = vec![0u8; 0x28];
        t[0] = 17;
        t[1] = t.len() as u8;
        t[0x0C..0x0E].copy_from_slice(&mem_size.to_le_bytes());
        t[0x15..0x17].copy_from_slice(&rated.to_le_bytes());
        t[0x20..0x22].copy_from_slice(&configured.to_le_bytes());
        if strings.is_empty() {
            t.extend_from_slice(&[0, 0]);
        } else {
            t.extend_from_slice(strings);
            t.push(0);
        }
        t
    }

    #[test]
    fn detects_xmp_off_and_picks_slowest_populated_dimm() {
        let mut table = Vec::new();
        // Type 0 header with a string section before Type 17 entries.
        table.extend_from_slice(&[0, 8, 0, 0, 0, 0, 0, 0]);
        table.extend_from_slice(b"BIOS\0\0");
        // Populated DIMM at rated speed (3200/3200): no warning.
        table.extend_from_slice(&type17(16384, 3200, 3200, b"DIMM_A1\0"));
        assert_eq!(below(&table), None);

        // Add two underclocked DIMMs: 2666/3600 and 2133/3200 -> reports slowest (2133, 3200).
        table.extend_from_slice(&type17(16384, 3600, 2666, b"DIMM_A2\0"));
        table.extend_from_slice(&type17(16384, 3200, 2133, b"DIMM_B2\0"));
        assert_eq!(below(&table), Some((2133, 3200)));
    }

    #[test]
    fn ignores_empty_and_unknown_size_slots() {
        let mut table = Vec::new();
        table.extend_from_slice(&type17(0, 3200, 2133, &[]));
        table.extend_from_slice(&type17(0xFFFF, 3200, 2133, &[]));
        assert_eq!(below(&table), None);
    }

    #[test]
    fn ignores_out_of_range_configured_speeds_without_overflowing() {
        for configured in [u16::MAX - 100, u16::MAX] {
            let table = type17(16384, 3200, configured, &[]);
            assert_eq!(below(&table), None);
        }
    }

    #[test]
    fn handles_truncated_and_malformed_tables_without_panicking() {
        assert_eq!(below(&[]), None);
        assert_eq!(below(&[17, 2, 0, 0]), None);
        assert_eq!(below(&[17, 0x28, 0, 0, 0, 0]), None);
        // Valid Type 17 header without double-NUL terminator terminates cleanly.
        let mut unterminated = type17(16384, 3200, 2133, &[]);
        unterminated.pop();
        assert_eq!(below(&unterminated), Some((2133, 3200)));
    }

    #[test]
    fn a_speed_at_its_rating_is_told_apart_from_none_given() {
        let mut table = type17(16384, 6000, 6000, &[]);
        table.extend_from_slice(&type17(16384, 6000, 5900, &[]));
        // An empty slot's speed does not count.
        table.extend_from_slice(&type17(0, 3200, 2133, &[]));
        assert_eq!(parse_smbios_ram(&table), Some(RamSpeed::At(5900)));
        // No module, no speed given (0) or a filler (0xFFFF): not known.
        assert_eq!(parse_smbios_ram(&[]), None);
        assert_eq!(parse_smbios_ram(&type17(0, 3200, 3200, &[])), None);
        assert_eq!(parse_smbios_ram(&type17(16384, 3200, 0, &[])), None);
        assert_eq!(parse_smbios_ram(&type17(16384, 3200, u16::MAX, &[])), None);
    }

    #[test]
    fn the_speed_read_on_this_machine_is_a_speed_or_none() {
        if let Some(RamSpeed::At(speed) | RamSpeed::Below { configured: speed, .. }) = ram_speed() {
            assert!((800..20000).contains(&speed), "{speed}");
        }
    }
}
