use chrono::{DateTime, Local, Utc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Codex,
    Claude,
    Antigravity,
}

impl Agent {
    pub const ALL: [Agent; 3] = [Agent::Codex, Agent::Claude, Agent::Antigravity];

    pub fn name(self) -> &'static str {
        match self {
            Agent::Codex => "Codex",
            Agent::Claude => "Claude Code",
            Agent::Antigravity => "Antigravity",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Agent::Codex => "codex",
            Agent::Claude => "claude",
            Agent::Antigravity => "antigravity",
        }
    }

    /// Identification strip color on the icon.
    pub fn color(self) -> [u8; 3] {
        match self {
            Agent::Codex => [235, 235, 235],
            Agent::Claude => [217, 119, 87],
            Agent::Antigravity => [66, 133, 244],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    FiveHour,
    Weekly,
    Other,
}

#[derive(Clone, Debug)]
pub struct Window {
    pub label: String,
    pub kind: Kind,
    /// Remaining percentage, 0..=100.
    pub remaining: f64,
    pub resets_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credit {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub plan: Option<String>,
    pub windows: Vec<Window>,
    pub credits: Vec<Credit>,
    pub fetched_at: DateTime<Local>,
}

#[derive(Clone, Debug)]
pub enum FetchError {
    /// Not logged in / token expired. Polling slows down.
    Auth(String),
    /// HTTP 429 from the vendor.
    RateLimited,
    /// The agent's CLI / config is not on this machine: its icon is hidden.
    NotInstalled,
    Other(String),
}

impl FetchError {
    pub fn message(&self) -> String {
        match self {
            FetchError::Auth(m) => format!("要ログイン: {m}"),
            FetchError::RateLimited => "取得制限中 (429)".into(),
            FetchError::NotInstalled => "見つかりません（未インストール）".into(),
            FetchError::Other(m) => format!("エラー: {m}"),
        }
    }
}

/// Remaining % as shown everywhere (rounded down, so "1%" never means "already 0").
pub fn pct(remaining: f64) -> String {
    format!("{:.0}", remaining.floor())
}

impl Snapshot {
    pub fn new(plan: Option<String>, windows: Vec<Window>) -> Self {
        Snapshot { plan, windows, credits: Vec::new(), fetched_at: Local::now() }
    }

    /// Lowest remaining % among windows of the given kind.
    pub fn min_of(&self, kind: Kind) -> Option<f64> {
        self.windows
            .iter()
            .filter(|w| w.kind == kind)
            .map(|w| w.remaining)
            .reduce(f64::min)
    }

    /// Earliest future reset time, used to schedule a re-fetch right after a reset.
    pub fn next_reset(&self) -> Option<DateTime<Utc>> {
        let now = Utc::now();
        self.windows.iter().filter_map(|w| w.resets_at).filter(|t| *t > now).min()
    }
}

pub fn clamp_pct(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, 100.0) } else { 0.0 }
}
