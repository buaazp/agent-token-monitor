use crate::adapters::antigravity::{extract_transcript_title_only, parse_transcript};
use crate::adapters::{discover_all, parse_file, stat_identity, stat_wal, DiscoveryConfig};
use crate::cache::ScanCache;
use crate::fx::{FxStatus, FxStore};
use crate::magpie::MagpieEnricher;
use crate::model::{
    CostBreakdown, FileDescriptor, MetaPayload, ModelRow, ParsedFile, PricingSyncResult,
    RecentCallRow, SessionMeta, SourceSummary, StatsPayload, SummaryPayload, ToolRow, TrendBucket,
    UsageRecord, WindowModelBreakdown, WindowRow, WindowTurnBreakdown,
};
use crate::pricing::{
    model_color, normalize_model_name, source_color, source_display_name, PricingCatalog,
    IMAGE_GEN_UNIT_COST,
};
use crate::protobuf::parse_antigravity_summaries_db;
use anyhow::Result;
use chrono::{Datelike, DateTime, Duration, FixedOffset, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::Instant;

#[derive(Default, Clone)]
struct SnapshotData {
    records: Vec<UsageRecord>,
    magpie_costs: Vec<Option<CostBreakdown>>,
    magpie_active: bool,
    session_meta: HashMap<(String, String), SessionMeta>,
    file_counts_by_source: HashMap<String, usize>,
    total_files: usize,
    reparsed: usize,
    scan_ms: f64,
}

pub struct TelemetryEngine {
    cfg: DiscoveryConfig,
    cache: Mutex<ScanCache>,
    pricing: RwLock<PricingCatalog>,
    fx: RwLock<FxStore>,
    magpie: Mutex<MagpieEnricher>,
    summary_cache: Mutex<HashMap<PathBuf, ((i64, u64, i64, u64), HashMap<String, SessionMeta>)>>,
    title_cache: Mutex<HashMap<PathBuf, ((i64, u64), String)>>,
    latest: RwLock<SnapshotData>,
}

impl TelemetryEngine {
    pub fn new(
        cfg: DiscoveryConfig,
        cache_db_path: Option<&Path>,
        pricing_override_path: PathBuf,
        openrouter_cache_path: PathBuf,
        fx_cache_path: PathBuf,
    ) -> Result<Self> {
        let cache = match cache_db_path {
            Some(p) => ScanCache::open(p)?,
            None => ScanCache::open_in_memory()?,
        };
        let pricing = PricingCatalog::load(pricing_override_path, openrouter_cache_path);
        let fx = FxStore::load(fx_cache_path);
        let magpie = MagpieEnricher::new(cfg.magpie_config_dir.clone(), cfg.magpie_cache_dir.clone());
        Ok(Self {
            cfg,
            cache: Mutex::new(cache),
            pricing: RwLock::new(pricing),
            fx: RwLock::new(fx),
            magpie: Mutex::new(magpie),
            summary_cache: Mutex::new(HashMap::new()),
            title_cache: Mutex::new(HashMap::new()),
            latest: RwLock::new(SnapshotData::default()),
        })
    }

    pub fn refresh_snapshot(&self) -> (usize, usize, f64) {
        let t0 = Instant::now();
        let disc = discover_all(&self.cfg);
        let total_files = disc.files.len();

        let mut file_counts_by_source: HashMap<String, usize> = HashMap::new();
        for f in &disc.files {
            *file_counts_by_source.entry(f.source.clone()).or_insert(0) += 1;
        }

        let active_keys: HashSet<String> = disc.files.iter().map(|f| f.path_key.clone()).collect();
        let mut cached_results: Vec<ParsedFile> = Vec::with_capacity(disc.files.len());
        let mut misses: Vec<(usize, FileDescriptor)> = Vec::new();

        {
            let cache_guard = self.cache.lock().unwrap();
            for (idx, desc) in disc.files.iter().enumerate() {
                if let Some(hit) = cache_guard.get_if_fresh(desc) {
                    cached_results.push(hit.clone());
                } else {
                    cached_results.push(ParsedFile::default());
                    misses.push((idx, desc.clone()));
                }
            }
        }

        let reparsed = misses.len();
        if !misses.is_empty() {
            let parsed_misses: Vec<(usize, FileDescriptor, ParsedFile)> = misses
                .into_par_iter()
                .map(|(idx, desc)| {
                    let parsed = parse_file(&desc);
                    (idx, desc, parsed)
                })
                .collect();

            let mut to_upsert = Vec::with_capacity(parsed_misses.len());
            for (idx, desc, parsed) in parsed_misses {
                cached_results[idx] = parsed.clone();
                to_upsert.push((desc, parsed));
            }
            let mut cache_guard = self.cache.lock().unwrap();
            let _ = cache_guard.upsert_batch(&to_upsert);
            let _ = cache_guard.prune_stale(&active_keys);
        } else {
            let mut cache_guard = self.cache.lock().unwrap();
            let _ = cache_guard.prune_stale(&active_keys);
        }

        let mut session_meta: HashMap<(String, String), SessionMeta> = HashMap::new();
        {
            let mut sum_guard = self.summary_cache.lock().unwrap();
            for (source, spath) in &disc.antigravity_summaries {
                let Some((_, _, mt, sz)) = stat_identity(spath) else {
                    continue;
                };
                let (wmt, wsz) = stat_wal(spath);
                let sig = (mt, sz, wmt, wsz);
                let meta_map = if let Some((prev_sig, map)) = sum_guard.get(spath) {
                    if *prev_sig == sig {
                        map.clone()
                    } else {
                        let m = parse_antigravity_summaries_db(spath);
                        sum_guard.insert(spath.clone(), (sig, m.clone()));
                        m
                    }
                } else {
                    let m = parse_antigravity_summaries_db(spath);
                    sum_guard.insert(spath.clone(), (sig, m.clone()));
                    m
                };
                for (cid, sm) in meta_map {
                    session_meta.insert((source.clone(), cid), sm);
                }
            }
        }

        // Check which Antigravity sessions produced DB records; fall back to transcript if DB was empty/corrupt.
        let mut ag_cids_with_records: HashSet<(String, String)> = HashSet::new();
        let mut all_raw_records: Vec<UsageRecord> = Vec::new();
        for pf in cached_results {
            for (sid, sm) in pf.session_meta {
                if !pf.records.is_empty() {
                    let src = pf.records[0].source.clone();
                    session_meta
                        .entry((src, sid))
                        .and_modify(|existing| {
                            if existing.title.is_empty() && !sm.title.is_empty() {
                                existing.title = sm.title.clone();
                            }
                            if existing.project.is_empty() && !sm.project.is_empty() {
                                existing.project = sm.project.clone();
                            }
                        })
                        .or_insert(sm);
                }
            }
            for r in pf.records {
                if r.source == "antigravity" || r.source == "antigravity-cli" {
                    ag_cids_with_records.insert((r.source.clone(), r.session_id.clone()));
                }
                all_raw_records.push(r);
            }
        }

        if !disc.antigravity_title_fallbacks.is_empty() {
            let mut tguard = self.title_cache.lock().unwrap();
            for (source, cid, tpath) in &disc.antigravity_title_fallbacks {
                if !ag_cids_with_records.contains(&(source.clone(), cid.clone())) {
                    let pf = parse_transcript(tpath, cid, source);
                    for (sid, sm) in pf.session_meta {
                        session_meta
                            .entry((source.clone(), sid))
                            .and_modify(|e| {
                                if e.title.is_empty() {
                                    e.title = sm.title.clone();
                                }
                            })
                            .or_insert(sm);
                    }
                    all_raw_records.extend(pf.records);
                    continue;
                }
                let need_title = session_meta
                    .get(&(source.clone(), cid.clone()))
                    .map(|m| m.title.is_empty())
                    .unwrap_or(true);
                if need_title {
                    let sig = stat_identity(tpath)
                        .map(|(_, _, mt, sz)| (mt, sz))
                        .unwrap_or((0, 0));
                    let title = if let Some((prev_sig, t)) = tguard.get(tpath) {
                        if *prev_sig == sig {
                            t.clone()
                        } else {
                            let t = extract_transcript_title_only(tpath, 30);
                            tguard.insert(tpath.clone(), (sig, t.clone()));
                            t
                        }
                    } else {
                        let t = extract_transcript_title_only(tpath, 30);
                        tguard.insert(tpath.clone(), (sig, t.clone()));
                        t
                    };
                    if !title.is_empty() {
                        session_meta
                            .entry((source.clone(), cid.clone()))
                            .and_modify(|m| {
                                if m.title.is_empty() {
                                    m.title = title.clone();
                                }
                            })
                            .or_insert(SessionMeta {
                                title,
                                ..Default::default()
                            });
                    }
                }
            }
        }

        // Global cross-file dedup (critical for Codex sessions + archived_sessions)
        let mut seen_dedup: HashSet<(String, String)> = HashSet::new();
        let mut deduped: Vec<UsageRecord> = Vec::with_capacity(all_raw_records.len());
        for r in all_raw_records {
            if !r.dedup_key.is_empty() && !seen_dedup.insert((r.source.clone(), r.dedup_key.clone())) {
                continue;
            }
            deduped.push(r);
        }

        // Enrich unrecognized models and Magpie routing groups with real underlying model & cost.
        // Never mutates ScanCache's stored ParsedFile entries.
        {
            let mut p = self.pricing.write().unwrap();
            p.reload_overrides_if_changed();
        }
        let (magpie_costs, magpie_active) = {
            let pricing = self.pricing.read().unwrap();
            let mut cache_guard = self.cache.lock().unwrap();
            let mut magpie = self.magpie.lock().unwrap();
            magpie.enrich_records(cache_guard.conn_mut(), &pricing, &mut deduped)
        };

        let scan_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
        let rec_len = deduped.len();

        let mut latest = self.latest.write().unwrap();
        *latest = SnapshotData {
            records: deduped,
            magpie_costs,
            magpie_active,
            session_meta,
            file_counts_by_source,
            total_files,
            reparsed,
            scan_ms,
        };

        (total_files, rec_len, scan_ms)
    }

    pub fn apply_openrouter_pricing(&self, json: &serde_json::Value) -> Result<PricingSyncResult> {
        let mut p = self.pricing.write().unwrap();
        p.apply_openrouter_json(json)
    }

    pub fn fx_status(&self) -> FxStatus {
        self.fx.read().unwrap().status()
    }

    pub fn apply_fx_rate(&self, source: String, rate: f64, date: String) -> Result<FxStatus> {
        let mut fx = self.fx.write().unwrap();
        fx.apply_live(source, rate, date)
    }

    pub fn record_fx_error(&self, err: &str) -> FxStatus {
        let mut fx = self.fx.write().unwrap();
        fx.record_error(err)
    }

    pub fn compute_payload(
        &self,
        preset: &str,
        source_filter: &str,
        custom_start: Option<&str>,
        custom_end: Option<&str>,
        tz_hours: Option<f64>,
        refresh: bool,
    ) -> StatsPayload {
        if refresh {
            self.refresh_snapshot();
        }
        {
            let mut p = self.pricing.write().unwrap();
            p.reload_overrides_if_changed();
        }

        let snap = self.latest.read().unwrap().clone();
        let pricing = self.pricing.read().unwrap();

        let offset_secs = match tz_hours {
            Some(h) if h.is_finite() => (h * 3600.0).round() as i32,
            _ => Local::now().offset().local_minus_utc(),
        };
        let tz = FixedOffset::east_opt(offset_secs).unwrap_or_else(|| FixedOffset::east_opt(0).unwrap());
        let now_dt = Utc::now().with_timezone(&tz);
        let now_ts = now_dt.timestamp();

        let (start_ts, end_ts, range_label, granularity) =
            resolve_time_bounds(preset, custom_start, custom_end, tz, now_dt);

        // Source breakdown across all sources within [start_ts, end_ts]
        let mut sources_summary: HashMap<String, SourceSummary> = HashMap::new();
        for (src, cnt) in &snap.file_counts_by_source {
            sources_summary.insert(
                src.clone(),
                SourceSummary {
                    source: src.clone(),
                    label: source_display_name(src).to_string(),
                    color: source_color(src).to_string(),
                    files_count: *cnt,
                    ..Default::default()
                },
            );
        }

        for (idx, r) in snap.records.iter().enumerate() {
            if r.ts < start_ts || r.ts > end_ts {
                continue;
            }
            let entry = sources_summary.entry(r.source.clone()).or_insert_with(|| SourceSummary {
                source: r.source.clone(),
                label: source_display_name(&r.source).to_string(),
                color: source_color(&r.source).to_string(),
                files_count: *snap.file_counts_by_source.get(&r.source).unwrap_or(&0),
                ..Default::default()
            });
            if r.img_count > 0 {
                entry.imgs += r.img_count as u64;
                let icost = r.img_count as f64 * IMAGE_GEN_UNIT_COST;
                entry.cost_usd += icost;
                entry.no_cache_usd += icost;
            } else {
                let mc = snap.magpie_costs.get(idx).copied().flatten();
                let cb = record_cost(r, mc, &pricing);
                entry.calls += 1;
                entry.tokens += r.total_tokens();
                entry.cost_usd += cb.cost_total;
                entry.no_cache_usd += cb.no_cache_total;
            }
        }
        for ss in sources_summary.values_mut() {
            ss.cost_usd = round2(ss.cost_usd);
            ss.no_cache_usd = round2(ss.no_cache_usd);
        }

        let allowed_sources: Option<HashSet<String>> = {
            let trimmed = source_filter.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
                None
            } else {
                let set: HashSet<String> = trimmed
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if set.is_empty() {
                    None
                } else {
                    Some(set)
                }
            }
        };

        let in_scope = |src: &str| match &allowed_sources {
            None => true,
            Some(set) => set.contains(src),
        };

        let mut active_convs_5m: HashSet<(&str, &str)> = HashSet::new();
        let mut recent_15m_tokens: u64 = 0;
        let mut recent_15m_cost: f64 = 0.0;
        let mut scoped_recs: Vec<(&UsageRecord, Option<CostBreakdown>)> = Vec::new();

        for (idx, r) in snap.records.iter().enumerate() {
            if !in_scope(&r.source) {
                continue;
            }
            let mc = snap.magpie_costs.get(idx).copied().flatten();
            if now_ts - r.ts <= 300 {
                active_convs_5m.insert((&r.source, &r.session_id));
            }
            if now_ts - r.ts <= 900 && r.img_count == 0 {
                recent_15m_tokens += r.total_tokens();
                recent_15m_cost += record_cost(r, mc, &pricing).cost_total;
            }
            if r.ts >= start_ts && r.ts <= end_ts {
                scoped_recs.push((r, mc));
            }
        }

        scoped_recs.sort_by_key(|(r, _)| (r.ts, r.turn_idx.unwrap_or(0)));

        let mut tot_calls = 0usize;
        let mut tot_imgs = 0u64;
        let mut tot_in = 0u64;
        let mut tot_cr = 0u64;
        let mut tot_cw = 0u64;
        let mut tot_out = 0u64;
        let mut tot_think = 0u64;
        let mut tot_c_in = 0.0f64;
        let mut tot_c_cr = 0.0f64;
        let mut tot_c_cw = 0.0f64;
        let mut tot_c_out = 0.0f64;
        let mut tot_nc = 0.0f64;
        let mut stream_out_tok = 0u64;
        let mut stream_sec_sum = 0.0f64;
        let mut latest_stream: Option<(i64, f64)> = None;

        struct ModelAcc<'a> {
            name: String,
            model_id: &'a str,
            calls: usize,
            convs: HashSet<(&'a str, &'a str)>,
            inp: u64,
            cr: u64,
            cw: u64,
            out: u64,
            think: u64,
            total: u64,
            c_in: f64,
            c_cr: f64,
            c_cw: f64,
            c_out: f64,
            nc: f64,
        }
        let mut by_model: HashMap<String, ModelAcc<'_>> = HashMap::new();

        struct ToolAcc<'a> {
            source: &'a str,
            calls: usize,
            convs: HashSet<&'a str>,
            inp: u64,
            cr: u64,
            cw: u64,
            out: u64,
            think: u64,
            total: u64,
            cost: f64,
            nc: f64,
        }
        let mut by_tool: HashMap<&str, ToolAcc<'_>> = HashMap::new();

        #[derive(Default)]
        struct WinModelAcc {
            calls: usize,
            inp: u64,
            cr: u64,
            cw: u64,
            out: u64,
            think: u64,
            total: u64,
            c_in: f64,
            c_cr: f64,
            c_cw: f64,
            c_out: f64,
            nc: f64,
            stream_sec: f64,
            valid_stream_out: u64,
            valid_stream_sec: f64,
        }

        impl WinModelAcc {
            fn add(&mut self, r: &UsageRecord, c_in: f64, c_cr: f64, c_cw: f64, c_out: f64, nc: f64) {
                self.calls += 1;
                self.inp += r.input_tokens;
                self.cr += r.cache_read_tokens;
                self.cw += r.cache_write_tokens;
                self.out += r.output_tokens;
                self.think += r.thinking_tokens;
                self.total += r.total_tokens();
                self.c_in += c_in;
                self.c_cr += c_cr;
                self.c_cw += c_cw;
                self.c_out += c_out;
                self.nc += nc;
                if r.stream_sec > 0.0 {
                    self.stream_sec += r.stream_sec;
                }
                if r.stream_sec >= 0.5 && r.output_tokens > 0 && (r.output_tokens as f64 / r.stream_sec) <= 1000.0 {
                    self.valid_stream_out += r.output_tokens;
                    self.valid_stream_sec += r.stream_sec;
                }
            }

            fn into_breakdown(self, model: String, idx: usize) -> WindowModelBreakdown {
                let in_all = self.inp + self.cr + self.cw;
                let cache_hit_rate = if in_all > 0 {
                    round1(self.cr as f64 / in_all as f64 * 100.0)
                } else {
                    0.0
                };
                let cost_usd = self.c_in + self.c_cr + self.c_cw + self.c_out;
                let avg_tps = if self.valid_stream_sec > 0.0 {
                    Some(round1(self.valid_stream_out as f64 / self.valid_stream_sec))
                } else {
                    None
                };
                let color = model_color(&model, idx).to_string();
                WindowModelBreakdown {
                    model,
                    calls: self.calls,
                    input: self.inp,
                    cache_read: self.cr,
                    cache_write: self.cw,
                    out: self.out,
                    think: self.think,
                    total: self.total,
                    cache_hit_rate,
                    cost_usd: round4(cost_usd),
                    cost_in: round4(self.c_in),
                    cost_cache_read: round4(self.c_cr),
                    cost_cache_write: round4(self.c_cw),
                    cost_out: round4(self.c_out),
                    no_cache_usd: round4(self.nc),
                    stream_sec: round1(self.stream_sec),
                    avg_tps,
                    color,
                }
            }
        }

        #[derive(Default)]
        struct WinTurnAcc {
            stats: WinModelAcc,
            model_order: Vec<String>,
            model_map: HashMap<String, WinModelAcc>,
        }

        struct WinAcc<'a> {
            id: String,
            source: &'a str,
            title: String,
            calls: usize,
            imgs: u64,
            inp: u64,
            cr: u64,
            cw: u64,
            out: u64,
            think: u64,
            total: u64,
            cost: f64,
            c_in: f64,
            c_cr: f64,
            c_cw: f64,
            c_out: f64,
            nc: f64,
            stream_sec: f64,
            valid_stream_out: u64,
            valid_stream_sec: f64,
            model_order: Vec<String>,
            model_map: HashMap<String, WinModelAcc>,
            turn_map: BTreeMap<i64, WinTurnAcc>,
            last_ts: i64,
        }
        let mut by_root: HashMap<(&str, String), WinAcc<'_>> = HashMap::new();

        let scoped_refs: Vec<&UsageRecord> = scoped_recs.iter().map(|&(r, _)| r).collect();
        let mut buckets: BTreeMap<String, TrendBucket> = prebuild_trend_buckets(
            &granularity,
            start_ts,
            end_ts,
            &scoped_refs,
            tz,
        );

        let mut subagent_sessions: HashSet<(&str, &str)> = HashSet::new();

        for &(r, mc) in &scoped_recs {
            let meta_opt = snap.session_meta.get(&(r.source.clone(), r.session_id.clone()));
            let pid = meta_opt.map(|m| m.parent_id.as_str()).unwrap_or("");
            if !pid.is_empty() {
                subagent_sessions.insert((&r.source, &r.session_id));
            }
            let rid = if !pid.is_empty() {
                pid.to_string()
            } else {
                r.session_id.clone()
            };
            let rtitle = snap
                .session_meta
                .get(&(r.source.clone(), rid.clone()))
                .map(|m| m.title.clone())
                .filter(|t| !t.is_empty())
                .or_else(|| meta_opt.map(|m| m.title.clone()).filter(|t| !t.is_empty()))
                .unwrap_or_else(|| short_session_fallback(&rid));

            let win = by_root
                .entry((&r.source, rid.clone()))
                .or_insert_with(|| WinAcc {
                    id: rid,
                    source: &r.source,
                    title: rtitle,
                    calls: 0,
                    imgs: 0,
                    inp: 0,
                    cr: 0,
                    cw: 0,
                    out: 0,
                    think: 0,
                    total: 0,
                    cost: 0.0,
                    c_in: 0.0,
                    c_cr: 0.0,
                    c_cw: 0.0,
                    c_out: 0.0,
                    nc: 0.0,
                    stream_sec: 0.0,
                    valid_stream_out: 0,
                    valid_stream_sec: 0.0,
                    model_order: Vec::new(),
                    model_map: HashMap::new(),
                    turn_map: BTreeMap::new(),
                    last_ts: 0,
                });
            if r.ts > win.last_ts {
                win.last_ts = r.ts;
            }

            let bkey = bucket_key_for_ts(&granularity, r.ts, tz);
            let bucket = buckets.entry(bkey.clone()).or_insert_with(|| TrendBucket {
                key: bkey,
                label: bucket_label_for_ts(&granularity, r.ts, tz),
                calls: 0,
                imgs: 0,
                input: 0,
                cache_read: 0,
                cache_write: 0,
                out: 0,
                total: 0,
                cost_usd: 0.0,
                no_cache_usd: 0.0,
            });

            if r.img_count > 0 {
                let n = r.img_count as u64;
                let icost = n as f64 * IMAGE_GEN_UNIT_COST;
                tot_imgs += n;
                win.imgs += n;
                win.cost += icost;
                win.nc += icost;
                bucket.imgs += n;
                bucket.cost_usd += icost;
                bucket.no_cache_usd += icost;
                continue;
            }

            let cb = record_cost(r, mc, &pricing);
            let c_in = cb.cost_in;
            let c_cr = cb.cost_cache_read;
            let c_cw = cb.cost_cache_write;
            let c_out = cb.cost_out;
            let c_tot = cb.cost_total;
            let nc_tot = cb.no_cache_total;
            let r_tot = r.total_tokens();

            tot_calls += 1;
            tot_in += r.input_tokens;
            tot_cr += r.cache_read_tokens;
            tot_cw += r.cache_write_tokens;
            tot_out += r.output_tokens;
            tot_think += r.thinking_tokens;
            tot_c_in += c_in;
            tot_c_cr += c_cr;
            tot_c_cw += c_cw;
            tot_c_out += c_out;
            tot_nc += nc_tot;

            if r.stream_sec >= 0.5 && r.output_tokens > 0 {
                let tps = r.output_tokens as f64 / r.stream_sec;
                if tps <= 1000.0 {
                    stream_out_tok += r.output_tokens;
                    stream_sec_sum += r.stream_sec;
                    if latest_stream.map_or(true, |(prev_ts, _)| r.ts >= prev_ts) {
                        latest_stream = Some((r.ts, tps));
                    }
                }
            }

            let agg_model = base_model_name(&r.model);
            let agg_model_id = base_model_id(&r.model_id);
            let macc = by_model.entry(agg_model.clone()).or_insert_with(|| ModelAcc {
                name: agg_model,
                model_id: agg_model_id,
                calls: 0,
                convs: HashSet::new(),
                inp: 0,
                cr: 0,
                cw: 0,
                out: 0,
                think: 0,
                total: 0,
                c_in: 0.0,
                c_cr: 0.0,
                c_cw: 0.0,
                c_out: 0.0,
                nc: 0.0,
            });
            macc.calls += 1;
            macc.convs.insert((&r.source, &r.session_id));
            macc.inp += r.input_tokens;
            macc.cr += r.cache_read_tokens;
            macc.cw += r.cache_write_tokens;
            macc.out += r.output_tokens;
            macc.think += r.thinking_tokens;
            macc.total += r_tot;
            macc.c_in += c_in;
            macc.c_cr += c_cr;
            macc.c_cw += c_cw;
            macc.c_out += c_out;
            macc.nc += nc_tot;

            let tacc = by_tool.entry(&r.source).or_insert_with(|| ToolAcc {
                source: &r.source,
                calls: 0,
                convs: HashSet::new(),
                inp: 0,
                cr: 0,
                cw: 0,
                out: 0,
                think: 0,
                total: 0,
                cost: 0.0,
                nc: 0.0,
            });
            tacc.calls += 1;
            tacc.convs.insert(&r.session_id);
            tacc.inp += r.input_tokens;
            tacc.cr += r.cache_read_tokens;
            tacc.cw += r.cache_write_tokens;
            tacc.out += r.output_tokens;
            tacc.think += r.thinking_tokens;
            tacc.total += r_tot;
            tacc.cost += c_tot;
            tacc.nc += nc_tot;

            win.calls += 1;
            win.inp += r.input_tokens;
            win.cr += r.cache_read_tokens;
            win.cw += r.cache_write_tokens;
            win.out += r.output_tokens;
            win.think += r.thinking_tokens;
            win.total += r_tot;
            win.cost += c_tot;
            win.c_in += c_in;
            win.c_cr += c_cr;
            win.c_cw += c_cw;
            win.c_out += c_out;
            win.nc += nc_tot;
            if r.stream_sec > 0.0 {
                win.stream_sec += r.stream_sec;
            }
            if r.stream_sec >= 0.5 && r.output_tokens > 0 && (r.output_tokens as f64 / r.stream_sec) <= 1000.0 {
                win.valid_stream_out += r.output_tokens;
                win.valid_stream_sec += r.stream_sec;
            }
            if !win.model_map.contains_key(&r.model) {
                win.model_order.push(r.model.clone());
            }
            win.model_map
                .entry(r.model.clone())
                .or_default()
                .add(r, c_in, c_cr, c_cw, c_out, nc_tot);

            if r.session_id == win.id {
                if let Some(turn_idx) = r.turn_idx {
                    let tacc = win.turn_map.entry(turn_idx).or_default();
                    tacc.stats.add(r, c_in, c_cr, c_cw, c_out, nc_tot);
                    if !tacc.model_map.contains_key(&r.model) {
                        tacc.model_order.push(r.model.clone());
                    }
                    tacc.model_map
                        .entry(r.model.clone())
                        .or_default()
                        .add(r, c_in, c_cr, c_cw, c_out, nc_tot);
                }
            }

            bucket.calls += 1;
            bucket.input += r.input_tokens;
            bucket.cache_read += r.cache_read_tokens;
            bucket.cache_write += r.cache_write_tokens;
            bucket.out += r.output_tokens;
            bucket.total += r_tot;
            bucket.cost_usd += c_tot;
            bucket.no_cache_usd += nc_tot;
        }

        let mut model_accs: Vec<ModelAcc<'_>> = by_model.into_values().collect();
        model_accs.sort_by(|a, b| b.total.cmp(&a.total));
        let models: Vec<ModelRow> = model_accs
            .into_iter()
            .enumerate()
            .map(|(idx, m)| {
                let c_tot = m.c_in + m.c_cr + m.c_cw + m.c_out;
                let color = model_color(&m.name, idx).to_string();
                ModelRow {
                    name: m.name,
                    model_id: m.model_id.to_string(),
                    calls: m.calls,
                    conv_count: m.convs.len(),
                    input: m.inp,
                    cache_read: m.cr,
                    cache_write: m.cw,
                    out: m.out,
                    think: m.think,
                    total: m.total,
                    cost_usd: round4(c_tot),
                    cost_in: round4(m.c_in),
                    cost_cache_read: round4(m.c_cr),
                    cost_cache_write: round4(m.c_cw),
                    cost_out: round4(m.c_out),
                    no_cache_usd: round4(m.nc),
                    color,
                }
            })
            .collect();

        let mut tool_accs: Vec<ToolAcc<'_>> = by_tool.into_values().collect();
        tool_accs.sort_by(|a, b| b.total.cmp(&a.total));
        let tools: Vec<ToolRow> = tool_accs
            .into_iter()
            .map(|t| {
                let in_all = t.inp + t.cr + t.cw;
                let hit = if in_all > 0 {
                    round1(t.cr as f64 / in_all as f64 * 100.0)
                } else {
                    0.0
                };
                ToolRow {
                    source: t.source.to_string(),
                    label: source_display_name(t.source).to_string(),
                    calls: t.calls,
                    conv_count: t.convs.len(),
                    input: t.inp,
                    cache_read: t.cr,
                    cache_write: t.cw,
                    out: t.out,
                    think: t.think,
                    total: t.total,
                    cost_usd: round2(t.cost),
                    no_cache_usd: round2(t.nc),
                    cache_hit_rate: hit,
                    color: source_color(t.source).to_string(),
                }
            })
            .collect();

        let trend: Vec<TrendBucket> = buckets
            .into_values()
            .map(|mut b| {
                b.cost_usd = round2(b.cost_usd);
                b.no_cache_usd = round2(b.no_cache_usd);
                b
            })
            .collect();

        let mut win_accs: Vec<WinAcc<'_>> = by_root
            .into_values()
            .filter(|w| w.total > 0 || w.imgs > 0)
            .collect();
        let root_windows_count = win_accs.len();
        win_accs.sort_by(|a, b| b.total.cmp(&a.total));
        let windows: Vec<WindowRow> = win_accs
            .into_iter()
            .take(100)
            .map(|mut w| {
                let models = std::mem::take(&mut w.model_order);
                let model_flow = format_model_flow(&models);
                let model_breakdown: Vec<WindowModelBreakdown> = models
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, m)| w.model_map.remove(m).map(|acc| acc.into_breakdown(m.clone(), idx)))
                    .collect();

                let turns_count = w.turn_map.len();
                let all_turns: Vec<WindowTurnBreakdown> = w
                    .turn_map
                    .into_iter()
                    .rev()
                    .map(|(turn_idx, mut t)| {
                        let t_flow = format_model_flow(&t.model_order);
                        let multi_model = t.model_order.len() > 1;
                        let t_models: Vec<WindowModelBreakdown> = t
                            .model_order
                            .into_iter()
                            .enumerate()
                            .filter_map(|(idx, m)| t.model_map.remove(&m).map(|acc| acc.into_breakdown(m, idx)))
                            .collect();
                        let in_all = t.stats.inp + t.stats.cr + t.stats.cw;
                        let cache_hit_rate = if in_all > 0 {
                            round1(t.stats.cr as f64 / in_all as f64 * 100.0)
                        } else {
                            0.0
                        };
                        let t_cost = t.stats.c_in + t.stats.c_cr + t.stats.c_cw + t.stats.c_out;
                        let t_avg_tps = if t.stats.valid_stream_sec > 0.0 {
                            Some(round1(t.stats.valid_stream_out as f64 / t.stats.valid_stream_sec))
                        } else {
                            None
                        };
                        WindowTurnBreakdown {
                            turn_idx,
                            model_flow: t_flow,
                            multi_model,
                            calls: t.stats.calls,
                            input: t.stats.inp,
                            cache_read: t.stats.cr,
                            cache_write: t.stats.cw,
                            out: t.stats.out,
                            think: t.stats.think,
                            total: t.stats.total,
                            cache_hit_rate,
                            cost_usd: round4(t_cost),
                            cost_in: round4(t.stats.c_in),
                            cost_cache_read: round4(t.stats.c_cr),
                            cost_cache_write: round4(t.stats.c_cw),
                            cost_out: round4(t.stats.c_out),
                            no_cache_usd: round4(t.stats.nc),
                            saved_usd: round4((t.stats.nc - t_cost).max(0.0)),
                            stream_sec: round1(t.stats.stream_sec),
                            avg_tps: t_avg_tps,
                            models: t_models,
                        }
                    })
                    .collect();

                let turns: Vec<WindowTurnBreakdown> = if all_turns.len() <= 15 {
                    all_turns
                } else {
                    // Preserve multi-model turns up to 15, filling remaining slots with latest turns.
                    let mut picked: Vec<WindowTurnBreakdown> = Vec::with_capacity(15);
                    let mut multi_indices: HashSet<i64> = HashSet::new();
                    for t in &all_turns {
                        if t.multi_model && picked.len() < 15 {
                            multi_indices.insert(t.turn_idx);
                        }
                    }
                    for t in all_turns {
                        if multi_indices.contains(&t.turn_idx) || picked.len() < 15 {
                            if picked.len() < 15 {
                                picked.push(t);
                            }
                        }
                    }
                    picked
                };

                let avg_tps = if w.valid_stream_sec > 0.0 {
                    Some(round1(w.valid_stream_out as f64 / w.valid_stream_sec))
                } else {
                    None
                };
                let last_time = if w.last_ts > 0 {
                    tz.timestamp_opt(w.last_ts, 0)
                        .single()
                        .map(|dt| dt.format("%m-%d %H:%M:%S").to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                WindowRow {
                    id: w.id,
                    source: w.source.to_string(),
                    source_label: source_display_name(w.source).to_string(),
                    source_color: source_color(w.source).to_string(),
                    title: w.title,
                    calls: w.calls,
                    imgs: w.imgs,
                    input: w.inp,
                    cache_read: w.cr,
                    cache_write: w.cw,
                    out: w.out,
                    think: w.think,
                    total: w.total,
                    cost_usd: round2(w.cost),
                    cost_in: round4(w.c_in),
                    cost_cache_read: round4(w.c_cr),
                    cost_cache_write: round4(w.c_cw),
                    cost_out: round4(w.c_out),
                    no_cache_usd: round2(w.nc),
                    stream_sec: round1(w.stream_sec),
                    avg_tps,
                    models,
                    model_flow,
                    model_breakdown,
                    turns_count,
                    turns,
                    last_time,
                    color: source_color(w.source).to_string(),
                }
            })
            .collect();

        let mut llm_recs: Vec<(&UsageRecord, Option<CostBreakdown>)> = scoped_recs
            .iter()
            .copied()
            .filter(|(r, _)| r.img_count == 0)
            .collect();
        llm_recs.sort_by(|a, b| b.0.ts.cmp(&a.0.ts));
        let recent_calls: Vec<RecentCallRow> = llm_recs
            .into_iter()
            .take(50)
            .map(|(r, mc)| {
                let meta_opt = snap.session_meta.get(&(r.source.clone(), r.session_id.clone()));
                let pid = meta_opt.map(|m| m.parent_id.as_str()).unwrap_or("");
                let rid = if !pid.is_empty() { pid } else { &r.session_id };
                let mut rtitle = snap
                    .session_meta
                    .get(&(r.source.clone(), rid.to_string()))
                    .map(|m| m.title.clone())
                    .filter(|t| !t.is_empty())
                    .or_else(|| meta_opt.map(|m| m.title.clone()).filter(|t| !t.is_empty()))
                    .unwrap_or_else(|| short_session_fallback(&r.session_id));
                if !pid.is_empty() {
                    if let Some(aname) = meta_opt.map(|m| m.agent_name.as_str()).filter(|s| !s.is_empty()) {
                        rtitle = format!("{rtitle} [{aname}]");
                    }
                }
                let cb = record_cost(r, mc, &pricing);
                let (c, nc) = (cb.cost_total, cb.no_cache_total);
                let dt = tz.timestamp_opt(r.ts, 0).single();
                RecentCallRow {
                    ts: r.ts,
                    source: r.source.clone(),
                    source_label: source_display_name(&r.source).to_string(),
                    source_color: source_color(&r.source).to_string(),
                    time_str: dt.map(|d| d.format("%H:%M:%S").to_string()).unwrap_or_default(),
                    date_str: dt.map(|d| d.format("%m-%d %H:%M:%S").to_string()).unwrap_or_default(),
                    window: rtitle,
                    model: r.model.clone(),
                    input: r.input_tokens,
                    cache_read: r.cache_read_tokens,
                    cache_write: r.cache_write_tokens,
                    out: r.output_tokens,
                    think: r.thinking_tokens,
                    total: r.total_tokens(),
                    cost_usd: round4(c),
                    no_cache_usd: round4(nc),
                    color: model_color(&r.model, 0).to_string(),
                }
            })
            .collect();

        let tot_in_all = tot_in + tot_cr + tot_cw;
        let cache_hit_rate = if tot_in_all > 0 {
            round1(tot_cr as f64 / tot_in_all as f64 * 100.0)
        } else {
            0.0
        };
        let cost_llm = tot_c_in + tot_c_cr + tot_c_cw + tot_c_out;
        let img_cost = tot_imgs as f64 * IMAGE_GEN_UNIT_COST;
        let grand_total = tot_in + tot_cr + tot_cw + tot_out;

        let start_str = if start_ts > 0 {
            tz.timestamp_opt(start_ts, 0)
                .single()
                .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "-".into())
        } else if let Some(min_ts) = scoped_recs.iter().map(|(r, _)| r.ts).min() {
            tz.timestamp_opt(min_ts, 0)
                .single()
                .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "-".into())
        } else {
            "-".into()
        };

        let files_count = match &allowed_sources {
            None => snap.total_files,
            Some(set) => set
                .iter()
                .map(|s| *snap.file_counts_by_source.get(s).unwrap_or(&0))
                .sum(),
        };

        StatsPayload {
            meta: MetaPayload {
                preset: preset.to_string(),
                source: if source_filter.trim().is_empty() {
                    "all".into()
                } else {
                    source_filter.to_string()
                },
                range_label,
                granularity,
                start_str,
                end_str: now_dt.format("%Y-%m-%d %H:%M:%S").to_string(),
                server_time: now_dt.format("%H:%M:%S").to_string(),
                files_count,
                reparsed: snap.reparsed,
                scan_ms: snap.scan_ms,
                active_convs_5m: active_convs_5m.len(),
                pricing_source: {
                    let mut ps = pricing.source_label();
                    if snap.magpie_active {
                        ps.push_str(" + magpie");
                    }
                    ps
                },
                pricing_synced_at: pricing.openrouter_synced_at.clone(),
                sources: sources_summary,
            },
            summary: SummaryPayload {
                calls: tot_calls,
                imgs: tot_imgs,
                img_cost: round2(img_cost),
                input: tot_in,
                cache_read: tot_cr,
                cache_write: tot_cw,
                out: tot_out,
                think: tot_think,
                grand_total,
                cache_hit_rate,
                cost_in: round2(tot_c_in),
                cost_cache_read: round2(tot_c_cr),
                cost_cache_write: round2(tot_c_cw),
                cost_out: round2(tot_c_out),
                cost_llm: round2(cost_llm),
                cost_total: round2(cost_llm + img_cost),
                no_cache_llm: round2(tot_nc),
                no_cache_total: round2(tot_nc + img_cost),
                saved_by_cache: round2(tot_nc - cost_llm),
                burn_tok_per_min: recent_15m_tokens / 15,
                burn_usd_per_hr: round2(recent_15m_cost * 4.0),
                avg_tps: if stream_sec_sum > 0.0 {
                    Some(round1(stream_out_tok as f64 / stream_sec_sum))
                } else {
                    None
                },
                latest_tps: latest_stream.map(|(_, tps)| round1(tps)),
                root_windows_count,
                subagents_count: subagent_sessions.len(),
                active_agents_count: tools.len(),
            },
            models,
            tools,
            trend,
            windows,
            recent_calls,
        }
    }
}

