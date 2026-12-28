use crate::model::{PricingRate, PricingSyncResult};
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const IMAGE_GEN_UNIT_COST: f64 = 0.04;
pub const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OpenRouterCacheFile {
    pub updated_at: String,
    pub models: HashMap<String, PricingRate>,
}

pub fn enum_to_name(model_enum: u64) -> Option<&'static str> {
    match model_enum {
        1318 => Some("Gemini 3.8 Flash (High)"),
        1319 => Some("Gemini 3.8 Flash (Medium)"),
        1320 => Some("Gemini 3.8 Flash (Low)"),
        1322 => Some("Gemini 3.8 Flash Tiered"),
        1401 => Some("Claude Opus 5.5 (Medium)"),
        1402 => Some("Claude Opus 5.5 (High)"),
        1403 => Some("Claude Opus 5.5 (Low)"),
        1404 => Some("Claude Sonnet 5.5 (Medium)"),
        1405 => Some("Claude Sonnet 5.5 (High)"),
        1417 => Some("Gemini 4 Argon (High)"),
        1418 => Some("Gemini 4 Argon (Medium)"),
        1419 => Some("Gemini 4 Argon (Low)"),
        1427 => Some("Gemini 4 Carbon (High)"),
        1428 => Some("Gemini 4 Carbon (Medium)"),
        1525 => Some("Gemini 4 Hydrogen (High)"),
        1526 => Some("Gemini 4 Hydrogen (Medium)"),
        1528 => Some("Gemini 4 Hydrogen (XHigh)"),
        1532 => Some("Gemini 4 Neon (High)"),
        1535 => Some("Gemini 4 Neon (XHigh)"),
        1537 => Some("Orchestrator (Neon)"),
        1556 => Some("Gemini Helium (High)"),
        1667 => Some("Orchestrator (Carbon)"),
        1669 => Some("Gemini Flash"),
        _ => None,
    }
}

