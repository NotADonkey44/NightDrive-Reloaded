//! The PC's processors, for every crate that sets a default by them.

/// The PC's logical processors over all processor groups, whatever this
/// process may use of them; 0 when the system cannot say.
pub fn logical() -> u32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
        // SAFETY: the call takes a plain number and touches no memory of ours.
        unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

// Set once by title placement before any title thread runs.
static TITLE_LOGICAL: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// Publish the logical processors the title may use under its startup placement.
/// 0 means the eligible set could not be established.
pub fn set_title_logical(processors: u32) {
    let _ = TITLE_LOGICAL.set(processors);
}

/// The title's eligible logical processors, or 0 before placement or when
/// the eligible set is unknown. A system-wide count is not a fallback for
/// scheduling decisions on a constrained process.
pub fn title_logical() -> u32 {
    TITLE_LOGICAL.get().copied().unwrap_or(0)
}