fn format_model_flow(models: &[String]) -> String {
    match models.len() {
        0 => String::new(),
        1 => models[0].clone(),
        n => {
            let first = models[0].as_str();
            let mut last = models[n - 1].as_str();
            let stripped_buf: String;
            if first.to_ascii_lowercase().starts_with("orchestrator") {
                if let Some(prefix) = last.strip_suffix("(Orchestrator)") {
                    stripped_buf = prefix.trim().to_string();
                    last = stripped_buf.as_str();
                }
            }
            let extra = if n > 2 {
                format!(" (+{})", n - 2)
            } else {
                String::new()
            };
            if !last.is_empty() && last != first {
                format!("{first} → {last}{extra}")
            } else {
                format!("{first}{extra}")
            }
        }
    }
}

fn base_model_name(model: &str) -> String {
    let sub = model.rsplit_once(" · ").map(|(_, s)| s).unwrap_or(model);
    normalize_model_name(sub, 0, sub)
}

fn base_model_id(model_id: &str) -> &str {
    model_id.rsplit_once("::").map(|(_, s)| s).unwrap_or(model_id)
}

fn record_cost(
    r: &UsageRecord,
    magpie_cost: Option<CostBreakdown>,
    pricing: &PricingCatalog,
) -> CostBreakdown {
    if let Some(mc) = magpie_cost {
        return mc;
    }
    let rate = pricing.resolve(&r.model, &r.model_id);
    let cost_in = r.input_tokens as f64 / 1e6 * rate.input;
    let cost_cache_read = r.cache_read_tokens as f64 / 1e6 * rate.cache_read;
    let cost_cache_write = r.cache_write_tokens as f64 / 1e6 * rate.cache_write;
    let cost_out = r.output_tokens as f64 / 1e6 * rate.output;
    let cost_total = cost_in + cost_cache_read + cost_cache_write + cost_out;
    let no_cache_total =
        (r.input_tokens + r.cache_read_tokens + r.cache_write_tokens) as f64 / 1e6 * rate.input
            + cost_out;
    CostBreakdown {
        cost_in,
        cost_cache_read,
        cost_cache_write,
        cost_out,
        cost_total,
        no_cache_total,
    }
}