fn slug_to_canonical(slug: &str) -> Option<&'static str> {
    match slug {
        "gemini-4-hydrogen-high" | "gemini-4-hydrogen" | "gemini-hydrogen-high" | "gemini-hydrogen" => Some("Gemini 4 Hydrogen (High)"),
        "gemini-4-hydrogen-medium" | "gemini-hydrogen-medium" => Some("Gemini 4 Hydrogen (Medium)"),
        "gemini-4-hydrogen-low" | "gemini-hydrogen-low" => Some("Gemini 4 Hydrogen (Low)"),
        "gemini-4-hydrogen-xhigh" | "gemini-hydrogen-xhigh" => Some("Gemini 4 Hydrogen (XHigh)"),
        "gemini-4-hydrogen-orchestrator" | "gemini-hydrogen-orchestrator" => Some("Gemini 4 Hydrogen (Orchestrator)"),
        "gemini-4-argon-high" | "gemini-4-argon" | "gemini-argon-high" | "gemini-argon" => Some("Gemini 4 Argon (High)"),
        "gemini-4-argon-medium" | "gemini-argon-medium" => Some("Gemini 4 Argon (Medium)"),
        "gemini-4-argon-low" | "gemini-argon-low" => Some("Gemini 4 Argon (Low)"),
        "gemini-4-argon-xhigh" | "gemini-argon-xhigh" => Some("Gemini 4 Argon (XHigh)"),
        "gemini-4-argon-orchestrator" | "gemini-argon-orchestrator" => Some("Gemini 4 Argon (Orchestrator)"),
        "gemini-4-carbon-high" | "gemini-4-carbon" | "gemini-carbon-high" | "gemini-carbon" => Some("Gemini 4 Carbon (High)"),
        "gemini-4-carbon-medium" | "gemini-carbon-medium" => Some("Gemini 4 Carbon (Medium)"),
        "gemini-4-carbon-low" | "gemini-carbon-low" => Some("Gemini 4 Carbon (Low)"),
        "gemini-4-carbon-xhigh" | "gemini-carbon-xhigh" => Some("Gemini 4 Carbon (XHigh)"),
        "gemini-4-carbon-orchestrator" | "gemini-carbon-orchestrator" => Some("Gemini 4 Carbon (Orchestrator)"),
        "gemini-4-neon-high" | "gemini-4-neon" | "gemini-neon-high" | "gemini-neon" => Some("Gemini 4 Neon (High)"),
        "gemini-4-neon-medium" | "gemini-neon-medium" => Some("Gemini 4 Neon (Medium)"),
        "gemini-4-neon-low" | "gemini-neon-low" => Some("Gemini 4 Neon (Low)"),
        "gemini-4-neon-xhigh" | "gemini-neon-xhigh" | "model-placeholder-m535" => Some("Gemini 4 Neon (XHigh)"),
        "gemini-4-neon-orchestrator" | "gemini-neon-orchestrator" => Some("Gemini 4 Neon (Orchestrator)"),
        "gemini-4-neon-fast" | "gemini-neon-fast" => Some("Gemini 4 Neon Fast"),
        "gemini-helium-orchestrator" | "gemini-4-helium-orchestrator" => Some("Gemini Helium (Orchestrator)"),
        "gemini-helium-high" | "gemini-4-helium-high" | "gemini-helium" | "gemini-4-helium" => Some("Gemini Helium (High)"),
        "gemini-helium-medium" | "gemini-4-helium-medium" => Some("Gemini Helium (Medium)"),
        "gemini-helium-low" | "gemini-4-helium-low" => Some("Gemini Helium (Low)"),
        "gemini-helium-xhigh" | "gemini-4-helium-xhigh" => Some("Gemini Helium (XHigh)"),
        "gemini-pro-orchestrator-neon" => Some("Orchestrator (Neon)"),
        "gemini-pro-orchestrator-carbon" | "gemini-pro-orchestrator" => Some("Orchestrator (Carbon)"),
        "gemini-pro-orchestrator-argon" => Some("Orchestrator (Argon)"),
        "gemini-flash-worker-agy" | "gemini-flash" => Some("Gemini Flash"),
        "gemini-3.8-flash-high" => Some("Gemini 3.8 Flash (High)"),
        "gemini-3.8-flash-medium" => Some("Gemini 3.8 Flash (Medium)"),
        "gemini-3.8-flash-low" => Some("Gemini 3.8 Flash (Low)"),
        "gemini-3.8-flash-tiered" | "gemini-3.8-flash" => Some("Gemini 3.8 Flash Tiered"),
        "claude-opus-5-5-high" | "claude-opus-5.5-high" => Some("Claude Opus 5.5 (High)"),
        "claude-opus-5-5-medium" | "claude-opus-5.5-medium" => Some("Claude Opus 5.5 (Medium)"),
        "claude-opus-5-5-low" | "claude-opus-5.5-low" => Some("Claude Opus 5.5 (Low)"),
        "claude-opus-5-5" | "claude-opus-5.5" => Some("Claude Opus 5.5"),
        "claude-sonnet-5-5-high" | "claude-sonnet-5.5-high" => Some("Claude Sonnet 5.5 (High)"),
        "claude-sonnet-5-5-medium" | "claude-sonnet-5.5-medium" => Some("Claude Sonnet 5.5 (Medium)"),
        "claude-sonnet-5-5-low" | "claude-sonnet-5.5-low" => Some("Claude Sonnet 5.5 (Low)"),
        "claude-sonnet-5-5" | "claude-sonnet-5.5" => Some("Claude Sonnet 5.5"),
        "claude-haiku-5-5" | "claude-haiku-5.5" => Some("Claude Haiku 5.5"),
        "gpt-6.3-astra" | "gpt6.3-astra" => Some("GPT-6.3 Astra"),
        "gpt-6.2-astra" | "gpt6.2-astra" => Some("GPT-6.2 Astra"),
        "gpt-6-astra" | "gpt6-astra" => Some("GPT-6 Astra"),
        "gpt-6.2-sol" | "gpt6.2-sol" => Some("GPT-6.2 Sol"),
        "gpt-6.1-sol" | "gpt6.1-sol" => Some("GPT-6.1 Sol"),
        "gpt-6-sol" | "gpt6-sol" => Some("GPT-6 Sol"),
        "gpt-5.6-sol" | "gpt5.6-sol" => Some("GPT-5.6 Sol"),
        "gpt-5.5-sol" | "gpt5.5-sol" => Some("GPT-5.5 Sol"),
        "gpt-5.4" => Some("GPT-5.4"),
        "gpt-5.3-codex" => Some("GPT-5.3 Codex"),
        "gpt-5.2-codex" => Some("GPT-5.2 Codex"),
        "gpt-5.2" => Some("GPT-5.2"),
        "gpt-5.1" | "gpt-5.1-codex" => Some("GPT-5.1"),
        "gpt-5" | "gpt-5-codex" => Some("GPT-5"),
        "deepseek-chat" | "deepseek-v3" | "deepseek-v3.2" => Some("DeepSeek Chat"),
        "deepseek-reasoner" | "deepseek-r1" => Some("DeepSeek Reasoner"),
        "deepseek-flash" | "group/deepseek-flash" => Some("DeepSeek Flash"),
        _ => None,
    }
}

