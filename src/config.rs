//! Configuration file loading, palette definitions, and hot-reload detection.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table, TableLike};

use crate::model::Agent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Rings,
    Split,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    Auto,
    Always,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub high: [u8; 4],
    pub mid: [u8; 4],
    pub low: [u8; 4],
    pub error: [u8; 4],
    pub track: Option<[u8; 4]>,
    pub agents: [[u8; 3]; 3],
    pub mid_at: f64,
    pub low_at: f64,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            high: [52, 199, 89, 255],
            mid: [255, 204, 0, 255],
            low: [255, 59, 48, 255],
            error: [150, 150, 150, 255],
            track: None,
            agents: [Agent::Codex.color(), Agent::Claude.color(), Agent::Antigravity.color()],
            mid_at: 50.0,
            low_at: 20.0,
        }
    }
}

impl Palette {
    pub fn gauge(&self, remaining: f64, stale: bool) -> [u8; 4] {
        if stale {
            self.error
        } else if remaining > self.mid_at {
            self.high
        } else if remaining >= self.low_at {
            self.mid
        } else {
            self.low
        }
    }

    pub fn agent(&self, a: Agent) -> [u8; 3] {
        self.agents[agent_index(a)]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub style: Style,
    pub agents: [Show; 3],
    pub palette: Palette,
}

impl Default for Config {
    fn default() -> Self {
        Self { style: Style::Rings, agents: [Show::Auto; 3], palette: Palette::default() }
    }
}

impl Config {
    pub fn show(&self, a: Agent) -> Show {
        self.agents[agent_index(a)]
    }
}

pub struct Loaded {
    pub config: Config,
    pub problems: Vec<String>,
    pub broken: bool,
    pub read_only: bool,
    raw: Option<Vec<u8>>,
}

impl Loaded {
    /// Returns true when the file's raw bytes differ from what was loaded (or the file appeared/vanished).
    /// Compares bytes rather than mtime because Nix store symlinks have a fixed epoch mtime.
    pub fn changed(&self) -> bool {
        let current = path().and_then(|p| std::fs::read(p).ok());
        current != self.raw
    }
}

fn agent_index(a: Agent) -> usize {
    match a {
        Agent::Codex => 0,
        Agent::Claude => 1,
        Agent::Antigravity => 2,
    }
}

#[cfg(windows)]
pub fn path() -> Option<PathBuf> {
    let dir = std::env::var_os("APPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(dir).join("agent-indicator").join("config.toml"))
}

#[cfg(not(windows))]
pub fn path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(dir.join("agent-indicator").join("config.toml"))
}

fn is_read_only(p: &Path) -> bool {
    let nix_store = std::fs::canonicalize(p).is_ok_and(|c| c.starts_with("/nix/store"));
    let meta_ro = std::fs::metadata(p).is_ok_and(|m| m.permissions().readonly());
    nix_store || meta_ro
}

pub fn load() -> Loaded {
    let Some(p) = path() else {
        return Loaded {
            config: Config::default(),
            problems: Vec::new(),
            broken: false,
            read_only: false,
            raw: None,
        };
    };
    let bytes = match std::fs::read(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Loaded {
                config: Config::default(),
                problems: Vec::new(),
                broken: false,
                read_only: false,
                raw: None,
            };
        }
        Err(e) => {
            eprintln!("agent-indicator: failed to read {}: {e}", p.display());
            return Loaded {
                config: Config::default(),
                problems: vec![format!("設定ファイルを読み込めません: {e}")],
                broken: true,
                read_only: is_read_only(&p),
                raw: None,
            };
        }
    };
    let read_only = is_read_only(&p);
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Loaded {
            config: Config::default(),
            problems: vec!["設定ファイルの文字コードが UTF-8 ではありません".into()],
            broken: true,
            read_only,
            raw: Some(bytes),
        };
    };
    let (config, problems, broken) = parse(text);
    Loaded { config, problems, broken, read_only, raw: Some(bytes) }
}