#[inline]
fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
#[inline]
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
#[inline]
fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

fn resolve_time_bounds(
    preset: &str,
    custom_start: Option<&str>,
    custom_end: Option<&str>,
    tz: FixedOffset,
    now_dt: DateTime<FixedOffset>,
) -> (i64, i64, String, String) {
    let now_ts = now_dt.timestamp();
    match preset {
        "last_7d" => (
            now_ts - 7 * 86400,
            now_ts,
            "最近 7 天".into(),
            "daily".into(),
        ),
        "since_monday" | "since_reset" => {
            let days = now_dt.weekday().num_days_from_monday() as i64;
            let mon = (now_dt.date_naive() - Duration::days(days))
                .and_hms_opt(0, 0, 0)
                .unwrap();
            let mon_dt = tz.from_local_datetime(&mon).single().unwrap_or(now_dt);
            (
                mon_dt.timestamp(),
                now_ts,
                format!("自然周 ({} 00:00 起)", mon_dt.format("%m-%d")),
                "daily".into(),
            )
        }
        "today" => {
            let day = now_dt.date_naive().and_hms_opt(0, 0, 0).unwrap();
            let day_dt = tz.from_local_datetime(&day).single().unwrap_or(now_dt);
            (
                day_dt.timestamp(),
                now_ts,
                format!("今日 ({} 00:00 起)", day_dt.format("%m-%d")),
                "hourly".into(),
            )
        }
        "last_24h" => (
            now_ts - 86400,
            now_ts,
            "最近 24 小时".into(),
            "hourly".into(),
        ),
        "last_5h" => (
            now_ts - 5 * 3600,
            now_ts,
            "最近 5 小时滚动窗口".into(),
            "hourly_15m".into(),
        ),
        "last_1h" => (
            now_ts - 3600,
            now_ts,
            "最近 1 小时".into(),
            "minute_5m".into(),
        ),
        "custom" => {
            if let Some(cs) = custom_start.filter(|s| !s.trim().is_empty()) {
                if let Some(sdt) = parse_custom_dt(cs, tz) {
                    let edt = custom_end
                        .filter(|s| !s.trim().is_empty())
                        .and_then(|s| parse_custom_dt(s, tz))
                        .unwrap_or(now_dt);
                    let span = edt.timestamp() - sdt.timestamp();
                    let gran = if span > 36 * 3600 {
                        "daily"
                    } else if span > 6 * 3600 {
                        "hourly"
                    } else {
                        "hourly_15m"
                    };
                    return (
                        sdt.timestamp(),
                        edt.timestamp(),
                        format!("{} ~ {}", sdt.format("%m-%d %H:%M"), edt.format("%m-%d %H:%M")),
                        gran.into(),
                    );
                }
            }
            (0, now_ts, "全部历史记录".into(), "daily".into())
        }
        _ => (0, now_ts, "全部历史记录".into(), "daily".into()),
    }
}