fn format_effort(raw: &str) -> &'static str {
    match raw {
        "xhigh" | "extra-high" => "XHigh",
        "high" => "High",
        "medium" => "Medium",
        "low" => "Low",
        "orchestrator" => "Orchestrator",
        _ => "",
    }
}

fn normalize_candidate(cand: &str) -> Option<String> {
    let mut s = cand.trim().to_string();
    if s.is_empty() {
        return None;
    }
    // Strip vendor prefixes when not openrouter/:free
    let lower = s.to_lowercase();
    if let Some(rest) = lower.strip_prefix("google/") {
        s = rest.to_string();
    } else if let Some(rest) = lower.strip_prefix("anthropic/") {
        s = rest.to_string();
    } else if let Some(rest) = lower.strip_prefix("openai/") {
        s = rest.to_string();
    } else if let Some(rest) = lower.strip_prefix("group/") {
        s = rest.to_string();
    }

    // Normalize "(Extra High)" -> "(XHigh)"
    let s_norm = s
        .replace("(Extra High)", "(XHigh)")
        .replace("(extra high)", "(XHigh)")
        .replace("(extra_high)", "(XHigh)");

    let slug = s_norm
        .to_lowercase()
        .chars()
        .map(|c| if c == ' ' || c == '_' { '-' } else { c })
        .collect::<String>();

    if let Some(exact) = slug_to_canonical(&slug) {
        return Some(exact.to_string());
    }

    // Strip parentheses for slug match, e.g., "Gemini Neon (High)" -> "gemini-neon-high"
    let paren_slug = slug
        .replace('(', "")
        .replace(')', "")
        .replace("--", "-")
        .trim_matches('-')
        .to_string();
    if let Some(exact) = slug_to_canonical(&paren_slug) {
        return Some(exact.to_string());
    }

    // Keep exact built-in display names when already formatted
    if builtin_rate(&s_norm).is_some() && s_norm.contains(' ') {
        return Some(s_norm);
    }

    // Dynamic Gemini pattern: gemini-<ver>-<codename>[-<effort>]
    if let Some(rest) = paren_slug.strip_prefix("gemini-") {
        let parts: Vec<&str> = rest.split('-').collect();
        if parts.len() >= 2 && parts[0].chars().all(|c| c.is_ascii_digit() || c == '.') {
            let ver = parts[0];
            let codename = capitalize(parts[1]);
            let base = format!("Gemini {ver} {codename}");
            if parts.len() == 2 {
                return Some(base);
            }
            if parts[2] == "tiered" {
                return Some(format!("{base} Tiered"));
            }
            let eff = format_effort(parts[2]);
            if !eff.is_empty() {
                return Some(format!("{base} ({eff})"));
            }
        }
    }

    // Dynamic Claude pattern: claude-<family>-<maj>[.-]<min>[-<effort>][-YYYYMMDD]
    if let Some(rest) = paren_slug.strip_prefix("claude-") {
        let parts: Vec<&str> = rest.split('-').collect();
        if !parts.is_empty() && matches!(parts[0], "opus" | "sonnet" | "haiku" | "fable") {
            let fam = capitalize(parts[0]);
            if parts.len() >= 3
                && parts[1].chars().all(|c| c.is_ascii_digit())
                && parts[2].chars().all(|c| c.is_ascii_digit())
            {
                let base = format!("Claude {fam} {}.{}", parts[1], parts[2]);
                if parts.len() >= 4 {
                    let eff = format_effort(parts[3]);
                    if !eff.is_empty() {
                        return Some(format!("{base} ({eff})"));
                    }
                }
                return Some(base);
            }
            if parts.len() >= 2 && parts[1].contains('.') {
                let base = format!("Claude {fam} {}", parts[1]);
                if parts.len() >= 3 {
                    let eff = format_effort(parts[2]);
                    if !eff.is_empty() {
                        return Some(format!("{base} ({eff})"));
                    }
                }
                return Some(base);
            }
        }
    }

    None
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}

