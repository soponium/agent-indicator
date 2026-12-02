//! Antigravity: `agy --output-format json -p /usage` (local slash command, no tokens used).

use chrono::{DateTime, Datelike, Utc};
use serde_json::Value;

use super::process;
use crate::model::{FetchError, Kind, Snapshot, Window, clamp_pct};

pub fn fetch() -> Result<Snapshot, FetchError> {
    let line = process::run_until_line("agy", &["--output-format", "json", "-p", "/usage"], &[], |l| {
        l.trim_start().starts_with('{')
    })
    .map_err(FetchError::Other)?;
    parse(&line)
}

fn short_group(name: &str) -> String {
    name.replace(" and ", "/").replace(" Models", "").replace(" models", "")
}

fn parse(line: &str) -> Result<Snapshot, FetchError> {
    let v: Value = serde_json::from_str(line).map_err(|e| FetchError::Other(e.to_string()))?;
    let Some(groups) = v.pointer("/command/data/groups").and_then(Value::as_array) else {
        let msg: String = v
            .get("response")
            .and_then(Value::as_str)
            .unwrap_or("使用量を取得できません")
            .chars()
            .take(80)
            .collect();
        let lower = msg.to_lowercase();
        return Err(if lower.contains("login") || lower.contains("sign in") || lower.contains("auth") {
            FetchError::Auth(msg)
        } else {
            FetchError::Other(msg)
        });
    };

    let mut windows = Vec::new();
    for g in groups {
        let group = short_group(g.get("name").and_then(Value::as_str).unwrap_or("?"));
        for b in g.get("buckets").and_then(Value::as_array).into_iter().flatten() {
            let (kind, wlabel) = match b.get("window").and_then(Value::as_str) {
                Some("5h") => (Kind::FiveHour, "5h"),
                Some("weekly") => (Kind::Weekly, "週"),
                Some(other) => (Kind::Other, other),
                None => (Kind::Other, "枠"),
            };
            let frac = b.get("remaining_fraction").and_then(Value::as_f64).unwrap_or(1.0);
            // Unused buckets report the Unix epoch as their reset time.
            let resets_at = b
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|t| t.with_timezone(&Utc))
                .filter(|t| t.year() > 1970);
            windows.push(Window {
                label: format!("{group} {wlabel}"),
                kind,
                remaining: clamp_pct(frac * 100.0),
                resets_at,
            });
        }
    }
    Ok(Snapshot::new(None, windows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usage() {
        let line = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.7079,"reset_time":"2026-12-08T12:57:58Z"},{"window":"5h","remaining_fraction":0.2078,"reset_time":"2026-12-02T08:57:57Z"}]},{"name":"Claude and GPT models","buckets":[{"window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},{"window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#;
        let s = parse(line).unwrap();
        assert_eq!(s.windows.len(), 4);
        assert_eq!(s.windows[0].label, "Gemini 週");
        assert_eq!(s.windows[2].label, "Claude/GPT 週");
        assert!(s.windows[2].resets_at.is_none());
        assert!((s.min_of(Kind::FiveHour).unwrap() - 20.78).abs() < 1e-9);
    }

    #[test]
    fn reports_error_response() {
        assert!(parse(r#"{"status":"ERROR","response":"Please login first"}"#).is_err());
    }
}
