use crate::adapters::{
    extract_user_request_title, make_descriptor, open_text_reader, parse_json_ts, path_identity_key,
    DiscoveryConfig,
};
use crate::model::{AdapterKind, FileDescriptor, ParsedFile, SessionMeta, UsageRecord};
use crate::pricing::normalize_model_name;
use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::path::Path;
use walkdir::WalkDir;

pub fn discover(cfg: &DiscoveryConfig, seen_files: &mut HashSet<String>) -> Vec<FileDescriptor> {
    let mut out = Vec::new();
    let pairs: Vec<(&str, &std::path::PathBuf)> = cfg
        .claude_dirs
        .iter()
        .map(|d| ("claude-code", d))
        .chain(cfg.cowork_dirs.iter().map(|d| ("cowork-3p", d)))
        .collect();

    for (source, root) in pairs {
        if !root.is_dir() {
            continue;
        }
        for entry in WalkDir::new(root).follow_links(true).into_iter().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let fk = format!("{source}:{}", path_identity_key(p));
            if !seen_files.insert(fk) {
                continue;
            }
            let project_hint = p
                .parent()
                .and_then(|parent| parent.file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(desc) = make_descriptor(p.to_path_buf(), source, AdapterKind::Claude, project_hint, false) {
                out.push(desc);
            }
        }
    }
    out
}

pub fn parse(path: &Path, source: &str, project_hint: &str) -> ParsedFile {
    let mut parsed = ParsedFile::default();
    let Ok(reader) = open_text_reader(path) else {
        return parsed;
    };

    let fallback_sid = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.to_string());
    let mut session_id = fallback_sid.clone();
    let mut title = String::new();
    let mut cwd = String::new();

    // Streaming emits multiple assistant chunks per requestId/message.id; keep the latest chunk per key.
    let mut ordered_keys: Vec<String> = Vec::new();
    let mut records_by_key: HashMap<String, UsageRecord> = HashMap::new();

    for (line_idx, line_res) in reader.lines().enumerate() {
        let Ok(line) = line_res else { continue };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        if let Some(sid) = ev.get("sessionId").and_then(|v| v.as_str()) {
            if !sid.is_empty() {
                session_id = sid.to_string();
            }
        }
        if cwd.is_empty() {
            if let Some(c) = ev.get("cwd").and_then(|v| v.as_str()) {
                cwd = c.to_string();
            }
        }

        let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if ev_type == "user" && title.is_empty() && ev.get("isMeta").and_then(|v| v.as_bool()) != Some(true) {
            if let Some(content) = ev.get("message").and_then(|m| m.get("content")) {
                if let Some(s) = content.as_str() {
                    title = extract_user_request_title(s, 64);
                } else if let Some(arr) = content.as_array() {
                    for item in arr {
                        if item.get("type").and_then(|v| v.as_str()) == Some("text") {
                            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                                let cand = extract_user_request_title(t, 64);
                                if !cand.is_empty() {
                                    title = cand;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }

        if ev_type != "assistant" {
            continue;
        }
        let Some(msg) = ev.get("message").and_then(|v| v.as_object()) else {
            continue;
        };
        let Some(usage) = msg.get("usage").and_then(|v| v.as_object()) else {
            continue;
        };
        let ts = parse_json_ts(ev.get("timestamp"));
        if ts <= 0 {
            continue;
        }

        let inp = usage.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let cache_read = usage
            .get("cache_read_input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let cache_write = usage
            .get("cache_creation_input_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let out = usage.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let think = usage
            .get("output_tokens_details")
            .and_then(|d| d.get("thinking_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if inp + cache_read + cache_write + out == 0 {
            continue;
        }

        let raw_model = msg
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let model = normalize_model_name(&raw_model, 0, &raw_model);

        let dedup_key = ev
            .get("requestId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| msg.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()))
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{session_id}:line:{line_idx}"));

        if !records_by_key.contains_key(&dedup_key) {
            ordered_keys.push(dedup_key.clone());
        }
        records_by_key.insert(
            dedup_key.clone(),
            UsageRecord {
                ts,
                source: source.to_string(),
                session_id: session_id.clone(),
                dedup_key,
                model,
                model_id: raw_model,
                input_tokens: inp,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                output_tokens: out,
                thinking_tokens: think,
                img_count: 0,
                stream_sec: 0.0,
                turn_idx: None,
            },
        );
    }

    for k in ordered_keys {
        if let Some(rec) = records_by_key.remove(&k) {
            parsed.records.push(rec);
        }
    }

    if title.is_empty() {
        if !cwd.is_empty() {
            title = Path::new(&cwd)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| cwd.clone());
        } else if !project_hint.is_empty() && project_hint != "subagents" {
            title = project_hint.to_string();
        }
    }
    if !title.is_empty() || !cwd.is_empty() {
        parsed.session_meta.insert(
            session_id,
            SessionMeta {
                title,
                parent_id: String::new(),
                agent_name: String::new(),
                project: cwd,
            },
        );
    }

    parsed
}
