// SPDX-License-Identifier: GPL-3.0-or-later
// Windows privilege detection and elevation flow adapted from larp-more-better v0.8.1.
//! Large (2 MiB) memory pages for the game's own heap, off until the player turns them on.
//!
//! Windows gives them only to a program whose account has the right "Lock pages in memory"
//! (`SeLockMemoryPrivilege`). This module reads whether the launcher has it, and gives it to
//! the player's account or takes it back through one UAC prompt. The game is told with
//! [`ENV_MIMALLOC_LARGE_PAGES`].
//!
//! What they cost: mimalloc takes such memory a whole arena (1 GiB and more) at a time, Windows
//! keeps it in RAM, and none of it goes back before the game ends. So they need a PC with
//! [`LEAST_RAM_GB`] and the player's own choice.

use anyhow::{Context, Result, ensure};

/// Windows privilege name required for `VirtualAlloc(..., MEM_LARGE_PAGES)` and
/// mimalloc large OS pages.
pub const PRIVILEGE_NAME: &str = "SeLockMemoryPrivilege";

/// Environment variable consumed by mimalloc v3 before `main()` to enable
/// 2 MiB OS large pages for the Rust heap (silently falls back to 4 KiB if the
/// process token lacks `SeLockMemoryPrivilege`).
pub const ENV_MIMALLOC_LARGE_PAGES: &str = "MIMALLOC_ALLOW_LARGE_OS_PAGES";

/// The memory of a PC, in GB as sold, from which the game may keep what it takes.
pub const LEAST_RAM_GB: u64 = 32;

/// Read-only status of `SeLockMemoryPrivilege` on the current process token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LargePageStatus {
    /// Current process token holds `SeLockMemoryPrivilege` (present in
    /// `TokenPrivileges`; `larp.exe` / mimalloc can enable it at runtime).
    Available,
    /// The account is an administrator with UAC on. Windows strips
    /// `SeLockMemoryPrivilege` from the token its programs normally get, also
    /// after the right was given, so there is nothing to give here.
    AdministratorAccount,
    /// Current process token does not hold `SeLockMemoryPrivilege`.
    NeedsPrivilege,
    /// Status could not be queried (non-Windows host or Win32 query error).
    Unknown,
}

/// What became of a request to change the account's right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The account has the right from its next sign-in on.
    Granted,
    /// The right was already there.
    AlreadyAvailable,
    /// The account loses the right with its next sign-in.
    Removed,
    /// The account itself has no such right: a group it belongs to gives it. Nothing changed.
    FromAGroup,
    /// User canceled the UAC prompt; no system changes were made.
    Canceled,
}

/// The two changes the elevated launcher can make, each for one account and this one right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Grant,
    Remove,
}

impl Change {
    const ALL: [Change; 2] = [Change::Grant, Change::Remove];

    /// The argument that starts the launcher for this change, before the account's SID.
    pub const fn flag(self) -> &'static str {
        match self {
            Change::Grant => "--grant-large-pages",
            Change::Remove => "--remove-large-pages",
        }
    }

    /// The change that a start of the launcher is for, when it is for one.
    pub fn of_flag(arg: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|change| change.flag() == arg)
    }
}

/// What Settings says about large pages on this PC and account, and with that what it offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// [`ENV_MIMALLOC_LARGE_PAGES`] has this value already, by the player's own hand.
    SetByHand(String),
    /// The PC has this many GB, less than [`LEAST_RAM_GB`].
    TooLittleMemory(u64),
    /// Windows keeps the right from the programs of this account.
    AdministratorAccount,
    /// The account has to get the right first.
    NeedsRight,
    /// Large pages can be turned on and off.
    Ready,
    /// Windows did not say.
    Unknown,
}

