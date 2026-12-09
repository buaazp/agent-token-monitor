pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod dsh;
pub mod gemini_cli;
pub mod opencode;
pub mod trae;

use crate::model::{AdapterKind, FileDescriptor, ParsedFile};
use chrono::DateTime;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct DiscoveryConfig {
    pub antigravity_desktop_dirs: Vec<PathBuf>,
    pub antigravity_cli_dirs: Vec<PathBuf>,
    pub orca_sessions_parents: Vec<PathBuf>,
    pub codex_dirs: Vec<PathBuf>,
    pub claude_dirs: Vec<PathBuf>,
    pub cowork_dirs: Vec<PathBuf>,
    pub dsh_dirs: Vec<PathBuf>,
    pub trae_dirs: Vec<PathBuf>,
    pub opencode_dirs: Vec<PathBuf>,
    pub gemini_cli_dirs: Vec<PathBuf>,
}

impl DiscoveryConfig {
    #[cfg(test)]
    pub fn empty() -> Self {
        Self {
            antigravity_desktop_dirs: Vec::new(),
            antigravity_cli_dirs: Vec::new(),
            orca_sessions_parents: Vec::new(),
            codex_dirs: Vec::new(),
            claude_dirs: Vec::new(),
            cowork_dirs: Vec::new(),
            dsh_dirs: Vec::new(),
            trae_dirs: Vec::new(),
            opencode_dirs: Vec::new(),
            gemini_cli_dirs: Vec::new(),
        }
    }

