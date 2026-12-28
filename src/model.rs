use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// Adapter kind used to dispatch file parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AdapterKind {
    AntigravityDb,
    AntigravityTranscript,
    Codex,
    Claude,
    Dsh,
    Trae,
    OpenCode,
    GeminiCli,
}

/// Discovered file metadata with inode + mtime/size + WAL signature.
#[derive(Debug, Clone)]
pub struct FileDescriptor {
    pub path: PathBuf,
    pub path_key: String,
    pub source: String,
    pub kind: AdapterKind,
    pub dev: u64,
    pub ino: u64,
    pub mtime_ns: i64,
    pub size: u64,
    pub wal_mtime_ns: i64,
    pub wal_size: u64,
    /// Optional context key (e.g., Antigravity cascade ID or Claude project fallback title).
    pub extra_key: String,
}

/// Normalized per-call usage record across all agent adapters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageRecord {
    pub ts: i64,
    pub source: String,
    pub session_id: String,
    #[serde(default)]
    pub dedup_key: String,
    pub model: String,
    #[serde(default)]
    pub model_id: String,
    pub input_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub thinking_tokens: u64,
    #[serde(default)]
    pub img_count: u32,
    #[serde(default)]
    pub stream_sec: f64,
    #[serde(default)]
    pub turn_idx: Option<i64>,
}

impl UsageRecord {
    #[inline]
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.cache_read_tokens + self.cache_write_tokens + self.output_tokens
    }
}

/// Session-level metadata for naming windows and linking subagents.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionMeta {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub parent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default)]
    pub project: String,
}

/// Cached output of parsing a single file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedFile {
    #[serde(default)]
    pub records: Vec<UsageRecord>,
    #[serde(default)]
    pub session_meta: HashMap<String, SessionMeta>,
}

/// API pricing rate in USD per 1M tokens.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PricingRate {
    pub input: f64,
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
    pub output: f64,
}

/// Resolved per-call USD cost breakdown (used by Magpie real-cost enrichment and engine aggregation).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct CostBreakdown {
    pub cost_in: f64,
    pub cost_cache_read: f64,
    pub cost_cache_write: f64,
    pub cost_out: f64,
    pub cost_total: f64,
    pub no_cache_total: f64,
}

/// Full JSON response for `/api/stats`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatsPayload {
    pub meta: MetaPayload,
    pub summary: SummaryPayload,
    pub models: Vec<ModelRow>,
    pub tools: Vec<ToolRow>,
    pub trend: Vec<TrendBucket>,
    pub windows: Vec<WindowRow>,
    pub recent_calls: Vec<RecentCallRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaPayload {
    pub preset: String,
    pub source: String,
    pub range_label: String,
    pub granularity: String,
    pub start_str: String,
    pub end_str: String,
    pub server_time: String,
    pub files_count: usize,
    pub reparsed: usize,
    pub scan_ms: f64,
    pub active_convs_5m: usize,
    pub pricing_source: String,
    pub pricing_synced_at: Option<String>,
    pub sources: HashMap<String, SourceSummary>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceSummary {
    pub source: String,
    pub label: String,
    pub color: String,
    pub files_count: usize,
    pub calls: usize,
    pub imgs: u64,
    pub tokens: u64,
    pub cost_usd: f64,
    pub no_cache_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryPayload {
    pub calls: usize,
    pub imgs: u64,
    pub img_cost: f64,
    #[serde(rename = "in")]
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out: u64,
    pub think: u64,
    pub grand_total: u64,
    pub cache_hit_rate: f64,
    pub cost_in: f64,
    pub cost_cache_read: f64,
    pub cost_cache_write: f64,
    pub cost_out: f64,
    pub cost_llm: f64,
    pub cost_total: f64,
    pub no_cache_llm: f64,
    pub no_cache_total: f64,
    pub saved_by_cache: f64,
    pub burn_tok_per_min: u64,
    pub burn_usd_per_hr: f64,
    pub avg_tps: Option<f64>,
    pub latest_tps: Option<f64>,
    pub root_windows_count: usize,
    pub subagents_count: usize,
    pub active_agents_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRow {
    pub name: String,
    pub model_id: String,
    pub calls: usize,
    pub conv_count: usize,
    #[serde(rename = "in")]
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out: u64,
    pub think: u64,
    pub total: u64,
    pub cost_usd: f64,
    pub cost_in: f64,
    pub cost_cache_read: f64,
    pub cost_cache_write: f64,
    pub cost_out: f64,
    pub no_cache_usd: f64,
    pub color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRow {
    pub source: String,
    pub label: String,
    pub calls: usize,
    pub conv_count: usize,
    #[serde(rename = "in")]
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out: u64,
    pub think: u64,
    pub total: u64,
    pub cost_usd: f64,
    pub no_cache_usd: f64,
    pub cache_hit_rate: f64,
    pub color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrendBucket {
    pub key: String,
    pub label: String,
    pub calls: usize,
    pub imgs: u64,
    #[serde(rename = "in")]
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out: u64,
    pub total: u64,
    pub cost_usd: f64,
    pub no_cache_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowModelBreakdown {
    pub model: String,
    pub calls: usize,
    #[serde(rename = "in")]
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out: u64,
    pub think: u64,
    pub total: u64,
    pub cache_hit_rate: f64,
    pub cost_usd: f64,
    pub cost_in: f64,
    pub cost_cache_read: f64,
    pub cost_cache_write: f64,
    pub cost_out: f64,
    pub no_cache_usd: f64,
    pub stream_sec: f64,
    pub avg_tps: Option<f64>,
    pub color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowTurnBreakdown {
    pub turn_idx: i64,
    pub model_flow: String,
    pub multi_model: bool,
    pub calls: usize,
    #[serde(rename = "in")]
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out: u64,
    pub think: u64,
    pub total: u64,
    pub cache_hit_rate: f64,
    pub cost_usd: f64,
    pub cost_in: f64,
    pub cost_cache_read: f64,
    pub cost_cache_write: f64,
    pub cost_out: f64,
    pub no_cache_usd: f64,
    pub saved_usd: f64,
    pub stream_sec: f64,
    pub avg_tps: Option<f64>,
    pub models: Vec<WindowModelBreakdown>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowRow {
    pub id: String,
    pub source: String,
    pub source_label: String,
    pub source_color: String,
    pub title: String,
    pub calls: usize,
    pub imgs: u64,
    #[serde(rename = "in")]
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out: u64,
    pub think: u64,
    pub total: u64,
    pub cost_usd: f64,
    pub cost_in: f64,
    pub cost_cache_read: f64,
    pub cost_cache_write: f64,
    pub cost_out: f64,
    pub no_cache_usd: f64,
    pub stream_sec: f64,
    pub avg_tps: Option<f64>,
    pub models: Vec<String>,
    pub model_flow: String,
    pub model_breakdown: Vec<WindowModelBreakdown>,
    pub turns_count: usize,
    pub turns: Vec<WindowTurnBreakdown>,
    pub last_time: String,
    pub color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentCallRow {
    pub ts: i64,
    pub source: String,
    pub source_label: String,
    pub source_color: String,
    pub time_str: String,
    pub date_str: String,
    pub window: String,
    pub model: String,
    #[serde(rename = "in")]
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub out: u64,
    pub think: u64,
    pub total: u64,
    pub cost_usd: f64,
    pub no_cache_usd: f64,
    pub color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PricingSyncResult {
    pub ok: bool,
    pub models_synced: usize,
    pub updated_at: String,
}
