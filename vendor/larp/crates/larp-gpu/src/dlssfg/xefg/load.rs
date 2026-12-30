//! The only executable load site. Menu queries never come here.
use super::{Config, Problem};
use crate::slfg::{trusted_file, wide};
use std::ffi::{CStr, c_void};
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

const BRIDGE: &str = "dlssg_to_xefg_intel_is_better.dll";
const INTEL: &str = "libxess_fg.dll";
// build-34+vlck-v23.1, unsigned, no version resource.
const BUILDS: &[(u64, [u8; 32])] = &[(25_825_792, [
    0x84, 0x6b, 0x6d, 0x38, 0x80, 0x72, 0xf5, 0x8e, 0x88, 0x18, 0x3b, 0xd0, 0x61, 0x92, 0x1f, 0x84,
    0x96, 0x55, 0xef, 0xd9, 0x38, 0xaa, 0x50, 0xf6, 0x40, 0x96, 0x22, 0xdd, 0x85, 0x94, 0xb6, 0x52,
])];

pub(super) fn folder(exe: Option<&Path>, override_dir: Option<PathBuf>) -> Option<PathBuf> {
    override_dir.or_else(|| Some(exe?.parent()?.join("xefg")))
}

pub(super) fn files(dir: &Path, exists: impl Fn(&Path) -> bool) -> Result<[PathBuf; 2], Problem> {
    let paths = [dir.join(BRIDGE), dir.join(INTEL)];
    if !exists(&paths[0]) {
        return Err(Problem::Bridge);
    }
    if !exists(&paths[1]) {
        return Err(Problem::Intel);
    }
    Ok(paths)
}

fn supported(ms: u32, ls: u32) -> bool {
    ms == 0x0001_0003 && matches!(ls >> 16, 1 | 4)
}

fn version(path: &Path) -> bool {
    let name = wide(path);
    // SAFETY: terminated path, bounded version block and a root query.
    // The fixed part belongs to this block and is copied before it drops.
    unsafe {
        let size = GetFileVersionInfoSizeW(name.as_ptr(), null_mut());
        if !(1..=1_048_576).contains(&size) {
            return false;
        }
        let mut bytes = vec![0u8; size as usize];
        let mut root = null_mut();
        let mut len = 0;
        if GetFileVersionInfoW(name.as_ptr(), 0, size, bytes.as_mut_ptr().cast()) == 0
            || VerQueryValueW(bytes.as_ptr().cast(), windows_sys::w!("\\"), &mut root, &mut len) == 0
            || root.is_null() || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return false;
        }
        let info = root.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        info.dwSignature == 0xfeef_04bd && supported(info.dwFileVersionMS, info.dwFileVersionLS)
    }
}

type Raw = *mut c_void;
pub(super) struct Api {
    pub init: unsafe extern "C" fn(u64, *const u16, Raw, *const c_void, u32) -> u32,
    pub create: unsafe extern "C" fn(Raw, u32, Raw, *mut Raw) -> u32,
    pub evaluate: unsafe extern "C" fn(Raw, Raw, Raw, *const c_void) -> u32,
    pub release: unsafe extern "C" fn(Raw) -> u32,
    pub shutdown: unsafe extern "C" fn() -> u32,
}

fn exports<T>(mut get: impl FnMut(&CStr) -> Option<T>) -> Option<[T; 5]> {
    Some([
        get(c"NVSDK_NGX_D3D12_Init")?,
        get(c"NVSDK_NGX_D3D12_CreateFeature")?,
        get(c"NVSDK_NGX_D3D12_EvaluateFeature")?,
        get(c"NVSDK_NGX_D3D12_ReleaseFeature")?,
        get(c"NVSDK_NGX_D3D12_Shutdown")?,
    ])
}

// A failed initialization in an OptiScaler layout can search this
// additional path. Refuse a competing runtime there, even if not mapped yet.
fn alternative(dir: &Path) -> Option<PathBuf> {
    let named = |p: &Path, name: &str| p.file_name().is_some_and(|part| part.eq_ignore_ascii_case(name));
    let custom = dir.ancestors().nth(2)?;
    if !named(dir, "dlssg") || !named(custom, "custom") { return None }
    Some(custom.parent()?.join(INTEL))
}