    pub fn default_for_home() -> Self {
        let home = home_dir();
        let gemini = home.join(".gemini");

        let ag_desktop = std::env::var("ANTIGRAVITY_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| gemini.join("antigravity"));
        let ag_cli = std::env::var("ANTIGRAVITY_CLI_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| gemini.join("antigravity-cli"));

        let mut desktop_dirs = vec![ag_desktop];
        let ide = gemini.join("antigravity-ide");
        if ide.is_dir() {
            desktop_dirs.push(ide);
        }

        let mut cli_dirs = vec![ag_cli];
        let acp = gemini.join("antigravity-acp");
        if acp.is_dir() {
            cli_dirs.push(acp);
        }
        if let Ok(extra) = std::env::var("ANTIGRAVITY_EXTRA_DIRS") {
            for p in std::env::split_paths(&extra) {
                if !p.as_os_str().is_empty() {
                    cli_dirs.push(p);
                }
            }
        }

        let orca_parents = if let Ok(v) = std::env::var("ORCA_AGY_SESSIONS_DIR") {
            std::env::split_paths(&v)
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        } else {
            default_orca_parents(&home)
        };

        let mut cowork_dirs = Vec::new();
        #[cfg(target_os = "macos")]
        {
            cowork_dirs.push(home.join("Library/Application Support/Claude-3p/local-agent-mode-sessions"));
            cowork_dirs.push(home.join("Library/Application Support/Claude/local-agent-mode-sessions"));
        }
        #[cfg(target_os = "linux")]
        {
            cowork_dirs.push(home.join(".config/Claude-3p/local-agent-mode-sessions"));
            cowork_dirs.push(home.join(".config/Claude/local-agent-mode-sessions"));
        }
        #[cfg(target_os = "windows")]
        if let Ok(appdata) = std::env::var("APPDATA") {
            cowork_dirs.push(PathBuf::from(&appdata).join("Claude-3p/local-agent-mode-sessions"));
            cowork_dirs.push(PathBuf::from(&appdata).join("Claude/local-agent-mode-sessions"));
        }

        let mut trae_dirs = Vec::new();
        #[cfg(target_os = "macos")]
        {
            trae_dirs.push(home.join("Library/Caches/coco/sessions"));
        }
        trae_dirs.push(home.join(".trae/sessions"));
        trae_dirs.push(home.join(".coco/sessions"));

        let xdg_data = std::env::var("XDG_DATA_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));

        Self {
            antigravity_desktop_dirs: desktop_dirs,
            antigravity_cli_dirs: cli_dirs,
            orca_sessions_parents: orca_parents,
            codex_dirs: vec![home.join(".codex/sessions"), home.join(".codex/archived_sessions")],
            claude_dirs: vec![home.join(".claude/projects")],
            cowork_dirs,
            dsh_dirs: vec![home.join(".dsh/sessions")],
            trae_dirs,
            opencode_dirs: vec![xdg_data.join("opencode/storage/message")],
            gemini_cli_dirs: vec![gemini.join("tmp")],
        }
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn default_orca_parents(home: &Path) -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            home.join("Library/Application Support/orca/agy-sessions"),
            home.join("Library/Application Support/Orca/agy-sessions"),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let mut out = Vec::new();
        for k in ["APPDATA", "LOCALAPPDATA"] {
            if let Ok(v) = std::env::var(k) {
                if !v.trim().is_empty() {
                    out.push(PathBuf::from(v).join("orca/agy-sessions"));
                }
            }
        }
        out
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let cfg = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let data = std::env::var("XDG_DATA_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));
        vec![cfg.join("orca/agy-sessions"), data.join("orca/agy-sessions")]
    }
}

/// Canonical inode identity (or normalized path fallback) immune to symlinks and APFS case variants.
pub fn stat_identity(path: &Path) -> Option<(u64, u64, i64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((
            meta.dev(),
            meta.ino(),
            meta.mtime() * 1_000_000_000 + meta.mtime_nsec(),
            meta.len(),
        ))
    }
    #[cfg(not(unix))]
    {
        let mt = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        Some((0, 0, mt, meta.len()))
    }
}

pub fn path_identity_key(path: &Path) -> String {
    if let Some((dev, ino, _, _)) = stat_identity(path) {
        if ino != 0 {
            return format!("ino:{dev}:{ino}");
        }
    }
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    abs.to_string_lossy().to_lowercase()
}

pub fn stat_wal(db_path: &Path) -> (i64, u64) {
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    if let Some((_, _, mtime_ns, size)) = stat_identity(&wal_path) {
        if size == 0 {
            (0, 0)
        } else {
            (mtime_ns, size)
        }
    } else {
        (0, 0)
    }
}

pub fn make_descriptor(
    path: PathBuf,
    source: &str,
    kind: AdapterKind,
    extra_key: String,
    include_wal: bool,
) -> Option<FileDescriptor> {
    let (dev, ino, mtime_ns, size) = stat_identity(&path)?;
    let (wal_mtime_ns, wal_size) = if include_wal {
        stat_wal(&path)
    } else {
        (0, 0)
    };
    let path_key = format!(
        "{}|{}",
        source,
        std::fs::canonicalize(&path)
            .unwrap_or_else(|_| path.clone())
            .to_string_lossy()
    );
    Some(FileDescriptor {
        path,
        path_key,
        source: source.to_string(),
        kind,
        dev,
        ino,
        mtime_ns,
        size,
        wal_mtime_ns,
        wal_size,
        extra_key,
    })
}

pub fn open_text_reader(path: &Path) -> anyhow::Result<Box<dyn BufRead>> {
    let file = File::open(path)?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.ends_with(".zst") || name.ends_with(".zstd") {
        let dec = zstd::stream::read::Decoder::new(file)?;
        Ok(Box::new(BufReader::with_capacity(64 * 1024, dec)))
    } else {
        Ok(Box::new(BufReader::with_capacity(64 * 1024, file)))
    }
}

pub fn read_text_lossy(path: &Path) -> anyhow::Result<String> {
    let mut reader = open_text_reader(path)?;
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

pub fn parse_iso_ts(raw: &str) -> i64 {
    let s = raw.trim();
    if s.is_empty() {
        return 0;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return dt.timestamp();
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return naive.and_utc().timestamp();
    }
    0
}

pub fn parse_json_ts(v: Option<&serde_json::Value>) -> i64 {
    let Some(v) = v else { return 0 };
    if let Some(s) = v.as_str() {
        return parse_iso_ts(s);
    }
    if let Some(n) = v.as_i64() {
        return if n > 10_000_000_000 { n / 1000 } else { n };
    }
    if let Some(f) = v.as_f64() {
        let n = f as i64;
        return if n > 10_000_000_000 { n / 1000 } else { n };
    }
    0
}

pub fn extract_user_request_title(content: &str, max_chars: usize) -> String {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let slice = if let Some(start) = trimmed.find("<USER_REQUEST>") {
        let after = &trimmed[start + "<USER_REQUEST>".len()..];
        if let Some(end) = after.find("</USER_REQUEST>") {
            &after[..end]
        } else {
            after
        }
    } else {
        trimmed
    };
    let clean: String = slice.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return String::new();
    }
    let count = clean.chars().count();
    if count > max_chars {
        let mut s: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        clean
    }
}

pub struct DiscoveryResult {
    pub files: Vec<FileDescriptor>,
    pub antigravity_summaries: Vec<(String, PathBuf)>,
    pub antigravity_title_fallbacks: Vec<(String, String, PathBuf)>,
}

pub fn discover_all(cfg: &DiscoveryConfig) -> DiscoveryResult {
    let mut files = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    let (ag_files, summaries, title_fallbacks) = antigravity::discover(cfg, &mut seen_ids);
    files.extend(ag_files);
    files.extend(codex::discover(cfg, &mut seen_ids));
    files.extend(claude::discover(cfg, &mut seen_ids));
    files.extend(dsh::discover(cfg, &mut seen_ids));
    files.extend(trae::discover(cfg, &mut seen_ids));
    files.extend(opencode::discover(cfg, &mut seen_ids));
    files.extend(gemini_cli::discover(cfg, &mut seen_ids));

    DiscoveryResult {
        files,
        antigravity_summaries: summaries,
        antigravity_title_fallbacks: title_fallbacks,
    }
}

pub fn parse_file(desc: &FileDescriptor) -> ParsedFile {
    match desc.kind {
        AdapterKind::AntigravityDb => crate::protobuf::parse_antigravity_db(&desc.path, &desc.source),
        AdapterKind::AntigravityTranscript => {
            antigravity::parse_transcript(&desc.path, &desc.extra_key, &desc.source)
        }
        AdapterKind::Codex => codex::parse(&desc.path, &desc.source),
        AdapterKind::Claude => claude::parse(&desc.path, &desc.source, &desc.extra_key),
        AdapterKind::Dsh => dsh::parse(&desc.path, &desc.source),
        AdapterKind::Trae => trae::parse(&desc.path, &desc.source),
        AdapterKind::OpenCode => opencode::parse(&desc.path, &desc.source),
        AdapterKind::GeminiCli => gemini_cli::parse(&desc.path, &desc.source),
    }
}
