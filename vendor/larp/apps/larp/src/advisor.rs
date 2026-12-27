//! Startup hardware & driver health advisor for `larp`.
//!
//! Checks (read-only, no admin required, and sub-millisecond but for the
//! card's memory, which is read only when the shader heap is low):
//! 1. Whether an NVIDIA GPU still has the default 512 MiB shader heap (`0x001ABC0F`),
//!    which can cause `0x887A0005` Device Lost crashes.
//! 2. Whether desktop RAM is running below its SMBIOS rated speed (XMP/EXPO off).
//! 3. Whether a drive holding a page file that Windows may still grow has
//!    less than `DISK_RESERVE_MIB` free, so the page file may not grow.
//! 4. Whether the system's commit still free, counting the page files' growth,
//!    is below what a run commits (`RUN_COMMIT_MIB`): a run that reaches
//!    the commit limit crashes.
//!
//! What 2. to 4. weigh and from where they warn is in `larp-pccheck`, which the
//! launcher's PC checks use too.
//!
//! Set `LARP_NO_ADVISOR=1` (or `on` / `true` / `yes`) to silence.

#[cfg(windows)]
use larp_hle::settings::recommend;
use larp_hle::settings::{HeapRead, HeapTarget, nv_heap_command};
#[cfg(windows)]
use larp_pccheck::{DISK_RESERVE_MIB, RUN_COMMIT_MIB, RamSpeed, page_file_advice};

/// Whether `LARP_NO_ADVISOR` silences [`check`], read with
/// [`larp_core::switch::on`] so the words the settings layer maps onto
/// the advisor row (`1` / `true` / `on` / `yes` for `off` there) are the
/// words that silence here too.
#[cfg(any(windows, test))]
fn silenced() -> bool {
    silenced_for(std::env::var_os("LARP_NO_ADVISOR").as_deref())
}

/// `LARP_NO_ADVISOR` already read: the shared switch policy decides.
fn silenced_for(value: Option<&std::ffi::OsStr>) -> bool {
    larp_core::switch::value_on("LARP_NO_ADVISOR", value)
}

#[cfg(windows)]
pub fn check(heap: Option<&HeapRead>, own_exe: Option<&std::path::Path>) {
    if larp_hle::on_wine() || silenced() {
        return;
    }

    // 1. NVIDIA shader heap check. A profile matched by the full path that
    // `nv-profile` does not write gets no command: the start's NVIDIA line
    // already says so.
    if let Some(read) = heap
        && read.mb.is_none_or(|mb| mb < recommend::SHADER_HEAP_ENOUGH_MB)
    {
        let mb = recommend::shader_heap_mb(recommend::hardware().vram_mb);
        let fix = heap_fix_for(own_exe, &read.target, mb);
        if !fix.is_empty() {
            eprintln!("{}", larp_core::i18n::text("advisor.nv_heap_warn"));
            for line in fix {
                eprintln!("{line}");
            }
        }
    }

    // 2. SMBIOS Type 17 RAM speed vs rated speed check (XMP/EXPO off detection)
    if let Some(RamSpeed::Below { configured, rated }) = larp_pccheck::ram_speed() {
        eprintln!("{}", larp_core::i18n::format("advisor.ram_below_rated", &[&configured, &rated]));
    }

    // 3. and 4. The page files' drives and the commit still free.
    let system_drive = std::env::var("SystemDrive")
        .ok()
        .and_then(|d| larp_core::commit::drive_of(&d));
    let advice = page_file_advice(
        larp_core::commit::system_commit(),
        larp_core::commit::page_files().as_deref(),
        system_drive,
        larp_core::commit::drive_free,
    );
    if let Some(low) = advice.low_disk {
        eprintln!(
            "{}",
            larp_core::i18n::format(
                "advisor.page_file_disk_low",
                &[
                    &char::from(low.drive),
                    &low.free_mib,
                    &(DISK_RESERVE_MIB >> 10)
                ]
            )
        );
    }
    if let Some(tight) = advice.tight {
        eprintln!(
            "{}",
            larp_core::i18n::format(
                "advisor.commit_low",
                &[
                    &tight.used_mib,
                    &tight.limit_mib,
                    &tight.free_mib,
                    &(RUN_COMMIT_MIB >> 10)
                ]
            )
        );
        // A drive that blocks page-file growth (either under the page-file
        // drive reserve or capping growth below the page file's maximum) is
        // the cause to fix first; otherwise the page file's configured size is.
        let fix = match advice.disk_fix {
            Some(drive) => {
                larp_core::i18n::format("advisor.commit_low_fix_disk", &[&char::from(drive)])
            }
            None => larp_core::i18n::format("advisor.commit_low_fix", &[&tight.short_gib]),
        };
        eprintln!("{fix}");
    }
}

