use crate::adapters::stat_identity;
use crate::model::{CostBreakdown, PricingRate, UsageRecord};
use crate::pricing::{normalize_model_name, PricingCatalog};
use chrono::DateTime;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGPIE_SCHEMA_VERSION: &str = "2";
const OFFICIAL_CATALOG_PROVIDERS: [&str; 9] = [
    "openai",
    "anthropic",
    "google",
    "deepseek",
    "xai",
    "moonshotai",
    "minimax",
    "zhipuai",
    "openrouter",
];
const PREFERRED_SETTINGS_PROVIDERS: [&str; 3] = ["ark", "super-relay", "ark-ml"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PriceTier {
    pub above: u64,
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
    #[serde(default)]
    pub cache_write_1h: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TieredPrice {
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
    #[serde(default)]
    pub cache_write_1h: f64,
    #[serde(default)]
    pub tiers: Vec<PriceTier>,
}

impl TieredPrice {
    pub fn from_flat(r: PricingRate) -> Self {
        Self {
            input: r.input,
            output: r.output,
            cache_read: r.cache_read,
            cache_write: r.cache_write,
            cache_write_1h: 0.0,
            tiers: Vec::new(),
        }
    }

    /// Returns `(input, cache_read, cache_write, cache_write_1h, output)` per 1M tokens.
    pub fn effective_rate(&self, context_tokens: u64) -> (f64, f64, f64, f64, f64) {
        let mut chosen: Option<&PriceTier> = None;
        for t in &self.tiers {
            if context_tokens > t.above
                && chosen.map_or(true, |prev| t.above > prev.above)
            {
                chosen = Some(t);
            }
        }
        if let Some(t) = chosen {
            let cw1h = if t.cache_write_1h > 0.0 {
                t.cache_write_1h
            } else {
                0.0
            };
            (t.input, t.cache_read, t.cache_write, cw1h, t.output)
        } else {
            (
                self.input,
                self.cache_read,
                self.cache_write,
                self.cache_write_1h,
                self.output,
            )
        }
    }
}

pub fn compute_cost_breakdown(
    in_tok: u64,
    cr_tok: u64,
    cw_tok: u64,
    cw1h_tok: u64,
    out_tok: u64,
    price: Option<&TieredPrice>,
    direct_cost: Option<f64>,
) -> Option<CostBreakdown> {
    let context_tokens = in_tok + cr_tok + cw_tok;
    let dc = direct_cost.filter(|v| v.is_finite() && *v > 0.0);

    if let Some(p) = price {
        let (r_in, r_cr, r_cw, r_cw1h, r_out) = p.effective_rate(context_tokens);
        let mut c_in = in_tok as f64 / 1e6 * r_in;
        let mut c_cr = cr_tok as f64 / 1e6 * r_cr;
        let mut c_cw = if cw1h_tok > 0 && r_cw1h > 0.0 {
            let n1h = cw1h_tok.min(cw_tok);
            let n5m = cw_tok - n1h;
            (n5m as f64 * r_cw + n1h as f64 * r_cw1h) / 1e6
        } else {
            cw_tok as f64 / 1e6 * r_cw
        };
        let mut c_out = out_tok as f64 / 1e6 * r_out;
        let mut c_tot = c_in + c_cr + c_cw + c_out;
        let mut nc_tot = context_tokens as f64 / 1e6 * r_in + c_out;

        if let Some(real_dc) = dc {
            if c_tot > 0.0 {
                let scale = real_dc / c_tot;
                c_in *= scale;
                c_cr *= scale;
                c_cw *= scale;
                c_out *= scale;
                nc_tot = (nc_tot * scale).max(real_dc);
                c_tot = real_dc;
            } else {
                c_in = real_dc;
                c_cr = 0.0;
                c_cw = 0.0;
                c_out = 0.0;
                c_tot = real_dc;
                nc_tot = real_dc;
            }
        }

        Some(CostBreakdown {
            cost_in: c_in,
            cost_cache_read: c_cr,
            cost_cache_write: c_cw,
            cost_out: c_out,
            cost_total: c_tot,
            no_cache_total: nc_tot,
        })
    } else if let Some(real_dc) = dc {
        Some(CostBreakdown {
            cost_in: real_dc,
            cost_cache_read: 0.0,
            cost_cache_write: 0.0,
            cost_out: 0.0,
            cost_total: real_dc,
            no_cache_total: real_dc,
        })
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct GroupInfo {
    id: String,
    display_name: String,
    is_routing_group: bool,
    is_transparent_auto: bool,
    single_member: Option<String>,
}

#[derive(Debug, Clone)]
struct MagpieUsageRow {
    id: i64,
    ts_start_ms: i64,
    ts_end_ms: i64,
    provider: String,
    model: String,
    served: String,
    req: String,
    in_tok: u64,
    cr_tok: u64,
    cw_tok: u64,
    cw1h_tok: u64,
    out_tok: u64,
    reason_tok: u64,
    cost_usd: Option<f64>,
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Deserialize)]
struct RawProviderRef {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    was: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawProvidersFile {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    providers: Vec<RawProviderRef>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    deleted: Vec<RawProviderRef>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    groups: Vec<RawGroup>,
}

#[derive(Debug, Deserialize)]
struct RawGroup {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    name: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    former: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    members: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    rules: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawGroupHistoryFile {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    groups: HashMap<String, Vec<RawGroupHistoryEntry>>,
}

#[derive(Debug, Deserialize)]
struct RawGroupHistoryEntry {
    #[serde(default)]
    group: Option<RawGroupHistoryGroup>,
}

#[derive(Debug, Deserialize)]
struct RawGroupHistoryGroup {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    name: String,
}

#[derive(Debug, Deserialize)]
struct RawSettingsFile {
    #[serde(default, deserialize_with = "deserialize_null_default", rename = "modelPrices")]
    model_prices: HashMap<String, TieredPrice>,
    #[serde(default, deserialize_with = "deserialize_null_default", rename = "modelNames")]
    model_names: HashMap<String, String>,
    #[serde(default, deserialize_with = "deserialize_null_default", rename = "modelSameAs")]
    model_same_as: HashMap<String, String>,
    #[serde(default, deserialize_with = "deserialize_null_default", rename = "modelIDs")]
    model_ids: HashMap<String, String>,
    #[serde(default, deserialize_with = "deserialize_null_default", rename = "modelWires")]
    model_wires: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct RawMakerPricesFile {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    models: HashMap<String, TieredPrice>,
}

#[derive(Debug, Deserialize)]
struct RawUsageLine {
    #[serde(default)]
    t: String,
    #[serde(default)]
    ms: Option<f64>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    served: Option<String>,
    #[serde(default)]
    req: Option<String>,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    native_session: Option<String>,
    #[serde(default)]
    response_id: Option<String>,
    #[serde(default, rename = "in")]
    in_tok: u64,
    #[serde(default, rename = "out")]
    out_tok: u64,
    #[serde(default)]
    cache_read: u64,
    #[serde(default)]
    cache_write: u64,
    #[serde(default)]
    cache_write_1h: u64,
    #[serde(default)]
    reasoning: u64,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Default)]
struct MagpieConfigState {
    providers_sig: (i64, u64),
    history_sig: (i64, u64),
    settings_sig: (i64, u64),
    maker_sig: (i64, u64),

    // From providers.json (+ fallback entries from group-history.json)
    providers_groups: HashMap<String, GroupInfo>,
    history_groups: HashMap<String, GroupInfo>,
    group_aliases: HashMap<String, GroupInfo>,

    // Active & deleted provider IDs collected dynamically from providers.json + settings.json
    providers_file_pids: HashSet<String>,
    settings_file_pids: HashSet<String>,
    provider_ids: HashSet<String>,

    // From settings.json
    model_prices: HashMap<String, TieredPrice>,
    price_by_suffix: HashMap<String, (String, TieredPrice)>,
    model_names: HashMap<String, String>,
    name_by_suffix: HashMap<String, (String, String)>,
    model_same_as: HashMap<String, String>,
    endpoint_to_key: HashMap<String, String>,

    // From maker-prices.json
    maker_prices: HashMap<String, TieredPrice>,
}

impl MagpieConfigState {
    fn rebuild_group_aliases(&mut self) {
        let mut merged = self.history_groups.clone();
        for (k, v) in &self.providers_groups {
            merged.insert(k.clone(), v.clone());
        }
        self.group_aliases = merged;
    }

    fn rebuild_provider_ids(&mut self) {
        let mut merged = self.providers_file_pids.clone();
        for p in &self.settings_file_pids {
            merged.insert(p.clone());
        }
        self.provider_ids = merged;
    }

    fn reload_if_changed(&mut self, config_dir: &Path) {
        let prov_path = config_dir.join("providers.json");
        let ps = file_sig(&prov_path);
        let mut groups_dirty = false;
        let mut pids_dirty = false;
        if ps != self.providers_sig {
            self.providers_sig = ps;
            self.providers_groups.clear();
            self.providers_file_pids.clear();
            groups_dirty = true;
            pids_dirty = true;
            if ps != (0, 0) {
                if let Ok(text) = std::fs::read_to_string(&prov_path) {
                    if let Ok(parsed) = serde_json::from_str::<RawProvidersFile>(&text) {
                        for pref in parsed.providers.into_iter().chain(parsed.deleted) {
                            let id = pref.id.trim().to_lowercase();
                            if !id.is_empty() {
                                self.providers_file_pids.insert(id);
                            }
                            for old in pref.was {
                                let o = old.trim().to_lowercase();
                                if !o.is_empty() {
                                    self.providers_file_pids.insert(o);
                                }
                            }
                        }
                        for g in parsed.groups {
                            let id = g.id.trim().to_string();
                            if id.is_empty() {
                                continue;
                            }
                            let display_name = if !g.name.trim().is_empty() {
                                g.name.trim().to_string()
                            } else {
                                format!("group/{id}")
                            };
                            let is_routing_group =
                                !g.rules.is_empty() || distinct_underlying_models(&g.members) > 1;
                            let is_transparent_auto = id.to_lowercase().starts_with("auto-")
                                && g.name.trim().is_empty()
                                && !is_routing_group;
                            let single_member = if g.members.len() == 1 && g.rules.is_empty() {
                                let m = g.members[0].trim();
                                if m.is_empty() {
                                    None
                                } else {
                                    Some(m.to_string())
                                }
                            } else {
                                None
                            };
                            let info = GroupInfo {
                                id: id.clone(),
                                display_name,
                                is_routing_group,
                                is_transparent_auto,
                                single_member,
                            };
                            self.providers_groups
                                .insert(id.to_lowercase(), info.clone());
                            for alias in g.former {
                                let a = alias.trim().to_lowercase();
                                if !a.is_empty() {
                                    self.providers_groups.insert(a, info.clone());
                                }
                            }
                        }
                    }
                }
            }
        }

        let hist_path = config_dir.join("group-history.json");
        let hs = file_sig(&hist_path);
        if hs != self.history_sig {
            self.history_sig = hs;
            self.history_groups.clear();
            groups_dirty = true;
            if hs != (0, 0) {
                if let Ok(text) = std::fs::read_to_string(&hist_path) {
                    if let Ok(parsed) = serde_json::from_str::<RawGroupHistoryFile>(&text) {
                        for (gid, entries) in parsed.groups {
                            let gid_trim = gid.trim();
                            if gid_trim.is_empty() {
                                continue;
                            }
                            let latest_name = entries
                                .iter()
                                .rev()
                                .filter_map(|e| e.group.as_ref())
                                .map(|g| g.name.trim())
                                .find(|n| !n.is_empty());
                            if let Some(name) = latest_name {
                                self.history_groups.insert(
                                    gid_trim.to_lowercase(),
                                    GroupInfo {
                                        id: gid_trim.to_string(),
                                        display_name: name.to_string(),
                                        is_routing_group: false,
                                        is_transparent_auto: false,
                                        single_member: None,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }

        if groups_dirty {
            self.rebuild_group_aliases();
        }

        let settings_path = config_dir.join("settings.json");
        let ss = file_sig(&settings_path);
        if ss != self.settings_sig {
            self.settings_sig = ss;
            self.settings_file_pids.clear();
            pids_dirty = true;
            self.model_prices.clear();
            self.price_by_suffix.clear();
            self.model_names.clear();
            self.name_by_suffix.clear();
            self.model_same_as.clear();
            self.endpoint_to_key.clear();
            if ss != (0, 0) {
                if let Ok(text) = std::fs::read_to_string(&settings_path) {
                    if let Ok(parsed) = serde_json::from_str::<RawSettingsFile>(&text) {
                        for (k, v) in parsed.model_prices {
                            let kl = k.trim().to_lowercase();
                            if kl.is_empty() {
                                continue;
                            }
                            self.model_prices.insert(kl.clone(), v.clone());
                            if let Some((prov, suffix)) = kl.split_once('/') {
                                if !prov.is_empty() {
                                    self.settings_file_pids.insert(prov.to_string());
                                }
                                let should_replace = match self.price_by_suffix.get(suffix) {
                                    None => true,
                                    Some((existing_prov, _)) => {
                                        provider_priority(prov) < provider_priority(existing_prov)
                                    }
                                };
                                if should_replace {
                                    self.price_by_suffix
                                        .insert(suffix.to_string(), (prov.to_string(), v));
                                }
                            }
                        }

                        for (k, v) in parsed.model_names {
                            let kl = k.trim().to_lowercase();
                            let vt = v.trim();
                            if kl.is_empty() || vt.is_empty() {
                                continue;
                            }
                            self.model_names.insert(kl.clone(), vt.to_string());
                            if let Some((prov, suffix)) = kl.split_once('/') {
                                if !prov.is_empty() {
                                    self.settings_file_pids.insert(prov.to_string());
                                }
                                let should_replace = match self.name_by_suffix.get(suffix) {
                                    None => true,
                                    Some((existing_prov, _)) => {
                                        provider_priority(prov) < provider_priority(existing_prov)
                                    }
                                };
                                if should_replace {
                                    self.name_by_suffix
                                        .insert(suffix.to_string(), (prov.to_string(), vt.to_string()));
                                }
                            }
                        }

                        for (k, v) in parsed.model_same_as {
                            let kl = k.trim().to_lowercase();
                            let vl = v.trim().to_lowercase();
                            if !kl.is_empty() && !vl.is_empty() {
                                if let Some((prov, _)) = kl.split_once('/') {
                                    if !prov.is_empty() {
                                        self.settings_file_pids.insert(prov.to_string());
                                    }
                                }
                                self.model_same_as.insert(kl, vl);
                            }
                        }

                        // Reverse map modelIDs and modelWires: endpoint -> provider/model
                        for (model_key, ep_val) in
                            parsed.model_ids.into_iter().chain(parsed.model_wires)
                        {
                            let mk = model_key.trim().to_lowercase();
                            let ep = ep_val.trim().to_lowercase();
                            if mk.is_empty() || ep.is_empty() {
                                continue;
                            }
                            if let Some((prov, _)) = mk.split_once('/') {
                                let full_ep = format!("{prov}/{ep}");
                                self.endpoint_to_key
                                    .entry(full_ep)
                                    .or_insert_with(|| mk.clone());
                                let should_replace = match self.endpoint_to_key.get(&ep) {
                                    None => true,
                                    Some(existing) => {
                                        let existing_prov =
                                            existing.split_once('/').map(|(p, _)| p).unwrap_or("");
                                        provider_priority(prov) < provider_priority(existing_prov)
                                    }
                                };
                                if should_replace {
                                    self.endpoint_to_key.insert(ep, mk);
                                }
                            }
                        }
                    }
                }
            }
        }

        if pids_dirty {
            self.rebuild_provider_ids();
        }

        let maker_path = config_dir.join("maker-prices.json");
        let ms = file_sig(&maker_path);
        if ms != self.maker_sig {
            self.maker_sig = ms;
            self.maker_prices.clear();
            if ms != (0, 0) {
                if let Ok(text) = std::fs::read_to_string(&maker_path) {
                    if let Ok(parsed) = serde_json::from_str::<RawMakerPricesFile>(&text) {
                        for (k, v) in parsed.models {
                            let kl = k.trim().to_lowercase();
                            if !kl.is_empty() {
                                self.maker_prices.insert(kl, v);
                            }
                        }
                    }
                }
            }
        }
    }
}

pub struct MagpieEnricher {
    config_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    schema_ready: bool,
    cfg: MagpieConfigState,
    last_usage_stat: Option<(u64, u64, i64, u64)>,
    catalog_loaded_sig: Option<(i64, u64)>,
    catalog: HashMap<String, (String, TieredPrice)>,
    session_cache: HashMap<String, Vec<MagpieUsageRow>>,
    resp_cache: HashMap<String, Vec<MagpieUsageRow>>,
}

impl MagpieEnricher {
    pub fn new(config_dir: Option<PathBuf>, cache_dir: Option<PathBuf>) -> Self {
        Self {
            config_dir,
            cache_dir,
            schema_ready: false,
            cfg: MagpieConfigState::default(),
            last_usage_stat: None,
            catalog_loaded_sig: None,
            catalog: HashMap::new(),
            session_cache: HashMap::new(),
            resp_cache: HashMap::new(),
        }
    }

    pub fn enrich_records(
        &mut self,
        conn: &mut Connection,
        pricing: &PricingCatalog,
        records: &mut [UsageRecord],
    ) -> (Vec<Option<CostBreakdown>>, bool) {
        let n = records.len();
        let mut costs = vec![None; n];
        if n == 0 {
            return (costs, false);
        }
        let Some(config_dir) = self.config_dir.clone() else {
            return (costs, false);
        };
        if !config_dir.is_dir() {
            return (costs, false);
        }

        self.cfg.reload_if_changed(&config_dir);

        // Partition records into:
        // 1) usage_candidates: unrecognized, routing groups, or endpoint IDs (need usage.jsonl lookup)
        // 2) direct_candidates: direct Magpie provider/<model>, auto/<model>, or configured bare slugs
        //    (resolved purely in memory using Magpie display names & real prices, zero usage.jsonl queries)
        let mut usage_candidates: Vec<usize> = Vec::new();
        let mut direct_candidates: Vec<usize> = Vec::new();
        for (i, r) in records.iter().enumerate() {
            if r.img_count > 0 {
                continue;
            }
            if pricing.has_override(&r.model, &r.model_id) {
                continue;
            }
            let needs_usage = pricing.resolve_known(&r.model, &r.model_id).is_none()
                || self.is_routing_group(&r.model_id)
                || self.is_routing_group(&r.model)
                || is_endpoint_id(&r.model_id)
                || is_endpoint_id(&r.model);
            if needs_usage {
                usage_candidates.push(i);
            } else if self.direct_provider_target(r).is_some() {
                direct_candidates.push(i);
            }
        }

        if usage_candidates.is_empty() && direct_candidates.is_empty() {
            return (costs, false);
        }

        if self.ensure_schema(conn).is_err() {
            return (costs, false);
        }
        if !usage_candidates.is_empty() {
            let _ = self.sync_usage_jsonl(conn, &config_dir);
        }
        let _ = self.ensure_catalog_loaded(conn);

        let mut enriched_any = false;

        // Fast in-memory path for direct Magpie provider models (no magpie_usage SQLite lookups).
        for idx in direct_candidates {
            let rec = &records[idx];
            let Some((prov, mod_part)) = self.direct_provider_target(rec) else {
                continue;
            };
            let (eff_prov, eff_model, clean_model, display_name) =
                self.resolve_underlying_model(&prov, &mod_part, "");
            let price = self.resolve_tiered_price(
                &eff_prov,
                &eff_model,
                &clean_model,
                "",
                &display_name,
                pricing,
            );
            costs[idx] = compute_cost_breakdown(
                rec.input_tokens,
                rec.cache_read_tokens,
                rec.cache_write_tokens,
                0,
                rec.output_tokens,
                price.as_ref(),
                None,
            );
            records[idx].model = display_name;
            enriched_any = true;
        }

        usage_candidates.sort_by_key(|&i| (records[i].ts, i));

        let mut used_ids: HashSet<i64> = HashSet::new();

        for idx in usage_candidates {
            let rec = &records[idx];
            let mut group_info = self
                .resolve_group_info(&rec.model_id)
                .or_else(|| self.resolve_group_info(&rec.model));

            let matched_row = self.match_usage_row(conn, rec, group_info.as_ref(), &used_ids);

            if let Some(row) = matched_row {
                used_ids.insert(row.id);

                if group_info.is_none() && row.req.to_lowercase().starts_with("group/") {
                    group_info = self.resolve_group_info(&row.req);
                }

                let (eff_provider, eff_model, clean_model, underlying_display) =
                    self.resolve_underlying_model(&row.provider, &row.model, &row.served);
                let price = self.resolve_tiered_price(
                    &eff_provider,
                    &eff_model,
                    &clean_model,
                    &row.served,
                    &underlying_display,
                    pricing,
                );
                let breakdown = compute_cost_breakdown(
                    rec.input_tokens,
                    rec.cache_read_tokens,
                    rec.cache_write_tokens,
                    row.cw1h_tok,
                    rec.output_tokens,
                    price.as_ref(),
                    row.cost_usd,
                );

                let r_mut = &mut records[idx];
                if let Some((gid, gname)) = &group_info {
                    r_mut.model = format!("{gname} · {underlying_display}");
                    r_mut.model_id = if eff_provider.is_empty() {
                        format!("group/{gid}::{eff_model}")
                    } else {
                        format!("group/{gid}::{eff_provider}/{eff_model}")
                    };
                } else {
                    r_mut.model = underlying_display;
                    r_mut.model_id = if eff_provider.is_empty() {
                        eff_model
                    } else {
                        format!("{eff_provider}/{eff_model}")
                    };
                }
                costs[idx] = breakdown;
                enriched_any = true;
            } else if let Some((gid, gname)) = &group_info {
                // Static group alias unification when no usage.jsonl row matched.
                let single_member = self
                    .cfg
                    .group_aliases
                    .get(&gid.to_lowercase())
                    .and_then(|info| info.single_member.clone());
                let r_mut = &mut records[idx];
                r_mut.model = gname.clone();
                r_mut.model_id = format!("group/{gid}");
                if let Some(member) = single_member {
                    let (mp, mm) = split_provider_model(&member);
                    let (ep, em, clean, disp) = self.resolve_underlying_model(mp, mm, "");
                    if let Some(price) =
                        self.resolve_tiered_price(&ep, &em, &clean, "", &disp, pricing)
                    {
                        costs[idx] = compute_cost_breakdown(
                            r_mut.input_tokens,
                            r_mut.cache_read_tokens,
                            r_mut.cache_write_tokens,
                            0,
                            r_mut.output_tokens,
                            Some(&price),
                            None,
                        );
                    }
                }
                enriched_any = true;
            } else {
                // Tier 5: Static fallback for non-group unrecognized models (e.g. ark/ep-*, auto/*)
                if let Some((new_name, new_id, price)) =
                    self.resolve_static_model(&rec.model_id, &rec.model, pricing)
                {
                    let r_mut = &mut records[idx];
                    r_mut.model = new_name;
                    if !new_id.is_empty() {
                        r_mut.model_id = new_id;
                    }
                    costs[idx] = compute_cost_breakdown(
                        r_mut.input_tokens,
                        r_mut.cache_read_tokens,
                        r_mut.cache_write_tokens,
                        0,
                        r_mut.output_tokens,
                        Some(&price),
                        None,
                    );
                    enriched_any = true;
                }
            }
        }

        (costs, enriched_any)
    }

    fn direct_provider_target(&self, r: &UsageRecord) -> Option<(String, String)> {
        // Explicit provider-prefixed IDs/names (e.g. super-relay/..., ark/..., auto/...)
        if r.model_id.contains('/') {
            if let Some(t) = self.peel_magpie_provider(&r.model_id, false) {
                return Some(t);
            }
        }
        if r.model.contains('/') {
            if let Some(t) = self.peel_magpie_provider(&r.model, false) {
                return Some(t);
            }
        }
        // Bare slugs only when model name has not already been canonicalized with spaces/effort
        // (prevents collapsing e.g. Antigravity "Gemini 4 Neon (XHigh)" with model_id "gemini-4-neon"
        // into "Gemini 4 Neon (High)").
        if !r.model.contains(' ') {
            return self
                .peel_magpie_provider(&r.model_id, true)
                .or_else(|| self.peel_magpie_provider(&r.model, true));
        }
        None
    }

    fn peel_magpie_provider(&self, raw: &str, allow_bare_slug: bool) -> Option<(String, String)> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.to_ascii_lowercase().contains(":free") {
            return None;
        }
        if let Some((head, mut rest)) = trimmed.split_once('/') {
            let head_low = head.trim().to_lowercase();
            let first_prov = if head_low == "auto" {
                String::new()
            } else if self.cfg.provider_ids.contains(&head_low) {
                head_low
            } else {
                return None;
            };
            while let Some((sub_head, sub_rest)) = rest.split_once('/') {
                let sh_low = sub_head.trim().to_lowercase();
                if self.cfg.provider_ids.contains(&sh_low)
                    || matches!(
                        sh_low.as_str(),
                        "openai"
                            | "anthropic"
                            | "google"
                            | "deepseek"
                            | "meta"
                            | "minimax"
                            | "xai"
                            | "moonshotai"
                            | "zhipuai"
                    )
                {
                    rest = sub_rest;
                } else {
                    break;
                }
            }
            let model = rest.trim();
            if model.is_empty() {
                return None;
            }
            Some((first_prov, model.to_string()))
        } else if allow_bare_slug
            && self
                .cfg
                .name_by_suffix
                .contains_key(&trimmed.to_lowercase())
        {
            Some((String::new(), trimmed.to_string()))
        } else {
            None
        }
    }

    fn is_routing_group(&self, raw: &str) -> bool {
        let s = raw.trim().to_lowercase();
        if s.is_empty() {
            return false;
        }
        let slug = s.strip_prefix("group/").unwrap_or(&s);
        if let Some(info) = self.cfg.group_aliases.get(slug) {
            return info.is_routing_group;
        }
        false
    }

    fn resolve_group_info(&self, raw: &str) -> Option<(String, String)> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let low = trimmed.to_lowercase();
        if let Some(slug) = low.strip_prefix("group/") {
            if let Some(info) = self.cfg.group_aliases.get(slug) {
                if info.is_transparent_auto {
                    return None;
                }
                return Some((info.id.clone(), info.display_name.clone()));
            }
            if slug.starts_with("auto-") {
                return None;
            }
            return Some((slug.to_string(), format!("group/{slug}")));
        }
        if let Some(info) = self.cfg.group_aliases.get(&low) {
            if info.is_transparent_auto {
                return None;
            }
            return Some((info.id.clone(), info.display_name.clone()));
        }
        None
    }

    fn ensure_schema(&mut self, conn: &mut Connection) -> anyhow::Result<()> {
        if self.schema_ready {
            return Ok(());
        }
        conn.execute(
            "CREATE TABLE IF NOT EXISTS magpie_meta (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             )",
            [],
        )?;
        let ver: Option<String> = conn
            .query_row(
                "SELECT value FROM magpie_meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if ver.as_deref() != Some(MAGPIE_SCHEMA_VERSION) {
            conn.execute_batch(
                "DROP TABLE IF EXISTS magpie_usage;
                 DROP TABLE IF EXISTS magpie_catalog_prices;
                 DELETE FROM magpie_meta;",
            )?;
            self.last_usage_stat = None;
            self.catalog_loaded_sig = None;
            self.catalog.clear();
            self.session_cache.clear();
            self.resp_cache.clear();
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS magpie_usage (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 ts_start_ms INTEGER NOT NULL,
                 ts_end_ms INTEGER NOT NULL,
                 provider TEXT NOT NULL,
                 model TEXT NOT NULL,
                 served TEXT NOT NULL,
                 req TEXT NOT NULL,
                 session_id TEXT NOT NULL,
                 native_session TEXT NOT NULL,
                 response_id TEXT NOT NULL,
                 in_tok INTEGER NOT NULL,
                 cr_tok INTEGER NOT NULL,
                 cw_tok INTEGER NOT NULL,
                 cw1h_tok INTEGER NOT NULL,
                 out_tok INTEGER NOT NULL,
                 reason_tok INTEGER NOT NULL,
                 cost_usd REAL
             );
             CREATE INDEX IF NOT EXISTS idx_magpie_usage_resp ON magpie_usage(response_id);
             CREATE INDEX IF NOT EXISTS idx_magpie_usage_sess ON magpie_usage(session_id);
             CREATE INDEX IF NOT EXISTS idx_magpie_usage_nsess ON magpie_usage(native_session);
             CREATE INDEX IF NOT EXISTS idx_magpie_usage_ts_end ON magpie_usage(ts_end_ms);
             CREATE TABLE IF NOT EXISTS magpie_catalog_prices (
                 model_key TEXT PRIMARY KEY,
                 display_name TEXT NOT NULL,
                 price_json TEXT NOT NULL
             );",
        )?;
        conn.execute(
            "INSERT INTO magpie_meta (key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [MAGPIE_SCHEMA_VERSION],
        )?;
        self.schema_ready = true;
        Ok(())
    }

    fn sync_usage_jsonl(&mut self, conn: &mut Connection, config_dir: &Path) -> anyhow::Result<bool> {
        let usage_path = config_dir.join("usage.jsonl");
        let Some((dev, ino, mtime_ns, size)) = stat_identity(&usage_path) else {
            return Ok(false);
        };
        if self.last_usage_stat == Some((dev, ino, mtime_ns, size)) {
            return Ok(false);
        }

        let saved_dev = meta_get_u64(conn, "usage_dev").unwrap_or(0);
        let saved_ino = meta_get_u64(conn, "usage_ino").unwrap_or(0);
        let saved_offset = meta_get_u64(conn, "usage_offset").unwrap_or(0);
        let saved_mtime_ns = meta_get_i64(conn, "usage_mtime_ns").unwrap_or(0);
        let saved_size = meta_get_u64(conn, "usage_size").unwrap_or(0);

        if dev == saved_dev
            && ino == saved_ino
            && mtime_ns == saved_mtime_ns
            && size == saved_size
        {
            self.last_usage_stat = Some((dev, ino, mtime_ns, size));
            return Ok(false);
        }

        let rotated = !(dev == saved_dev && ino == saved_ino && size >= saved_offset);
        let start_offset = if rotated { 0 } else { saved_offset };

        let mut file = File::open(&usage_path)?;
        file.seek(SeekFrom::Start(start_offset))?;
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut buf = String::with_capacity(1024);
        let mut new_offset = start_offset;
        let mut new_rows: Vec<NewUsageRow> = Vec::new();

        loop {
            buf.clear();
            let n = reader.read_line(&mut buf)?;
            if n == 0 {
                break;
            }
            // Only advance offset past complete newline-terminated lines.
            if !buf.ends_with('\n') {
                break;
            }
            new_offset += n as u64;
            let trimmed = buf.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(raw) = serde_json::from_str::<RawUsageLine>(trimmed) else {
                continue;
            };
            if raw.kind.as_deref() == Some("model_list")
                || raw.source.as_deref() == Some("probe")
            {
                continue;
            }
            let cost_pos = raw.cost.filter(|v| v.is_finite() && *v > 0.0);
            if raw.in_tok + raw.out_tok + raw.cache_read + raw.cache_write == 0
                && cost_pos.is_none()
            {
                continue;
            }
            let ts_start_ms = DateTime::parse_from_rfc3339(raw.t.trim())
                .map(|dt| dt.timestamp_millis())
                .unwrap_or(0);
            if ts_start_ms <= 0 {
                continue;
            }
            let ms_i64 = raw
                .ms
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v.round() as i64)
                .unwrap_or(0);
            new_rows.push(NewUsageRow {
                ts_start_ms,
                ts_end_ms: ts_start_ms + ms_i64,
                provider: raw.provider.unwrap_or_default().trim().to_string(),
                model: raw.model.unwrap_or_default().trim().to_string(),
                served: raw.served.unwrap_or_default().trim().to_string(),
                req: raw.req.unwrap_or_default().trim().to_string(),
                session_id: raw.session.unwrap_or_default().trim().to_string(),
                native_session: raw.native_session.unwrap_or_default().trim().to_string(),
                response_id: raw.response_id.unwrap_or_default().trim().to_string(),
                in_tok: raw.in_tok,
                cr_tok: raw.cache_read,
                cw_tok: raw.cache_write,
                cw1h_tok: raw.cache_write_1h,
                out_tok: raw.out_tok,
                reason_tok: raw.reasoning,
                cost_usd: cost_pos,
            });
        }

        let tx = conn.transaction()?;
        if rotated {
            tx.execute("DELETE FROM magpie_usage", [])?;
            self.session_cache.clear();
            self.resp_cache.clear();
        }
        let mut dirty_sessions: HashSet<String> = HashSet::new();
        let mut dirty_resps: HashSet<String> = HashSet::new();
        if !new_rows.is_empty() {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO magpie_usage (
                     ts_start_ms, ts_end_ms, provider, model, served, req,
                     session_id, native_session, response_id,
                     in_tok, cr_tok, cw_tok, cw1h_tok, out_tok, reason_tok, cost_usd
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            )?;
            for row in &new_rows {
                stmt.execute(params![
                    row.ts_start_ms,
                    row.ts_end_ms,
                    row.provider,
                    row.model,
                    row.served,
                    row.req,
                    row.session_id,
                    row.native_session,
                    row.response_id,
                    row.in_tok as i64,
                    row.cr_tok as i64,
                    row.cw_tok as i64,
                    row.cw1h_tok as i64,
                    row.out_tok as i64,
                    row.reason_tok as i64,
                    row.cost_usd,
                ])?;
                if !row.session_id.is_empty() {
                    dirty_sessions.insert(row.session_id.clone());
                }
                if !row.native_session.is_empty() {
                    dirty_sessions.insert(row.native_session.clone());
                }
                if !row.response_id.is_empty() {
                    dirty_resps.insert(row.response_id.clone());
                }
            }
        }
        meta_set(&tx, "usage_dev", &dev.to_string())?;
        meta_set(&tx, "usage_ino", &ino.to_string())?;
        meta_set(&tx, "usage_offset", &new_offset.to_string())?;
        meta_set(&tx, "usage_mtime_ns", &mtime_ns.to_string())?;
        meta_set(&tx, "usage_size", &size.to_string())?;
        tx.commit()?;

        for s in dirty_sessions {
            self.session_cache.remove(&s);
        }
        for r in dirty_resps {
            self.resp_cache.remove(&r);
        }
        self.last_usage_stat = Some((dev, ino, mtime_ns, size));
        Ok(!new_rows.is_empty() || rotated)
    }

    fn ensure_catalog_loaded(&mut self, conn: &mut Connection) -> anyhow::Result<()> {
        let Some(cache_dir) = &self.cache_dir else {
            return Ok(());
        };
        let models_path = cache_dir.join("models.json");
        let sig = file_sig(&models_path);
        if sig == (0, 0) {
            return Ok(());
        }
        if self.catalog_loaded_sig == Some(sig) {
            return Ok(());
        }
        let sig_str = format!("{}:{}", sig.0, sig.1);
        let saved_sig = meta_get(conn, "models_json_sig");

        if saved_sig.as_deref() == Some(sig_str.as_str()) {
            let mut map = HashMap::new();
            let mut stmt =
                conn.prepare("SELECT model_key, display_name, price_json FROM magpie_catalog_prices")?;
            let rows = stmt.query_map([], |row| {
                let k: String = row.get(0)?;
                let name: String = row.get(1)?;
                let pjson: String = row.get(2)?;
                Ok((k, name, pjson))
            })?;
            for r in rows.flatten() {
                if let Ok(price) = serde_json::from_str::<TieredPrice>(&r.2) {
                    map.insert(r.0, (r.1, price));
                }
            }
            self.catalog = map;
            self.catalog_loaded_sig = Some(sig);
            return Ok(());
        }

        // Parse models.json once and persist extracted compact entries into SQLite.
        let text = std::fs::read_to_string(&models_path)?;
        let root: serde_json::Value = serde_json::from_str(&text)?;
        let Some(providers_obj) = root.as_object() else {
            return Ok(());
        };

        let mut extracted: HashMap<String, (String, TieredPrice)> = HashMap::new();
        let mut insert_provider = |pid: &str, pval: &serde_json::Value| {
            let Some(models_obj) = pval.get("models").and_then(|v| v.as_object()) else {
                return;
            };
            let pid_low = pid.trim().to_lowercase();
            for (mid, mval) in models_obj {
                let Some(cost_obj) = mval.get("cost").and_then(|v| v.as_object()) else {
                    continue;
                };
                let Some(price) = parse_catalog_cost(cost_obj) else {
                    continue;
                };
                let mid_low = mid.trim().to_lowercase();
                if mid_low.is_empty() {
                    continue;
                }
                let display_name = mval
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(mid.trim())
                    .to_string();

                let full_key = format!("{pid_low}/{mid_low}");
                extracted
                    .entry(full_key)
                    .or_insert_with(|| (display_name.clone(), price.clone()));
                extracted
                    .entry(mid_low.clone())
                    .or_insert_with(|| (display_name.clone(), price.clone()));
                if let Some((_, short)) = mid_low.split_once('/') {
                    extracted
                        .entry(short.to_string())
                        .or_insert_with(|| (display_name, price));
                }
            }
        };

        let mut visited: HashSet<&str> = HashSet::new();
        for &pid in &OFFICIAL_CATALOG_PROVIDERS {
            if let Some(pval) = providers_obj.get(pid) {
                visited.insert(pid);
                insert_provider(pid, pval);
            }
        }
        for (pid, pval) in providers_obj {
            if !visited.contains(pid.as_str()) {
                insert_provider(pid, pval);
            }
        }

        let tx = conn.transaction()?;
        tx.execute("DELETE FROM magpie_catalog_prices", [])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO magpie_catalog_prices (model_key, display_name, price_json)
                 VALUES (?1, ?2, ?3)",
            )?;
            for (k, (name, price)) in &extracted {
                if let Ok(pj) = serde_json::to_string(price) {
                    stmt.execute(params![k, name, pj])?;
                }
            }
        }
        meta_set(&tx, "models_json_sig", &sig_str)?;
        tx.commit()?;

        self.catalog = extracted;
        self.catalog_loaded_sig = Some(sig);
        Ok(())
    }

    fn load_by_response_id(&mut self, conn: &Connection, resp_id: &str) -> &[MagpieUsageRow] {
        if !self.resp_cache.contains_key(resp_id) {
            let rows = query_usage_rows(
                conn,
                "SELECT id, ts_start_ms, ts_end_ms, provider, model, served, req,
                        in_tok, cr_tok, cw_tok, cw1h_tok, out_tok, reason_tok, cost_usd
                 FROM magpie_usage WHERE response_id = ?1",
                [resp_id],
            );
            self.resp_cache.insert(resp_id.to_string(), rows);
        }
        self.resp_cache.get(resp_id).map(Vec::as_slice).unwrap_or(&[])
    }

    fn load_by_session(&mut self, conn: &Connection, session_id: &str) -> &[MagpieUsageRow] {
        if !self.session_cache.contains_key(session_id) {
            let rows = query_usage_rows(
                conn,
                "SELECT id, ts_start_ms, ts_end_ms, provider, model, served, req,
                        in_tok, cr_tok, cw_tok, cw1h_tok, out_tok, reason_tok, cost_usd
                 FROM magpie_usage WHERE session_id = ?1
                 UNION
                 SELECT id, ts_start_ms, ts_end_ms, provider, model, served, req,
                        in_tok, cr_tok, cw_tok, cw1h_tok, out_tok, reason_tok, cost_usd
                 FROM magpie_usage WHERE native_session = ?1",
                [session_id],
            );
            self.session_cache.insert(session_id.to_string(), rows);
        }
        self.session_cache
            .get(session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn match_usage_row(
        &mut self,
        conn: &Connection,
        rec: &UsageRecord,
        group_info: Option<&(String, String)>,
        used_ids: &HashSet<i64>,
    ) -> Option<MagpieUsageRow> {
        let rec_ts_ms = rec.ts * 1000;
        let rec_group_id = group_info.map(|(gid, _)| gid.as_str());

        // Tier 1: response_id == dedup_key
        if !rec.dedup_key.is_empty() {
            let rows = self.load_by_response_id(conn, &rec.dedup_key);
            if !rows.is_empty() {
                if let Some(unused) = rows.iter().find(|r| !used_ids.contains(&r.id)) {
                    return Some(unused.clone());
                }
                return Some(rows[0].clone());
            }
        }

        // Tier 2 & Tier 3: session-scoped matching
        if !rec.session_id.is_empty() {
            let rows_len = self.load_by_session(conn, &rec.session_id).len();
            if rows_len > 0 {
                let rows = self.session_cache.get(&rec.session_id).unwrap();
                let aliases = &self.cfg.group_aliases;

                // Tier 2: exact 4-tuple tokens + dt <= 180s
                let mut best_t2: Option<(bool, i64, usize)> = None;
                for (i, r) in rows.iter().enumerate() {
                    if used_ids.contains(&r.id) {
                        continue;
                    }
                    if r.in_tok == rec.input_tokens
                        && r.cr_tok == rec.cache_read_tokens
                        && r.cw_tok == rec.cache_write_tokens
                        && r.out_tok == rec.output_tokens
                    {
                        let dt_end = (rec_ts_ms - r.ts_end_ms).abs();
                        let dt_start = (rec_ts_ms - r.ts_start_ms).abs();
                        let dt_min = dt_end.min(dt_start);
                        if dt_min <= 180_000 {
                            let rm = row_req_matches(r, rec, rec_group_id, aliases);
                            let better = match best_t2 {
                                None => true,
                                Some((brm, bdt, _)) => (rm && !brm) || (rm == brm && dt_end < bdt),
                            };
                            if better {
                                best_t2 = Some((rm, dt_end, i));
                            }
                        }
                    }
                }
                if let Some((_, _, idx)) = best_t2 {
                    return Some(rows[idx].clone());
                }

                // Tier 3a: same session + matching req/group + tight |r.ts - ts_end| <= 5s
                let mut best_t3a: Option<(i64, usize)> = None;
                for (i, r) in rows.iter().enumerate() {
                    if used_ids.contains(&r.id) {
                        continue;
                    }
                    if !row_req_matches(r, rec, rec_group_id, aliases) {
                        continue;
                    }
                    let dt_end = (rec_ts_ms - r.ts_end_ms).abs();
                    if dt_end <= 5_000 && best_t3a.map_or(true, |(bdt, _)| dt_end < bdt) {
                        best_t3a = Some((dt_end, i));
                    }
                }
                if let Some((_, idx)) = best_t3a {
                    return Some(rows[idx].clone());
                }

                // Tier 3b: same session + dt <= 60s + matching out (incl. reasoning/thinking) + in_all within 5%
                let rec_in_all = rec.input_tokens + rec.cache_read_tokens + rec.cache_write_tokens;
                let tol = (rec_in_all / 20).max(100);
                let mut best_t3b: Option<(i64, usize)> = None;
                for (i, r) in rows.iter().enumerate() {
                    if used_ids.contains(&r.id) {
                        continue;
                    }
                    let dt_end = (rec_ts_ms - r.ts_end_ms).abs();
                    let dt_start = (rec_ts_ms - r.ts_start_ms).abs();
                    let dt_min = dt_end.min(dt_start);
                    if dt_min > 60_000 {
                        continue;
                    }
                    let out_ok = r.out_tok == rec.output_tokens
                        || r.out_tok + r.reason_tok == rec.output_tokens
                        || r.out_tok == rec.output_tokens + rec.thinking_tokens;
                    if !out_ok {
                        continue;
                    }
                    let mag_in_all = r.in_tok + r.cr_tok + r.cw_tok;
                    if mag_in_all.abs_diff(rec_in_all) <= tol
                        && best_t3b.map_or(true, |(bdt, _)| dt_min < bdt)
                    {
                        best_t3b = Some((dt_min, i));
                    }
                }
                if let Some((_, idx)) = best_t3b {
                    return Some(rows[idx].clone());
                }
            }
        }

        // Tier 4: global ts_end_ms window +-30s + exact 4-tuple tokens
        if rec.total_tokens() > 0 {
            let t_lo = rec_ts_ms - 30_000;
            let t_hi = rec_ts_ms + 30_000;
            let rows = query_usage_rows(
                conn,
                "SELECT id, ts_start_ms, ts_end_ms, provider, model, served, req,
                        in_tok, cr_tok, cw_tok, cw1h_tok, out_tok, reason_tok, cost_usd
                 FROM magpie_usage
                 WHERE ts_end_ms BETWEEN ?1 AND ?2
                   AND in_tok = ?3 AND cr_tok = ?4 AND cw_tok = ?5 AND out_tok = ?6",
                params![
                    t_lo,
                    t_hi,
                    rec.input_tokens as i64,
                    rec.cache_read_tokens as i64,
                    rec.cache_write_tokens as i64,
                    rec.output_tokens as i64,
                ],
            );
            let aliases = &self.cfg.group_aliases;
            let mut best: Option<(bool, i64, usize)> = None;
            for (i, r) in rows.iter().enumerate() {
                if used_ids.contains(&r.id) {
                    continue;
                }
                let rm = row_req_matches(r, rec, rec_group_id, aliases);
                let dt = (rec_ts_ms - r.ts_end_ms).abs();
                let better = match best {
                    None => true,
                    Some((brm, bdt, _)) => (rm && !brm) || (rm == brm && dt < bdt),
                };
                if better {
                    best = Some((rm, dt, i));
                }
            }
            if let Some((_, _, idx)) = best {
                return Some(rows[idx].clone());
            }
        }

        None
    }

    fn resolve_underlying_model(
        &self,
        provider: &str,
        model: &str,
        served: &str,
    ) -> (String, String, String, String) {
        let mut eff_prov = provider.trim().to_lowercase();
        let mut eff_model = model.trim().to_string();

        // Handle devbig/ark/ep-... or nested provider prefix inside model
        let eff_model_low = eff_model.to_lowercase();
        let full_key = if eff_prov.is_empty() {
            eff_model_low.clone()
        } else {
            format!("{eff_prov}/{eff_model_low}")
        };

        if let Some(mapped) = self.cfg.endpoint_to_key.get(&full_key) {
            let (p, m) = split_provider_model(mapped);
            eff_prov = p.to_string();
            eff_model = m.to_string();
        } else if let Some(mapped) = self.cfg.endpoint_to_key.get(&eff_model_low) {
            let (p, m) = split_provider_model(mapped);
            eff_prov = p.to_string();
            eff_model = m.to_string();
        } else if let Some((_, rest)) = eff_model_low.split_once('/') {
            if let Some(mapped) = self.cfg.endpoint_to_key.get(rest) {
                let (p, m) = split_provider_model(mapped);
                eff_prov = p.to_string();
                eff_model = m.to_string();
            }
        }

        let clean_model = strip_model_modifiers(&eff_model);

        // Display name priority:
        // 1. normalize_model_name if it canonicalizes (changes string or has spaces)
        let norm = normalize_model_name(&clean_model, 0, &clean_model);
        let norm_is_canonical =
            !norm.is_empty() && (!norm.eq_ignore_ascii_case(&clean_model) || norm.contains(' '));

        let display_name = if norm_is_canonical && !is_endpoint_id(&clean_model) {
            norm
        } else if let Some(n) = self
            .cfg
            .model_names
            .get(&format!("{eff_prov}/{}", eff_model.to_lowercase()))
        {
            n.clone()
        } else if let Some(n) = self
            .cfg
            .model_names
            .get(&format!("{eff_prov}/{}", clean_model.to_lowercase()))
        {
            n.clone()
        } else if let Some((_, n)) = self.cfg.name_by_suffix.get(&clean_model.to_lowercase()) {
            n.clone()
        } else if let Some((n, _)) = self
            .catalog
            .get(&format!("{eff_prov}/{}", clean_model.to_lowercase()))
        {
            n.clone()
        } else if let Some((n, _)) = self.catalog.get(&clean_model.to_lowercase()) {
            n.clone()
        } else if is_endpoint_id(&eff_model) && !served.trim().is_empty() {
            let sn = normalize_model_name(served.trim(), 0, served.trim());
            if !sn.is_empty() {
                sn
            } else {
                clean_model.clone()
            }
        } else if !clean_model.is_empty() {
            clean_model.clone()
        } else {
            model.trim().to_string()
        };

        (eff_prov, eff_model, clean_model, display_name)
    }

    fn resolve_tiered_price(
        &self,
        eff_provider: &str,
        eff_model: &str,
        clean_model: &str,
        served: &str,
        display_name: &str,
        pricing: &PricingCatalog,
    ) -> Option<TieredPrice> {
        let ep_low = eff_provider.to_lowercase();
        let em_low = eff_model.to_lowercase();
        let cm_low = clean_model.to_lowercase();
        let served_low = strip_model_modifiers(served).to_lowercase();
        let same_as = self
            .cfg
            .model_same_as
            .get(&format!("{ep_low}/{em_low}"))
            .or_else(|| self.cfg.model_same_as.get(&format!("{ep_low}/{cm_low}")))
            .map(String::as_str)
            .unwrap_or("");

        // 1. settings.json modelPrices exact provider/model
        if !ep_low.is_empty() {
            if let Some(p) = self.cfg.model_prices.get(&format!("{ep_low}/{em_low}")) {
                return Some(p.clone());
            }
            if let Some(p) = self.cfg.model_prices.get(&format!("{ep_low}/{cm_low}")) {
                return Some(p.clone());
            }
        }

        // 2. maker-prices.json exact
        for cand in [cm_low.as_str(), same_as] {
            if !cand.is_empty() {
                if let Some(p) = self.cfg.maker_prices.get(cand) {
                    return Some(p.clone());
                }
            }
        }

        // 3. models.json catalog (cached in SQLite)
        if !ep_low.is_empty() {
            if let Some((_, p)) = self.catalog.get(&format!("{ep_low}/{cm_low}")) {
                return Some(p.clone());
            }
        }
        for cand in [cm_low.as_str(), same_as, served_low.as_str()] {
            if !cand.is_empty() {
                if let Some((_, p)) = self.catalog.get(cand) {
                    return Some(p.clone());
                }
                if let Some((_, short)) = cand.split_once('/') {
                    if let Some((_, p)) = self.catalog.get(short) {
                        return Some(p.clone());
                    }
                }
            }
        }

        // 4. settings.json cross-provider suffix match (prefers ark / super-relay / ark-ml)
        for cand in [cm_low.as_str(), same_as, served_low.as_str()] {
            if !cand.is_empty() {
                if let Some((_, p)) = self.cfg.price_by_suffix.get(cand) {
                    return Some(p.clone());
                }
            }
        }

        // 5. Fallback to PricingCatalog known rates (OpenRouter / builtin)
        pricing
            .resolve_known(display_name, clean_model)
            .map(TieredPrice::from_flat)
    }

    fn resolve_static_model(
        &self,
        model_id: &str,
        model_name: &str,
        pricing: &PricingCatalog,
    ) -> Option<(String, String, TieredPrice)> {
        let raw = if !model_id.trim().is_empty() {
            model_id.trim()
        } else {
            model_name.trim()
        };
        if raw.is_empty() {
            return None;
        }
        let low = raw.to_lowercase();
        let candidate = low.strip_prefix("auto/").unwrap_or(&low);
        let (prov, mod_part) = split_provider_model(candidate);

        let (eff_prov, eff_model, clean_model, display_name) =
            self.resolve_underlying_model(prov, mod_part, "");

        // Only return if Magpie actually knows a price for this model.
        let ep_low = eff_prov.to_lowercase();
        let em_low = eff_model.to_lowercase();
        let cm_low = clean_model.to_lowercase();
        let price = if !ep_low.is_empty() {
            self.cfg
                .model_prices
                .get(&format!("{ep_low}/{em_low}"))
                .or_else(|| self.cfg.model_prices.get(&format!("{ep_low}/{cm_low}")))
                .cloned()
        } else {
            None
        }
        .or_else(|| self.cfg.maker_prices.get(&cm_low).cloned())
        .or_else(|| {
            if !ep_low.is_empty() {
                self.catalog
                    .get(&format!("{ep_low}/{cm_low}"))
                    .map(|(_, p)| p.clone())
            } else {
                None
            }
        })
        .or_else(|| self.catalog.get(&cm_low).map(|(_, p)| p.clone()))
        .or_else(|| self.cfg.price_by_suffix.get(&cm_low).map(|(_, p)| p.clone()))
        .or_else(|| {
            if display_name != raw {
                pricing
                    .resolve_known(&display_name, &clean_model)
                    .map(TieredPrice::from_flat)
            } else {
                None
            }
        })?;

        let new_id = if eff_prov.is_empty() {
            eff_model
        } else {
            format!("{eff_prov}/{eff_model}")
        };
        Some((display_name, new_id, price))
    }
}

struct NewUsageRow {
    ts_start_ms: i64,
    ts_end_ms: i64,
    provider: String,
    model: String,
    served: String,
    req: String,
    session_id: String,
    native_session: String,
    response_id: String,
    in_tok: u64,
    cr_tok: u64,
    cw_tok: u64,
    cw1h_tok: u64,
    out_tok: u64,
    reason_tok: u64,
    cost_usd: Option<f64>,
}

fn row_req_matches(
    row: &MagpieUsageRow,
    rec: &UsageRecord,
    rec_group_id: Option<&str>,
    aliases: &HashMap<String, GroupInfo>,
) -> bool {
    let req_low = row.req.to_lowercase();
    if req_low.is_empty() {
        return false;
    }
    if req_low == rec.model_id.trim().to_lowercase() {
        return true;
    }
    if let Some(gid) = rec_group_id {
        if let Some(rslug) = req_low.strip_prefix("group/") {
            if rslug == gid.to_lowercase() {
                return true;
            }
            if let Some(info) = aliases.get(rslug) {
                return info.id.eq_ignore_ascii_case(gid);
            }
        }
    }
    false
}

fn query_usage_rows<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> Vec<MagpieUsageRow> {
    let Ok(mut stmt) = conn.prepare_cached(sql) else {
        return Vec::new();
    };
    let Ok(iter) = stmt.query_map(params, |row| {
        Ok(MagpieUsageRow {
            id: row.get(0)?,
            ts_start_ms: row.get(1)?,
            ts_end_ms: row.get(2)?,
            provider: row.get(3)?,
            model: row.get(4)?,
            served: row.get(5)?,
            req: row.get(6)?,
            in_tok: row.get::<_, i64>(7)?.max(0) as u64,
            cr_tok: row.get::<_, i64>(8)?.max(0) as u64,
            cw_tok: row.get::<_, i64>(9)?.max(0) as u64,
            cw1h_tok: row.get::<_, i64>(10)?.max(0) as u64,
            out_tok: row.get::<_, i64>(11)?.max(0) as u64,
            reason_tok: row.get::<_, i64>(12)?.max(0) as u64,
            cost_usd: row.get(13)?,
        })
    }) else {
        return Vec::new();
    };
    iter.flatten().collect()
}

fn meta_get(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM magpie_meta WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .optional()
    .ok()
    .flatten()
}

fn meta_get_u64(conn: &Connection, key: &str) -> Option<u64> {
    meta_get(conn, key).and_then(|s| s.parse::<u64>().ok())
}

fn meta_get_i64(conn: &Connection, key: &str) -> Option<i64> {
    meta_get(conn, key).and_then(|s| s.parse::<i64>().ok())
}

fn meta_set(conn: &Connection, key: &str, value: &str) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO magpie_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn parse_catalog_cost(cost_obj: &serde_json::Map<String, serde_json::Value>) -> Option<TieredPrice> {
    let input = json_nonneg_f64(cost_obj.get("input"))?;
    let output = json_nonneg_f64(cost_obj.get("output"))?;
    let cache_read = json_nonneg_f64(cost_obj.get("cache_read")).unwrap_or(0.0);
    let cache_write = json_nonneg_f64(cost_obj.get("cache_write")).unwrap_or(0.0);
    let cache_write_1h = json_nonneg_f64(cost_obj.get("cache_write_1h")).unwrap_or(0.0);

    let mut tiers: Vec<PriceTier> = Vec::new();
    if let Some(arr) = cost_obj.get("tiers").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let above = obj
                .get("above")
                .and_then(|v| v.as_u64())
                .or_else(|| {
                    obj.get("tier")
                        .and_then(|t| t.as_object())
                        .filter(|t| t.get("type").and_then(|v| v.as_str()) == Some("context"))
                        .and_then(|t| t.get("size").and_then(|v| v.as_u64()))
                });
            let (Some(above), Some(ti), Some(to)) = (
                above,
                json_nonneg_f64(obj.get("input")),
                json_nonneg_f64(obj.get("output")),
            ) else {
                continue;
            };
            tiers.push(PriceTier {
                above,
                input: ti,
                output: to,
                cache_read: json_nonneg_f64(obj.get("cache_read")).unwrap_or(cache_read),
                cache_write: json_nonneg_f64(obj.get("cache_write")).unwrap_or(cache_write),
                cache_write_1h: json_nonneg_f64(obj.get("cache_write_1h")).unwrap_or(0.0),
            });
        }
    }
    if tiers.is_empty() {
        if let Some(over) = cost_obj.get("context_over_200k").and_then(|v| v.as_object()) {
            if let (Some(ti), Some(to)) = (
                json_nonneg_f64(over.get("input")),
                json_nonneg_f64(over.get("output")),
            ) {
                tiers.push(PriceTier {
                    above: 200_000,
                    input: ti,
                    output: to,
                    cache_read: json_nonneg_f64(over.get("cache_read")).unwrap_or(cache_read),
                    cache_write: json_nonneg_f64(over.get("cache_write")).unwrap_or(cache_write),
                    cache_write_1h: json_nonneg_f64(over.get("cache_write_1h")).unwrap_or(0.0),
                });
            }
        }
    }

    Some(TieredPrice {
        input,
        output,
        cache_read,
        cache_write,
        cache_write_1h,
        tiers,
    })
}

fn json_nonneg_f64(v: Option<&serde_json::Value>) -> Option<f64> {
    let n = v?.as_f64()?;
    if n.is_finite() && n >= 0.0 {
        Some(n)
    } else {
        None
    }
}

fn distinct_underlying_models(members: &[String]) -> usize {
    let mut set: HashSet<String> = HashSet::new();
    for m in members {
        let (_, mod_part) = split_provider_model(m.trim());
        let stem = strip_model_modifiers(mod_part).to_lowercase();
        if !stem.is_empty() {
            set.insert(stem);
        }
    }
    set.len()
}

fn split_provider_model(raw: &str) -> (&str, &str) {
    let trimmed = raw.trim();
    if let Some((p, m)) = trimmed.split_once('/') {
        (p.trim(), m.trim())
    } else {
        ("", trimmed)
    }
}

fn strip_model_modifiers(model: &str) -> String {
    let m = model.trim();
    let without_at = m.split('@').next().unwrap_or(m);
    let without_effort = without_at.split(':').next().unwrap_or(without_at);
    without_effort.trim().to_string()
}

fn is_endpoint_id(s: &str) -> bool {
    let low = s.trim().to_lowercase();
    let part = low.rsplit_once('/').map(|(_, r)| r).unwrap_or(&low);
    part.starts_with("ep-")
}

fn provider_priority(prov: &str) -> usize {
    PREFERRED_SETTINGS_PROVIDERS
        .iter()
        .position(|p| *p == prov)
        .unwrap_or(PREFERRED_SETTINGS_PROVIDERS.len())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::ScanCache;
    use std::io::Write;
    use tempfile::TempDir;

    fn make_record(
        ts: i64,
        session_id: &str,
        dedup_key: &str,
        model: &str,
        model_id: &str,
        inp: u64,
        cr: u64,
        cw: u64,
        out: u64,
    ) -> UsageRecord {
        UsageRecord {
            ts,
            source: "deepseek-harness".into(),
            session_id: session_id.into(),
            dedup_key: dedup_key.into(),
            model: model.into(),
            model_id: model_id.into(),
            input_tokens: inp,
            cache_read_tokens: cr,
            cache_write_tokens: cw,
            output_tokens: out,
            thinking_tokens: 0,
            img_count: 0,
            stream_sec: 0.0,
            turn_idx: None,
        }
    }

    fn make_pricing(tmp: &TempDir) -> PricingCatalog {
        PricingCatalog::load(tmp.path().join("pricing.json"), tmp.path().join("or.json"))
    }

    fn write_sample_magpie_configs(cfg_dir: &Path) {
        std::fs::create_dir_all(cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("providers.json"),
            r#"{
              "groups": [
                {
                  "id": "smart-fast",
                  "name": "Smart & Fast",
                  "former": ["task-router", "zp", "smartfast"],
                  "members": [
                    "super-relay/deepseek-v4.1-flash-1214:high",
                    "group/auto-gpt-6-3-astra",
                    "group/auto-gemini-4-neon-fast"
                  ],
                  "rules": [
                    {"use": "super-relay/deepseek-v4.1-flash-1214:high", "intent": "simple"}
                  ]
                },
                {
                  "id": "auto-muse-glimmer",
                  "name": "Muse Glimmer",
                  "members": null,
                  "rules": []
                },
                {
                  "id": "auto-muse-glimmer-1-5-30b-nvfp4",
                  "name": "",
                  "members": null,
                  "rules": []
                }
              ]
            }"#,
        )
        .unwrap();
        std::fs::write(
            cfg_dir.join("settings.json"),
            r#"{
              "modelPrices": {
                "super-relay/deepseek-v4.1-flash-1214": {
                  "input": 0.15, "output": 0.6, "cache_read": 0.003, "cache_write": 0
                },
                "ark/gemini-4-neon-fast": {
                  "input": 5.4, "output": 27.0, "cache_read": 0.27, "cache_write": 0
                },
                "ark/gpt-6.3-astra": {
                  "input": 8.0, "output": 40.0, "cache_read": 0.4, "cache_write": 10.0,
                  "tiers": [
                    {"above": 272000, "input": 16.0, "output": 60.0, "cache_read": 0.8, "cache_write": 20.0}
                  ]
                },
                "ark-devbox/muse-glimmer-1.5-30b-nvfp4": {
                  "input": 0.3, "output": 1.2, "cache_read": 0.04, "cache_write": 0
                },
                "ark/gpt-6-astra": {
                  "input": 10.0, "output": 50.0, "cache_read": 1.0, "cache_write": 12.5
                }
              },
              "modelNames": {
                "super-relay/deepseek-v4.1-flash-1214": "DeepSeek V4.1 Flash 1214",
                "ark/gemini-4-neon-fast": "Gemini 4 Neon Fast",
                "ark/gpt-6.3-astra": "GPT-6.3 Astra",
                "ark-devbox/muse-glimmer-1.5-30b-nvfp4": "Muse Glimmer 1.5"
              },
              "modelIDs": {
                "ark/gpt-6-astra": "ep-20261019140019-2knsg"
              }
            }"#,
        )
        .unwrap();
    }

    #[test]
    fn group_aliases_and_split_display_with_tiered_pricing() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("magpie");
        write_sample_magpie_configs(&cfg_dir);

        let usage_lines = [
            // 1. group/zp -> deepseek
            r#"{"t":"2026-12-29T01:00:00+08:00","ms":2000,"provider":"super-relay","model":"deepseek-v4.1-flash-1214","req":"group/zp","session":"s1","in":10000,"out":1000,"cache_read":100000,"cache_write":0,"reasoning":0}"#,
            // 2. group/smartfast -> neon fast
            r#"{"t":"2026-12-29T01:01:00+08:00","ms":3000,"provider":"ark","model":"gemini-4-neon-fast","req":"group/smartfast","session":"s1","in":20000,"out":2000,"cache_read":50000,"cache_write":0,"reasoning":0}"#,
            // 3. group/smart-fast -> gpt-6.3-astra UNDER 272k
            r#"{"t":"2026-12-29T01:02:00+08:00","ms":4000,"provider":"cursor","model":"gpt-6.3-astra@1m","req":"group/smart-fast","session":"s1","in":100000,"out":1000,"cache_read":100000,"cache_write":0,"reasoning":0}"#,
            // 4. group/smart-fast -> gpt-6.3-astra OVER 272k (300k context)
            r#"{"t":"2026-12-29T01:03:00+08:00","ms":4000,"provider":"cursor","model":"gpt-6.3-astra@1m","req":"group/smart-fast","session":"s1","in":100000,"out":1000,"cache_read":200000,"cache_write":0,"reasoning":0}"#,
            // 5. direct cost override on usage row
            r#"{"t":"2026-12-29T01:04:00+08:00","ms":1000,"provider":"cursor","model":"gpt-6.3-astra@1m","req":"group/smart-fast","session":"s1","in":50000,"out":500,"cache_read":0,"cache_write":0,"cost":0.777}"#,
        ];
        std::fs::write(cfg_dir.join("usage.jsonl"), usage_lines.join("\n") + "\n").unwrap();

        let ts = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().timestamp();
        let mut records = vec![
            make_record(ts("2026-12-29T01:00:02+08:00"), "s1", "d1", "group/zp", "group/zp", 10000, 100000, 0, 1000),
            make_record(ts("2026-12-29T01:01:03+08:00"), "s1", "d2", "group/smartfast", "group/smartfast", 20000, 50000, 0, 2000),
            make_record(ts("2026-12-29T01:02:04+08:00"), "s1", "d3", "group/smart-fast", "group/smart-fast", 100000, 100000, 0, 1000),
            make_record(ts("2026-12-29T01:03:04+08:00"), "s1", "d4", "group/smart-fast", "group/smart-fast", 100000, 200000, 0, 1000),
            make_record(ts("2026-12-29T01:04:01+08:00"), "s1", "d5", "group/smart-fast", "group/smart-fast", 50000, 0, 0, 500),
        ];

        let mut cache = ScanCache::open_in_memory().unwrap();
        let pricing = make_pricing(&tmp);
        let mut enricher = MagpieEnricher::new(Some(cfg_dir), None);
        let (costs, active) = enricher.enrich_records(cache.conn_mut(), &pricing, &mut records);

        assert!(active);
        assert_eq!(records[0].model, "Smart & Fast · DeepSeek V4.1 Flash 1214");
        assert_eq!(records[1].model, "Smart & Fast · Gemini 4 Neon Fast");
        assert_eq!(records[2].model, "Smart & Fast · GPT-6.3 Astra");
        assert_eq!(records[3].model, "Smart & Fast · GPT-6.3 Astra");
        assert_eq!(records[4].model, "Smart & Fast · GPT-6.3 Astra");

        // DeepSeek: 10k*0.15 + 100k*0.003 + 1k*0.6 = 0.0015 + 0.0003 + 0.0006 = 0.0024
        let c0 = costs[0].unwrap().cost_total;
        assert!((c0 - 0.0024).abs() < 1e-6, "c0={c0}");

        // Neon Fast: 20k*5.4 + 50k*0.27 + 2k*27.0 = 0.108 + 0.0135 + 0.054 = 0.1755
        let c1 = costs[1].unwrap().cost_total;
        assert!((c1 - 0.1755).abs() < 1e-6, "c1={c1}");

        // GPT-6.3 Astra under 272k (200k): 100k*8 + 100k*0.4 + 1k*40 = 0.8 + 0.04 + 0.04 = 0.88
        let c2 = costs[2].unwrap().cost_total;
        assert!((c2 - 0.88).abs() < 1e-6, "c2={c2}");

        // GPT-6.3 Astra over 272k (300k): 100k*16 + 200k*0.8 + 1k*60 = 1.6 + 0.16 + 0.06 = 1.82
        let c3 = costs[3].unwrap().cost_total;
        assert!((c3 - 1.82).abs() < 1e-6, "c3={c3}");

        // Direct row cost override
        let c4 = costs[4].unwrap().cost_total;
        assert!((c4 - 0.777).abs() < 1e-6, "c4={c4}");
    }

    #[test]
    fn incremental_tail_scan_partial_line_and_rotation() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("magpie");
        write_sample_magpie_configs(&cfg_dir);
        let usage_path = cfg_dir.join("usage.jsonl");

        let line1 = r#"{"t":"2026-12-29T02:00:00+08:00","ms":1000,"provider":"ark","model":"gemini-4-neon-fast","req":"group/zp","session":"s2","in":1000,"out":100,"cache_read":0,"cache_write":0}"#;
        let partial = r#"{"t":"2026-12-29T02:01:00+08:00","ms":1000,"provider":"super-relay","model":"deepseek-v4.1-flash-1214","req":"group/zp","session":"s2","in":2000,"out":200,"cache_read":0,"cache_write":0}"#;

        std::fs::write(&usage_path, format!("{line1}\n{partial}")).unwrap();

        let mut cache = ScanCache::open_in_memory().unwrap();
        let mut enricher = MagpieEnricher::new(Some(cfg_dir.clone()), None);
        enricher.ensure_schema(cache.conn_mut()).unwrap();
        enricher.sync_usage_jsonl(cache.conn_mut(), &cfg_dir).unwrap();

        let count: i64 = cache
            .conn_mut()
            .query_row("SELECT COUNT(*) FROM magpie_usage", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "partial line without newline must not be indexed yet");

        // Finish partial line with newline
        let mut f = std::fs::OpenOptions::new().append(true).open(&usage_path).unwrap();
        writeln!(f).unwrap();
        drop(f);

        enricher.last_usage_stat = None; // ensure stat re-check even on fast coarse-mtime FS
        enricher.sync_usage_jsonl(cache.conn_mut(), &cfg_dir).unwrap();
        let count2: i64 = cache
            .conn_mut()
            .query_row("SELECT COUNT(*) FROM magpie_usage", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count2, 2);

        // Truncate/rotate file with 1 fresh line
        let line3 = r#"{"t":"2026-12-29T02:05:00+08:00","ms":500,"provider":"ark","model":"gemini-4-neon-fast","req":"group/zp","session":"s3","in":500,"out":50,"cache_read":0,"cache_write":0}"#;
        std::fs::write(&usage_path, format!("{line3}\n")).unwrap();
        enricher.last_usage_stat = None;
        enricher.sync_usage_jsonl(cache.conn_mut(), &cfg_dir).unwrap();
        let count3: i64 = cache
            .conn_mut()
            .query_row("SELECT COUNT(*) FROM magpie_usage", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count3, 1);
    }

    #[test]
    fn matching_tiers_response_id_cursor_global_static_and_no_reuse() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("magpie");
        write_sample_magpie_configs(&cfg_dir);

        let lines = [
            // Tier 1: response_id
            r#"{"t":"2026-12-29T03:00:00+08:00","ms":1000,"provider":"ark","model":"gemini-4-neon-fast","req":"group/zp","session":"other","response_id":"resp_xyz","in":111,"out":22,"cache_read":0,"cache_write":0}"#,
            // Tier 3a: cursor multi-chunk (different tokens, tight dt <= 5s, matching group)
            r#"{"t":"2026-12-29T03:01:00+08:00","ms":10000,"provider":"cursor","model":"gpt-6.3-astra@1m","req":"group/zp","session":"sess_cur","in":15,"out":584,"cache_read":763478,"cache_write":422875}"#,
            // Tier 4: global exact 4-tuple (different session id)
            r#"{"t":"2026-12-29T03:02:00+08:00","ms":2000,"provider":"super-relay","model":"deepseek-v4.1-flash-1214","req":"group/smart-fast","session":"mag_other_sess","in":7777,"out":333,"cache_read":8888,"cache_write":0}"#,
            // Non-reuse: two identical token calls in same session routed to two different models
            r#"{"t":"2026-12-29T03:03:00+08:00","ms":1000,"provider":"super-relay","model":"deepseek-v4.1-flash-1214","req":"group/zp","session":"sess_dup","in":500,"out":50,"cache_read":0,"cache_write":0}"#,
            r#"{"t":"2026-12-29T03:03:05+08:00","ms":1000,"provider":"ark","model":"gemini-4-neon-fast","req":"group/zp","session":"sess_dup","in":500,"out":50,"cache_read":0,"cache_write":0}"#,
            // Transparent auto-* single-model wrapper (should NOT prefix group/auto-...)
            r#"{"t":"2026-12-29T03:04:00+08:00","ms":1000,"provider":"ark-devbox","model":"muse-glimmer-1.5-30b-nvfp4","req":"group/auto-muse-glimmer-1-5-30b-nvfp4","session":"s_auto_wrap","in":10000,"out":1000,"cache_read":0,"cache_write":0}"#,
        ];
        std::fs::write(cfg_dir.join("usage.jsonl"), lines.join("\n") + "\n").unwrap();

        let ts = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().timestamp();
        let mut records = vec![
            // Tier 1
            make_record(ts("2026-12-29T03:05:00+08:00"), "s_miss", "resp_xyz", "group/zp", "group/zp", 111, 0, 0, 22),
            // Tier 3a (dt = 0s from end = 03:01:10)
            make_record(ts("2026-12-29T03:01:10+08:00"), "sess_cur", "d_cur", "group/zp", "group/zp", 6, 263661, 211067, 207),
            // Tier 4
            make_record(ts("2026-12-29T03:02:02+08:00"), "unmatched_sess", "d_glob", "group/smart-fast", "group/smart-fast", 7777, 8888, 0, 333),
            // Non-reuse pair
            make_record(ts("2026-12-29T03:03:01+08:00"), "sess_dup", "dup1", "group/zp", "group/zp", 500, 0, 0, 50),
            make_record(ts("2026-12-29T03:03:06+08:00"), "sess_dup", "dup2", "group/zp", "group/zp", 500, 0, 0, 50),
            // Tier 5 static ep-* lookup (no usage.jsonl match)
            make_record(ts("2026-12-29T03:10:00+08:00"), "s_ep", "d_ep", "ark/ep-20261019140019-2knsg", "ark/ep-20261019140019-2knsg", 10000, 0, 0, 1000),
            // Tier 5 static auto/* lookup (no usage.jsonl match)
            make_record(ts("2026-12-29T03:11:00+08:00"), "s_auto", "d_auto", "auto/muse-glimmer-1.5-30b-nvfp4", "auto/muse-glimmer-1.5-30b-nvfp4", 10000, 0, 0, 1000),
            // Transparent auto-* wrapper matched in usage.jsonl
            make_record(ts("2026-12-29T03:04:01+08:00"), "s_auto_wrap", "d_aw", "auto/muse-glimmer-1.5-30b-nvfp4", "auto/muse-glimmer-1.5-30b-nvfp4", 10000, 0, 0, 1000),
        ];

        let mut cache = ScanCache::open_in_memory().unwrap();
        let pricing = make_pricing(&tmp);
        let mut enricher = MagpieEnricher::new(Some(cfg_dir), None);
        let (costs, active) = enricher.enrich_records(cache.conn_mut(), &pricing, &mut records);

        assert!(active);
        assert_eq!(records[0].model, "Smart & Fast · Gemini 4 Neon Fast");
        assert_eq!(records[1].model, "Smart & Fast · GPT-6.3 Astra");
        assert_eq!(records[2].model, "Smart & Fast · DeepSeek V4.1 Flash 1214");
        assert_eq!(records[3].model, "Smart & Fast · DeepSeek V4.1 Flash 1214");
        assert_eq!(records[4].model, "Smart & Fast · Gemini 4 Neon Fast");
        assert_eq!(records[5].model, "GPT-6 Astra");
        // GPT-6 Astra: 10k*10 + 1k*50 = 0.10 + 0.05 = 0.15
        assert!((costs[5].unwrap().cost_total - 0.15).abs() < 1e-6);
        assert_eq!(records[6].model, "Muse Glimmer 1.5");
        // Muse Glimmer 1.5: 10k*0.3 + 1k*1.2 = 0.003 + 0.0012 = 0.0042
        assert!((costs[6].unwrap().cost_total - 0.0042).abs() < 1e-6);
        assert_eq!(records[7].model, "Muse Glimmer 1.5");
        assert!((costs[7].unwrap().cost_total - 0.0042).abs() < 1e-6);
    }

    #[test]
    fn models_json_catalog_cached_in_sqlite() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("magpie");
        let cache_dir = tmp.path().join("magpie_cache");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(
            cache_dir.join("models.json"),
            r#"{
              "openai": {
                "models": {
                  "gpt-6.3-astra": {
                    "name": "GPT-6.3 Astra",
                    "cost": {
                      "input": 8, "output": 40, "cache_read": 0.4, "cache_write": 10,
                      "tiers": [{"input": 16, "output": 60, "cache_read": 0.8, "cache_write": 20, "tier": {"type": "context", "size": 272000}}]
                    }
                  }
                }
              },
              "custom": {
                "models": {
                  "mystery-model": {
                    "name": "Mystery Model",
                    "cost": {
                      "input": 1.0, "output": 2.0,
                      "context_over_200k": {"input": 2.0, "output": 4.0}
                    }
                  }
                }
              }
            }"#,
        )
        .unwrap();

        let mut cache = ScanCache::open_in_memory().unwrap();
        let mut e1 = MagpieEnricher::new(Some(cfg_dir.clone()), Some(cache_dir.clone()));
        e1.ensure_schema(cache.conn_mut()).unwrap();
        e1.ensure_catalog_loaded(cache.conn_mut()).unwrap();
        assert!(e1.catalog.contains_key("openai/gpt-6.3-astra"));
        assert_eq!(e1.catalog.get("gpt-6.3-astra").unwrap().1.tiers.len(), 1);
        assert_eq!(
            e1.catalog.get("mystery-model").unwrap().1.tiers[0].above,
            200_000
        );

        // Fresh enricher loads from SQLite using saved models_json_sig without needing to re-parse JSON.
        let mut e2 = MagpieEnricher::new(Some(cfg_dir), Some(cache_dir));
        e2.ensure_schema(cache.conn_mut()).unwrap();
        e2.ensure_catalog_loaded(cache.conn_mut()).unwrap();
        assert!(e2.catalog.contains_key("mystery-model"));
    }

    #[test]
    fn pricing_json_override_takes_precedence_over_magpie() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("magpie");
        write_sample_magpie_configs(&cfg_dir);
        std::fs::write(
            cfg_dir.join("usage.jsonl"),
            r#"{"t":"2026-12-29T04:00:00+08:00","ms":1000,"provider":"ark","model":"gemini-4-neon-fast","req":"group/zp","session":"s_ov","in":1000,"out":100,"cache_read":0,"cache_write":0}"#.to_string() + "\n",
        )
        .unwrap();

        let ov_path = tmp.path().join("pricing.json");
        std::fs::write(
            &ov_path,
            r#"{"group/zp": {"input": 99.0, "cache_read": 0.0, "cache_write": 0.0, "output": 99.0}}"#,
        )
        .unwrap();
        let pricing = PricingCatalog::load(ov_path, tmp.path().join("or.json"));
        let mut cache = ScanCache::open_in_memory().unwrap();
        let mut enricher = MagpieEnricher::new(Some(cfg_dir), None);
        let ts = DateTime::parse_from_rfc3339("2026-12-29T04:00:01+08:00")
            .unwrap()
            .timestamp();
        let mut records = vec![make_record(ts, "s_ov", "d_ov", "group/zp", "group/zp", 1000, 0, 0, 100)];
        let (costs, active) = enricher.enrich_records(cache.conn_mut(), &pricing, &mut records);
        assert!(!active);
        assert!(costs[0].is_none());
        assert_eq!(records[0].model, "group/zp");
    }

    #[test]
    fn absent_magpie_dir_is_noop() {
        let tmp = TempDir::new().unwrap();
        let mut cache = ScanCache::open_in_memory().unwrap();
        let pricing = make_pricing(&tmp);
        let mut enricher = MagpieEnricher::new(Some(tmp.path().join("does-not-exist")), None);
        let mut records = vec![make_record(1700000000, "s", "d", "group/zp", "group/zp", 10, 0, 0, 5)];
        let (costs, active) = enricher.enrich_records(cache.conn_mut(), &pricing, &mut records);
        assert!(!active);
        assert!(costs[0].is_none());
    }

    #[test]
    fn direct_magpie_provider_models_merge_without_usage_jsonl() {
        let tmp = TempDir::new().unwrap();
        let cfg_dir = tmp.path().join("magpie");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("providers.json"),
            r#"{
              "providers": [
                {"id": "super-relay"},
                {"id": "ark"},
                {"id": "ark-ml"},
                {"id": "n100"},
                {"id": "codex"},
                {"id": "workbuddy-ai"},
                {"id": "easycolab"}
              ],
              "deleted": [
                {"id": "myapi"}
              ],
              "groups": []
            }"#,
        )
        .unwrap();
        std::fs::write(
            cfg_dir.join("settings.json"),
            r#"{
              "modelPrices": {
                "super-relay/deepseek-v4.1-flash-1214": {"input": 0.15, "output": 0.6, "cache_read": 0.003, "cache_write": 0},
                "ark/gemini-4-neon-fast": {"input": 5.4, "output": 27.0, "cache_read": 0.27, "cache_write": 0},
                "ark/gemini-4-hydrogen": {"input": 1.5, "output": 7.5, "cache_read": 0.075, "cache_write": 0},
                "ark/gpt-6.1-sol": {"input": 2.0, "output": 10.0, "cache_read": 0.1, "cache_write": 2.5},
                "ark-ml/deepseek-v4.1-flash": {"input": 0.15, "output": 0.6, "cache_read": 0.003, "cache_write": 0}
              },
              "modelNames": {
                "super-relay/deepseek-v4.1-flash-1214": "DeepSeek V4.1 Flash 1214",
                "ark/gemini-4-neon-fast": "Gemini 4 Neon Fast",
                "ark/gemini-4-hydrogen": "Gemini 4 Hydrogen",
                "ark-ml/deepseek-v4.1-flash": "DeepSeek-V4.1-Flash",
                "easycolab/deepseek-v4.1-flash": "DeepSeek V4.1 Flash Uncensored"
              }
            }"#,
        )
        .unwrap();
        // Deliberately NO usage.jsonl!

        let mut records = vec![
            make_record(1700000000, "s1", "r1", "super-relay/deepseek-v4.1-flash-1214", "super-relay/deepseek-v4.1-flash-1214", 10000, 100000, 0, 1000),
            make_record(1700000001, "s1", "r2", "auto/gemini-4-neon-fast", "auto/gemini-4-neon-fast", 10000, 10000, 0, 1000),
            make_record(1700000002, "s1", "r3", "ark/gemini-4-hydrogen", "ark/gemini-4-hydrogen", 10000, 0, 0, 1000),
            make_record(1700000003, "s1", "r4", "n100/codex/gpt-6.1-sol", "n100/codex/gpt-6.1-sol", 10000, 0, 0, 1000),
            make_record(1700000004, "s1", "r5", "myapi/gpt-6.1-sol", "myapi/gpt-6.1-sol", 10000, 0, 0, 1000),
            make_record(1700000005, "s1", "r6", "openrouter/meta/muse-ember-1.1:free", "openrouter/meta/muse-ember-1.1:free", 10000, 0, 0, 1000),
            make_record(1700000006, "s1", "r7", "workbuddy-ai/deepseek-v4.1-flash", "workbuddy-ai/deepseek-v4.1-flash", 10000, 0, 0, 1000),
            // Antigravity effort-tagged display name with bare model_id MUST preserve its effort suffix!
            make_record(1700000007, "s1", "r8", "Gemini 4 Hydrogen (Medium)", "gemini-4-hydrogen", 10000, 0, 0, 1000),
        ];

        let mut cache = ScanCache::open_in_memory().unwrap();
        let pricing = make_pricing(&tmp);
        let mut enricher = MagpieEnricher::new(Some(cfg_dir), None);
        let (costs, active) = enricher.enrich_records(cache.conn_mut(), &pricing, &mut records);

        assert!(active);
        assert_eq!(records[0].model, "DeepSeek V4.1 Flash 1214");
        // Uses Magpie rate ($0.15/$0.60/$0.003), NOT builtin ($0.14/$0.28/$0.014)
        // 10k*0.15 + 100k*0.003 + 1k*0.6 = 0.0015 + 0.0003 + 0.0006 = 0.0024
        assert!((costs[0].unwrap().cost_total - 0.0024).abs() < 1e-6);

        assert_eq!(records[1].model, "Gemini 4 Neon Fast");
        // 10k*5.4 + 10k*0.27 + 1k*27.0 = 0.054 + 0.0027 + 0.027 = 0.0837
        assert!((costs[1].unwrap().cost_total - 0.0837).abs() < 1e-6);

        assert_eq!(records[2].model, "Gemini 4 Hydrogen (High)");
        assert!((costs[2].unwrap().cost_total - 0.0225).abs() < 1e-6);

        assert_eq!(records[3].model, "GPT-6.1 Sol");
        assert!((costs[3].unwrap().cost_total - 0.03).abs() < 1e-6);

        assert_eq!(records[4].model, "GPT-6.1 Sol");
        assert!((costs[4].unwrap().cost_total - 0.03).abs() < 1e-6);

        // :free stays untouched so builtin $0.00 applies
        assert_eq!(records[5].model, "openrouter/meta/muse-ember-1.1:free");
        assert!(costs[5].is_none());

        // Deterministic priority: ark-ml wins over easycolab
        assert_eq!(records[6].model, "DeepSeek-V4.1-Flash");

        // Effort-tagged Antigravity display name must NOT be collapsed by bare model_id
        assert_eq!(records[7].model, "Gemini 4 Hydrogen (Medium)");
        assert!(costs[7].is_none());
    }
}