/// What there is to choose. `by_hand` is the value of [`ENV_MIMALLOC_LARGE_PAGES`] from
/// `user.env` or the environment, an empty one included: such a line always decides.
pub fn choice(status: LargePageStatus, ram_mb: u64, by_hand: Option<String>) -> Choice {
    if let Some(value) = by_hand {
        return Choice::SetByHand(value);
    }
    // Windows reports a little less than what is built in.
    let ram_gb = (ram_mb + 512) >> 10;
    if ram_gb < LEAST_RAM_GB {
        return Choice::TooLittleMemory(ram_gb);
    }
    match status {
        LargePageStatus::Available => Choice::Ready,
        LargePageStatus::AdministratorAccount => Choice::AdministratorAccount,
        LargePageStatus::NeedsPrivilege => Choice::NeedsRight,
        LargePageStatus::Unknown => Choice::Unknown,
    }
}

/// Strictly validate a Windows SID string matching `^S-1-[0-9]+(-[0-9]+)*$`.
///
/// Rejects empty strings, non-ASCII characters, leading `*`, quotes, commas,
/// whitespace, newlines, and overly long inputs so no command-line or SID
/// injection is possible.
pub fn is_valid_sid(sid: &str) -> bool {
    if sid.len() > 184 {
        return false;
    }
    let Some(rest) = sid.strip_prefix("S-1-") else {
        return false;
    };
    let mut parts = rest.split('-');
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    true
}

/// Classify `LargePageStatus` from `TokenPrivileges` presence and whether Windows
/// keeps two tokens for the account, as it does for an administrator with UAC on.
pub fn classify_token_status(has_lock_memory_priv: bool, two_tokens: bool) -> LargePageStatus {
    if has_lock_memory_priv {
        LargePageStatus::Available
    } else if two_tokens {
        LargePageStatus::AdministratorAccount
    } else {
        LargePageStatus::NeedsPrivilege
    }
}

/// What the elevated launcher's exit code says of the change it was started for.
fn outcome(change: Change, exit_code: u32) -> Result<Outcome> {
    match (change, exit_code) {
        (Change::Grant, 0) => Ok(Outcome::Granted),
        (Change::Remove, 0) => Ok(Outcome::Removed),
        // ERROR_FILE_NOT_FOUND, LSA's answer for an account that has no right of its own.
        (Change::Remove, 2) => Ok(Outcome::FromAGroup),
        (_, code) => anyhow::bail!("{}", format_win32_error_code(code)),
    }
}

/// Build safe, injection-proof CLI arguments for the launcher's elevated start.
pub fn format_runas_params(change: Change, sid: &str) -> Result<String> {
    ensure!(is_valid_sid(sid), "Invalid Windows SID: {sid}");
    Ok(format!("{} {sid}", change.flag()))
}

/// Encode a Windows privilege name for `LSA_UNICODE_STRING`.
///
/// Returns `(utf16_with_nul, length_bytes, max_length_bytes)` where
/// `length_bytes` excludes the terminating NUL and `max_length_bytes` includes
/// it, matching the Win32 `LSA_UNICODE_STRING` contract.
pub fn encode_lsa_privilege_utf16(name: &str) -> Result<(Vec<u16>, u16, u16)> {
    ensure!(
        !name.is_empty() && !name.contains('\0'),
        "Invalid LSA privilege name"
    );
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    let byte_len = wide
        .len()
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok())
        .context("LSA privilege name exceeds u16 byte length")?;
    wide.push(0);
    let max_byte_len = wide
        .len()
        .checked_mul(2)
        .and_then(|n| u16::try_from(n).ok())
        .context("LSA privilege name exceeds u16 maximum byte length")?;
    Ok((wide, byte_len, max_byte_len))
}

/// Format a nonzero Win32 error code returned from the elevated LSA worker.
pub fn format_win32_error_code(code: u32) -> String {
    match code {
        5 => "Access denied (Win32 error 5)".into(),
        87 => "Invalid parameter (Win32 error 87)".into(),
        1317 => "Account does not exist (Win32 error 1317)".into(),
        1337 => "Invalid Windows SID (Win32 error 1337)".into(),
        other => format!("Win32 error {other} (0x{other:08X})"),
    }
}