/// The advisor's lines that raise the heap to `mb` for `target`, with the
/// executable resolved for [`nv_heap_fix`], preferring `own_exe` captured
/// before `LARP_HOST_NAME` masks `std::env::current_exe()`.
pub(crate) fn heap_fix_for(own_exe: Option<&std::path::Path>, target: &HeapTarget, mb: u32) -> Vec<String> {
    let fallback;
    let exe = match own_exe {
        Some(path) => Some(path),
        None => {
            fallback = std::env::current_exe().ok();
            fallback.as_deref()
        }
    };
    nv_heap_fix(exe, target, mb)
}

/// The shader heap fix with this `larp.exe` named in full. An administrator
/// PowerShell starts in `System32`, where a bare `larp.exe` is not found.
/// An executable in another program's profile gets both choices, since the
/// plain command is refused there; one matched by its full path to a profile
/// the command does not write gets none.
fn nv_heap_fix(exe: Option<&std::path::Path>, target: &HeapTarget, mb: u32) -> Vec<String> {
    use larp_core::i18n::format;
    let exe = exe.map_or_else(|| "larp.exe".to_owned(), |path| path.display().to_string());
    match target {
        HeapTarget::Ours => vec![format("advisor.nv_heap_fix", &[&nv_heap_command(&exe, mb, false)])],
        HeapTarget::Existing(name) => vec![
            format("advisor.nv_heap_existing_profile", &[name]),
            format("advisor.nv_heap_fix_reassign", &[&nv_heap_command(&exe, mb, false)]),
            format("advisor.nv_heap_fix_existing", &[name, &nv_heap_command(&exe, mb, true)]),
        ],
        HeapTarget::ByPath => Vec::new(),
    }
}

#[cfg(not(windows))]
pub fn check(_heap: Option<&HeapRead>, _own_exe: Option<&std::path::Path>) {}

#[cfg(test)]
mod tests {
    use super::{HeapTarget, nv_heap_command};

    const ADVISED_HEAP_MB: u32 = 2048;

    #[test]
    fn no_advisor_switch_words_silence_the_advisor() {
        for word in ["1", "on", "ON", "true", "True", "yes", " YES "] {
            assert!(
                super::silenced_for(Some(std::ffi::OsStr::new(word))),
                "{word:?} should silence the advisor"
            );
        }
        for word in ["0", "off", "OFF", "false", "no", ""] {
            assert!(
                !super::silenced_for(Some(std::ffi::OsStr::new(word))),
                "{word:?} should not silence the advisor"
            );
        }
        assert!(
            !super::silenced_for(None),
            "unset should not silence the advisor"
        );
    }

    #[test]
    fn heap_command_is_the_bare_path_when_no_quoting_is_needed() {
        assert_eq!(
            nv_heap_command(r"D:\Games\Larp\bin\larp.exe", 2048, false),
            r"D:\Games\Larp\bin\larp.exe nv-profile --mb 2048"
        );
    }

    #[test]
    fn heap_command_single_quotes_a_path_with_a_space() {
        assert_eq!(
            nv_heap_command(r"C:\Games\My Larp\Larp\bin\larp.exe", 2048, false),
            r"& 'C:\Games\My Larp\Larp\bin\larp.exe' nv-profile --mb 2048"
        );
    }

    #[test]
    fn heap_command_keeps_dollar_literal_and_doubles_single_quotes() {
        assert_eq!(
            nv_heap_command(r"D:\$old\O'Neil\larp.exe", 2048, false),
            r"& 'D:\$old\O''Neil\larp.exe' nv-profile --mb 2048"
        );
        assert_eq!(
            nv_heap_command("D:\\a`b\\O\u{2019}s\\larp.exe", 2048, false),
            "& 'D:\\a`b\\O\u{2019}\u{2019}s\\larp.exe' nv-profile --mb 2048"
        );
    }