/// Parses TOML config text into `(config, problems, broken)`.
/// Unknown keys are ignored; invalid individual values fall back to defaults.
pub fn parse(text: &str) -> (Config, Vec<String>, bool) {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let doc = match text.parse::<DocumentMut>() {
        Ok(d) => d,
        Err(e) => {
            let msg = e.message().lines().next().unwrap_or("不明なエラー");
            return (Config::default(), vec![format!("設定ファイルの書式エラー: {msg}")], true);
        }
    };

    let mut cfg = Config::default();
    let mut problems = Vec::new();

    if let Some(item) = doc.get("style") {
        match item.as_str() {
            Some("rings") => cfg.style = Style::Rings,
            Some("split") => cfg.style = Style::Split,
            Some(_) => problems.push("style: \"rings\" か \"split\" を指定してください".into()),
            None => problems.push("style: 文字列を指定してください".into()),
        }
    }

    if let Some(item) = doc.get("agents") {
        if let Some(tbl) = item.as_table_like() {
            for agent in Agent::ALL {
                let k = agent.key();
                if let Some(v) = tbl.get(k) {
                    match v.as_str() {
                        Some("auto") => cfg.agents[agent_index(agent)] = Show::Auto,
                        Some("always") => cfg.agents[agent_index(agent)] = Show::Always,
                        Some("hidden") => cfg.agents[agent_index(agent)] = Show::Hidden,
                        Some(_) => problems.push(format!("agents.{k}: \"auto\" / \"always\" / \"hidden\" のいずれかを指定してください")),
                        None => problems.push(format!("agents.{k}: 文字列を指定してください")),
                    }
                }
            }
        } else {
            problems.push("agents: テーブルを指定してください".into());
        }
    }

    if let Some(item) = doc.get("colors") {
        if let Some(tbl) = item.as_table_like() {
            if let Some(v) = tbl.get("high")
                && let Some(c) = parse_color_item(v, "colors.high", &mut problems)
            {
                cfg.palette.high = c;
            }
            if let Some(v) = tbl.get("mid")
                && let Some(c) = parse_color_item(v, "colors.mid", &mut problems)
            {
                cfg.palette.mid = c;
            }
            if let Some(v) = tbl.get("low")
                && let Some(c) = parse_color_item(v, "colors.low", &mut problems)
            {
                cfg.palette.low = c;
            }
            if let Some(v) = tbl.get("error")
                && let Some(c) = parse_color_item(v, "colors.error", &mut problems)
            {
                cfg.palette.error = c;
            }
            if let Some(v) = tbl.get("track")
                && let Some(c) = parse_color_item(v, "colors.track", &mut problems)
            {
                cfg.palette.track = Some(c);
            }
            if let Some(agents_item) = tbl.get("agents") {
                if let Some(agents_tbl) = agents_item.as_table_like() {
                    for agent in Agent::ALL {
                        let k = agent.key();
                        if let Some(v) = agents_tbl.get(k)
                            && let Some([r, g, b, _]) = parse_color_item(v, &format!("colors.agents.{k}"), &mut problems)
                        {
                            cfg.palette.agents[agent_index(agent)] = [r, g, b];
                        }
                    }
                } else {
                    problems.push("colors.agents: テーブルを指定してください".into());
                }
            }
        } else {
            problems.push("colors: テーブルを指定してください".into());
        }
    }

    if let Some(item) = doc.get("thresholds") {
        if let Some(tbl) = item.as_table_like() {
            if let Some(v) = tbl.get("mid")
                && let Some(n) = parse_threshold(v, "thresholds.mid", &mut problems)
            {
                cfg.palette.mid_at = n;
            }
            if let Some(v) = tbl.get("low")
                && let Some(n) = parse_threshold(v, "thresholds.low", &mut problems)
            {
                cfg.palette.low_at = n;
            }
            if cfg.palette.low_at > cfg.palette.mid_at {
                cfg.palette.low_at = cfg.palette.mid_at;
            }
        } else {
            problems.push("thresholds: テーブルを指定してください".into());
        }
    }

    (cfg, problems, false)
}

fn parse_color_item(item: &Item, key: &str, problems: &mut Vec<String>) -> Option<[u8; 4]> {
    match item.as_str() {
        Some(s) => match parse_hex_color(s) {
            Some(c) => Some(c),
            None => {
                problems.push(format!("{key}: カラーコードは #RRGGBB か #RRGGBBAA"));
                None
            }
        },
        None => {
            problems.push(format!("{key}: 文字列を指定してください"));
            None
        }
    }
}

