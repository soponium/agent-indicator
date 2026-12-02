//! Codex: `codex app-server` JSON-RPC → `account/rateLimits/read`.

use chrono::{TimeZone, Utc};
use serde_json::Value;

use super::{kind_for_minutes, process};
use crate::model::{FetchError, Snapshot, Window, clamp_pct};

const INIT: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"agent-indicator","version":""#,
    env!("CARGO_PKG_VERSION"),
    r#""}}}"#
);
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"initialized"}"#;
const READ: &str = r#"{"jsonrpc":"2.0","id":2,"method":"account/rateLimits/read"}"#;

pub fn fetch() -> Result<Snapshot, FetchError> {
    let line = process::run_until_line("codex", &["app-server"], &[INIT, INITIALIZED, READ], |l| {
        serde_json::from_str::<Value>(l).is_ok_and(|v| v.get("id").and_then(Value::as_i64) == Some(2))
    })?;
    parse(&line)
}

fn parse(line: &str) -> Result<Snapshot, FetchError> {
    let v: Value = serde_json::from_str(line).map_err(|e| FetchError::Other(e.to_string()))?;
    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
        let msg = err.get("message").and_then(Value::as_str).unwrap_or("unknown").to_string();
        let lower = msg.to_lowercase();
        let auth = ["auth", "login", "logged in", "sign in", "signed in", "unauthorized"];
        return Err(if auth.iter().any(|k| lower.contains(k)) {
            FetchError::Auth(msg)
        } else {
            FetchError::Other(msg)
        });
    }
    let rl = v
        .pointer("/result/rateLimits")
        .ok_or_else(|| FetchError::Other("rateLimits がありません".into()))?;
    let plan = rl.get("planType").and_then(Value::as_str).map(str::to_string);

    let mut windows = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(w) = rl.get(key).filter(|w| w.is_object()) else { continue };
        let used = w.get("usedPercent").and_then(Value::as_f64).unwrap_or(0.0);
        let mins = w.get("windowDurationMins").and_then(Value::as_i64).unwrap_or(0);
        let resets_at = w
            .get("resetsAt")
            .and_then(Value::as_i64)
            .and_then(|s| Utc.timestamp_opt(s, 0).single());
        let (kind, label) = kind_for_minutes(mins);
        windows.push(Window { label, kind, remaining: clamp_pct(100.0 - used), resets_at });
    }
    Ok(Snapshot::new(plan, windows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;

    #[test]
    fn parses_free_plan() {
        let s = parse(r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":43200,"resetsAt":1798788141},"secondary":null,"planType":"free"}}}"#).unwrap();
        assert_eq!(s.plan.as_deref(), Some("free"));
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].kind, Kind::Other);
        assert_eq!(s.windows[0].label, "30日");
        assert_eq!(s.windows[0].remaining, 90.0);
    }

    #[test]
    fn parses_paid_plan() {
        let s = parse(r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":40,"windowDurationMins":300,"resetsAt":1},"secondary":{"usedPercent":5,"windowDurationMins":10080,"resetsAt":2},"planType":"plus"}}}"#).unwrap();
        assert_eq!(s.min_of(Kind::FiveHour), Some(60.0));
        assert_eq!(s.min_of(Kind::Weekly), Some(95.0));
    }
}