    /// The opt-in goes after the size, in the quoted form too, as
    /// `larp nv-profile` takes it (`main.rs`'s parser tests).
    #[test]
    fn heap_command_appends_the_existing_profile_opt_in_and_the_size() {
        assert_eq!(
            nv_heap_command(r"D:\Games\Larp\bin\victory.exe", 1024, true),
            r"D:\Games\Larp\bin\victory.exe nv-profile --mb 1024 --allow-existing-profile"
        );
        assert_eq!(
            nv_heap_command(r"C:\My Games\victory.exe", 2048, true),
            r"& 'C:\My Games\victory.exe' nv-profile --mb 2048 --allow-existing-profile"
        );
    }

    #[test]
    fn heap_fix_without_a_path_still_gives_a_command() {
        let fix = super::nv_heap_fix(None, &HeapTarget::Ours, ADVISED_HEAP_MB);
        assert_eq!(fix.len(), 1, "{fix:?}");
        assert!(fix[0].ends_with("larp.exe nv-profile --mb 2048"), "{fix:?}");
    }

    #[test]
    fn heap_fix_for_prefers_pre_alias_path() {
        let own = std::path::Path::new(r"D:\Games\Larp\bin\larp.exe");
        let fix = super::heap_fix_for(Some(own), &HeapTarget::Ours, ADVISED_HEAP_MB);
        assert!(fix[0].ends_with(r"D:\Games\Larp\bin\larp.exe nv-profile --mb 2048"), "{fix:?}");
    }

    /// An executable the driver lists in another program's profile: the
    /// plain command is refused there (`nvprofile::install_with`), so the
    /// advisor names the profile and gives the opt-in as a separate choice
    /// instead of only the refused command.
    #[test]
    fn heap_fix_in_an_existing_profile_names_it_and_gives_both_choices() {
        let own = std::path::Path::new(r"D:\Games\Larp\bin\victory.exe");
        let target = HeapTarget::Existing("Some Other Game".to_owned());
        let fix = super::nv_heap_fix(Some(own), &target, ADVISED_HEAP_MB);
        assert_eq!(fix.len(), 3, "{fix:?}");
        assert!(fix[0].contains("\"Some Other Game\""), "{fix:?}");
        assert!(
            fix[1].ends_with(r"D:\Games\Larp\bin\victory.exe nv-profile --mb 2048"),
            "the plain command, after a reassignment: {fix:?}"
        );
        assert!(fix[1].contains("NVIDIA Profile Inspector"), "{fix:?}");
        assert!(fix[2].contains("\"Some Other Game\""), "{fix:?}");
        assert!(
            fix[2].ends_with(r"D:\Games\Larp\bin\victory.exe nv-profile --mb 2048 --allow-existing-profile"),
            "the opt-in, said as one: {fix:?}"
        );
        assert_eq!(
            fix.iter().filter(|line| line.contains("--allow-existing-profile")).count(),
            1,
            "only the explicit choice opts in: {fix:?}"
        );
    }

    /// larp's own profile (control): one plain command, no opt-in.
    #[test]
    fn heap_fix_in_larps_own_profile_never_opts_in() {
        let own = std::path::Path::new(r"D:\Games\Larp\bin\larp.exe");
        let fix = super::nv_heap_fix(Some(own), &HeapTarget::Ours, ADVISED_HEAP_MB);
        assert_eq!(fix.len(), 1, "{fix:?}");
        assert!(!fix[0].contains("--allow-existing-profile"), "{fix:?}");
    }

    /// A full-path match `nv-profile` cannot write gets no command at all.
    #[test]
    fn heap_fix_for_a_profile_matched_by_path_gives_no_command() {
        let own = std::path::Path::new(r"D:\Games\Larp\bin\larp.exe");
        assert!(super::nv_heap_fix(Some(own), &HeapTarget::ByPath, ADVISED_HEAP_MB).is_empty());
    }
}