fn mapped(name: &str) -> bool {
    let name = wide(Path::new(name));
    // SAFETY: a terminated base name. No reference or code address escapes.
    unsafe { !GetModuleHandleW(name.as_ptr()).is_null() }
}

fn locked(path: &Path) -> Option<File> {
    File::options().read(true).share_mode(FILE_SHARE_READ).open(path).ok()
}

pub(super) fn open(config: &Config) -> Result<Api, Problem> {
    let dir = config.directory.as_ref().ok_or(Problem::Bridge)?.canonicalize().map_err(|_| Problem::Bridge)?;
    let [bridge, intel] = files(&dir, Path::is_file)?;
    // Keep both exact files open without write/delete sharing across verification and mapping.
    let provider = locked(&bridge).ok_or(Problem::Bridge)?;
    let _runtime = locked(&intel).ok_or(Problem::Intel)?;
    if !(config.hash)(&provider).is_some_and(|id| BUILDS.contains(&id)) {
        return Err(Problem::Bridge);
    }
    if trusted_file(&intel, Some("Intel Corporation")).is_err() || !version(&intel) {
        return Err(Problem::Intel);
    }
    if alternative(&dir).is_some_and(|path| path.try_exists().unwrap_or(true)) || mapped(INTEL) || mapped(BRIDGE) {
        return Err(Problem::Conflict);
    }
    if !(config.arm)() {
        return Err(Problem::Marker);
    }
    let load = |path: &Path| {
        let path = wide(path);
        // SAFETY: verified absolute sibling path. Hold the loader reference until
        // process exit, including partial failures. Device hooks can outlive FG.
        unsafe { LoadLibraryExW(path.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32) }
    };
    let runtime = load(&intel);
    if runtime.is_null() {
        return Err(Problem::Intel);
    }
    super::RESIDENT.store(true, super::Release);
    let module = load(&bridge);
    if module.is_null() {
        return Err(Problem::Bridge);
    }
    // SAFETY: names are terminated and the pinned MSVC build implements
    // these exact x64 entry points (Exports.cpp). No NGX core involved.
    unsafe {
        let [init, create, evaluate, release, shutdown] =
            exports(|name| GetProcAddress(module, name.as_ptr().cast())).ok_or(Problem::Bridge)?;
        Ok(Api {
            init: std::mem::transmute(init),
            create: std::mem::transmute(create),
            evaluate: std::mem::transmute(evaluate),
            release: std::mem::transmute(release),
            shutdown: std::mem::transmute(shutdown),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_directory_only_and_the_exact_missing_file() {
        let exe = Path::new("bin/larp.exe");
        let dir = folder(Some(exe), None).unwrap();
        assert_eq!(dir, Path::new("bin/xefg"));
        assert_eq!(folder(Some(exe), Some("other".into())), Some(PathBuf::from("other")));
        assert_eq!(folder(None, None), None);
        assert_eq!(alternative(&dir), None);
        assert_eq!(alternative(Path::new("mods/Custom/name/DLSSG")), Some(Path::new("mods").join(INTEL)));
        assert_eq!(files(&dir, |_| false), Err(Problem::Bridge));
        assert_eq!(files(&dir, |p| p.ends_with(BRIDGE)), Err(Problem::Intel));
        assert_eq!(files(&dir, |_| true).unwrap(), [dir.join(BRIDGE), dir.join(INTEL)]);
    }

    #[test]
    fn accepted_versions_and_export_table_are_narrow() {
        assert!(supported(0x10003, 0x1004e));
        assert!(supported(0x10003, 0x40000));
        assert!(!supported(0x10003, 0x30001));
        assert!(!supported(0x10004, 0x1004e));
        let mut bad = BUILDS[0];
        bad.1[31] ^= 1;
        assert!(!BUILDS.contains(&bad));
        let names = [
            c"NVSDK_NGX_D3D12_Init", c"NVSDK_NGX_D3D12_CreateFeature",
            c"NVSDK_NGX_D3D12_EvaluateFeature", c"NVSDK_NGX_D3D12_ReleaseFeature",
            c"NVSDK_NGX_D3D12_Shutdown",
        ];
        let fake = |key: &CStr| names.iter().position(|&name| name == key);
        assert_eq!(exports(fake), Some([0, 1, 2, 3, 4]));
        for missing in names {
            assert!(exports(|key| fake(key).filter(|_| key != missing)).is_none());
        }
    }
}
