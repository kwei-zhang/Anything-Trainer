//! The offline lock: a Windows Firewall rule that blocks a game's outbound
//! traffic. Adding or removing it asks for administrator rights once.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use windows::Win32::Foundation::{CloseHandle, WAIT_FAILED};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, w};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// FNV-1a: stable across Rust versions, so rule names stay the same.
fn fnv1a(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    })
}

/// The rule's name, unique per executable path.
pub fn rule_name(exe: &Path) -> String {
    let file = exe
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let key = exe.to_string_lossy().to_lowercase();
    format!(
        "Anything Trainer offline lock: {file} ({:08x})",
        fnv1a(&key)
    )
}

/// True when the rule for `exe` exists. Reading rules needs no elevation.
pub fn is_locked(exe: &Path) -> bool {
    Command::new("netsh")
        .args(["advfirewall", "firewall", "show", "rule"])
        .arg(format!("name={}", rule_name(exe)))
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Add or remove the rule, asking Windows for administrator rights.
pub fn set_locked(exe: &Path, locked: bool) -> Result<(), String> {
    if locked == is_locked(exe) {
        return Ok(());
    }
    let exe_text = exe.to_string_lossy();
    if exe_text.contains('"') {
        return Err(
            "The game's path contains a quote character, which the firewall can't use.".into(),
        );
    }
    let name = rule_name(exe);
    let params = if locked {
        format!(
            "advfirewall firewall add rule name=\"{name}\" dir=out action=block program=\"{exe_text}\" enable=yes profile=any"
        )
    } else {
        format!("advfirewall firewall delete rule name=\"{name}\"")
    };
    run_elevated(&params)?;
    if is_locked(exe) == locked {
        Ok(())
    } else {
        Err("Windows Firewall didn't take the change.".into())
    }
}

fn run_elevated(params: &str) -> Result<(), String> {
    let params = HSTRING::from(params);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: w!("netsh.exe"),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: `info` and the strings it points to outlive the call; the
    // returned process handle is closed below.
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| {
            if e.code().0 as u32 == 0x8007_04C7 {
                "The administrator prompt was cancelled.".to_string()
            } else {
                format!("Couldn't start the firewall tool: {e}")
            }
        })?;
        if info.hProcess.is_invalid() {
            return Ok(());
        }
        let waited = WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        let got = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        if waited == WAIT_FAILED || got.is_err() {
            return Err("Couldn't tell whether the firewall change worked.".into());
        }
        if code != 0 {
            return Err(format!("The firewall tool failed (exit code {code})."));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_names_are_stable_and_distinct() {
        let a = rule_name(Path::new(r"C:\Games\A\game.exe"));
        assert_eq!(a, rule_name(Path::new(r"c:\games\a\game.exe")));
        assert_ne!(a, rule_name(Path::new(r"C:\Games\B\game.exe")));
        assert!(a.starts_with("Anything Trainer offline lock: game.exe ("));
    }
}
