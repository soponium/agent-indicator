//! Claude Code: OAuth token from ~/.claude/.credentials.json → GET /api/oauth/usage.
//! The token is only read, never stored, logged or refreshed.

use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::model::{FetchError, Kind, Snapshot, Window, clamp_pct};

const URL: &str = "https://api.anthropic.com/api/oauth/usage";

/// (json key, kind, label)
const WINDOWS: &[(&str, Kind, &str)] = &[
    ("five_hour", Kind::FiveHour, "5h"),
    ("seven_day", Kind::Weekly, "週"),
    ("seven_day_opus", Kind::Weekly, "週(Opus)"),
    ("seven_day_sonnet", Kind::Weekly, "週(Sonnet)"),
];

fn credentials_path() -> Option<PathBuf> {
    let dir = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => {
            let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
            PathBuf::from(home).join(".claude")
        }
    };
    Some(dir.join(".credentials.json"))
}

pub fn fetch() -> Result<Snapshot, FetchError> {
    let path = credentials_path().ok_or_else(|| FetchError::Other("ホームディレクトリが不明".into()))?;
    let text = std::fs::read_to_string(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound if !path.parent().is_some_and(|d| d.exists()) => FetchError::NotInstalled,
        std::io::ErrorKind::NotFound => FetchError::Auth("認証ファイルがありません".into()),
        // e.g. a sharing violation while Claude Code rewrites the file: retry soon.
        _ => FetchError::Other("認証ファイルを読めません".into()),
    })?;
    let creds: Value = serde_json::from_str(&text).map_err(|_| FetchError::Other("認証ファイルを解析できません".into()))?;
    let oauth = creds
        .get("claudeAiOauth")
        .ok_or_else(|| FetchError::Auth("OAuth ログインがありません".into()))?;
    let token = oauth
        .get("accessToken")
        .and_then(Value::as_str)
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| FetchError::Auth("アクセストークンがありません".into()))?;
    if let Some(exp_ms) = oauth.get("expiresAt").and_then(Value::as_i64)
        && exp_ms <= Utc::now().timestamp_millis() {
            return Err(FetchError::Auth("トークン期限切れ。Claude Code を一度起動してください".into()));
        }
    let plan = oauth.get("subscriptionType").and_then(Value::as_str).map(str::to_string);

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .max_redirects(0)
        .https_only(true)
        .build()
        .into();
    let mut resp = agent
        .get(URL)
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", concat!("agent-indicator/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| FetchError::Other(format!("通信エラー ({})", short_err(&e))))?;

    match resp.status().as_u16() {
        200 => {}
        401 | 403 => return Err(FetchError::Auth("認証が拒否されました。Claude Code を一度起動してください".into())),
        429 => return Err(FetchError::RateLimited),
        s => return Err(FetchError::Other(format!("HTTP {s}"))),
    }
    let body: Value = resp
        .body_mut()
        .read_json()
        .map_err(|_| FetchError::Other("応答を解析できません".into()))?;
    Ok(Snapshot::new(plan, parse(&body)))
}

fn short_err(e: &ureq::Error) -> String {
    // Never include request details (headers) in messages.
    let s = e.to_string();
    s.chars().take(60).collect()
}

fn parse(body: &Value) -> Vec<Window> {
    WINDOWS
        .iter()
        .filter_map(|(key, kind, label)| {
            let w = body.get(*key).filter(|w| w.is_object())?;
            let used = w
                .get("utilization_precise")
                .and_then(Value::as_f64)
                .or_else(|| w.get("utilization").and_then(Value::as_f64))?;
            let resets_at = w
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|t| t.with_timezone(&Utc));
            Some(Window { label: label.to_string(), kind: *kind, remaining: clamp_pct(100.0 - used), resets_at })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usage() {
        let body: Value = serde_json::from_str(r#"{"five_hour":{"utilization":35.0,"resets_at":"2026-12-02T08:49:59.899980+00:00"},"seven_day":{"utilization":5.0,"utilization_precise":4.7,"resets_at":"2026-12-09T02:59:59.900002+00:00"},"seven_day_opus":null}"#).unwrap();
        let w = parse(&body);
        assert_eq!(w.len(), 2);
        let nulls: Value = serde_json::from_str(r#"{"five_hour":{"utilization":35.0,"utilization_precise":null,"resets_at":null}}"#).unwrap();
        assert_eq!(parse(&nulls)[0].remaining, 65.0);
        assert_eq!(w[0].remaining, 65.0);
        assert!((w[1].remaining - 95.3).abs() < 1e-9);
        assert!(w[0].resets_at.is_some());
    }
}
