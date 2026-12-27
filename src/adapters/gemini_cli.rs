use crate::adapters::{
    extract_user_request_title, make_descriptor, parse_json_ts, path_identity_key, read_text_lossy,
    DiscoveryConfig,
};
use crate::model::{AdapterKind, FileDescriptor, ParsedFile, SessionMeta, UsageRecord};
use crate::pricing::normalize_model_name;
use std::collections::HashSet;
use std::path::Path;
use walkdir::WalkDir;

pub fn discover(cfg: &DiscoveryConfig, seen_files: &mut HashSet<String>) -> Vec<FileDescriptor> {
    let mut out = Vec::new();
    for dir in &cfg.gemini_cli_dirs {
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
            let in_chats = p
                .parent()
                .and_then(|parent| parent.file_name())
                .map(|s| s.to_string_lossy() == "chats")
                .unwrap_or(false);
            if !(in_chats && name.starts_with("session-") && name.ends_with(".json")) {
                continue;
            }
            let fk = format!("gemini-cli:{}", path_identity_key(p));
            if !seen_files.insert(fk) {
                continue;
            }
            if let Some(desc) = make_descriptor(
                p.to_path_buf(),
                "gemini-cli",
                AdapterKind::GeminiCli,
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
    let Ok(text) = read_text_lossy(path) else {
        return parsed;
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
        return parsed;
    };
    let session_id = root
        .get("sessionId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "gemini-cli".to_string())
        });
    let mut title = String::new();
    let Some(msgs) = root.get("messages").and_then(|v| v.as_array()) else {
        return parsed;
    };

    for (idx, msg) in msgs.iter().enumerate() {
        let mtype = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if mtype == "user" && title.is_empty() {
            if let Some(c) = msg.get("content").and_then(|v| v.as_str()) {
                title = extract_user_request_title(c, 64);
            }
            continue;
        }
        let Some(tokens) = msg.get("tokens").and_then(|v| v.as_object()) else {
            continue;
        };
        let ts = parse_json_ts(msg.get("timestamp"));
        if ts <= 0 {
            continue;
        }
        let inp = tokens.get("input").and_then(|v| v.as_u64()).unwrap_or(0);
        let out = tokens.get("output").and_then(|v| v.as_u64()).unwrap_or(0);
        let cached = tokens.get("cached").and_then(|v| v.as_u64()).unwrap_or(0);
        let thoughts = tokens.get("thoughts").and_then(|v| v.as_u64()).unwrap_or(0);
        if inp + cached + out == 0 {
            continue;
        }
        let raw_model = msg
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let model = normalize_model_name(&raw_model, 0, &raw_model);
        let dedup_key = msg
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{session_id}:msg:{idx}"));

        parsed.records.push(UsageRecord {
            ts,
            source: source.to_string(),
            session_id: session_id.clone(),
            dedup_key,
            model,
            model_id: raw_model,
            input_tokens: inp,
            cache_read_tokens: cached,
            cache_write_tokens: 0,
            output_tokens: out,
            thinking_tokens: thoughts,
            img_count: 0,
            stream_sec: 0.0,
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
