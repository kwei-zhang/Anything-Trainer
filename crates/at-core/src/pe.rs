//! Facts read from a Windows executable's headers and version resource.

use std::path::Path;

use pelite::PeFile;
use pelite::image::{IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_I386};

/// Not defined by pelite.
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Arch {
    X86,
    X64,
    Arm64,
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionStrings {
    pub product_name: Option<String>,
    pub product_version: Option<String>,
    pub file_version: Option<String>,
    pub company_name: Option<String>,
    pub file_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExeInfo {
    pub arch: Arch,
    #[serde(flatten)]
    pub version: VersionStrings,
}

/// Executables larger than this are read only up to it. Version resources
/// sit in the `.rsrc` section, which can be anywhere, so read whole files
/// unless they are enormous.
const MAX_READ: u64 = 512 * 1024 * 1024;

/// Read architecture and version strings, or `None` if the file is not a PE image.
pub fn read_exe_info(path: &Path) -> Option<ExeInfo> {
    let len = std::fs::metadata(path).ok()?.len();
    if len > MAX_READ {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    parse_exe_info(&bytes)
}

pub fn parse_exe_info(bytes: &[u8]) -> Option<ExeInfo> {
    let pe = PeFile::from_bytes(bytes).ok()?;
    let arch = match pe.file_header().Machine {
        IMAGE_FILE_MACHINE_AMD64 => Arch::X64,
        IMAGE_FILE_MACHINE_I386 => Arch::X86,
        IMAGE_FILE_MACHINE_ARM64 => Arch::Arm64,
        _ => Arch::Other,
    };
    let version = pe
        .resources()
        .ok()
        .and_then(|r| r.version_info().ok())
        .map(|info| {
            let lang = info.translation().first().copied();
            let get = |key: &str| {
                lang.and_then(|l| info.value(l, key))
                    .map(|v| v.trim_matches(char::from(0)).trim().to_string())
                    .filter(|v| !v.is_empty())
            };
            VersionStrings {
                product_name: get("ProductName"),
                product_version: get("ProductVersion"),
                file_version: get("FileVersion"),
                company_name: get("CompanyName"),
                file_description: get("FileDescription"),
            }
        })
        .unwrap_or_default();
    Some(ExeInfo { arch, version })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_pe_bytes_are_rejected() {
        assert_eq!(parse_exe_info(b"not an executable"), None);
    }

    #[cfg(windows)]
    #[test]
    fn reads_a_system_executable() {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let info = read_exe_info(&Path::new(&windir).join(r"System32\notepad.exe"))
            .expect("notepad.exe is a PE file");
        assert_eq!(info.arch, Arch::X64);
        assert!(info.version.product_name.is_some());
    }
}
