// SPDX-License-Identifier: GPL-3.0-or-later
//! Asks Windows for what the checks need. Nothing is changed, no administrator rights are
//! needed, and nothing leaves the PC.

use super::{Reading, Role};
use std::path::{Path, PathBuf};

/// Everything the page shows. `card` is the name of the graphics card. Can wait for a
/// sleeping hard disk, so not for the thread that draws.
pub fn read(card: &str, folders: &[(Role, PathBuf)]) -> Reading {
    Reading {
        ram_speed: larp_pccheck::ram_speed(),
        driver_date: driver_date(card),
        card_window: larp_pccheck::unique_card_window(card, &larp_pccheck::card_windows()),
        developer_mode: larp_pccheck::developer_mode(),
        power_saver: super::super::preflight::read().power_saver_active,
        drives: drives(folders),
        ..memory()
    }
}

/// Only what the question before Play is made from: the memory and the drive with the
/// saves, as they are at this moment.
pub fn read_dangers(saves: &Path) -> Reading {
    Reading {
        drives: drives(&[(Role::Saves, saves.to_owned())]),
        ..memory()
    }
}

fn memory() -> Reading {
    let page_files = larp_pccheck::page_files();
    let mut letters: Vec<u8> = page_files.iter().flatten().filter_map(|f| f.drive).collect();
    letters.sort_unstable();
    letters.dedup();
    Reading {
        commit: larp_pccheck::system_commit(),
        page_drives: letters
            .into_iter()
            .filter_map(|l| Some((l, larp_pccheck::drive_free(l)?)))
            .collect(),
        page_files,
        ..Reading::default()
    }
}

fn drives(folders: &[(Role, PathBuf)]) -> Vec<(Role, larp_pccheck::Drive)> {
    folders
        .iter()
        .filter_map(|(role, dir)| Some((*role, larp_pccheck::drive_of_path(dir)?)))
        .collect()
}

/// The date the driver of the card named `card` was made, from where Windows keeps what
/// is installed.
#[cfg(windows)]
fn driver_date(card: &str) -> Option<u64> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let class = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(super::super::gpu::DISPLAY_CLASS)
        .ok()?;
    // A card that was in another slot before has an older entry too.
    class
        .enum_keys()
        .flatten()
        .filter_map(|k| {
            let key = class.open_subkey(k).ok()?;
            let name: String = key.get_value("DriverDesc").ok()?;
            let date: String = key.get_value("DriverDate").ok()?;
            (name == card).then(|| parse_date(&date)).flatten()
        })
        .max()
}

#[cfg(not(windows))]
fn driver_date(_card: &str) -> Option<u64> {
    None
}

/// Unix seconds of a day written as Windows does for a driver, `10-14-2026`: month, day
/// and year whatever the player's language.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn parse_date(date: &str) -> Option<u64> {
    let mut parts = date.trim().split('-').map(|p| p.parse::<u32>().ok());
    let (month, day, year) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    let text = format!("{year:04}-{month:02}-{day:02}T00:00:00Z");
    super::super::timefmt::parse_rfc3339(&text).map(|s| s as u64)
}