pub fn normalize_model_name(raw_name: &str, model_enum: u64, model_id: &str) -> String {
    let rn = raw_name.trim();
    let mid = model_id.trim();

    // Prefer explicit display name (e.g. chat[21]) over model_enum/model_id:
    // Antigravity reuses enum 1669 / `gemini-flash-worker-agy` across multiple worker models.
    if !rn.is_empty() {
        if let Some(mapped) = normalize_candidate(rn) {
            return mapped;
        }
        if rn.contains(' ') && !rn.to_ascii_lowercase().starts_with("model_placeholder") {
            return rn
                .replace("(Extra High)", "(XHigh)")
                .replace("(extra high)", "(XHigh)")
                .replace("(extra_high)", "(XHigh)");
        }
    }
    if model_enum > 0 {
        if let Some(name) = enum_to_name(model_enum) {
            return name.to_string();
        }
    }
    if !mid.is_empty() {
        if let Some(mapped) = normalize_candidate(mid) {
            return mapped;
        }
    }
    let fallback = if !rn.is_empty() {
        rn
    } else if !mid.is_empty() {
        mid
    } else if model_enum > 0 {
        return format!("Unknown({model_enum})");
    } else {
        "Unknown"
    };
    fallback.to_string()
}

pub fn builtin_rate(name: &str) -> Option<PricingRate> {
    let low = name.to_lowercase();
    if low.ends_with(":free") || low.contains(":free") {
        return Some(PricingRate {
            input: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            output: 0.0,
        });
    }
    // Exact canonical or family match
    if low.contains("neon") && low.contains("fast") {
        return Some(PricingRate {
            input: 5.40,
            cache_read: 0.27,
            cache_write: 0.0,
            output: 27.00,
        });
    }
    if low.contains("neon") {
        return Some(PricingRate {
            input: 3.00,
            cache_read: 0.15,
            cache_write: 0.083333,
            output: 15.00,
        });
    }
    if low.contains("hydrogen") || low.contains("helium") {
        return Some(PricingRate {
            input: 1.50,
            cache_read: 0.075,
            cache_write: 0.083333,
            output: 7.50,
        });
    }
    if low.contains("carbon") || low.contains("argon") {
        return Some(PricingRate {
            input: 2.00,
            cache_read: 0.10,
            cache_write: 0.1875,
            output: 10.00,
        });
    }
    if low.contains("3.8") && low.contains("flash") || low == "gemini flash" {
        return Some(PricingRate {
            input: 0.825,
            cache_read: 0.0825,
            cache_write: 0.041667,
            output: 4.125,
        });
    }
    if low.contains("3.5") && low.contains("flash-lite") {
        return Some(PricingRate {
            input: 0.30,
            cache_read: 0.03,
            cache_write: 0.0,
            output: 2.50,
        });
    }
    if low.contains("3.1") && low.contains("pro") {
        return Some(PricingRate {
            input: 2.00,
            cache_read: 0.20,
            cache_write: 0.0,
            output: 12.00,
        });
    }
    if low.contains("2.5") && low.contains("pro") {
        return Some(PricingRate {
            input: 1.25,
            cache_read: 0.125,
            cache_write: 0.0,
            output: 10.00,
        });
    }
    if low.contains("2.5") && low.contains("flash") {
        return Some(PricingRate {
            input: 0.30,
            cache_read: 0.03,
            cache_write: 0.0,
            output: 2.50,
        });
    }
    if low.contains("deepseek") && low.contains("flash") {
        return Some(PricingRate {
            input: 0.14,
            cache_read: 0.014,
            cache_write: 0.0,
            output: 0.28,
        });
    }
    if low.contains("deepseek") && (low.contains("reasoner") || low.contains("r1")) {
        return Some(PricingRate {
            input: 0.55,
            cache_read: 0.14,
            cache_write: 0.0,
            output: 2.19,
        });
    }
    if low.contains("deepseek") {
        return Some(PricingRate {
            input: 0.28,
            cache_read: 0.028,
            cache_write: 0.0,
            output: 0.42,
        });
    }
    if low.contains("opus") && low.contains("5.5") {
        return Some(PricingRate {
            input: 4.00,
            cache_read: 0.20,
            cache_write: 5.00,
            output: 20.00,
        });
    }
    if low.contains("sonnet") && low.contains("5.5") {
        return Some(PricingRate {
            input: 2.00,
            cache_read: 0.10,
            cache_write: 2.50,
            output: 10.00,
        });
    }
    if low.contains("haiku") && low.contains("5.5") {
        return Some(PricingRate {
            input: 1.00,
            cache_read: 0.05,
            cache_write: 1.25,
            output: 5.00,
        });
    }
    if low.contains("opus") {
        return Some(PricingRate {
            input: 5.00,
            cache_read: 0.50,
            cache_write: 6.25,
            output: 25.00,
        });
    }
    if low.contains("sonnet") {
        return Some(PricingRate {
            input: 3.00,
            cache_read: 0.30,
            cache_write: 3.75,
            output: 15.00,
        });
    }
    if low.contains("haiku") {
        return Some(PricingRate {
            input: 1.00,
            cache_read: 0.10,
            cache_write: 1.25,
            output: 5.00,
        });
    }
    if low.contains("gpt-6") || low.contains("gpt6") || low.contains("gpt-5.4") || low.contains("gpt-5.6") || low.contains("gpt5.6") {
        return Some(PricingRate {
            input: 2.50,
            cache_read: 0.25,
            cache_write: 0.0,
            output: 15.00,
        });
    }
    if low.contains("gpt-5.3") || low.contains("gpt-5.2") {
        return Some(PricingRate {
            input: 1.75,
            cache_read: 0.175,
            cache_write: 0.0,
            output: 14.00,
        });
    }
    if low.contains("gpt-5") || low.contains("codex") {
        return Some(PricingRate {
            input: 1.07,
            cache_read: 0.107,
            cache_write: 0.0,
            output: 8.50,
        });
    }
    if low.contains("flash") {
        return Some(PricingRate {
            input: 0.825,
            cache_read: 0.0825,
            cache_write: 0.041667,
            output: 4.125,
        });
    }
    None
}