fn parse_hex_color(s: &str) -> Option<[u8; 4]> {
    let hex = s.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    match hex.len() {
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

fn parse_threshold(item: &Item, key: &str, problems: &mut Vec<String>) -> Option<f64> {
    let num = item.as_float().or_else(|| item.as_integer().map(|i| i as f64));
    match num {
        Some(v) if v.is_finite() => Some(v.clamp(0.0, 100.0)),
        Some(_) => {
            problems.push(format!("{key}: 有限の数値を指定してください"));
            None
        }
        None => {
            problems.push(format!("{key}: 数値を指定してください"));
            None
        }
    }
}

const TEMPLATE: &str = r##"# agent-indicator 設定ファイル
# 変更を保存すると、次の更新（最大1分後、または「今すぐ更新」）で反映されます。
# すべての項目は省略可能です（省略した項目は既定値が使われます）。

# アイコンの表示スタイル: "rings"（二重リング）| "split"（上下半円）
# style = "rings"

# 各エージェントの表示: "auto"（自動）| "always"（常に表示）| "hidden"（表示しない）
[agents]
# codex = "auto"
# claude = "auto"
# antigravity = "auto"

# ゲージの色（"#RRGGBB" または "#RRGGBBAA"）
[colors]
# high = "#34C759"         # 残りが mid% 超
# mid = "#FFCC00"          # low% 以上 mid% 以下
# low = "#FF3B30"          # low% 未満
# error = "#969696"        # 取得エラー・未ログイン
# track = "#80808060"      # 溝の色（未指定ならアイコンは半透明グレー、詳細はテーマ追従）

# 中心の丸の色
[colors.agents]
# codex = "#EBEBEB"
# claude = "#D97757"
# antigravity = "#4285F4"

# 色の切り替え閾値（0〜100）
[thresholds]
# mid = 50
# low = 20
"##;

/// Updates `style` in config.toml, creating the file from TEMPLATE if missing.
pub fn set_style(style: Style) -> Result<(), String> {
    let v = match style {
        Style::Rings => "rings",
        Style::Split => "split",
    };
    set_string(&["style"], v)
}

/// Updates `agents.<agent>` in config.toml, creating the file from TEMPLATE if missing.
pub fn set_agent(agent: Agent, show: Show) -> Result<(), String> {
    let v = match show {
        Show::Auto => "auto",
        Show::Always => "always",
        Show::Hidden => "hidden",
    };
    set_string(&["agents", agent.key()], v)
}

fn set_string(key_path: &[&str], value: &str) -> Result<(), String> {
    let p = path().ok_or_else(|| "設定ファイルのパスを取得できません".to_string())?;
    if is_read_only(&p) {
        return Err("home-manager で管理中".into());
    }
    let source = match std::fs::read(&p) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|_| "設定ファイルの文字コードが UTF-8 ではありません".to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => TEMPLATE.to_string(),
        Err(e) => return Err(e.to_string()),
    };
    let updated = with_string(&source, key_path, value)?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = p.with_file_name("config.toml.tmp");
    std::fs::write(&tmp, updated.as_bytes()).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&tmp, &p) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// Parses TOML text (stripping any UTF-8 BOM) and sets the string value at `key_path`,
/// creating intermediate tables if absent and preserving surrounding comments/formatting.
fn with_string(text: &str, key_path: &[&str], value: &str) -> Result<String, String> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut doc = text.parse::<DocumentMut>().map_err(|e| {
        let msg = e.message().lines().next().unwrap_or("不明なエラー");
        format!("設定ファイルの書式エラー: {msg}")
    })?;
    set_in_table(doc.as_table_mut(), key_path, value)?;
    Ok(doc.to_string())
}

fn set_in_table<T: TableLike + ?Sized>(table: &mut T, key_path: &[&str], value: &str) -> Result<(), String> {
    let Some((&head, tail)) = key_path.split_first() else {
        return Err("キーが指定されていません".into());
    };
    if tail.is_empty() {
        let mut new_item = toml_edit::value(value);
        if let Some(existing) = table.get_mut(head) {
            if let (Some(old_val), Some(new_val)) = (existing.as_value(), new_item.as_value_mut()) {
                *new_val.decor_mut() = old_val.decor().clone();
            }
            *existing = new_item;
        } else {
            table.insert(head, new_item);
        }
        return Ok(());
    }
    if table.get(head).is_none() {
        table.insert(head, Item::Table(Table::new()));
    }
    let Some(next) = table.get_mut(head).and_then(Item::as_table_like_mut) else {
        return Err(format!("{head}: テーブルを指定してください"));
    };
    set_in_table(next, tail, value)
}

/// Opens the config file in the default editor, creating a commented template first if missing.
pub fn open_in_editor() {
    let Some(p) = path() else {
        eprintln!("agent-indicator: could not determine config file path");
        return;
    };
    if !p.exists() {
        if let Some(dir) = p.parent()
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            eprintln!("agent-indicator: failed to create config dir {}: {e}", dir.display());
            return;
        }
        if let Err(e) = std::fs::write(&p, TEMPLATE) {
            eprintln!("agent-indicator: failed to create config file {}: {e}", p.display());
            return;
        }
    }
    open_path(&p);
}

#[cfg(windows)]
fn open_path(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let file: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if res as usize <= 32 {
        eprintln!("agent-indicator: failed to open {} (ShellExecuteW code {})", path.display(), res as usize);
    }
}

