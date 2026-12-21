use crate::adapters::{
    extract_user_request_title, make_descriptor, parse_json_ts, path_identity_key, DiscoveryConfig,
};
use crate::model::{AdapterKind, FileDescriptor, ParsedFile, SessionMeta, UsageRecord};
use crate::pricing::normalize_model_name;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub fn discover(
    cfg: &DiscoveryConfig,
    seen_files: &mut HashSet<String>,
) -> (
    Vec<FileDescriptor>,
    Vec<(String, PathBuf)>,
    Vec<(String, String, PathBuf)>,
) {
    let mut roots: Vec<(&str, PathBuf)> = Vec::new();
    for d in &cfg.antigravity_desktop_dirs {
        roots.push(("antigravity", d.clone()));
    }
    for d in &cfg.antigravity_cli_dirs {
        roots.push(("antigravity-cli", d.clone()));
    }
    for parent in &cfg.orca_sessions_parents {
        if !parent.is_dir() {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(parent) {
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            for sub in subdirs {
                roots.push(("antigravity-cli", sub));
            }
        }
    }

    let mut seen_roots: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let mut summaries = Vec::new();
    let mut title_fallbacks = Vec::new();

    for (source, root) in roots {
        if !root.is_dir() {
            continue;
        }
        let rk = path_identity_key(&root);
        if !seen_roots.insert(rk) {
            continue;
        }

        let summary_db = root.join("conversation_summaries.db");
        if summary_db.is_file() {
            summaries.push((source.to_string(), summary_db));
        }

        let mut db_cids: HashSet<String> = HashSet::new();
        let conv_dir = root.join("conversations");
        if conv_dir.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&conv_dir) {
                let mut db_paths: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("db") && p.is_file())
                    .collect();
                db_paths.sort();
                for p in db_paths {
                    let fk = format!("db:{}", path_identity_key(&p));
                    if !seen_files.insert(fk) {
                        continue;
                    }
                    let cid = p
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if let Some(desc) = make_descriptor(p, source, AdapterKind::AntigravityDb, cid.clone(), true) {
                        db_cids.insert(cid);
                        out.push(desc);
                    }
                }
            }
        }

        // Scan brain/<cid> non-recursively to avoid heavy steps/ or scratch/ directories
        let brain_dir = root.join("brain");
        if brain_dir.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&brain_dir) {
                for entry in entries.flatten() {
                    let entry_path = entry.path();
                    if !entry_path.is_dir() {
                        continue;
                    }
                    let cid = entry.file_name().to_string_lossy().into_owned();
                    let std_t = entry_path.join(".system_generated/logs/transcript.jsonl");
                    let tpath = if std_t.is_file() {
                        std_t
                    } else {
                        let direct = entry_path.join("transcript.jsonl");
                        if direct.is_file() {
                            direct
                        } else {
                            continue;
                        }
                    };
                    let fk = format!("tr:{}", path_identity_key(&tpath));
                    if !seen_files.insert(fk) {
                        continue;
                    }
                    if db_cids.contains(&cid) {
                        title_fallbacks.push((source.to_string(), cid, tpath));
                    } else if let Some(desc) = make_descriptor(
                        tpath,
                        source,
                        AdapterKind::AntigravityTranscript,
                        cid,
                        false,
                    ) {
                        out.push(desc);
                    }
                }
            }
        }
    }

    (out, summaries, title_fallbacks)
}

pub fn extract_transcript_title_only(path: &Path, max_lines: usize) -> String {
    let Ok(file) = File::open(path) else {
        return String::new();
    };
    let reader = BufReader::new(file);
    for (idx, line_res) in reader.lines().enumerate() {
        if idx >= max_lines {
            break;
        }
        let Ok(line) = line_res else { continue };
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.contains("USER_INPUT") {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if val.get("type").and_then(|v| v.as_str()) == Some("USER_INPUT") {
                if let Some(content) = val.get("content").and_then(|v| v.as_str()) {
                    return extract_user_request_title(content, 64);
                }
            }
        }
    }
    String::new()
}

