use crate::adapters::{
    extract_user_request_title, make_descriptor, open_text_reader, parse_json_ts, path_identity_key,
    DiscoveryConfig,
};
use crate::model::{AdapterKind, FileDescriptor, ParsedFile, SessionMeta, UsageRecord};
use crate::pricing::normalize_model_name;
use std::collections::HashSet;
use std::io::BufRead;
use std::path::Path;
use walkdir::WalkDir;

pub fn discover(cfg: &DiscoveryConfig, seen_files: &mut HashSet<String>) -> Vec<FileDescriptor> {
    let mut out = Vec::new();
    for dir in &cfg.codex_dirs {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(dir).follow_links(true).into_iter().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if !(name.ends_with(".jsonl") || name.ends_with(".jsonl.zst") || name.ends_with(".jsonl.zstd")) {
                continue;
            }
            let fk = format!("codex:{}", path_identity_key(p));
            if !seen_files.insert(fk) {
                continue;
            }
            if let Some(desc) = make_descriptor(p.to_path_buf(), "codex", AdapterKind::Codex, String::new(), false) {
                out.push(desc);
            }
        }
    }
    out
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct RawCodexUsage {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
    reasoning: u64,
}

fn parse_usage_obj(u: &serde_json::Map<String, serde_json::Value>) -> RawCodexUsage {
    RawCodexUsage {
        input: u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        cached: u
            .get("cached_input_tokens")
            .or_else(|| u.get("cache_read_input_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cache_write: u
            .get("cache_write_input_tokens")
            .or_else(|| u.get("cache_creation_input_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        output: u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        reasoning: u
            .get("reasoning_output_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
    }
}

pub fn parse(path: &Path, source: &str) -> ParsedFile {
    let mut parsed = ParsedFile::default();
    let Ok(reader) = open_text_reader(path) else {
        return parsed;
    };

    let fallback_sid = path
        .file_name()
        .map(|s| {
            let mut st = s.to_string_lossy().into_owned();
            for suf in [".jsonl.zstd", ".jsonl.zst", ".jsonl"] {
                if let Some(stripped) = st.strip_suffix(suf) {
                    st = stripped.to_string();
                    break;
                }
            }
            st
        })
        .unwrap_or_else(|| "codex".to_string());

    let mut session_id = fallback_sid.clone();
    let mut current_model = String::new();
    let mut title = String::new();
    let mut project = String::new();

    let mut usage_records: Vec<UsageRecord> = Vec::new();
    let mut fallback_records: Vec<UsageRecord> = Vec::new();
    let mut prev_total: Option<RawCodexUsage> = None;
    let mut seen_resp_ids: HashSet<String> = HashSet::new();

    for (line_idx, line_res) in reader.lines().enumerate() {
        let Ok(line) = line_res else { continue };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let ts = parse_json_ts(ev.get("timestamp"));
        let payload = ev.get("payload").and_then(|v| v.as_object());

        match ev_type {
            "session_meta" => {
                if let Some(p) = payload {
                    if let Some(id) = p.get("id").or_else(|| p.get("session_id")).and_then(|v| v.as_str()) {
                        if !id.is_empty() {
                            session_id = id.to_string();
                        }
                    }
                    if let Some(m) = p.get("model").and_then(|v| v.as_str()) {
                        if !m.trim().is_empty() {
                            current_model = m.trim().to_string();
                        }
                    }
                    if project.is_empty() {
                        if let Some(cwd) = p.get("cwd").and_then(|v| v.as_str()) {
                            project = cwd.to_string();
                        }
                    }
                }
            }
            "world_state" => {
                if let Some(p) = payload {
                    if let Some(m) = p
                        .get("state")
                        .and_then(|s| s.get("collaboration_mode"))
                        .and_then(|c| c.get("model"))
                        .and_then(|v| v.as_str())
                    {
                        if !m.trim().is_empty() {
                            current_model = m.trim().to_string();
                        }
                    }
                    if project.is_empty() {
                        if let Some(cwd) = p
                            .get("state")
                            .and_then(|s| s.get("environments"))
                            .and_then(|e| e.get("environments"))
                            .and_then(|e| e.get("local"))
                            .and_then(|l| l.get("cwd"))
                            .and_then(|v| v.as_str())
                        {
                            project = cwd.to_string();
                        }
                    }
                }
            }
            "turn_context" => {
                if let Some(p) = payload {
                    if let Some(m) = p.get("model").and_then(|v| v.as_str()) {
                        if !m.trim().is_empty() {
                            current_model = m.trim().to_string();
                        }
                    }
                    if let Some(sid) = p.get("session_id").or_else(|| p.get("thread_id")).and_then(|v| v.as_str()) {
                        if !sid.is_empty() {
                            session_id = sid.to_string();
                        }
                    }
                }
            }
            "token_usage_record" => {
                let Some(p) = payload else { continue };
                if let Some(sid) = p.get("session_id").or_else(|| p.get("thread_id")).and_then(|v| v.as_str()) {
                    if !sid.is_empty() {
                        session_id = sid.to_string();
                    }
                }
                let raw_model = p
                    .get("model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&current_model)
                    .to_string();
                let Some(u_obj) = p.get("usage").and_then(|v| v.as_object()) else {
                    continue;
                };
                let u = parse_usage_obj(u_obj);
                if ts <= 0 || (u.input + u.output) == 0 {
                    continue;
                }
                let dedup_key = p
                    .get("response_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("{session_id}:line:{line_idx}"));
                if !seen_resp_ids.insert(dedup_key.clone()) {
                    continue;
                }
                let uncached = u.input.saturating_sub(u.cached).saturating_sub(u.cache_write);
                let canon = normalize_model_name(&raw_model, 0, &raw_model);
                usage_records.push(UsageRecord {
                    ts,
                    source: source.to_string(),
                    session_id: session_id.clone(),
                    dedup_key,
                    model: canon,
                    model_id: raw_model,
                    input_tokens: uncached,
                    cache_read_tokens: u.cached,
                    cache_write_tokens: u.cache_write,
                    output_tokens: u.output,
                    thinking_tokens: u.reasoning,
                    img_count: 0,
                    stream_sec: 0.0,
                    turn_idx: None,
                });
            }
            "event_msg" => {
                let Some(p) = payload else { continue };
                let ptype = p.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if ptype == "user_message" && title.is_empty() {
                    if let Some(msg) = p.get("message").or_else(|| p.get("text")).and_then(|v| v.as_str()) {
                        title = extract_user_request_title(msg, 64);
                    }
                } else if ptype == "token_count" {
                    let Some(info) = p.get("info").and_then(|v| v.as_object()) else {
                        continue;
                    };
                    let total_u = info
                        .get("total_token_usage")
                        .and_then(|v| v.as_object())
                        .map(parse_usage_obj);
                    let delta = if let Some(last_u) = info
                        .get("last_token_usage")
                        .and_then(|v| v.as_object())
                        .map(parse_usage_obj)
                    {
                        if let Some(tu) = total_u {
                            if prev_total == Some(tu) {
                                continue;
                            }
                            prev_total = Some(tu);
                        }
                        last_u
                    } else if let Some(tu) = total_u {
                        let d = if let Some(prev) = prev_total {
                            if prev == tu {
                                continue;
                            }
                            RawCodexUsage {
                                input: tu.input.saturating_sub(prev.input),
                                cached: tu.cached.saturating_sub(prev.cached),
                                cache_write: tu.cache_write.saturating_sub(prev.cache_write),
                                output: tu.output.saturating_sub(prev.output),
                                reasoning: tu.reasoning.saturating_sub(prev.reasoning),
                            }
                        } else {
                            tu
                        };
                        prev_total = Some(tu);
                        d
                    } else {
                        continue;
                    };
                    if ts <= 0 || (delta.input + delta.output) == 0 {
                        continue;
                    }
                    let uncached = delta
                        .input
                        .saturating_sub(delta.cached)
                        .saturating_sub(delta.cache_write);
                    let raw_model = if current_model.is_empty() {
                        "gpt-5-codex".to_string()
                    } else {
                        current_model.clone()
                    };
                    let canon = normalize_model_name(&raw_model, 0, &raw_model);
                    fallback_records.push(UsageRecord {
                        ts,
                        source: source.to_string(),
                        session_id: session_id.clone(),
                        dedup_key: format!("{session_id}:tc:{line_idx}"),
                        model: canon,
                        model_id: raw_model,
                        input_tokens: uncached,
                        cache_read_tokens: delta.cached,
                        cache_write_tokens: delta.cache_write,
                        output_tokens: delta.output,
                        thinking_tokens: delta.reasoning,
                        img_count: 0,
                        stream_sec: 0.0,
                        turn_idx: None,
                    });
                }
            }
            "response_item" if title.is_empty() => {
                if let Some(p) = payload {
                    if p.get("role").and_then(|v| v.as_str()) == Some("user") {
                        if let Some(arr) = p.get("content").and_then(|v| v.as_array()) {
                            for item in arr {
                                if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                                    let cand = extract_user_request_title(t, 64);
                                    if !cand.is_empty() && !cand.starts_with('#') && !cand.starts_with('<') {
                                        title = cand;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    parsed.records = if !usage_records.is_empty() {
        usage_records
    } else {
        fallback_records
    };

    if title.is_empty() && !project.is_empty() {
        title = Path::new(&project)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| project.clone());
    }
    if !title.is_empty() || !project.is_empty() {
        parsed.session_meta.insert(
            session_id,
            SessionMeta {
                title,
                parent_id: String::new(),
                agent_name: String::new(),
                project,
            },
        );
    }

    parsed
}
