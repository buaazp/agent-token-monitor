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
    for dir in &cfg.dsh_dirs {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(dir).into_iter().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if !(name.starts_with("session")
                && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst") || name.ends_with(".jsonl.zstd")))
            {
                continue;
            }
            let fk = format!("dsh:{}", path_identity_key(p));
            if !seen_files.insert(fk) {
                continue;
            }
            if let Some(desc) = make_descriptor(
                p.to_path_buf(),
                "deepseek-harness",
                AdapterKind::Dsh,
                String::new(),
                false,
            ) {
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
        .unwrap_or_else(|| "dsh".to_string());
    let mut title = String::new();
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
        let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if title.is_empty() && ev_type == "user/message" {
            if let Some(c) = ev
                .get("data")
                .and_then(|d| d.get("message"))
                .and_then(|m| m.get("content"))
            {
                if let Some(s) = c.as_str() {
                    title = extract_user_request_title(s, 64);
                } else if let Some(arr) = c.as_array() {
                    for item in arr {
                        if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                            title = extract_user_request_title(t, 64);
                            if !title.is_empty() {
                                break;
                            }
                        }
                    }
                }
            }
            continue;
        }

        if ev_type != "assistant/message" {
            continue;
        }
        let Some(data) = ev.get("data").and_then(|v| v.as_object()) else {
            continue;
        };
        let Some(usage) = data.get("usage").and_then(|v| v.as_object()) else {
            continue;
        };
        let ts = parse_json_ts(ev.get("time").or_else(|| ev.get("timestamp")));
        if ts <= 0 {
            continue;
        }

        let inp = usage
            .get("inputTokens")
            .or_else(|| usage.get("input_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let cache_read = usage
            .get("cacheReadTokens")
            .or_else(|| usage.get("cache_read_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let cache_write = usage
            .get("cacheWriteTokens")
            .or_else(|| usage.get("cache_write_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let out = usage
            .get("outputTokens")
            .or_else(|| usage.get("output_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let think = usage
            .get("reasoningTokens")
            .or_else(|| usage.get("thinkingTokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if inp + cache_read + cache_write + out == 0 {
            continue;
        }

        let msg = data.get("message").and_then(|v| v.as_object());
        let src_obj = msg.and_then(|m| m.get("source")).and_then(|v| v.as_object());
        let raw_model = src_obj
            .and_then(|s| s.get("model"))
            .or_else(|| {
                src_obj
                    .and_then(|s| s.get("replayState"))
                    .and_then(|r| r.get("response"))
                    .and_then(|r| r.get("model"))
            })
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let model = normalize_model_name(&raw_model, 0, &raw_model);

        let dedup_key = msg
            .and_then(|m| m.get("id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{session_id}:line:{line_idx}"));
        if !seen_ids.insert(dedup_key.clone()) {
            continue;
        }

        let stream_sec = data
            .get("stream")
            .and_then(|v| v.as_array())
            .and_then(|chunks| {
                let mut first_ms: Option<f64> = None;
                let mut last_ms: Option<f64> = None;
                for c in chunks {
                    if let Some(t) = c.get("time").and_then(|v| v.as_f64()) {
                        if first_ms.is_none() {
                            first_ms = Some(t);
                        }
                        last_ms = Some(t);
                    }
                }
                match (first_ms, last_ms) {
                    (Some(a), Some(b)) if b > a => Some((b - a) / 1000.0),
                    _ => None,
                }
            })
            .unwrap_or(0.0);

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
            thinking_tokens: think,
            img_count: 0,
            stream_sec,
            turn_idx: None,
        });
    }

    if !title.is_empty() {
        parsed.session_meta.insert(
            session_id,
            SessionMeta {
                title,
                ..Default::default()
            },
        );
    }

    parsed
}