fn parse_custom_dt(s: &str, tz: FixedOffset) -> Option<DateTime<FixedOffset>> {
    let s = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&tz));
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M:%S", "%Y-%m-%d"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt) {
            return tz.from_local_datetime(&ndt).single();
        }
        if fmt == "%Y-%m-%d" {
            if let Ok(nd) = NaiveDate::parse_from_str(s, fmt) {
                if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
                    return tz.from_local_datetime(&ndt).single();
                }
            }
        }
    }
    None
}

fn prebuild_trend_buckets(
    granularity: &str,
    start_ts: i64,
    end_ts: i64,
    recs: &[&UsageRecord],
    tz: FixedOffset,
) -> BTreeMap<String, TrendBucket> {
    let mut map = BTreeMap::new();
    match granularity {
        "daily" => {
            if let Some(min_r) = recs.iter().map(|r| r.ts).min() {
                let s = start_ts.max(min_r);
                if let (Some(sdt), Some(edt)) =
                    (tz.timestamp_opt(s, 0).single(), tz.timestamp_opt(end_ts, 0).single())
                {
                    let mut cur = sdt.date_naive();
                    let end_d = edt.date_naive();
                    while cur <= end_d {
                        let key = cur.format("%Y-%m-%d").to_string();
                        map.insert(
                            key.clone(),
                            empty_bucket(key, cur.format("%m/%d").to_string()),
                        );
                        cur = cur + Duration::days(1);
                    }
                }
            }
        }
        "hourly" => {
            if let (Some(sdt), Some(edt)) = (
                tz.timestamp_opt(start_ts, 0).single(),
                tz.timestamp_opt(end_ts, 0).single(),
            ) {
                let mut cur = sdt
                    .date_naive()
                    .and_hms_opt(sdt.format("%H").to_string().parse().unwrap_or(0), 0, 0)
                    .and_then(|n| tz.from_local_datetime(&n).single())
                    .unwrap_or(sdt);
                while cur <= edt {
                    let key = cur.format("%Y-%m-%d %H:00").to_string();
                    map.insert(
                        key.clone(),
                        empty_bucket(key, cur.format("%H:00").to_string()),
                    );
                    cur = cur + Duration::hours(1);
                }
            }
        }
        "hourly_15m" | "minute_5m" => {
            let step = if granularity == "hourly_15m" { 900 } else { 300 };
            let mut cur = (start_ts / step) * step;
            while cur <= end_ts {
                if let Some(dt) = tz.timestamp_opt(cur, 0).single() {
                    let key = cur.to_string();
                    map.insert(
                        key.clone(),
                        empty_bucket(key, dt.format("%H:%M").to_string()),
                    );
                }
                cur += step;
            }
        }
        _ => {}
    }
    map
}