/// Query whether the current process token holds `SeLockMemoryPrivilege`, and if
/// not whether the account could get it.
pub fn detect_status() -> LargePageStatus {
    #[cfg(windows)]
    {
        win::detect_status()
    }
    #[cfg(not(windows))]
    {
        LargePageStatus::Unknown
    }
}

/// Gives the right to the account the launcher runs under, or takes it back, through one UAC
/// prompt. The SID is that of the player's own account also when another administrator agrees.
pub fn change_for_current_user(change: Change) -> Result<Outcome> {
    #[cfg(windows)]
    {
        win::change_for_current_user(change)
    }
    #[cfg(not(windows))]
    {
        let _ = change;
        anyhow::bail!("Large pages are a setting of Windows.")
    }
}

/// The elevated start: makes the change and returns `0` or the Win32 error code, which is the
/// exit code for the launcher that waits for it.
pub fn apply_elevated(change: Change, sid: &str) -> u32 {
    if !is_valid_sid(sid) {
        return 87; // ERROR_INVALID_PARAMETER
    }
    #[cfg(windows)]
    {
        win::apply_elevated(change, sid)
    }
    #[cfg(not(windows))]
    {
        let _ = change;
        50 // ERROR_NOT_SUPPORTED
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use core::ffi::c_void;
    use windows::{
        Win32::{
            Foundation::{
                CloseHandle, ERROR_CANCELLED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER,
                HANDLE, HLOCAL, LUID, LocalFree, RPC_E_CHANGED_MODE, WAIT_OBJECT_0, WAIT_TIMEOUT,
            },
            Security::{
                Authentication::Identity::{
                    LSA_HANDLE, LSA_OBJECT_ATTRIBUTES, LSA_UNICODE_STRING, LsaAddAccountRights,
                    LsaClose, LsaNtStatusToWinError, LsaOpenPolicy, LsaRemoveAccountRights,
                    POLICY_CREATE_ACCOUNT, POLICY_LOOKUP_NAMES,
                },
                Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW},
                GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, PSID,
                SE_LOCK_MEMORY_NAME, TOKEN_ELEVATION_TYPE, TOKEN_PRIVILEGES, TOKEN_QUERY,
                TOKEN_USER, TokenElevationType, TokenElevationTypeDefault, TokenPrivileges,
                TokenUser,
            },
            System::{
                Com::{
                    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
                    CoUninitialize,
                },
                Threading::{
                    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
                },
            },
            UI::{
                Shell::{
                    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
                },
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
        core::{HSTRING, PCWSTR, PWSTR, w},
    };

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: the guard owns this open handle and closes it once.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct LocalMemGuard(*mut c_void);
    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the guard owns this block, which the API gave out for `LocalFree`.
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(self.0)));
                }
            }
        }
    }

    struct LsaPolicyGuard(LSA_HANDLE);
    impl Drop for LsaPolicyGuard {
        fn drop(&mut self) {
            if self.0.0 != 0 {
                // SAFETY: the guard owns this open policy handle and closes it once.
                unsafe {
                    let _ = LsaClose(self.0);
                }
            }
        }
    }

    struct ComApartmentGuard {
        uninit: bool,
    }
    impl ComApartmentGuard {
        fn init() -> Result<Self> {
            // SAFETY: no pointer is passed; the guard balances a successful call on this thread.
            let hr =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if hr.is_ok() {
                Ok(Self { uninit: true })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self { uninit: false })
            } else {
                Err(windows::core::Error::from_hresult(hr))
                    .context("CoInitializeEx failed before ShellExecuteExW")
            }
        }
    }
    impl Drop for ComApartmentGuard {
        fn drop(&mut self) {
            if self.uninit {
                // SAFETY: balances the successful `CoInitializeEx` of `init`; the guard is local
                // to one function, so this is the same thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    fn open_current_token() -> Result<HandleGuard> {
        let mut token = HANDLE::default();
        // SAFETY: the pseudo handle is always valid and `token` outlives the call.
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
                .context("OpenProcessToken failed")?;
        }
        Ok(HandleGuard(token))
    }

    pub fn detect_status() -> LargePageStatus {
        match detect_status_inner() {
            Ok(status) => status,
            Err(_) => LargePageStatus::Unknown,
        }
    }

    fn detect_status_inner() -> Result<LargePageStatus> {
        let token = open_current_token()?;
        let mut target_luid = LUID::default();
        // SAFETY: the name is a static wide string with its NUL and `target_luid` outlives the call.
        unsafe {
            LookupPrivilegeValueW(None, SE_LOCK_MEMORY_NAME, &mut target_luid)
                .context("LookupPrivilegeValueW(SeLockMemoryPrivilege) failed")?;
        }

        let mut needed = 0u32;
        // SAFETY: the token is open; without a buffer the call only writes `needed`.
        let probe = unsafe { GetTokenInformation(token.0, TokenPrivileges, None, 0, &mut needed) };
        if probe.is_ok() || needed == 0 {
            return Ok(LargePageStatus::Unknown);
        }
        if let Err(err) = probe
            && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
        {
            return Err(err.into());
        }

        let words = (needed as usize).div_ceil(size_of::<u64>());
        let mut buf = vec![0u64; words];
        // SAFETY: `buf` has at least the `needed` bytes it is said to have.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenPrivileges,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
            .context("GetTokenInformation(TokenPrivileges) failed")?;
        }

        let header_offset = std::mem::offset_of!(TOKEN_PRIVILEGES, Privileges);
        ensure!(
            (needed as usize) >= header_offset && needed as usize <= words * size_of::<u64>(),
            "Truncated TOKEN_PRIVILEGES buffer"
        );
        // SAFETY: the count is the first field, inside the header checked above, and the buffer
        // of `u64` is aligned for it. A reference to the whole struct would cover an entry that
        // an account without any privilege does not have.
        let count = unsafe { buf.as_ptr().cast::<u32>().read() } as usize;
        let max_entries = (needed as usize - header_offset) / size_of::<LUID_AND_ATTRIBUTES>();
        ensure!(count <= max_entries, "Invalid TOKEN_PRIVILEGES count");

        // SAFETY: `header_offset` is inside the buffer, as checked above.
        let entries_ptr = unsafe {
            buf.as_ptr()
                .cast::<u8>()
                .add(header_offset)
                .cast::<LUID_AND_ATTRIBUTES>()
        };
        // SAFETY: `count` entries of plain numbers fit in the bytes Windows filled (checked
        // above), 4-byte aligned after the 4-byte count, and `buf` outlives the slice.
        let entries = unsafe { std::slice::from_raw_parts(entries_ptr, count) };
        let has_priv = entries.iter().any(|entry| {
            entry.Luid.LowPart == target_luid.LowPart && entry.Luid.HighPart == target_luid.HighPart
        });
        if has_priv {
            return Ok(classify_token_status(true, false));
        }

        // An administrator with UAC on has two tokens, of the types "limited" and "full". The
        // limited one never has the privilege, whatever rights the account has, and it is the
        // one of a normal start. Any other account has one token, of the type "default".
        let mut elev_type = TOKEN_ELEVATION_TYPE::default();
        let mut elev_len = 0u32;
        // SAFETY: `elev_type` is as large as said and, like `elev_len`, outlives the call.
        let elev_ok = unsafe {
            GetTokenInformation(
                token.0,
                TokenElevationType,
                Some((&mut elev_type as *mut TOKEN_ELEVATION_TYPE).cast()),
                size_of::<TOKEN_ELEVATION_TYPE>() as u32,
                &mut elev_len,
            )
            .is_ok()
        };
        ensure!(
            elev_ok && (elev_len as usize) >= size_of::<TOKEN_ELEVATION_TYPE>(),
            "GetTokenInformation(TokenElevationType) failed"
        );
        Ok(classify_token_status(false, elev_type != TokenElevationTypeDefault))
    }

    pub(super) fn current_user_sid() -> Result<String> {
        let token = open_current_token()?;
        let mut needed = 0u32;
        // SAFETY: the token is open; without a buffer the call only writes `needed`.
        let probe = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut needed) };
        if let Err(err) = probe
            && err.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
        {
            return Err(err).context("GetTokenInformation(TokenUser) size query failed");
        }
        ensure!(
            needed as usize >= size_of::<TOKEN_USER>(),
            "Invalid TokenUser buffer size"
        );
        let words = (needed as usize).div_ceil(size_of::<u64>());
        let mut buf = vec![0u64; words];
        // SAFETY: `buf` has at least the `needed` bytes it is said to have.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
            .context("GetTokenInformation(TokenUser) failed")?;
        }
        // SAFETY: the buffer is at least a `TOKEN_USER` (checked above), aligned as `u64`, filled
        // by the call before, and outlives `user`.
        let user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
        let mut raw_sid = PWSTR::null();
        // SAFETY: the SID lies in `buf`, which is still there, and `raw_sid` outlives the call.
        unsafe {
            ConvertSidToStringSidW(user.User.Sid, &mut raw_sid)
                .context("ConvertSidToStringSidW failed")?;
        }
        let _guard = LocalMemGuard(raw_sid.0.cast());
        // SAFETY: the call above succeeded, so this is a wide string with its NUL, kept by `_guard`.
        let sid = unsafe { raw_sid.to_string() }.context("Invalid UTF-16 SID string")?;
        ensure!(is_valid_sid(&sid), "Resolved invalid Windows SID: {sid}");
        Ok(sid)
    }

    /// Changes this one right of the account through LSA. Its other rights stay as they are,
    /// and no file is written.
    pub fn apply_elevated(change: Change, sid: &str) -> u32 {
        let sid_h = HSTRING::from(sid);
        let mut psid = PSID::default();
        // SAFETY: `sid_h` is a wide string with its NUL and `psid` outlives the call.
        if let Err(err) = unsafe { ConvertStringSidToSidW(&sid_h, &mut psid) } {
            let code = (err.code().0 as u32) & 0xFFFF;
            return if code != 0 {
                code
            } else {
                ERROR_INVALID_PARAMETER.0
            };
        }
        let _sid_guard = LocalMemGuard(psid.0);

        let attrs = LSA_OBJECT_ATTRIBUTES {
            Length: size_of::<LSA_OBJECT_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        let desired = (POLICY_CREATE_ACCOUNT | POLICY_LOOKUP_NAMES) as u32;
        let mut policy = LSA_HANDLE::default();
        // SAFETY: this computer's own policy; `attrs` and `policy` outlive the call.
        let open_status = unsafe { LsaOpenPolicy(None, &attrs, desired, &mut policy) };
        // SAFETY: only translates a number.
        let open_err = unsafe { LsaNtStatusToWinError(open_status) };
        if open_err != 0 {
            return open_err;
        }
        let policy_guard = LsaPolicyGuard(policy);

        let Ok((mut wide, byte_len, max_byte_len)) = encode_lsa_privilege_utf16(PRIVILEGE_NAME)
        else {
            return ERROR_INVALID_PARAMETER.0;
        };
        let right = LSA_UNICODE_STRING {
            Length: byte_len,
            MaximumLength: max_byte_len,
            Buffer: PWSTR(wide.as_mut_ptr()),
        };
        // SAFETY: the policy is open, `psid` is kept by `_sid_guard`, and `right` points into
        // `wide`, which has the lengths said here and outlives the call.
        let status = unsafe {
            match change {
                Change::Grant => LsaAddAccountRights(policy_guard.0, psid, &[right]),
                Change::Remove => {
                    LsaRemoveAccountRights(policy_guard.0, psid, false, Some(&[right]))
                }
            }
        };
        // SAFETY: only translates a number.
        unsafe { LsaNtStatusToWinError(status) }
    }

    pub fn change_for_current_user(change: Change) -> Result<Outcome> {
        if change == Change::Grant && detect_status() == LargePageStatus::Available {
            return Ok(Outcome::AlreadyAvailable);
        }
        // Read before the prompt: another administrator who agrees does not get the right.
        let params = format_runas_params(change, &current_user_sid()?)?;
        match run_self_elevated(&params)? {
            Some(exit_code) => outcome(change, exit_code),
            None => Ok(Outcome::Canceled),
        }
    }

    /// Runs this launcher as administrator through one UAC prompt and waits for it. Returns its
    /// exit code, or `None` when the prompt was dismissed.
    fn run_self_elevated(params: &str) -> Result<Option<u32>> {
        let exe = std::env::current_exe().context("Cannot locate launcher executable")?;
        let file_h = HSTRING::from(exe.as_path());
        let params_h = HSTRING::from(params);

        let _com = ComApartmentGuard::init()?;

        let mut op = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file_h.as_ptr()),
            lpParameters: PCWSTR(params_h.as_ptr()),
            lpDirectory: PCWSTR::null(),
            // Use SW_SHOWNORMAL (never SW_HIDE) on elevated runas to avoid AV/EDR heuristics.
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };

        // SAFETY: `op` has its size and points to wide strings that outlive the call; COM is
        // initialized on this thread.
        let launch_res = unsafe { ShellExecuteExW(&mut op) };
        if let Err(err) = launch_res {
            if err.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(err).context("Windows did not start the launcher as administrator");
        }

        let proc_guard = HandleGuard(op.hProcess);
        // SAFETY: the guard keeps the process handle open.
        let wait = unsafe { WaitForSingleObject(proc_guard.0, 120_000) };
        if wait == WAIT_TIMEOUT {
            return Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into());
        }
        ensure!(wait == WAIT_OBJECT_0, "Elevated setup wait failed");

        let mut exit_code = 1u32;
        // SAFETY: the guard keeps the process handle open and `exit_code` outlives the call.
        unsafe {
            GetExitCodeProcess(proc_guard.0, &mut exit_code)
                .context("GetExitCodeProcess failed")?;
        }
        Ok(Some(exit_code))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SID: &str = "S-1-5-21-3623811015-3361044348-30300820-1001";
    const ADMIN_SID: &str = "S-1-5-32-544";

    #[test]
    fn sid_validator_accepts_valid_and_rejects_injections() {
        for good in [
            TEST_SID,
            ADMIN_SID,
            "S-1-1-0",
            "S-1-5-18",
            "S-1-5-21-0-0-0-500",
        ] {
            assert!(is_valid_sid(good), "expected valid SID: {good}");
        }
        for bad in [
            "",
            "S-1-",
            "S-1-5-",
            "S-1--5",
            "S-2-5-21-1001",
            "s-1-5-21-1001",
            "*S-1-5-21-1001",
            "S-1-5-21-1001 ",
            " S-1-5-21-1001",
            "S-1-5-21-1001,BUILTIN\\Users",
            "S-1-5-21-1001; calc.exe",
            "S-1-5-21-1001\r\nSeDebugPrivilege = *S-1-1-0",
            "S-1-5-21-abc",
            "Administrators",
        ] {
            assert!(!is_valid_sid(bad), "expected invalid SID: {bad:?}");
        }
    }

    #[test]
    fn an_administrator_account_is_told_apart_from_one_that_can_get_the_right() {
        for two_tokens in [false, true] {
            assert_eq!(classify_token_status(true, two_tokens), LargePageStatus::Available);
        }
        assert_eq!(classify_token_status(false, true), LargePageStatus::AdministratorAccount);
        assert_eq!(classify_token_status(false, false), LargePageStatus::NeedsPrivilege);
    }

    #[test]
    fn the_exit_code_says_what_became_of_the_change() {
        assert_eq!(outcome(Change::Grant, 0).unwrap(), Outcome::Granted);
        assert_eq!(outcome(Change::Remove, 0).unwrap(), Outcome::Removed);
        assert_eq!(outcome(Change::Remove, 2).unwrap(), Outcome::FromAGroup);
        assert!(outcome(Change::Grant, 2).is_err());
        for change in Change::ALL {
            assert!(outcome(change, 5).unwrap_err().to_string().contains("Access denied"));
        }
    }

    #[test]
    fn encode_lsa_privilege_utf16_matches_win32_unicode_string_contract() -> Result<()> {
        let (wide, len_bytes, max_bytes) = encode_lsa_privilege_utf16(PRIVILEGE_NAME)?;
        assert_eq!(PRIVILEGE_NAME.len(), 21);
        assert_eq!(len_bytes, 42);
        assert_eq!(max_bytes, 44);
        assert_eq!(wide.len(), 22);
        assert_eq!(*wide.last().unwrap(), 0);
        assert_eq!(String::from_utf16(&wide[..21])?, PRIVILEGE_NAME);

        assert!(encode_lsa_privilege_utf16("").is_err());
        assert!(encode_lsa_privilege_utf16("SeLock\0Memory").is_err());
        Ok(())
    }

    #[test]
    fn the_elevated_start_gets_one_flag_and_a_checked_sid() -> Result<()> {
        for change in Change::ALL {
            let params = format_runas_params(change, TEST_SID)?;
            let (flag, sid) = params.split_once(' ').unwrap();
            assert_eq!((Change::of_flag(flag), sid), (Some(change), TEST_SID));
            assert!(format_runas_params(change, "bad-sid").is_err());
            assert!(format_runas_params(change, "S-1-5-21-1001 --other").is_err());
            // Refused before Windows is asked for anything.
            assert_eq!(apply_elevated(change, "S-1-5-21-1001 --other"), 87);
        }
        assert_ne!(Change::Grant.flag(), Change::Remove.flag());
        assert_eq!(Change::of_flag("--demo"), None);
        Ok(())
    }

    /// Windows says a little less than what is built in: a PC with 32 GB counts as one.
    #[test]
    fn the_choice_follows_the_players_line_then_the_memory_then_the_right() {
        use LargePageStatus::*;
        const PC_32: u64 = 32_694;
        assert_eq!(choice(Available, PC_32, None), Choice::Ready);
        assert_eq!(choice(Available, 64 << 10, None), Choice::Ready);
        assert_eq!(choice(NeedsPrivilege, PC_32, None), Choice::NeedsRight);
        assert_eq!(choice(AdministratorAccount, PC_32, None), Choice::AdministratorAccount);
        assert_eq!(choice(Unknown, PC_32, None), Choice::Unknown);
        for status in [Available, NeedsPrivilege, AdministratorAccount, Unknown] {
            assert_eq!(choice(status, 16_310, None), Choice::TooLittleMemory(16));
            assert_eq!(choice(status, 24 << 10, None), Choice::TooLittleMemory(24));
            for value in ["", "0", "1"] {
                assert_eq!(choice(status, 64 << 10, Some(value.into())), Choice::SetByHand(value.into()));
            }
        }
    }

    /// Reads only: what this PC says has one of the four answers, and the account has a SID.
    #[cfg(windows)]
    #[test]
    fn this_pc_answers_the_read_only_questions() {
        let status = detect_status();
        assert_ne!(status, LargePageStatus::Unknown);
        assert!(is_valid_sid(&win::current_user_sid().unwrap()));
    }

    #[test]
    fn format_win32_error_code_formats_known_and_unknown_codes() {
        assert!(format_win32_error_code(5).contains("Access denied"));
        assert!(format_win32_error_code(87).contains("Invalid parameter"));
        assert!(format_win32_error_code(1317).contains("Account does not exist"));
        assert!(format_win32_error_code(1337).contains("Invalid Windows SID"));
        assert_eq!(
            format_win32_error_code(1722),
            "Win32 error 1722 (0x000006BA)"
        );
    }
}
