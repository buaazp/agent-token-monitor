use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const FRANKFURTER_USD_URL: &str = "https://api.frankfurter.dev/v1/latest?base=USD";
pub const ER_API_USD_URL: &str = "https://open.er-api.com/v6/latest/USD";
pub const DEFAULT_CNY_RATE: f64 = 7.20;
pub const FX_FETCH_TIMEOUT_SECS: u64 = 6;
pub const FX_MAX_REASONABLE_RATE: f64 = 1_000_000.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FxStatus {
    pub ok: bool,
    pub updated: bool,
    pub source: String,
    pub rate: f64,
    pub date: String,
    pub fetched_at: String,
    pub last_error: String,
}

impl Default for FxStatus {
    fn default() -> Self {
        Self {
            ok: true,
            updated: false,
            source: "builtin".to_string(),
            rate: DEFAULT_CNY_RATE,
            date: String::new(),
            fetched_at: String::new(),
            last_error: String::new(),
        }
    }
}

pub struct FxStore {
    cache_path: PathBuf,
    status: FxStatus,
}

impl FxStore {
    pub fn load(cache_path: PathBuf) -> Self {
        let mut status = FxStatus::default();
        if let Ok(text) = std::fs::read_to_string(&cache_path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                let raw_rate = val
                    .get("rates")
                    .and_then(|r| r.get("CNY"))
                    .or_else(|| val.get("rate"))
                    .and_then(|v| v.as_f64());
                if let Some(rate) = raw_rate.and_then(sanitize_positive_rate) {
                    let raw_src = val
                        .get("source")
                        .and_then(|v| v.as_str())
                        .unwrap_or("frankfurter")
                        .trim();
                    let source = match raw_src {
                        "er-api" => "er-api",
                        "frankfurter" => "frankfurter",
                        _ => "frankfurter",
                    };
                    status.source = source.to_string();
                    status.rate = rate;
                    status.date = val
                        .get("date")
                        .and_then(|v| v.as_str())
                        .map(normalize_iso_date)
                        .unwrap_or_default();
                    status.fetched_at = val
                        .get("fetched_at")
                        .or_else(|| val.get("fetchedAt"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                }
            }
        }
        Self { cache_path, status }
    }

    pub fn status(&self) -> FxStatus {
        self.status.clone()
    }

    pub fn record_error(&mut self, err: &str) -> FxStatus {
        self.status.last_error = err.to_string();
        let mut s = self.status.clone();
        s.ok = false;
        s.updated = false;
        s
    }

    pub fn apply_live(&mut self, source: String, rate: f64, date: String) -> Result<FxStatus> {
        let clean_rate = sanitize_positive_rate(rate)
            .ok_or_else(|| anyhow!("Invalid exchange rate value: {rate}"))?;
        let now = Utc::now();
        let fetched_at = now.to_rfc3339();
        let clean_date = {
            let norm = normalize_iso_date(&date);
            if norm.is_empty() {
                now.format("%Y-%m-%d").to_string()
            } else {
                norm
            }
        };
        let clean_source = if source == "er-api" {
            "er-api".to_string()
        } else {
            "frankfurter".to_string()
        };

        let payload = serde_json::json!({
            "version": 1,
            "base": "USD",
            "source": clean_source,
            "date": clean_date,
            "fetched_at": fetched_at,
            "rate": clean_rate,
            "rates": { "CNY": clean_rate },
        });
        write_json_atomic(&self.cache_path, &payload)?;

        self.status = FxStatus {
            ok: true,
            updated: true,
            source: clean_source,
            rate: clean_rate,
            date: clean_date,
            fetched_at,
            last_error: String::new(),
        };
        Ok(self.status.clone())
    }
}

pub fn sanitize_positive_rate(raw: f64) -> Option<f64> {
    if !raw.is_finite() || raw <= 0.0 || raw >= FX_MAX_REASONABLE_RATE {
        return None;
    }
    Some((raw * 1_000_000.0).round() / 1_000_000.0)
}

fn normalize_iso_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.len() == 10 && NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").is_ok() {
        return trimmed.to_string();
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return dt.with_timezone(&Utc).format("%Y-%m-%d").to_string();
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return dt.with_timezone(&Utc).format("%Y-%m-%d").to_string();
    }
    String::new()
}

pub fn parse_frankfurter_cny(json: &serde_json::Value) -> Result<(f64, String)> {
    let obj = json
        .as_object()
        .ok_or_else(|| anyhow!("Invalid Frankfurter response"))?;
    let raw_rate = obj
        .get("rates")
        .and_then(|r| r.get("CNY"))
        .and_then(|v| v.as_f64())
        .ok_or_else(|| anyhow!("Missing CNY rate in Frankfurter response"))?;
    let rate = sanitize_positive_rate(raw_rate)
        .ok_or_else(|| anyhow!("Invalid CNY rate in Frankfurter response"))?;
    let date = obj
        .get("date")
        .and_then(|v| v.as_str())
        .map(normalize_iso_date)
        .unwrap_or_default();
    Ok((rate, date))
}

