//! Windows: "Start with Windows" via HKCU\Software\Microsoft\Windows\CurrentVersion\Run.

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

#[cfg(test)]
mod tests {
    use super::same_exe;

    #[test]
    fn matches_known_folder_paths() {
        assert!(same_exe(r"C:\a\b.exe", r"c:\A\B.exe"));
        assert!(same_exe(r"{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}\Tool\b.exe", r"C:\Users\x\AppData\Local\Tool\b.exe"));
        assert!(!same_exe(r"{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}\Other\b.exe", r"C:\Users\x\AppData\Local\Tool\b.exe"));
    }
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "AgentIndicator";

fn command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    Some(format!("\"{}\"", exe.display()))
}

pub fn is_enabled() -> bool {
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, KEY_READ) else {
        return false;
    };
    let current: Result<String, _> = key.get_value(VALUE);
    matches!((current, command()), (Ok(c), Some(cmd)) if c.eq_ignore_ascii_case(&cmd))
}

/// Windows 11 hides new tray icons in the overflow. Show ours on the taskbar the first time,
/// but only when the user has not chosen anything yet (IsPromoted absent).
pub fn promote_tray_icons() {
    const SETTINGS: &str = r"Control Panel\NotifyIconSettings";
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = exe.to_string_lossy().to_string();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(root) = hkcu.open_subkey_with_flags(SETTINGS, KEY_READ) else { return };
    for name in root.enum_keys().flatten() {
        let Ok(key) = root.open_subkey_with_flags(&name, KEY_READ | KEY_SET_VALUE) else { continue };
        let path: String = key.get_value("ExecutablePath").unwrap_or_default();
        let decided = key.get_value::<u32, _>("IsPromoted").is_ok();
        if !decided && same_exe(&path, &exe) {
            let _ = key.set_value("IsPromoted", &1u32);
        }
    }
}

/// Explorer may store the path with a Known Folder GUID prefix, e.g. `{GUID}\App\x.exe`.
fn same_exe(stored: &str, exe: &str) -> bool {
    let (stored, exe) = (stored.to_lowercase(), exe.to_lowercase());
    if stored == exe {
        return true;
    }
    match stored.strip_prefix('{').and_then(|s| s.split_once('}')) {
        Some((_, rest)) if rest.starts_with('\\') && rest.len() > 1 => exe.ends_with(rest),
        _ => false,
    }
}

pub fn set_enabled(enable: bool) {
    let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY) else {
        return;
    };
    if enable {
        if let Some(cmd) = command() {
            let _ = key.set_value(VALUE, &cmd);
        }
    } else {
        let _ = key.delete_value(VALUE);
    }
}

pub fn managed_by_systemd() -> bool {
    false
}