#[cfg(not(windows))]
fn open_path(path: &Path) {
    use std::process::{Command, Stdio};

    if let Err(e) = Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        eprintln!("agent-indicator: failed to launch xdg-open for {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_template_match_default() {
        assert_eq!(parse(""), (Config::default(), vec![], false));
        assert_eq!(parse(TEMPLATE), (Config::default(), vec![], false));
    }

    #[test]
    fn all_fields_parsed() {
        let toml = r##"
style = "split"

[agents]
codex = "always"
claude = "hidden"
antigravity = "auto"

[colors]
high = "#112233"
mid = "#445566"
low = "#778899"
error = "#AABBCC"
track = "#10203040"

[colors.agents]
codex = "#010203"
claude = "#040506"
antigravity = "#070809"

[thresholds]
mid = 60.5
low = 15
"##;
        let (cfg, problems, broken) = parse(toml);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.style, Style::Split);
        assert_eq!(cfg.show(Agent::Codex), Show::Always);
        assert_eq!(cfg.show(Agent::Claude), Show::Hidden);
        assert_eq!(cfg.show(Agent::Antigravity), Show::Auto);
        assert_eq!(cfg.palette.high, [0x11, 0x22, 0x33, 255]);
        assert_eq!(cfg.palette.mid, [0x44, 0x55, 0x66, 255]);
        assert_eq!(cfg.palette.low, [0x77, 0x88, 0x99, 255]);
        assert_eq!(cfg.palette.error, [0xAA, 0xBB, 0xCC, 255]);
        assert_eq!(cfg.palette.track, Some([0x10, 0x20, 0x30, 0x40]));
        assert_eq!(cfg.palette.agent(Agent::Codex), [1, 2, 3]);
        assert_eq!(cfg.palette.agent(Agent::Claude), [4, 5, 6]);
        assert_eq!(cfg.palette.agent(Agent::Antigravity), [7, 8, 9]);
        assert!((cfg.palette.mid_at - 60.5).abs() < f64::EPSILON);
        assert!((cfg.palette.low_at - 15.0).abs() < f64::EPSILON);
    }

    #[test]
    fn bom_is_stripped() {
        let toml = "\u{FEFF}style = \"split\"\n[thresholds]\nmid = 70\n";
        let (cfg, problems, broken) = parse(toml);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.style, Style::Split);
        assert!((cfg.palette.mid_at - 70.0).abs() < f64::EPSILON);
    }

    #[test]
    fn unknown_keys_ignored() {
        let toml = r##"
unknown_top = 123
style = "rings"

[extra_section]
foo = "bar"

[agents]
codex = "always"
future_agent = "hidden"

[colors]
high = "#00FF00"
unknown_color = "#FFFFFF"

[colors.agents]
codex = "#123456"
other = "#654321"

[thresholds]
mid = 40
extra = 99
"##;
        let (cfg, problems, broken) = parse(toml);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.show(Agent::Codex), Show::Always);
        assert_eq!(cfg.palette.high, [0, 255, 0, 255]);
        assert_eq!(cfg.palette.agent(Agent::Codex), [0x12, 0x34, 0x56]);
        assert!((cfg.palette.mid_at - 40.0).abs() < f64::EPSILON);
    }

    #[test]
    fn color_formats_and_invalid_values() {
        let toml = r##"
[colors]
high = "#12ab34"
mid = "#ABCDEF80"
low = "#12345"
error = "red"
track = 123456
"##;
        let (cfg, problems, broken) = parse(toml);
        let def = Palette::default();
        assert!(!broken);
        assert_eq!(cfg.palette.high, [0x12, 0xAB, 0x34, 255]);
        assert_eq!(cfg.palette.mid, [0xAB, 0xCD, 0xEF, 0x80]);
        assert_eq!(cfg.palette.low, def.low);
        assert_eq!(cfg.palette.error, def.error);
        assert_eq!(cfg.palette.track, None);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[0].starts_with("colors.low:"));
        assert!(problems[1].starts_with("colors.error:"));
        assert!(problems[2].starts_with("colors.track:"));
    }

    #[test]
    fn invalid_enums_fall_back_to_default() {
        let toml = r#"
style = "bars"

[agents]
codex = "never"
claude = 42
antigravity = "always"
"#;
        let (cfg, problems, broken) = parse(toml);
        assert!(!broken);
        assert_eq!(cfg.style, Style::Rings);
        assert_eq!(cfg.show(Agent::Codex), Show::Auto);
        assert_eq!(cfg.show(Agent::Claude), Show::Auto);
        assert_eq!(cfg.show(Agent::Antigravity), Show::Always);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[0].starts_with("style:"));
        assert!(problems[1].starts_with("agents.codex:"));
        assert!(problems[2].starts_with("agents.claude:"));
    }

    #[test]
    fn thresholds_clamped_and_ordered() {
        let (cfg, problems, broken) = parse("[thresholds]\nmid = 150\nlow = -5\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert!((cfg.palette.mid_at - 100.0).abs() < f64::EPSILON);
        assert!((cfg.palette.low_at - 0.0).abs() < f64::EPSILON);

        let (cfg, problems, broken) = parse("[thresholds]\nmid = 30\nlow = 60\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert!((cfg.palette.mid_at - 30.0).abs() < f64::EPSILON);
        assert!((cfg.palette.low_at - 30.0).abs() < f64::EPSILON);

        // Only mid lowered below default low (20): low is adjusted to match mid.
        let (cfg, problems, broken) = parse("[thresholds]\nmid = 10\n");
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert!((cfg.palette.mid_at - 10.0).abs() < f64::EPSILON);
        assert!((cfg.palette.low_at - 10.0).abs() < f64::EPSILON);
    }

    #[test]
    fn syntax_error_sets_broken() {
        let (cfg, problems, broken) = parse("style = [unclosed\n");
        assert_eq!(cfg, Config::default());
        assert!(broken);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("設定ファイルの書式エラー:"), "{}", problems[0]);
    }

    #[test]
    fn palette_gauge_boundaries() {
        let p = Palette::default();
        assert_eq!(p.gauge(50.1, false), p.high);
        assert_eq!(p.gauge(50.0, false), p.mid);
        assert_eq!(p.gauge(20.0, false), p.mid);
        assert_eq!(p.gauge(19.9, false), p.low);
        assert_eq!(p.gauge(100.0, true), p.error);
        assert_eq!(p.gauge(0.0, true), p.error);

        let custom = Palette { mid_at: 60.0, low_at: 30.0, ..p };
        assert_eq!(custom.gauge(60.1, false), custom.high);
        assert_eq!(custom.gauge(60.0, false), custom.mid);
        assert_eq!(custom.gauge(30.0, false), custom.mid);
        assert_eq!(custom.gauge(29.9, false), custom.low);
    }

    #[test]
    fn with_string_preserves_comments_and_other_keys() {
        let src = "# header comment\nstyle = \"rings\" # inline\n\n[colors]\n# color comment\nhigh = \"#112233\"\n";
        let out = with_string(src, &["style"], "split").unwrap();
        assert!(out.contains("# header comment"), "{out}");
        assert!(out.contains("# inline"), "{out}");
        assert!(out.contains("# color comment"), "{out}");
        assert!(out.contains("high = \"#112233\""), "{out}");
        let (cfg, problems, broken) = parse(&out);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.style, Style::Split);
        assert_eq!(cfg.palette.high, [0x11, 0x22, 0x33, 255]);
    }

    #[test]
    fn with_string_adds_missing_key() {
        let src = "[colors]\nhigh = \"#112233\"\n";
        let out = with_string(src, &["style"], "split").unwrap();
        let (cfg, problems, broken) = parse(&out);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.style, Style::Split);
        assert_eq!(cfg.palette.high, [0x11, 0x22, 0x33, 255]);
    }

    #[test]
    fn with_string_on_template_sets_split() {
        let out = with_string(TEMPLATE, &["style"], "split").unwrap();
        assert!(out.contains("# agent-indicator"), "{out}");
        let (cfg, problems, broken) = parse(&out);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.style, Style::Split);
    }

    #[test]
    fn with_string_rejects_syntax_error() {
        assert!(with_string("style = [unclosed\n", &["style"], "split").is_err());
    }

    #[test]
    fn with_string_creates_missing_nested_table() {
        let out = with_string("style = \"rings\"\n", &["agents", "codex"], "hidden").unwrap();
        let (cfg, problems, broken) = parse(&out);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.style, Style::Rings);
        assert_eq!(cfg.show(Agent::Codex), Show::Hidden);

        let out = with_string(&out, &["agents", "codex"], "always").unwrap();
        let (cfg, problems, broken) = parse(&out);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.show(Agent::Codex), Show::Always);
    }

    #[test]
    fn with_string_strips_bom() {
        let out = with_string("\u{FEFF}style = \"rings\"\n", &["style"], "split").unwrap();
        assert!(!out.starts_with('\u{FEFF}'));
        let (cfg, problems, broken) = parse(&out);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!broken);
        assert_eq!(cfg.style, Style::Split);
    }
}
