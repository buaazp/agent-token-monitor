use crate::adapters::{
    make_descriptor, parse_json_ts, path_identity_key, read_text_lossy, DiscoveryConfig,
};
use crate::model::{AdapterKind, FileDescriptor, ParsedFile, UsageRecord};
use crate::pricing::normalize_model_name;
use std::collections::HashSet;
use std::path::Path;
use walkdir::WalkDir;

pub fn discover(cfg: &DiscoveryConfig, seen_files: &mut HashSet<String>) -> Vec<FileDescriptor> {
    let mut out = Vec::new();
    for dir in &cfg.opencode_dirs {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(dir).follow_links(true).into_iter().flatten() {
            let p = entry.path();
            if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let fk = format!("opencode:{}", path_identity_key(p));
            if !seen_files.insert(fk) {
                continue;
            }
            if let Some(desc) =
                make_descriptor(p.to_path_buf(), "opencode", AdapterKind::OpenCode, String::new(), false)
            {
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
    let Ok(ev) = serde_json::from_str::<serde_json::Value>(&text) else {
        return parsed;
    };
    if let Some(role) = ev.get("role").and_then(|v| v.as_str()) {
        if role != "assistant" {
            return parsed;
        }
    }
    let Some(tokens) = ev.get("tokens").and_then(|v| v.as_object()) else {
        return parsed;
    };
    let ts = parse_json_ts(
        ev.get("time")
            .and_then(|t| t.get("created").or_else(|| t.get("completed")))
            .or_else(|| ev.get("createdAt")),
    );
    if ts <= 0 {
        return parsed;
    }
    let inp = tokens.get("input").and_then(|v| v.as_u64()).unwrap_or(0);
    let out = tokens.get("output").and_then(|v| v.as_u64()).unwrap_or(0);
    let think = tokens.get("reasoning").and_then(|v| v.as_u64()).unwrap_or(0);
    let cache = tokens.get("cache").and_then(|v| v.as_object());
    let cache_read = cache.and_then(|c| c.get("read")).and_then(|v| v.as_u64()).unwrap_or(0);
    let cache_write = cache.and_then(|c| c.get("write")).and_then(|v| v.as_u64()).unwrap_or(0);
    if inp + cache_read + cache_write + out == 0 {
        return parsed;
    }

    let raw_model = ev
        .get("modelID")
        .or_else(|| ev.get("model"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let model = normalize_model_name(&raw_model, 0, &raw_model);
    let session_id = ev
        .get("sessionID")
        .and_then(|v| v.as_str())
        .unwrap_or("opencode")
        .to_string();
    let dedup_key = ev
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    parsed.records.push(UsageRecord {
        ts,
        source: source.to_string(),
        session_id,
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
    });
    parsed
}