pub struct PricingCatalog {
    override_path: PathBuf,
    openrouter_cache_path: PathBuf,
    override_sig: (i64, u64),
    overrides: HashMap<String, PricingRate>,
    openrouter_models: HashMap<String, PricingRate>,
    pub openrouter_synced_at: Option<String>,
}

pub const DEFAULT_FALLBACK_RATE: PricingRate = PricingRate {
    input: 2.00,
    cache_read: 0.10,
    cache_write: 0.0,
    output: 10.00,
};

impl PricingCatalog {
    pub fn load(override_path: PathBuf, openrouter_cache_path: PathBuf) -> Self {
        let mut cat = Self {
            override_path,
            openrouter_cache_path,
            override_sig: (0, 0),
            overrides: HashMap::new(),
            openrouter_models: HashMap::new(),
            openrouter_synced_at: None,
        };
        cat.reload_overrides_if_changed();
        cat.load_openrouter_cache();
        cat
    }

    pub fn reload_overrides_if_changed(&mut self) {
        let sig = file_sig(&self.override_path);
        if sig == self.override_sig {
            return;
        }
        self.override_sig = sig;
        if sig == (0, 0) {
            self.overrides.clear();
            return;
        }
        if let Ok(text) = std::fs::read_to_string(&self.override_path) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, PricingRate>>(&text) {
                self.overrides = map
                    .into_iter()
                    .map(|(k, v)| (k.trim().to_lowercase(), v))
                    .collect();
            }
        }
    }

    fn load_openrouter_cache(&mut self) {
        if let Ok(text) = std::fs::read_to_string(&self.openrouter_cache_path) {
            if let Ok(parsed) = serde_json::from_str::<OpenRouterCacheFile>(&text) {
                self.openrouter_models = parsed.models;
                self.openrouter_synced_at = Some(parsed.updated_at);
            }
        }
    }

    pub fn source_label(&self) -> String {
        if !self.overrides.is_empty() && self.openrouter_synced_at.is_some() {
            "builtin + openrouter + pricing.json".to_string()
        } else if !self.overrides.is_empty() {
            "builtin + pricing.json".to_string()
        } else if self.openrouter_synced_at.is_some() {
            "builtin + openrouter".to_string()
        } else {
            "builtin".to_string()
        }
    }

    pub fn has_override(&self, model_name: &str, model_id: &str) -> bool {
        for key in [model_name, model_id] {
            let k = key.trim().to_lowercase();
            if !k.is_empty() && self.overrides.contains_key(&k) {
                return true;
            }
        }
        false
    }

    pub fn resolve_known(&self, model_name: &str, model_id: &str) -> Option<PricingRate> {
        // 1. User pricing.json override
        for key in [model_name, model_id] {
            let k = key.trim().to_lowercase();
            if !k.is_empty() {
                if let Some(r) = self.overrides.get(&k) {
                    return Some(*r);
                }
            }
        }

        // 2. OpenRouter synced cache (only when exact id/slug matches)
        for key in [model_id, model_name] {
            let k = key.trim().to_lowercase();
            if !k.is_empty() {
                if let Some(r) = self.openrouter_models.get(&k) {
                    return Some(*r);
                }
                let stripped = k.strip_prefix("openrouter/").unwrap_or(&k);
                if let Some(r) = self.openrouter_models.get(stripped) {
                    return Some(*r);
                }
            }
        }

        // 3. Built-in accurate defaults
        if let Some(r) = builtin_rate(model_name) {
            return Some(r);
        }
        if let Some(r) = builtin_rate(model_id) {
            return Some(r);
        }
        None
    }

    pub fn resolve(&self, model_name: &str, model_id: &str) -> PricingRate {
        self.resolve_known(model_name, model_id)
            .unwrap_or(DEFAULT_FALLBACK_RATE)
    }

    pub fn apply_openrouter_json(&mut self, json: &serde_json::Value) -> Result<PricingSyncResult> {
        let parsed = parse_openrouter_models(json)?;
        let count = parsed.len();
        let now = Utc::now().to_rfc3339();
        let payload = OpenRouterCacheFile {
            updated_at: now.clone(),
            models: parsed.clone(),
        };
        if let Some(parent) = self.openrouter_cache_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let tmp = self.openrouter_cache_path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string(&payload)?)?;
        std::fs::rename(&tmp, &self.openrouter_cache_path)?;
        self.openrouter_models = parsed;
        self.openrouter_synced_at = Some(now.clone());
        Ok(PricingSyncResult {
            ok: true,
            models_synced: count,
            updated_at: now,
        })
    }
}