fn empty_bucket(key: String, label: String) -> TrendBucket {
    TrendBucket {
        key,
        label,
        calls: 0,
        imgs: 0,
        input: 0,
        cache_read: 0,
        cache_write: 0,
        out: 0,
        total: 0,
        cost_usd: 0.0,
        no_cache_usd: 0.0,
    }
}

fn bucket_key_for_ts(granularity: &str, ts: i64, tz: FixedOffset) -> String {
    match granularity {
        "daily" => tz
            .timestamp_opt(ts, 0)
            .single()
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default(),
        "hourly" => tz
            .timestamp_opt(ts, 0)
            .single()
            .map(|d| d.format("%Y-%m-%d %H:00").to_string())
            .unwrap_or_default(),
        "hourly_15m" => ((ts / 900) * 900).to_string(),
        _ => ((ts / 300) * 300).to_string(),
    }
}

fn bucket_label_for_ts(granularity: &str, ts: i64, tz: FixedOffset) -> String {
    tz.timestamp_opt(ts, 0)
        .single()
        .map(|d| {
            if granularity == "daily" {
                d.format("%m/%d").to_string()
            } else {
                d.format("%H:%M").to_string()
            }
        })
        .unwrap_or_default()
}

pub fn build_csv(payload: &StatsPayload) -> Vec<u8> {
    let mut out = String::from("\u{FEFF}");
    out.push_str(&format!(
        "统计区间,{} ~ {}\n",
        csv_escape(&payload.meta.start_str),
        csv_escape(&payload.meta.end_str)
    ));
    out.push_str(&format!("数据来源,{}\n\n", csv_escape(&payload.meta.source)));

    out.push_str("Agent 工具,调用次数,会话数,未缓存输入,缓存读取,缓存写入,输出,总Token,API价值($),无缓存等效($)\n");
    for t in &payload.tools {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{}\n",
            csv_escape(&t.label),
            t.calls,
            t.conv_count,
            t.input,
            t.cache_read,
            t.cache_write,
            t.out,
            t.total,
            t.cost_usd,
            t.no_cache_usd
        ));
    }
    out.push('\n');

    out.push_str("模型名称,调用次数,未缓存输入,缓存读取,缓存写入,总输出,思考Token,总计Token,API价值($),无缓存等效($)\n");
    for m in &payload.models {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{}\n",
            csv_escape(&m.name),
            m.calls,
            m.input,
            m.cache_read,
            m.cache_write,
            m.out,
            m.think,
            m.total,
            m.cost_usd,
            m.no_cache_usd
        ));
    }
    let s = &payload.summary;
    out.push_str(&format!(
        "合计,{},{},{},{},{},{},{},{},{}\n\n",
        s.calls + s.imgs as usize,
        s.input,
        s.cache_read,
        s.cache_write,
        s.out,
        s.think,
        s.grand_total,
        s.cost_total,
        s.no_cache_total
    ));

    out.push_str("时间段,调用次数,生图数,未缓存输入,缓存读取,缓存写入,输出,总Token,API价值($)\n");
    for b in &payload.trend {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{}\n",
            csv_escape(&b.key),
            b.calls,
            b.imgs,
            b.input,
            b.cache_read,
            b.cache_write,
            b.out,
            b.total,
            b.cost_usd
        ));
    }

    out.into_bytes()
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn short_session_fallback(id: &str) -> String {
    let stripped = id
        .strip_prefix("session-")
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    stripped.chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn write_zst(path: &Path, content: &str) {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).unwrap();
        }
        let f = std::fs::File::create(path).unwrap();
        let mut enc = zstd::stream::write::Encoder::new(f, 3).unwrap();
        enc.write_all(content.as_bytes()).unwrap();
        enc.finish().unwrap();
    }

    #[test]
    fn full_multi_agent_pipeline_dedup_zst_and_filtering() {
        let tmp = TempDir::new().unwrap();
        let mut cfg = DiscoveryConfig::empty();

        let now_rfc = Utc::now().to_rfc3339();
        let ag_cli_dir = tmp.path().join("antigravity-cli");
        let codex_dir = tmp.path().join("codex-sessions");
        let codex_arch = tmp.path().join("codex-archived");
        let claude_dir = tmp.path().join("claude-projects");
        let dsh_dir = tmp.path().join("dsh-sessions");
        let trae_dir = tmp.path().join("trae-sessions");
        let opencode_dir = tmp.path().join("opencode-msgs");
        let gemini_dir = tmp.path().join("gemini-tmp");

        cfg.antigravity_cli_dirs.push(ag_cli_dir.clone());
        cfg.codex_dirs.push(codex_dir.clone());
        cfg.codex_dirs.push(codex_arch.clone());
        cfg.claude_dirs.push(claude_dir.clone());
        cfg.dsh_dirs.push(dsh_dir.clone());
        cfg.trae_dirs.push(trae_dir.clone());
        cfg.opencode_dirs.push(opencode_dir.clone());
        cfg.gemini_cli_dirs.push(gemini_dir.clone());

        // 1. Antigravity CLI with corrupt .db -> falls back to transcript.jsonl
        let cid = "11111111-1111-1111-1111-111111111111";
        std::fs::create_dir_all(ag_cli_dir.join("conversations")).unwrap();
        std::fs::write(ag_cli_dir.join("conversations").join(format!("{cid}.db")), b"corrupt").unwrap();
        let tr_path = ag_cli_dir.join("brain").join(cid).join(".system_generated/logs/transcript.jsonl");
        std::fs::create_dir_all(tr_path.parent().unwrap()).unwrap();
        std::fs::write(
            &tr_path,
            format!(
                "{{\"type\":\"USER_INPUT\",\"created_at\":\"{now_rfc}\",\"content\":\"<USER_REQUEST>CLI Fallback</USER_REQUEST>\"}}\n\
                 {{\"type\":\"PLANNER_RESPONSE\",\"created_at\":\"{now_rfc}\",\"model\":\"gemini-4-neon-high\",\"input_tokens\":1000,\"cache_read_tokens\":2000,\"output_tokens\":200}}\n"
            ),
        )
        .unwrap();

        // 2. Codex active + archived .jsonl.zst sharing same response_id -> must dedup globally!
        let codex_line = format!(
            "{{\"timestamp\":\"{now_rfc}\",\"type\":\"token_usage_record\",\"payload\":{{\"session_id\":\"cx1\",\"response_id\":\"resp_cx_1\",\"model\":\"gpt-6.2-astra\",\"usage\":{{\"input_tokens\":1500,\"cached_input_tokens\":1000,\"cache_write_input_tokens\":0,\"output_tokens\":100,\"reasoning_output_tokens\":20}}}}}}\n"
        );
        std::fs::create_dir_all(&codex_dir).unwrap();
        std::fs::write(codex_dir.join("rollout-1.jsonl"), &codex_line).unwrap();
        write_zst(&codex_arch.join("rollout-1.jsonl.zst"), &codex_line);

        // 3. Claude Code streaming chunks with same requestId -> keep latest chunk only + cache_write
        let claude_file = claude_dir.join("proj1/sess1.jsonl");
        std::fs::create_dir_all(claude_file.parent().unwrap()).unwrap();
        std::fs::write(
            &claude_file,
            format!(
                "{{\"type\":\"user\",\"timestamp\":\"{now_rfc}\",\"sessionId\":\"cl1\",\"message\":{{\"content\":\"Claude Task\"}}}}\n\
                 {{\"type\":\"assistant\",\"timestamp\":\"{now_rfc}\",\"sessionId\":\"cl1\",\"requestId\":\"req1\",\"message\":{{\"model\":\"claude-opus-5-5-high\",\"usage\":{{\"input_tokens\":200,\"cache_creation_input_tokens\":500,\"cache_read_input_tokens\":3000,\"output_tokens\":10}}}}}}\n\
                 {{\"type\":\"assistant\",\"timestamp\":\"{now_rfc}\",\"sessionId\":\"cl1\",\"requestId\":\"req1\",\"message\":{{\"model\":\"claude-opus-5-5-high\",\"usage\":{{\"input_tokens\":200,\"cache_creation_input_tokens\":500,\"cache_read_input_tokens\":3000,\"output_tokens\":150}}}}}}\n"
            ),
        )
        .unwrap();

        // 4. DSH .jsonl.zstd
        let now_ms = Utc::now().timestamp_millis();
        let dsh_file = dsh_dir.join("s1/session.v4.jsonl.zstd");
        write_zst(
            &dsh_file,
            &format!(
                "{{\"type\":\"assistant/message\",\"time\":{now_ms},\"data\":{{\"message\":{{\"id\":\"dsh1\",\"source\":{{\"model\":\"openrouter/meta/muse-ember-1.1:free\"}}}},\"usage\":{{\"inputTokens\":400,\"cacheReadTokens\":600,\"outputTokens\":50}}}}}}\n"
            ),
        );

        // 5. Trae CLI
        let trae_file = trae_dir.join("t1/traces.jsonl");
        std::fs::create_dir_all(trae_file.parent().unwrap()).unwrap();
        std::fs::write(
            &trae_file,
            format!("{{\"timestamp\":\"{now_rfc}\",\"model\":\"deepseek-chat\",\"usage\":{{\"prompt_tokens\":300,\"cached_tokens\":700,\"completion_tokens\":80}}}}\n"),
        )
        .unwrap();

        // 6. OpenCode & Gemini CLI
        let oc_file = opencode_dir.join("ses1/msg1.json");
        std::fs::create_dir_all(oc_file.parent().unwrap()).unwrap();
        std::fs::write(
            &oc_file,
            format!("{{\"id\":\"oc1\",\"sessionID\":\"oc_s1\",\"role\":\"assistant\",\"modelID\":\"gemini-4-hydrogen-high\",\"time\":{{\"created\":{now_ms}}},\"tokens\":{{\"input\":100,\"output\":40,\"reasoning\":10,\"cache\":{{\"read\":200,\"write\":0}}}}}}\n"),
        )
        .unwrap();

        let gm_file = gemini_dir.join("p1/chats/session-1.json");
        std::fs::create_dir_all(gm_file.parent().unwrap()).unwrap();
        std::fs::write(
            &gm_file,
            format!("{{\"sessionId\":\"gm1\",\"messages\":[{{\"type\":\"gemini\",\"timestamp\":\"{now_rfc}\",\"model\":\"gemini-2.5-pro\",\"tokens\":{{\"input\":250,\"cached\":500,\"output\":60,\"thoughts\":15}}}}]}}\n"),
        )
        .unwrap();

        let cache_db = tmp.path().join("cache.db");
        let engine = TelemetryEngine::new(
            cfg,
            Some(&cache_db),
            tmp.path().join("pricing.json"),
            tmp.path().join("or.json"),
            tmp.path().join("fx.json"),
        )
        .unwrap();

        let (files_cnt, recs_cnt, _) = engine.refresh_snapshot();
        assert_eq!(files_cnt, 8);
        assert_eq!(recs_cnt, 7); // Codex archived duplicate deduped!

        let payload = engine.compute_payload("all_time", "all", None, None, Some(8.0), false);
        assert_eq!(payload.summary.calls, 7);
        assert_eq!(payload.tools.len(), 7);
        assert_eq!(payload.summary.cache_write, 500);
        // Second refresh should hit SQLite/memory cache with 0 reparses
        engine.refresh_snapshot();
        let payload2 = engine.compute_payload("all_time", "codex", None, None, Some(8.0), false);
        assert_eq!(payload2.meta.reparsed, 0);
        assert_eq!(payload2.summary.calls, 1);
        assert_eq!(payload2.summary.input, 500); // 1500 - 1000 cached
        assert_eq!(payload2.summary.cache_read, 1000);
        assert_eq!(payload2.summary.out, 100);

        let csv_str = String::from_utf8(build_csv(&payload)).unwrap();
        assert!(csv_str.contains("Codex"));
        assert!(csv_str.contains("Claude Code"));
    }

    #[test]
    fn tps_metrics_aggregate_and_filter_outliers() {
        let tmp = TempDir::new().unwrap();
        let engine = TelemetryEngine::new(
            DiscoveryConfig::empty(),
            None,
            tmp.path().join("pricing.json"),
            tmp.path().join("or.json"),
            tmp.path().join("fx.json"),
        )
        .unwrap();

        let now = Utc::now().timestamp();
        {
            let mut snap = engine.latest.write().unwrap();
            snap.records = vec![
                UsageRecord {
                    ts: now - 120,
                    source: "antigravity".into(),
                    session_id: "s1".into(),
                    dedup_key: "k1".into(),
                    model: "Gemini 3 Pro".into(),
                    model_id: "gemini-3-pro".into(),
                    input_tokens: 100,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    output_tokens: 100,
                    thinking_tokens: 0,
                    img_count: 0,
                    stream_sec: 2.0, // 50 TPS
                    turn_idx: None,
                },
                UsageRecord {
                    ts: now - 30,
                    source: "antigravity".into(),
                    session_id: "s1".into(),
                    dedup_key: "k2".into(),
                    model: "Gemini 3 Pro".into(),
                    model_id: "gemini-3-pro".into(),
                    input_tokens: 100,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    output_tokens: 200,
                    thinking_tokens: 0,
                    img_count: 0,
                    stream_sec: 2.0, // 100 TPS; avg = 300 / 4 = 75.0 TPS
                    turn_idx: None,
                },
                UsageRecord {
                    ts: now - 10,
                    source: "antigravity".into(),
                    session_id: "s1".into(),
                    dedup_key: "k_short".into(),
                    model: "Gemini 3 Pro".into(),
                    model_id: "gemini-3-pro".into(),
                    input_tokens: 50,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    output_tokens: 300,
                    thinking_tokens: 0,
                    img_count: 0,
                    stream_sec: 0.2, // filtered out (< 0.5s)
                    turn_idx: None,
                },
                UsageRecord {
                    ts: now - 5,
                    source: "antigravity".into(),
                    session_id: "s1".into(),
                    dedup_key: "k_outlier".into(),
                    model: "Gemini 3 Pro".into(),
                    model_id: "gemini-3-pro".into(),
                    input_tokens: 50,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    output_tokens: 5000,
                    thinking_tokens: 0,
                    img_count: 0,
                    stream_sec: 1.0, // filtered out (> 1000 TPS)
                    turn_idx: None,
                },
            ];
        }

        let payload = engine.compute_payload("last_24h", "all", None, None, Some(8.0), false);
        assert_eq!(payload.summary.avg_tps, Some(75.0));
        assert_eq!(payload.summary.latest_tps, Some(100.0));
    }

    #[test]
    fn aggregates_window_model_flow_and_turn_breakdown() {
        let tmp = TempDir::new().unwrap();
        let engine = TelemetryEngine::new(
            DiscoveryConfig::empty(),
            None,
            tmp.path().join("pricing.json"),
            tmp.path().join("or.json"),
            tmp.path().join("fx.json"),
        )
        .unwrap();

        let now = Utc::now().timestamp();
        {
            let mut snap = engine.latest.write().unwrap();
            snap.records = vec![
                UsageRecord {
                    ts: now - 60,
                    source: "antigravity-cli".into(),
                    session_id: "root1".into(),
                    dedup_key: "k1".into(),
                    model: "Orchestrator (Neon)".into(),
                    model_id: "gemini-pro-orchestrator-neon".into(),
                    input_tokens: 1000,
                    cache_read_tokens: 9000,
                    cache_write_tokens: 0,
                    output_tokens: 200,
                    thinking_tokens: 50,
                    img_count: 0,
                    stream_sec: 2.0,
                    turn_idx: Some(1),
                },
                UsageRecord {
                    ts: now - 40,
                    source: "antigravity-cli".into(),
                    session_id: "root1".into(),
                    dedup_key: "k2".into(),
                    model: "Gemini Helium (Orchestrator)".into(),
                    model_id: "gemini-flash-worker-agy".into(),
                    input_tokens: 2000,
                    cache_read_tokens: 18000,
                    cache_write_tokens: 0,
                    output_tokens: 600,
                    thinking_tokens: 100,
                    img_count: 0,
                    stream_sec: 2.0,
                    turn_idx: Some(1),
                },
            ];
        }

        let payload = engine.compute_payload("last_24h", "all", None, None, Some(8.0), false);
        assert_eq!(payload.windows.len(), 1);
        let w = &payload.windows[0];
        assert_eq!(w.model_flow, "Orchestrator (Neon) → Gemini Helium");
        assert_eq!(w.model_breakdown.len(), 2);
        assert_eq!(w.model_breakdown[0].model, "Orchestrator (Neon)");
        assert_eq!(w.model_breakdown[1].model, "Gemini Helium (Orchestrator)");
        assert_eq!(w.turns_count, 1);
        assert_eq!(w.turns.len(), 1);
        assert!(w.turns[0].multi_model);
        assert_eq!(w.turns[0].model_flow, "Orchestrator (Neon) → Gemini Helium");
        assert_eq!(w.turns[0].models.len(), 2);
    }

    #[test]
    fn short_session_fallback_strips_session_prefix() {
        assert_eq!(
            super::short_session_fallback("session-bfb06c38-ceca-48c9-93a8-eccc731e18db"),
            "bfb06c38"
        );
        assert_eq!(super::short_session_fallback("abc123456789"), "abc12345");
        assert_eq!(super::short_session_fallback("session-"), "session-");
    }

    #[test]
    fn end_to_end_magpie_routing_group_enrichment() {
        let tmp = TempDir::new().unwrap();
        let dsh_dir = tmp.path().join("dsh/sessions/session-mag1");
        std::fs::create_dir_all(&dsh_dir).unwrap();
        let mag_dir = tmp.path().join("magpie");
        std::fs::create_dir_all(&mag_dir).unwrap();

        let now = Utc::now();
        let ts_ms = now.timestamp_millis() - 20_000;
        let t_rfc3339 = chrono::DateTime::from_timestamp_millis(ts_ms - 2_000)
            .unwrap()
            .to_rfc3339();

        let dsh_lines = [
            format!(
                r#"{{"type":"session","version":4,"id":"session-mag1","cwd":"/tmp"}}"#
            ),
            format!(
                r#"{{"type":"assistant/message","time":{ts_ms},"data":{{"usage":{{"inputTokens":10000,"cacheReadTokens":50000,"cacheWriteTokens":0,"outputTokens":1000}},"message":{{"id":"m1","source":{{"model":"group/zp"}}}}}}}}"#
            ),
            format!(
                r#"{{"type":"assistant/message","time":{},"data":{{"usage":{{"inputTokens":20000,"cacheReadTokens":100000,"cacheWriteTokens":0,"outputTokens":2000}},"message":{{"id":"m2","source":{{"model":"group/smart-fast"}}}}}}}}"#,
                ts_ms + 10_000
            ),
            format!(
                r#"{{"type":"assistant/message","time":{},"data":{{"usage":{{"inputTokens":10000,"cacheReadTokens":0,"cacheWriteTokens":0,"outputTokens":1000}},"message":{{"id":"m3","source":{{"model":"gemini-4-neon-fast"}}}}}}}}"#,
                ts_ms + 12_000
            ),
        ];
        std::fs::write(dsh_dir.join("session.v4.jsonl"), dsh_lines.join("\n")).unwrap();

        let t2_rfc3339 = chrono::DateTime::from_timestamp_millis(ts_ms + 8_000)
            .unwrap()
            .to_rfc3339();
        std::fs::write(
            mag_dir.join("providers.json"),
            r#"{"groups":[{"id":"smart-fast","name":"Smart & Fast","former":["zp","smartfast"],"members":["super-relay/deepseek-v4.1-flash-1214:high","group/auto-gemini-4-neon-fast"],"rules":[{"use":"super-relay/deepseek-v4.1-flash-1214:high","intent":"fast"}]}]}"#,
        )
        .unwrap();
        std::fs::write(
            mag_dir.join("settings.json"),
            r#"{"modelPrices":{"super-relay/deepseek-v4.1-flash-1214":{"input":0.15,"output":0.6,"cache_read":0.003,"cache_write":0},"ark/gemini-4-neon-fast":{"input":5.4,"output":27.0,"cache_read":0.27,"cache_write":0}},"modelNames":{"super-relay/deepseek-v4.1-flash-1214":"DeepSeek V4.1 Flash 1214","ark/gemini-4-neon-fast":"Gemini 4 Neon Fast"}}"#,
        )
        .unwrap();
        std::fs::write(
            mag_dir.join("usage.jsonl"),
            format!(
                "{{\"t\":\"{t_rfc3339}\",\"ms\":2000,\"provider\":\"super-relay\",\"model\":\"deepseek-v4.1-flash-1214\",\"req\":\"group/zp\",\"session\":\"session-mag1\",\"in\":10000,\"out\":1000,\"cache_read\":50000,\"cache_write\":0}}\n{{\"t\":\"{t2_rfc3339}\",\"ms\":2000,\"provider\":\"ark\",\"model\":\"gemini-4-neon-fast\",\"req\":\"group/smart-fast\",\"session\":\"session-mag1\",\"in\":20000,\"out\":2000,\"cache_read\":100000,\"cache_write\":0}}\n"
            ),
        )
        .unwrap();

        let mut cfg = DiscoveryConfig::empty();
        cfg.dsh_dirs.push(tmp.path().join("dsh/sessions"));
        cfg.magpie_config_dir = Some(mag_dir);

        let engine = TelemetryEngine::new(
            cfg,
            None,
            tmp.path().join("pricing.json"),
            tmp.path().join("or.json"),
            tmp.path().join("fx.json"),
        )
        .unwrap();
        let payload = engine.compute_payload("last_24h", "all", None, None, Some(8.0), true);

        assert_eq!(payload.meta.pricing_source, "builtin + magpie");
        // Models table merges routing-group entries into base underlying models.
        assert_eq!(payload.models.len(), 2);
        let names: HashSet<&str> = payload.models.iter().map(|m| m.name.as_str()).collect();
        assert!(names.contains("DeepSeek V4.1 Flash 1214"));
        assert!(names.contains("Gemini 4 Neon Fast"));
        assert!(!names.iter().any(|n| n.contains(" · ")));
        let neon_row = payload
            .models
            .iter()
            .find(|m| m.name == "Gemini 4 Neon Fast")
            .unwrap();
        assert_eq!(neon_row.calls, 2);

        // DeepSeek: 10k*0.15 + 50k*0.003 + 1k*0.6 = 0.00225
        // Neon Fast (group): 20k*5.4 + 100k*0.27 + 2k*27.0 = 0.189
        // Neon Fast (direct): 10k*5.4 + 1k*27.0 = 0.081
        // Total ≈ 0.27225 -> rounded to 0.27
        assert!(
            (payload.summary.cost_total - 0.27).abs() < 0.005,
            "cost_total={}",
            payload.summary.cost_total
        );
        // Recent calls keep "Group · UnderlyingModel" labels for routing visibility.
        assert_eq!(payload.recent_calls.len(), 3);
        let recent_names: HashSet<&str> = payload
            .recent_calls
            .iter()
            .map(|c| c.model.as_str())
            .collect();
        assert!(recent_names.contains("Smart & Fast · DeepSeek V4.1 Flash 1214"));
        assert!(recent_names.contains("Smart & Fast · Gemini 4 Neon Fast"));
        assert!(recent_names.contains("Gemini 4 Neon Fast"));
        assert_eq!(payload.windows.len(), 1);
        assert_eq!(payload.windows[0].model_breakdown.len(), 3);
    }
}
