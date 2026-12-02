//! "Start at login" via an XDG autostart entry: $XDG_CONFIG_HOME/autostart/agent-indicator.desktop.

use std::path::PathBuf;

fn desktop_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("autostart").join("agent-indicator.desktop"))
}

/// Nix store paths change on every update and get garbage-collected, so for a Nix build look
/// for a stable profile symlink (NixOS system / home-manager / `nix profile`) and write its
/// absolute path: the autostart environment's PATH may not include those profiles, and a
/// `nix shell` PATH entry would be gone at next login. A bare `nix run` has no stable path;
/// the store path is the best we can do there.
fn exec() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let path = if exe.starts_with("/nix/store/") {
        crate::providers::extra_dirs()
            .into_iter()
            .map(|d| d.join("agent-indicator"))
            .find(|p| p.is_file())
            .unwrap_or(exe)
    } else {
        exe
    };
    Some(quote(&path.to_string_lossy()))
}

/// Quotes an argument for a Desktop Entry `Exec=` key (spec: "Exec key" + string escaping).
fn quote(arg: &str) -> String {
    let mut s = String::from("\"");
    for ch in arg.chars() {
        match ch {
            '"' | '`' | '$' => {
                s.push('\\');
                s.push(ch);
            }
            // Backslash is escaped twice: once for the quoting rule, once for the string value.
            '\\' => s.push_str("\\\\\\\\"),
            '%' => s.push_str("%%"),
            _ => s.push(ch),
        }
    }
    s.push('"');
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn quote_escapes() {
        assert_eq!(super::quote("/a b/$x%"), "\"/a b/\\$x%%\"");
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

/// Started as a systemd unit (e.g. the home-manager module): autostart is handled there,
/// so the XDG toggle is hidden to avoid starting twice.
pub fn managed_by_systemd() -> bool {
    std::env::var_os("INVOCATION_ID").is_some_and(|v| !v.is_empty())
}

/// Only needed on Windows 11 (overflow area); trays on Linux show every item.
pub fn promote_tray_icons() {}