pub async fn fetch_openrouter_models() -> Result<serde_json::Value> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()?;
    let resp = client
        .get(OPENROUTER_MODELS_URL)
        .header("User-Agent", "agent-token-monitor/0.1")
        .send()
        .await
        .context("requesting OpenRouter models API")?
        .error_for_status()
        .context("OpenRouter models API HTTP error")?;
    let val = resp.json::<serde_json::Value>().await?;
    Ok(val)
}

pub fn parse_openrouter_models(json: &serde_json::Value) -> Result<HashMap<String, PricingRate>> {
    let arr = json
        .get("data")
        .and_then(|v| v.as_array())
        .context("missing data array in OpenRouter response")?;
    let mut out = HashMap::new();
    for item in arr {
        let id = match item.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => s.trim().to_lowercase(),
            _ => continue,
        };
        let pricing = match item.get("pricing").and_then(|v| v.as_object()) {
            Some(p) => p,
            None => continue,
        };
        let input = parse_rate_per_m(pricing.get("prompt")).unwrap_or(-1.0);
        let output = parse_rate_per_m(pricing.get("completion")).unwrap_or(-1.0);
        if input < 0.0 || output < 0.0 {
            continue;
        }
        let cache_read = parse_rate_per_m(pricing.get("input_cache_read")).unwrap_or(input * 0.1);
        let cache_write = parse_rate_per_m(pricing.get("input_cache_write")).unwrap_or(0.0);
        let rate = PricingRate {
            input,
            cache_read,
            cache_write,
            output,
        };
        out.insert(id.clone(), rate);
        if let Some((_, short)) = id.split_once('/') {
            out.entry(short.to_string()).or_insert(rate);
        }
    }
    Ok(out)
}

fn parse_rate_per_m(v: Option<&serde_json::Value>) -> Option<f64> {
    let v = v?;
    let n = if let Some(f) = v.as_f64() {
        f
    } else if let Some(s) = v.as_str() {
        s.trim().parse::<f64>().ok()?
    } else {
        return None;
    };
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    Some((n * 1_000_000.0 * 1_000_000.0).round() / 1_000_000.0)
}

fn file_sig(path: &Path) -> (i64, u64) {
    match std::fs::metadata(path) {
        Ok(m) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                (m.mtime() * 1_000_000_000 + m.mtime_nsec(), m.len())
            }
            #[cfg(not(unix))]
            {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as i64)
                    .unwrap_or(0);
                (mt, m.len())
            }
        }
        Err(_) => (0, 0),
    }
}

