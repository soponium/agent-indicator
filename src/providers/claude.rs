//! Claude Code: OAuth token from ~/.claude/.credentials.json → GET /api/oauth/usage.
//! The token is only read, never stored, logged or refreshed.

use std::fmt::Write;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::model::{Credit, FetchError, Kind, Snapshot, Window, clamp_pct};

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
    Ok(parse_snapshot(plan, &body))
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

fn parse_snapshot(plan: Option<String>, body: &Value) -> Snapshot {
    let mut snap = Snapshot::new(plan, parse(body));
    if let Some(credit) = parse_extra_usage(body) {
        snap.credits.push(credit);
    }
    snap
}

fn fmt_amount(v: &Value, dp: Option<u32>) -> Option<String> {
    if let Some(dp) = dp {
        let raw = v.as_f64().filter(|x| x.is_finite())?;
        let val = raw / 10f64.powi(dp as i32);
        let prec = dp as usize;
        Some(format!("{val:.prec$}"))
    } else if let Some(i) = v.as_i64() {
        Some(i.to_string())
    } else if let Some(u) = v.as_u64() {
        Some(u.to_string())
    } else {
        let f = v.as_f64().filter(|x| x.is_finite())?;
        if f.fract().abs() < 1e-9 { Some(format!("{f:.0}")) } else { Some(format!("{f:.2}")) }
    }
}

fn parse_extra_usage(body: &Value) -> Option<Credit> {
    let eu = body.get("extra_usage").filter(|e| e.is_object())?;
    if eu.get("is_enabled").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let dp = eu.get("decimal_places").and_then(Value::as_i64).map(|d| d.clamp(0, 6) as u32);
    let used = eu.get("used_credits").and_then(|v| fmt_amount(v, dp))?;
    let limit = eu.get("monthly_limit").and_then(|v| fmt_amount(v, dp));
    let currency = eu.get("currency").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());

    let mut value = match limit {
        Some(limit) => format!("{used} / {limit}"),
        None => used,
    };
    if let Some(cur) = currency {
        value.push(' ');
        value.push_str(cur);
    }
    if let Some(u) = eu.get("utilization").and_then(Value::as_f64).filter(|u| u.is_finite()) {
        let _ = write!(value, "（{:.0}%）", u.max(0.0).floor());
    }
    Some(Credit { label: "追加使用量".into(), value })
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

    #[test]
    fn extra_usage_disabled_is_empty() {
        let body: Value = serde_json::from_str(r#"{"five_hour":{"utilization":10.0},"extra_usage":{"is_enabled":false,"monthly_limit":5000,"used_credits":1234,"utilization":24.7,"currency":"USD","decimal_places":2}}"#).unwrap();
        let snap = parse_snapshot(None, &body);
        assert_eq!(snap.windows.len(), 1);
        assert!(snap.credits.is_empty());

        let nulls: Value = serde_json::from_str(r#"{"five_hour":{"utilization":10.0},"extra_usage":{"is_enabled":false,"monthly_limit":null,"used_credits":null,"utilization":null,"currency":null,"decimal_places":null}}"#).unwrap();
        let snap = parse_snapshot(None, &nulls);
        assert_eq!(snap.windows.len(), 1);
        assert!(snap.credits.is_empty());
    }

    #[test]
    fn extra_usage_with_decimal_places_and_utilization() {
        let body: Value = serde_json::from_str(r#"{"five_hour":{"utilization":10.0},"extra_usage":{"is_enabled":true,"monthly_limit":5000,"used_credits":1234,"utilization":null,"currency":"USD","decimal_places":2}}"#).unwrap();
        let snap = parse_snapshot(None, &body);
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.credits, vec![Credit { label: "追加使用量".into(), value: "12.34 / 50.00 USD".into() }]);

        let with_util: Value = serde_json::from_str(r#"{"five_hour":{"utilization":10.0},"extra_usage":{"is_enabled":true,"monthly_limit":5000,"used_credits":1234,"utilization":24.7,"currency":"USD","decimal_places":2}}"#).unwrap();
        let snap = parse_snapshot(None, &with_util);
        assert_eq!(snap.credits, vec![Credit { label: "追加使用量".into(), value: "12.34 / 50.00 USD（24%）".into() }]);

        let no_limit: Value = serde_json::from_str(r#"{"extra_usage":{"is_enabled":true,"monthly_limit":null,"used_credits":1234,"currency":"JPY","decimal_places":0}}"#).unwrap();
        assert_eq!(parse_snapshot(None, &no_limit).credits, vec![Credit { label: "追加使用量".into(), value: "1234 JPY".into() }]);

        let clamped_dp: Value = serde_json::from_str(r#"{"extra_usage":{"is_enabled":true,"used_credits":1000000,"decimal_places":10}}"#).unwrap();
        assert_eq!(parse_snapshot(None, &clamped_dp).credits, vec![Credit { label: "追加使用量".into(), value: "1.000000".into() }]);
    }

    #[test]
    fn extra_usage_without_decimal_places() {
        let frac: Value = serde_json::from_str(r#"{"extra_usage":{"is_enabled":true,"used_credits":12.5,"monthly_limit":null,"currency":null,"decimal_places":null}}"#).unwrap();
        assert_eq!(parse_snapshot(None, &frac).credits, vec![Credit { label: "追加使用量".into(), value: "12.50".into() }]);

        let int: Value = serde_json::from_str(r#"{"extra_usage":{"is_enabled":true,"used_credits":12,"monthly_limit":50,"currency":"USD"}}"#).unwrap();
        assert_eq!(parse_snapshot(None, &int).credits, vec![Credit { label: "追加使用量".into(), value: "12 / 50 USD".into() }]);
    }

    #[test]
    fn extra_usage_nulls_and_malformed_do_not_fail_windows() {
        for json in [
            r#"{"five_hour":{"utilization":20.0},"extra_usage":null}"#,
            r#"{"five_hour":{"utilization":20.0},"extra_usage":"x"}"#,
            r#"{"five_hour":{"utilization":20.0},"extra_usage":{"is_enabled":true,"used_credits":null,"monthly_limit":5000,"currency":"USD","decimal_places":2}}"#,
            r#"{"five_hour":{"utilization":20.0},"extra_usage":{"is_enabled":"yes","used_credits":100}}"#,
            r#"{"five_hour":{"utilization":20.0},"extra_usage":{"is_enabled":true,"used_credits":"bad","monthly_limit":[],"currency":123,"decimal_places":"2","utilization":"25"}}"#,
        ] {
            let body: Value = serde_json::from_str(json).unwrap();
            let snap = parse_snapshot(None, &body);
            assert_eq!(snap.windows.len(), 1);
            assert_eq!(snap.windows[0].remaining, 80.0);
            assert!(snap.credits.is_empty());
        }

        let partial: Value = serde_json::from_str(r#"{"five_hour":{"utilization":20.0},"extra_usage":{"is_enabled":true,"used_credits":10,"monthly_limit":"bad","currency":123,"decimal_places":"2","utilization":"bad"}}"#).unwrap();
        let snap = parse_snapshot(None, &partial);
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.credits, vec![Credit { label: "追加使用量".into(), value: "10".into() }]);
    }
}