pub fn parse_er_api_cny(json: &serde_json::Value) -> Result<(f64, String)> {
    let obj = json
        .as_object()
        .ok_or_else(|| anyhow!("Invalid ExchangeRate-API response"))?;
    if let Some(res) = obj.get("result").and_then(|v| v.as_str()) {
        if res != "success" {
            return Err(anyhow!("ExchangeRate-API error: {res}"));
        }
    }
    let raw_rate = obj
        .get("rates")
        .and_then(|r| r.get("CNY"))
        .and_then(|v| v.as_f64())
        .ok_or_else(|| anyhow!("Missing CNY rate in ExchangeRate-API response"))?;
    let rate = sanitize_positive_rate(raw_rate)
        .ok_or_else(|| anyhow!("Invalid CNY rate in ExchangeRate-API response"))?;

    let mut date = obj
        .get("time_last_update_utc")
        .and_then(|v| v.as_str())
        .map(normalize_iso_date)
        .unwrap_or_default();
    if date.is_empty() {
        if let Some(unix_sec) = obj.get("time_last_update_unix").and_then(|v| v.as_i64()) {
            if unix_sec > 0 {
                if let Some(dt) = Utc.timestamp_opt(unix_sec, 0).single() {
                    date = dt.format("%Y-%m-%d").to_string();
                }
            }
        }
    }
    Ok((rate, date))
}

pub async fn fetch_live_usd_cny() -> Result<(String, f64, String)> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(FX_FETCH_TIMEOUT_SECS))
        .user_agent("agent-token-monitor")
        .build()?;

    let primary_err = match fetch_json(&client, FRANKFURTER_USD_URL).await {
        Ok(json) => match parse_frankfurter_cny(&json) {
            Ok((rate, date)) => return Ok(("frankfurter".to_string(), rate, date)),
            Err(e) => e,
        },
        Err(e) => e,
    };

    match fetch_json(&client, ER_API_USD_URL).await {
        Ok(json) => match parse_er_api_cny(&json) {
            Ok((rate, date)) => Ok(("er-api".to_string(), rate, date)),
            Err(fallback_err) => Err(anyhow!(
                "Primary failed ({primary_err}); fallback failed ({fallback_err})"
            )),
        },
        Err(fallback_err) => Err(anyhow!(
            "Primary failed ({primary_err}); fallback failed ({fallback_err})"
        )),
    }
}

async fn fetch_json(client: &reqwest::Client, url: &str) -> Result<serde_json::Value> {
    let resp = client
        .get(url)
        .header("Accept", "application/json")
        .send()
        .await
        .with_context(|| format!("GET {url} failed"))?;
    if !resp.status().is_success() {
        return Err(anyhow!("HTTP {}", resp.status()));
    }
    let val = resp.json::<serde_json::Value>().await?;
    Ok(val)
}

fn write_json_atomic(path: &Path, val: &serde_json::Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(val)?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_frankfurter_and_er_api_responses() {
        let f_json = serde_json::json!({
            "amount": 1.0,
            "base": "USD",
            "date": "2026-12-09",
            "rates": { "CNY": 7.2456789 }
        });
        let (rate, date) = parse_frankfurter_cny(&f_json).unwrap();
        assert!((rate - 7.245679).abs() < 1e-6);
        assert_eq!(date, "2026-12-09");

        let e_json = serde_json::json!({
            "result": "success",
            "time_last_update_unix": 1765238400,
            "time_last_update_utc": "Tue, 09 Dec 2025 00:00:00 +0000",
            "rates": { "CNY": 7.2185 }
        });
        let (rate2, date2) = parse_er_api_cny(&e_json).unwrap();
        assert!((rate2 - 7.2185).abs() < 1e-6);
        assert_eq!(date2, "2025-12-09");

        let e_unix_only = serde_json::json!({
            "result": "success",
            "time_last_update_unix": 1700000000,
            "rates": { "CNY": 7.15 }
        });
        let (_, date3) = parse_er_api_cny(&e_unix_only).unwrap();
        assert_eq!(date3, "2023-11-14");
    }

    #[test]
    fn rejects_invalid_rates() {
        assert!(sanitize_positive_rate(0.0).is_none());
        assert!(sanitize_positive_rate(-7.2).is_none());
        assert!(sanitize_positive_rate(f64::NAN).is_none());
        assert!(sanitize_positive_rate(FX_MAX_REASONABLE_RATE).is_none());
        assert!(parse_frankfurter_cny(&serde_json::json!({"rates": {}})).is_err());
        assert!(parse_er_api_cny(&serde_json::json!({"result": "error", "rates": {"CNY": 7.2}})).is_err());
    }

    #[test]
    fn persists_and_reloads_fx_cache() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("fx_rates.json");

        let mut store = FxStore::load(path.clone());
        assert_eq!(store.status().source, "builtin");
        assert!((store.status().rate - DEFAULT_CNY_RATE).abs() < 1e-6);

        let updated = store
            .apply_live("frankfurter".to_string(), 7.2634, "2026-12-09".to_string())
            .unwrap();
        assert!(updated.ok);
        assert!(updated.updated);
        assert_eq!(updated.source, "frankfurter");
        assert!((updated.rate - 7.2634).abs() < 1e-6);

        let reloaded = FxStore::load(path);
        assert_eq!(reloaded.status().source, "frankfurter");
        assert!((reloaded.status().rate - 7.2634).abs() < 1e-6);
        assert_eq!(reloaded.status().date, "2026-12-09");
    }
}
