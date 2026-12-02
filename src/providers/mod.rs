mod antigravity;
mod claude;
mod codex;
mod process;

#[cfg(unix)]
pub(crate) use process::extra_dirs;

use crate::model::{Agent, FetchError, Kind, Snapshot};

pub fn fetch(agent: Agent) -> Result<Snapshot, FetchError> {
    let mut snap = match agent {
        Agent::Codex => codex::fetch(),
        Agent::Claude => claude::fetch(),
        Agent::Antigravity => antigravity::fetch(),
    }?;
    // Windows that have not been used at all (100% remaining) are not shown anywhere.
    snap.windows.retain(|w| w.remaining < 100.0);
    Ok(snap)
}

/// Classifies a window by its length in minutes and returns (kind, short label).
pub(crate) fn kind_for_minutes(mins: i64) -> (Kind, String) {
    match mins {
        m if m > 0 && m <= 6 * 60 => (Kind::FiveHour, format!("{}h", (m + 30) / 60)),
        m if (6 * 24 * 60..=8 * 24 * 60).contains(&m) => (Kind::Weekly, "週".into()),
        m if m >= 24 * 60 => (Kind::Other, format!("{}日", (m + 720) / 1440)),
        m if m > 0 => (Kind::Other, format!("{}h", (m + 30) / 60)),
        _ => (Kind::Other, "枠".into()),
    }
}