pub fn source_display_name(source: &str) -> &'static str {
    match source {
        "antigravity" => "Antigravity",
        "antigravity-cli" => "agy CLI",
        "codex" => "Codex",
        "claude-code" => "Claude Code",
        "cowork-3p" => "Cowork-3p",
        "trae-cli" => "Trae CLI",
        "deepseek-harness" => "DeepSeek Harness",
        "opencode" => "OpenCode",
        "gemini-cli" => "Gemini CLI",
        _ => "Other",
    }
}

pub fn source_color(source: &str) -> &'static str {
    match source {
        "antigravity" => "#6366f1",
        "antigravity-cli" => "#10b981",
        "codex" => "#f59e0b",
        "claude-code" => "#fb923c",
        "cowork-3p" => "#ec4899",
        "trae-cli" => "#14b8a6",
        "deepseek-harness" => "#38bdf8",
        "opencode" => "#a855f7",
        "gemini-cli" => "#22d3ee",
        _ => "#64748b",
    }
}

pub fn model_color(name: &str, idx: usize) -> &'static str {
    let target = name.rsplit_once(" · ").map(|(_, sub)| sub).unwrap_or(name);
    let low = target.to_lowercase();
    if low.contains("neon") && low.contains("xhigh") {
        "#0ea5e9"
    } else if low.contains("neon") {
        "#22d3ee"
    } else if low.contains("hydrogen") {
        "#06b6d4"
    } else if low.contains("helium") {
        "#8b5cf6"
    } else if low.contains("argon") {
        "#6366f1"
    } else if low.contains("carbon") {
        "#10b981"
    } else if low.contains("gpt-6") || low.contains("astra") {
        "#f59e0b"
    } else if low.contains("gpt-5") || low.contains("codex") {
        "#fbbf24"
    } else if low.contains("opus") {
        "#ea580c"
    } else if low.contains("sonnet") {
        "#fb923c"
    } else if low.contains("flash") {
        "#ec4899"
    } else if low.contains("deepseek") {
        "#38bdf8"
    } else {
        const PALETTE: [&str; 6] = ["#a855f7", "#22d3ee", "#84cc16", "#f43f5e", "#eab308", "#38bdf8"];
        PALETTE[idx % PALETTE.len()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn normalizes_antigravity_and_multi_vendor_models() {
        assert_eq!(normalize_model_name("", 1532, ""), "Gemini 4 Neon (High)");
        assert_eq!(normalize_model_name("", 1535, ""), "Gemini 4 Neon (XHigh)");
        assert_eq!(normalize_model_name("", 1537, ""), "Orchestrator (Neon)");
        assert_eq!(normalize_model_name("", 1667, ""), "Orchestrator (Carbon)");
        assert_eq!(normalize_model_name("", 1669, ""), "Gemini Flash");
        assert_eq!(
            normalize_model_name("Gemini Helium (Orchestrator)", 1669, "gemini-flash-worker-agy"),
            "Gemini Helium (Orchestrator)"
        );
        assert_eq!(
            normalize_model_name("Gemini 4 Hydrogen (Orchestrator)", 1669, "gemini-flash-worker-agy"),
            "Gemini 4 Hydrogen (Orchestrator)"
        );
        assert_eq!(
            normalize_model_name("Gemini Flash", 1669, "gemini-flash-worker-agy"),
            "Gemini Flash"
        );
        assert_eq!(
            normalize_model_name("Gemini Helium (High)", 1556, "gemini-4-helium"),
            "Gemini Helium (High)"
        );
        assert_eq!(
            normalize_model_name("Gemini Neon (High)", 1532, "gemini-4-neon"),
            "Gemini 4 Neon (High)"
        );
        let r_helium = builtin_rate("Gemini Helium (Orchestrator)").unwrap();
        assert_eq!(r_helium.input, 1.50);
        assert_eq!(r_helium.cache_read, 0.075);
        assert_eq!(r_helium.output, 7.50);
        let r_helium_h = builtin_rate("Gemini Helium (High)").unwrap();
        assert_eq!(r_helium_h.input, 1.50);
        assert_eq!(normalize_model_name("MODEL_PLACEHOLDER_M535", 0, ""), "Gemini 4 Neon (XHigh)");
        assert_eq!(normalize_model_name("gpt-6.2-astra", 0, ""), "GPT-6.2 Astra");
        assert_eq!(normalize_model_name("claude-opus-4-6-20260101", 0, ""), "Claude Opus 4.6");
        assert_eq!(normalize_model_name("group/deepseek-flash", 0, ""), "DeepSeek Flash");
    }

    #[test]
    fn pricing_override_and_openrouter_parse() {
        let dir = TempDir::new().unwrap();
        let override_p = dir.path().join("pricing.json");
        let or_p = dir.path().join("openrouter.json");

        std::fs::write(
            &override_p,
            r#"{"gpt-6.2-astra":{"input":9.9,"cache_read":0.9,"cache_write":0.0,"output":29.9}}"#,
        )
        .unwrap();

        let mut cat = PricingCatalog::load(override_p, or_p);
        let r = cat.resolve("GPT-6.2 Astra", "gpt-6.2-astra");
        assert_eq!(r.input, 9.9);
        assert_eq!(r.output, 29.9);

        let sample_or = serde_json::json!({
            "data": [{
                "id": "openai/gpt-5.4",
                "pricing": {
                    "prompt": "0.0000025",
                    "completion": "0.000015",
                    "input_cache_read": "0.00000025"
                }
            }]
        });
        let sync = cat.apply_openrouter_json(&sample_or).unwrap();
        assert!(sync.ok);
        assert_eq!(sync.models_synced, 2);
        let r_or = cat.resolve("GPT-5.4", "openai/gpt-5.4");
        assert_eq!(r_or.input, 2.5);
        assert_eq!(r_or.cache_read, 0.25);
        assert_eq!(r_or.output, 15.0);
    }

    #[test]
    fn neon_fast_builtin_pricing_and_override() {
        assert_eq!(
            normalize_model_name("gemini-4-neon-fast", 0, "gemini-4-neon-fast"),
            "Gemini 4 Neon Fast"
        );
        assert_eq!(
            normalize_model_name("auto/gemini-4-neon-fast", 0, "auto/gemini-4-neon-fast"),
            "auto/gemini-4-neon-fast"
        );

        let dir = TempDir::new().unwrap();
        let override_p = dir.path().join("pricing.json");
        let or_p = dir.path().join("openrouter.json");
        let mut cat = PricingCatalog::load(override_p.clone(), or_p);

        for (name, id) in [
            ("auto/gemini-4-neon-fast", "auto/gemini-4-neon-fast"),
            ("ark/gemini-4-neon-fast", "ark/gemini-4-neon-fast"),
            ("Gemini 4 Neon Fast", "gemini-4-neon-fast"),
        ] {
            let r = cat.resolve(name, id);
            assert_eq!(r.input, 5.40, "{name}");
            assert_eq!(r.cache_read, 0.27, "{name}");
            assert_eq!(r.cache_write, 0.0, "{name}");
            assert_eq!(r.output, 27.00, "{name}");
        }

        let r_fast = cat.resolve("auto/gemini-4-neon-fast", "auto/gemini-4-neon-fast");
        assert!((100_000.0 / 1e6 * r_fast.output - 2.70).abs() < 1e-9);

        for (name, id) in [
            ("auto/gemini-4-neon", "auto/gemini-4-neon"),
            ("Gemini 4 Neon (High)", "gemini-4-neon"),
        ] {
            let r = cat.resolve(name, id);
            assert_eq!(r.input, 3.00, "{name}");
            assert_eq!(r.cache_read, 0.15, "{name}");
            assert_eq!(r.cache_write, 0.083333, "{name}");
            assert_eq!(r.output, 15.00, "{name}");
            assert!((100_000.0 / 1e6 * r.output - 1.50).abs() < 1e-9);
        }

        let r_free = cat.resolve("auto/gemini-4-neon-fast:free", "auto/gemini-4-neon-fast:free");
        assert_eq!(r_free.input, 0.0);
        assert_eq!(r_free.cache_read, 0.0);
        assert_eq!(r_free.cache_write, 0.0);
        assert_eq!(r_free.output, 0.0);

        std::fs::write(
            &override_p,
            r#"{"auto/gemini-4-neon-fast":{"input":6.0,"cache_read":0.3,"cache_write":0.1,"output":30.0}}"#,
        )
        .unwrap();
        cat.reload_overrides_if_changed();
        let r_override = cat.resolve("auto/gemini-4-neon-fast", "auto/gemini-4-neon-fast");
        assert_eq!(r_override.input, 6.0);
        assert_eq!(r_override.cache_read, 0.3);
        assert_eq!(r_override.cache_write, 0.1);
        assert_eq!(r_override.output, 30.0);
    }
}
