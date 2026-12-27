use crate::adapters::{
    make_descriptor, open_text_reader, parse_json_ts, path_identity_key, DiscoveryConfig,
};
use crate::model::{AdapterKind, FileDescriptor, ParsedFile, SessionMeta, UsageRecord};
use crate::pricing::normalize_model_name;
use std::collections::HashSet;
use std::io::BufRead;
use std::path::Path;
use walkdir::WalkDir;

pub fn discover(cfg: &DiscoveryConfig, seen_files: &mut HashSet<String>) -> Vec<FileDescriptor> {
    let mut out = Vec::new();
    for dir in &cfg.trae_dirs {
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
            if !(name == "traces.jsonl" || name.ends_with(".jsonl")) {
                continue;
            }
            let fk = format!("trae:{}", path_identity_key(p));
            if !seen_files.insert(fk) {
                continue;
            }
            if let Some(desc) =
                make_descriptor(p.to_path_buf(), "trae-cli", AdapterKind::Trae, String::new(), false)
            {
                out.push(desc);
            }
        }
    }
    out
}

pub fn parse(path: &Path, source: &str) -> ParsedFile {
    let mut parsed = ParsedFile::default();
    let Ok(reader) = open_text_reader(path) else {
        return parsed;
    };
    let session_id = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "trae".to_string());
    let mut seen_ids: HashSet<String> = HashSet::new();

    for (line_idx, line_res) in reader.lines().enumerate() {
        let Ok(line) = line_res else { continue };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let usage = ev
            .get("usage")
            .or_else(|| ev.get("token_usage"))
            .or_else(|| ev.get("data").and_then(|d| d.get("usage")))
            .and_then(|v| v.as_object());
        let Some(u) = usage else {
            continue;
        };

        let ts = parse_json_ts(
            ev.get("timestamp")
                .or_else(|| ev.get("created_at"))
                .or_else(|| ev.get("time")),
        );
        if ts <= 0 {
            continue;
        }

        let inp = u
            .get("input_tokens")
            .or_else(|| u.get("prompt_tokens"))
            .or_else(|| u.get("inputTokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let cache_read = u
            .get("cache_read_tokens")
            .or_else(|| u.get("cached_tokens"))
            .or_else(|| u.get("cacheReadTokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let cache_write = u
            .get("cache_write_tokens")
            .or_else(|| u.get("cacheWriteTokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let out = u
            .get("output_tokens")
            .or_else(|| u.get("completion_tokens"))
            .or_else(|| u.get("outputTokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if inp + cache_read + cache_write + out == 0 {
            continue;
        }

        let raw_model = ev
            .get("model")
            .or_else(|| ev.get("model_id"))
            .or_else(|| ev.get("data").and_then(|d| d.get("model")))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let model = normalize_model_name(&raw_model, 0, &raw_model);

        let dedup_key = ev
            .get("request_id")
            .or_else(|| ev.get("response_id"))
            .or_else(|| ev.get("id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{session_id}:line:{line_idx}"));
        if !seen_ids.insert(dedup_key.clone()) {
            continue;
        }

        parsed.records.push(UsageRecord {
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
            thinking_tokens: 0,
            img_count: 0,
            stream_sec: 0.0,
            turn_idx: None,
        });
    }

    if !parsed.records.is_empty() {
        parsed.session_meta.insert(
            session_id.clone(),
            SessionMeta {
                title: format!("Trae {}", &session_id[..session_id.len().min(8)]),
                ..Default::default()
            },
        );
    }
    parsed
}
