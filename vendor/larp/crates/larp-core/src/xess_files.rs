//! XeSS files in a release, shared with the launcher's log collector.

use std::path::Path;

/// A DLL in its package folder, independent of runtime overrides and external mods.
pub struct Library {
    /// Name shown in diagnostic reports.
    pub name: &'static str,
    /// Folder beside larp.exe.
    pub folder: &'static str,
    /// File name within that folder.
    pub file: &'static str,
}

/// The library loaded on request by the XeSS upscaler.
pub const UPSCALER: Library = Library {
    name: "XeSS super resolution",
    folder: "xess",
    file: "libxess.dll",
};

/// All three DLLs ship together on every platform.
pub const DLLS: &[Library] = &[
    UPSCALER,
    Library {
        name: "XeSS frame generation",
        folder: "xefg",
        file: "libxess_fg.dll",
    },
    Library {
        name: "DLSS-G to XeFG",
        folder: "xefg",
        file: "dlssg_to_xefg_intel_is_better.dll",
    },
];

/// Report only package-relative names and file status, without reading DLL contents.
pub fn report(bin: &Path) -> String {
    let mut text = String::new();
    for Library { name, folder, file } in DLLS {
        let status = match bin.join(folder).join(file).metadata() {
            Ok(meta) if meta.is_file() && meta.len() > 0 => "present",
            Ok(_) => "empty or not a file",
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "missing",
            Err(_) => "unreadable",
        };
        text.push_str(&format!("{name}: bin/{folder}/{file} ({status})\n"));
    }
    text
}