pub fn parse_transcript(path: &Path, cid: &str, source: &str) -> ParsedFile {
    let mut parsed = ParsedFile::default();
    let Ok(file) = File::open(path) else {
        return parsed;
    };
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut fallback_title = String::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for line_res in reader.lines() {
        let Ok(line) = line_res else { continue };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let ts = parse_json_ts(
            ev.get("created_at")
                .or_else(|| ev.get("timestamp"))
                .or_else(|| ev.get("createdAt")),
        );

        if fallback_title.is_empty() && ev.get("type").and_then(|v| v.as_str()) == Some("USER_INPUT") {
            if let Some(c) = ev.get("content").and_then(|v| v.as_str()) {
                fallback_title = extract_user_request_title(c, 64);
            }
        }

        if let Some(tcs) = ev.get("tool_calls").and_then(|v| v.as_array()) {
            if ts > 0 {
                for tc in tcs {
                    if tc.get("name").and_then(|v| v.as_str()) == Some("generate_image") {
                        parsed.records.push(UsageRecord {
                            ts,
                            source: source.to_string(),
                            session_id: cid.to_string(),
                            dedup_key: String::new(),
                            model: "generate_image".to_string(),
                            model_id: "generate_image".to_string(),
                            input_tokens: 0,
                            cache_read_tokens: 0,
                            cache_write_tokens: 0,
                            output_tokens: 0,
                            thinking_tokens: 0,
                            img_count: 1,
                            stream_sec: 0.0,
                            turn_idx: None,
                        });
                    }
                }
            }
        }

        let cm = ev.get("chatModel").and_then(|v| v.as_object());
        let usage = cm
            .and_then(|c| c.get("usage"))
            .and_then(|v| v.as_object())
            .or_else(|| ev.get("usage").and_then(|v| v.as_object()));

        let (inp, cache_read, cache_write, out, think) = if ev.get("input_tokens").is_some()
            || ev.get("cache_read_tokens").is_some()
            || ev.get("output_tokens").is_some()
        {
            (
                ev.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                ev.get("cache_read_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                ev.get("cache_write_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                ev.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
                ev.get("thinking_output_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
            )
        } else if let Some(u) = usage {
            (
                u.get("inputTokens").or_else(|| u.get("input_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
                u.get("cacheReadTokens").or_else(|| u.get("cache_read_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
                u.get("cacheWriteTokens").or_else(|| u.get("cache_write_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
                u.get("outputTokens").or_else(|| u.get("output_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
                u.get("thinkingOutputTokens").or_else(|| u.get("thinking_output_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
            )
        } else {
            continue;
        };

        if ts <= 0 || (inp + cache_read + cache_write + out) == 0 {
            continue;
        }

        let explicit_id = usage
            .and_then(|u| {
                u.get("responseId")
                    .or_else(|| u.get("response_id"))
                    .or_else(|| u.get("messageId"))
                    .or_else(|| u.get("message_id"))
            })
            .or_else(|| {
                ev.get("response_id")
                    .or_else(|| ev.get("responseId"))
                    .or_else(|| ev.get("message_id"))
                    .or_else(|| ev.get("messageId"))
            })
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let dedup_key = if let Some(eid) = explicit_id {
            if !seen_ids.insert(eid.clone()) {
                continue;
            }
            eid
        } else {
            String::new()
        };

        let raw_model_id = cm
            .and_then(|c| c.get("modelId").or_else(|| c.get("model")))
            .or_else(|| ev.get("modelId").or_else(|| ev.get("model")))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let raw_name = cm
            .and_then(|c| {
                c.get("modelDisplayName")
                    .or_else(|| c.get("responseModel"))
                    .or_else(|| c.get("model"))
            })
            .or_else(|| {
                ev.get("modelDisplayName")
                    .or_else(|| ev.get("responseModel"))
                    .or_else(|| ev.get("model"))
            })
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let model = normalize_model_name(&raw_name, 0, &raw_model_id);
        parsed.records.push(UsageRecord {
            ts,
            source: source.to_string(),
            session_id: cid.to_string(),
            dedup_key,
            model,
            model_id: raw_model_id,
            input_tokens: inp,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            output_tokens: out,
            thinking_tokens: think,
            img_count: 0,
            stream_sec: 0.0,
            turn_idx: None,
        });
    }

    if !fallback_title.is_empty() {
        parsed.session_meta.insert(
            cid.to_string(),
            SessionMeta {
                title: fallback_title,
                ..Default::default()
            },
        );
    }

    parsed
}
