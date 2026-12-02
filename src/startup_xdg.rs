//! "Start at login" via an XDG autostart entry: $XDG_CONFIG_HOME/autostart/agent-indicator.desktop.

use std::path::PathBuf;

fn desktop_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("autostart").join("agent-indicator.desktop"))
}

/// Nix store paths change on every update, so refer to the binary by name there.
fn exec() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.to_string_lossy();
    if exe.starts_with("/nix/store/") {
        Some("agent-indicator".into())
    } else {
        Some(format!("\"{}\"", exe.replace('"', "\\\"")))
    }
}

pub fn is_enabled() -> bool {
    desktop_file().is_some_and(|p| p.exists())
}

pub fn set_enabled(enable: bool) {
    let Some(path) = desktop_file() else { return };
    if !enable {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let Some(exec) = exec() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Agent Indicator\n\
         Comment=AI coding agent rate-limit indicator\nExec={exec}\nTerminal=false\n\
         X-GNOME-Autostart-enabled=true\n"
    );
    let _ = std::fs::write(&path, entry);
}

/// Only needed on Windows 11 (overflow area); trays on Linux show every item.
pub fn promote_tray_icons() {}
