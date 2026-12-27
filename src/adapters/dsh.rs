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
        for entry in WalkDir::new(dir).follow_links(true).into_iter().flatten() {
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
    let mut session_title = String::new();
    let mut session_title_is_fallback = true;
    let mut user_title = String::new();
    let mut parent_id = String::new();
    let mut agent_name = String::new();
    let mut project = String::new();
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
        if ev_type == "session" {
            if parent_id.is_empty() {
                if let Some(p) = ev
                    .get("parentSession")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parent_id = p.to_string();
                }
            }
            if agent_name.is_empty() && !parent_id.is_empty() {
                agent_name = ev
                    .get("origin")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("subagent")
                    .to_string();
            }
            if project.is_empty() {
                if let Some(cwd) = ev
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    project = cwd.to_string();
                }
            }
            continue;
        }

        if ev_type == "session/title" {
            let raw_title = ev
                .get("data")
                .and_then(|d| d.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if !raw_title.is_empty() {
                let is_fallback = ev
                    .get("data")
                    .and_then(|d| d.get("source"))
                    .and_then(|s| s.get("kind"))
                    .and_then(|v| v.as_str())
                    == Some("fallback");
                if session_title.is_empty() || !is_fallback || session_title_is_fallback {
                    let cand = extract_user_request_title(raw_title, 64);
                    if !cand.is_empty() {
                        session_title = cand;
                        session_title_is_fallback = is_fallback;
                    }
                }
            }
            continue;
        }

        if ev_type == "user/message" {
            if user_title.is_empty() {
                if let Some(c) = ev
                    .get("data")
                    .and_then(|d| d.get("content"))
                    .or_else(|| {
                        ev.get("data")
                            .and_then(|d| d.get("message"))
                            .and_then(|m| m.get("content"))
                    })
                {
                    if let Some(s) = c.as_str() {
                        if !is_injected_user_text(s) {
                            user_title = extract_user_request_title(s, 64);
                        }
                    } else if let Some(arr) = c.as_array() {
                        for item in arr {
                            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                                if is_injected_user_text(t) {
                                    continue;
                                }
                                let cand = extract_user_request_title(t, 64);
                                if !cand.is_empty() {
                                    user_title = cand;
                                    break;
                                }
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

    let title = if !session_title.is_empty() {
        session_title
    } else {
        user_title
    };
    if !title.is_empty() || !parent_id.is_empty() || !agent_name.is_empty() || !project.is_empty() {
        parsed.session_meta.insert(
            session_id,
            SessionMeta {
                title,
                parent_id,
                agent_name,
                project,
            },
        );
    }

    parsed
}

fn is_injected_user_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<system-reminder>")
        || trimmed.starts_with("Current runtime context.")
        || trimmed.starts_with("Time sampled while preparing")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write_session_file(dir: &TempDir, folder: &str, lines: &[&str]) -> std::path::PathBuf {
        let session_dir = dir.path().join(folder);
        fs::create_dir_all(&session_dir).unwrap();
        let file = session_dir.join("session.v4.jsonl");
        fs::write(&file, lines.join("\n")).unwrap();
        file
    }

    #[test]
    fn prefers_provider_title_over_fallback_title() {
        let tmp = TempDir::new().unwrap();
        let file = write_session_file(
            &tmp,
            "session-abc12345",
            &[
                r#"{"type":"session","version":4,"id":"session-abc12345","cwd":"/tmp/ws"}"#,
                r#"{"type":"user/message","seq":1,"time":1797930577904,"data":{"content":[{"type":"text","text":"用 Three.js 做一座浮空岛 3D 场景"}]}}"#,
                r#"{"type":"session/title","seq":2,"time":1797930577909,"data":{"title":"用 Three.js 做一座浮空岛 3D","source":{"kind":"fallback"}}}"#,
                r#"{"type":"session/title","seq":3,"time":1797930579000,"data":{"title":"Floating Island Three.js Scene","source":{"kind":"provider","provider":"session-title-all-prompts-llm"}}}"#,
                r#"{"type":"session/title","seq":4,"time":1797930580000,"data":{"title":"should not overwrite provider","source":{"kind":"fallback"}}}"#,
            ],
        );

        let parsed = parse(&file, "deepseek-harness");
        let meta = parsed.session_meta.get("session-abc12345").unwrap();
        assert_eq!(meta.title, "Floating Island Three.js Scene");
        assert_eq!(meta.project, "/tmp/ws");
    }

    #[test]
    fn uses_fallback_session_title_when_no_provider_title() {
        let tmp = TempDir::new().unwrap();
        let file = write_session_file(
            &tmp,
            "session-fallback1",
            &[
                r#"{"type":"session/title","seq":1,"time":1797930577909,"data":{"title":"Model Eval 测试","source":{"kind":"fallback"}}}"#,
            ],
        );

        let parsed = parse(&file, "deepseek-harness");
        let meta = parsed.session_meta.get("session-fallback1").unwrap();
        assert_eq!(meta.title, "Model Eval 测试");
    }

    #[test]
    fn extracts_user_message_from_data_content_ignoring_injected_blocks() {
        let tmp = TempDir::new().unwrap();
        let file = write_session_file(
            &tmp,
            "session-usercontent",
            &[
                r#"{"type":"user/message","seq":1,"time":1797930577904,"data":{"content":[{"type":"text","text":"<system-reminder>\nworkspace instructions\n</system-reminder>"}]}}"#,
                r#"{"type":"user/message","seq":2,"time":1797930577905,"data":{"content":[{"type":"text","text":"Current runtime context. This snapshot supersedes earlier ones."}]}}"#,
                r#"{"type":"user/message","seq":3,"time":1797930577906,"data":{"content":[{"type":"text","text":"Fix DSH session title extraction"}]}}"#,
            ],
        );

        let parsed = parse(&file, "deepseek-harness");
        let meta = parsed.session_meta.get("session-usercontent").unwrap();
        assert_eq!(meta.title, "Fix DSH session title extraction");
    }

    #[test]
    fn supports_legacy_nested_user_message_content() {
        let tmp = TempDir::new().unwrap();
        let file = write_session_file(
            &tmp,
            "session-legacy1",
            &[
                r#"{"type":"user/message","seq":1,"time":1797930577904,"data":{"message":{"content":"Legacy prompt title"}}}"#,
            ],
        );

        let parsed = parse(&file, "deepseek-harness");
        let meta = parsed.session_meta.get("session-legacy1").unwrap();
        assert_eq!(meta.title, "Legacy prompt title");
    }

    #[test]
    fn extracts_parent_session_origin_and_cwd_from_session_header() {
        let tmp = TempDir::new().unwrap();
        let file = write_session_file(
            &tmp,
            "child-uuid-1",
            &[
                r#"{"type":"session","version":4,"id":"child-uuid-1","cwd":"/Users/zippo/Documents/AI Infra","parentSession":"session-root-1","origin":"subagent","delegationDepth":1}"#,
            ],
        );

        let parsed = parse(&file, "deepseek-harness");
        let meta = parsed.session_meta.get("child-uuid-1").unwrap();
        assert_eq!(meta.parent_id, "session-root-1");
        assert_eq!(meta.agent_name, "subagent");
        assert_eq!(meta.project, "/Users/zippo/Documents/AI Infra");
    }
}
