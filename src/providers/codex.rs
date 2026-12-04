//! Codex: `codex app-server` JSON-RPC → `account/rateLimits/read`.

use chrono::{TimeZone, Utc};
use serde_json::Value;

use super::{kind_for_minutes, process};
use crate::model::{Credit, FetchError, Snapshot, Window, clamp_pct};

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
    let mut snap = Snapshot::new(plan, windows);
    snap.credits = parse_credits(&v, rl);
    Ok(snap)
}

fn parse_credits(v: &Value, rl: &Value) -> Vec<Credit> {
    let mut credits = Vec::new();
    if let Some(c) = rl.get("credits").filter(|c| c.is_object()) {
        if c.get("unlimited").and_then(Value::as_bool) == Some(true) {
            credits.push(Credit { label: "クレジット".into(), value: "無制限".into() });
        } else if c.get("hasCredits").and_then(Value::as_bool) == Some(true) {
            let balance = match c.get("balance") {
                Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
                Some(Value::Number(n)) => Some(n.to_string()),
                _ => None,
            };
            if let Some(value) = balance {
                credits.push(Credit { label: "クレジット".into(), value });
            }
        }
    }
    if let Some(n) = v
        .pointer("/result/rateLimitResetCredits/availableCount")
        .and_then(Value::as_u64)
        .filter(|&n| n >= 1)
    {
        credits.push(Credit { label: "無料リセット".into(), value: format!("×{n}") });
    }
    credits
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

    #[test]
    fn parses_unlimited_credits() {
        let s = parse(r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"credits":{"hasCredits":false,"unlimited":true,"balance":null},"planType":"pro"}}}"#).unwrap();
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].remaining, 90.0);
        assert_eq!(s.credits, vec![Credit { label: "クレジット".into(), value: "無制限".into() }]);
    }

    #[test]
    fn parses_balance_string_and_number() {
        let s_str = parse(r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":20,"windowDurationMins":300,"resetsAt":1},"secondary":null,"credits":{"hasCredits":true,"unlimited":false,"balance":"$12.50"},"planType":"plus"}}}"#).unwrap();
        assert_eq!(s_str.windows.len(), 1);
        assert_eq!(s_str.credits, vec![Credit { label: "クレジット".into(), value: "$12.50".into() }]);

        let s_num = parse(r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":20,"windowDurationMins":300,"resetsAt":1},"secondary":null,"credits":{"hasCredits":true,"unlimited":false,"balance":12.5},"planType":"plus"}}}"#).unwrap();
        assert_eq!(s_num.windows.len(), 1);
        assert_eq!(s_num.credits, vec![Credit { label: "クレジット".into(), value: "12.5".into() }]);

        let s_empty = parse(r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":20,"windowDurationMins":300,"resetsAt":1},"secondary":null,"credits":{"hasCredits":true,"unlimited":false,"balance":""},"planType":"plus"}}}"#).unwrap();
        assert_eq!(s_empty.windows.len(), 1);
        assert!(s_empty.credits.is_empty());
    }

    #[test]
    fn ignores_disabled_missing_and_malformed_credits() {
        for json in [
            r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"credits":{"hasCredits":false,"unlimited":false,"balance":"10"},"planType":"free"}}}"#,
            r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"planType":"free"}}}"#,
            r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"credits":"x","planType":"free"}}}"#,
            r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"credits":{"hasCredits":"yes","unlimited":1,"balance":[1]},"planType":"free"}}}"#,
        ] {
            let s = parse(json).unwrap();
            assert_eq!(s.windows.len(), 1);
            assert_eq!(s.windows[0].remaining, 90.0);
            assert!(s.credits.is_empty());
        }
    }

    #[test]
    fn parses_reset_credits() {
        let s = parse(r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"credits":{"hasCredits":true,"unlimited":false,"balance":5},"planType":"free"},"rateLimitResetCredits":{"availableCount":2,"credits":[{"title":"Full reset (Monthly)","status":"available"}]}}}"#).unwrap();
        assert_eq!(s.windows.len(), 1);
        assert_eq!(
            s.credits,
            vec![
                Credit { label: "クレジット".into(), value: "5".into() },
                Credit { label: "無料リセット".into(), value: "×2".into() },
            ]
        );

        for json in [
            r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"planType":"free"},"rateLimitResetCredits":{"availableCount":0}}}"#,
            r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"planType":"free"},"rateLimitResetCredits":"x"}}"#,
            r#"{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":10,"windowDurationMins":300,"resetsAt":1},"secondary":null,"planType":"free"}}}"#,
        ] {
            let s = parse(json).unwrap();
            assert_eq!(s.windows.len(), 1);
            assert!(s.credits.is_empty());
        }
    }
}
