pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod dsh;
pub mod gemini_cli;
pub mod opencode;
pub mod trae;

use crate::model::{AdapterKind, FileDescriptor, ParsedFile};
use chrono::DateTime;
use serde::Deserialize;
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
    pub magpie_config_dir: Option<PathBuf>,
    pub magpie_cache_dir: Option<PathBuf>,
    pub sources_config_path: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
struct SourcesOverrideFile {
    #[serde(default, alias = "antigravity_desktop", alias = "antigravity-desktop")]
    antigravity: Vec<String>,
    #[serde(default, alias = "antigravity-cli", alias = "agy")]
    antigravity_cli: Vec<String>,
    #[serde(default, alias = "orca_sessions", alias = "orca-sessions")]
    orca: Vec<String>,
    #[serde(default)]
    codex: Vec<String>,
    #[serde(default, alias = "claude-code", alias = "claude")]
    claude_code: Vec<String>,
    #[serde(
        default,
        alias = "cowork_3p",
        alias = "cowork-3p",
        alias = "claude_desktop",
        alias = "claude-desktop"
    )]
    cowork: Vec<String>,
    #[serde(default, alias = "deepseek_harness", alias = "deepseek-harness")]
    dsh: Vec<String>,
    #[serde(default, alias = "trae_cli", alias = "trae-cli", alias = "coco")]
    trae: Vec<String>,
    #[serde(default, alias = "open_code", alias = "open-code")]
    opencode: Vec<String>,
    #[serde(default, alias = "gemini-cli", alias = "gemini")]
    gemini_cli: Vec<String>,
    #[serde(default)]
    magpie: Option<String>,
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
            magpie_config_dir: None,
            magpie_cache_dir: None,
            sources_config_path: None,
        }
    }

    pub fn default_for_home() -> Self {
        let home = home_dir();
        let gemini = home.join(".gemini");

        // Antigravity Desktop / IDE
        let mut desktop_dirs = Vec::new();
        for key in ["ANTIGRAVITY_DIR", "ANTIGRAVITY_APP_DATA_DIR"] {
            for p in env_paths(key, &home) {
                push_unique(&mut desktop_dirs, p);
            }
        }
        push_unique(&mut desktop_dirs, gemini.join("antigravity"));
        let ide = gemini.join("antigravity-ide");
        if ide.is_dir() {
            push_unique(&mut desktop_dirs, ide);
        }

        // Antigravity CLI / ACP
        let mut cli_dirs = Vec::new();
        for p in env_paths("ANTIGRAVITY_CLI_DIR", &home) {
            push_unique(&mut cli_dirs, p);
        }
        push_unique(&mut cli_dirs, gemini.join("antigravity-cli"));
        let acp = gemini.join("antigravity-acp");
        if acp.is_dir() {
            push_unique(&mut cli_dirs, acp);
        }
        for p in env_paths("ANTIGRAVITY_EXTRA_DIRS", &home) {
            push_unique(&mut cli_dirs, p);
        }

        // Shared Gemini root relocation (e.g. ANTIGRAVITY_GEMINI_DIR)
        let mut gemini_cli_dirs = Vec::new();
        for root in env_paths("ANTIGRAVITY_GEMINI_DIR", &home) {
            push_unique(&mut desktop_dirs, root.join("antigravity"));
            let g_ide = root.join("antigravity-ide");
            if g_ide.is_dir() {
                push_unique(&mut desktop_dirs, g_ide);
            }
            push_unique(&mut cli_dirs, root.join("antigravity-cli"));
            let g_acp = root.join("antigravity-acp");
            if g_acp.is_dir() {
                push_unique(&mut cli_dirs, g_acp);
            }
            push_unique(&mut gemini_cli_dirs, root.join("tmp"));
        }

        // Orca agy-sessions
        let mut orca_parents = Vec::new();
        for p in env_paths("ORCA_AGY_SESSIONS_DIR", &home) {
            push_unique(&mut orca_parents, p);
        }
        for p in default_orca_parents(&home) {
            push_unique(&mut orca_parents, p);
        }

        // Codex CLI / App
        let mut codex_dirs = Vec::new();
        for root in env_paths("CODEX_HOME", &home) {
            push_root_with_subdirs(&mut codex_dirs, root, &["sessions", "archived_sessions"], true);
        }
        push_unique(&mut codex_dirs, home.join(".codex/sessions"));
        push_unique(&mut codex_dirs, home.join(".codex/archived_sessions"));

        // Claude Code
        let mut claude_dirs = Vec::new();
        for root in env_paths("CLAUDE_CONFIG_DIR", &home) {
            push_root_with_subdirs(&mut claude_dirs, root, &["projects"], true);
        }
        push_unique(&mut claude_dirs, home.join(".claude/projects"));

        // Cowork-3p / Claude Desktop
        let mut cowork_dirs = Vec::new();
        for key in ["COWORK_SESSIONS_DIR", "CLAUDE_DESKTOP_DIR"] {
            for root in env_paths(key, &home) {
                push_root_with_subdirs(&mut cowork_dirs, root, &["local-agent-mode-sessions"], true);
            }
        }
        #[cfg(target_os = "macos")]
        {
            push_unique(
                &mut cowork_dirs,
                home.join("Library/Application Support/Claude-3p/local-agent-mode-sessions"),
            );
            push_unique(
                &mut cowork_dirs,
                home.join("Library/Application Support/Claude/local-agent-mode-sessions"),
            );
        }
        #[cfg(target_os = "linux")]
        {
            push_unique(
                &mut cowork_dirs,
                home.join(".config/Claude-3p/local-agent-mode-sessions"),
            );
            push_unique(
                &mut cowork_dirs,
                home.join(".config/Claude/local-agent-mode-sessions"),
            );
        }
        #[cfg(target_os = "windows")]
        {
            for k in ["APPDATA", "LOCALAPPDATA"] {
                if let Ok(base) = std::env::var(k) {
                    if !base.trim().is_empty() {
                        let base_p = PathBuf::from(base.trim());
                        push_unique(
                            &mut cowork_dirs,
                            base_p.join("Claude-3p/local-agent-mode-sessions"),
                        );
                        push_unique(
                            &mut cowork_dirs,
                            base_p.join("Claude/local-agent-mode-sessions"),
                        );
                    }
                }
            }
            if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
                let pkgs_dir = PathBuf::from(local_appdata.trim()).join("Packages");
                if let Ok(entries) = std::fs::read_dir(&pkgs_dir) {
                    let mut pkgs: Vec<PathBuf> = entries
                        .flatten()
                        .filter(|e| {
                            e.file_name()
                                .to_string_lossy()
                                .to_ascii_lowercase()
                                .starts_with("claude_")
                        })
                        .map(|e| e.path())
                        .collect();
                    pkgs.sort();
                    for pkg in pkgs {
                        for rel in [
                            "LocalCache/Roaming/Claude-3p/local-agent-mode-sessions",
                            "LocalCache/Roaming/Claude/local-agent-mode-sessions",
                            "LocalCache/Local/Claude-3p/local-agent-mode-sessions",
                            "LocalCache/Local/Claude/local-agent-mode-sessions",
                        ] {
                            push_unique(&mut cowork_dirs, pkg.join(rel));
                        }
                    }
                }
            }
        }

        // DeepSeek Harness (dsh)
        let mut dsh_dirs = Vec::new();
        for key in ["DSH_SESSIONS_DIR", "DSH_HOME"] {
            for root in env_paths(key, &home) {
                push_root_with_subdirs(&mut dsh_dirs, root, &["sessions"], true);
            }
        }
        push_unique(&mut dsh_dirs, home.join(".dsh/sessions"));

        // Trae / Coco
        let mut trae_dirs = Vec::new();
        for key in ["TRAE_SESSIONS_DIR", "TRAE_HOME", "COCO_HOME"] {
            for root in env_paths(key, &home) {
                push_root_with_subdirs(&mut trae_dirs, root, &["sessions"], true);
            }
        }
        #[cfg(target_os = "macos")]
        {
            push_unique(&mut trae_dirs, home.join("Library/Caches/coco/sessions"));
            push_unique(
                &mut trae_dirs,
                home.join("Library/Application Support/Trae/sessions"),
            );
        }
        #[cfg(target_os = "windows")]
        {
            for k in ["LOCALAPPDATA", "APPDATA"] {
                if let Ok(base) = std::env::var(k) {
                    if !base.trim().is_empty() {
                        let base_p = PathBuf::from(base.trim());
                        push_unique(&mut trae_dirs, base_p.join("coco/sessions"));
                        push_unique(&mut trae_dirs, base_p.join("Trae/sessions"));
                        push_unique(&mut trae_dirs, base_p.join("Trae CN/sessions"));
                    }
                }
            }
        }
        push_unique(&mut trae_dirs, home.join(".trae/sessions"));
        push_unique(&mut trae_dirs, home.join(".coco/sessions"));

        // OpenCode
        let mut opencode_dirs = Vec::new();
        for root in env_paths("OPENCODE_DATA_DIR", &home) {
            push_root_with_subdirs(
                &mut opencode_dirs,
                root,
                &["storage/message", "opencode/storage/message"],
                true,
            );
        }
        if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg_data.trim();
            if !trimmed.is_empty() {
                push_unique(
                    &mut opencode_dirs,
                    expand_user_path(trimmed, &home).join("opencode/storage/message"),
                );
            }
        }
        #[cfg(target_os = "windows")]
        {
            for k in ["LOCALAPPDATA", "APPDATA"] {
                if let Ok(base) = std::env::var(k) {
                    if !base.trim().is_empty() {
                        push_unique(
                            &mut opencode_dirs,
                            PathBuf::from(base.trim()).join("opencode/storage/message"),
                        );
                    }
                }
            }
        }
        push_unique(&mut opencode_dirs, home.join(".local/share/opencode/storage/message"));

        // Gemini CLI
        for key in ["GEMINI_CLI_HOME", "GEMINI_HOME"] {
            for root in env_paths(key, &home) {
                push_root_with_subdirs(&mut gemini_cli_dirs, root, &["tmp", ".gemini/tmp"], true);
            }
        }
        push_unique(&mut gemini_cli_dirs, gemini.join("tmp"));

        // Magpie config & cache directories (auto-detected, no error if absent)
        let magpie_config_dir = std::env::var("MAGPIE_CONFIG_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| expand_user_path(&s, &home))
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                let base = std::env::var("XDG_CONFIG_HOME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| expand_user_path(&s, &home))
                    .unwrap_or_else(|| home.join(".config"));
                Some(base.join("magpie"))
            });
        let magpie_cache_dir = std::env::var("MAGPIE_CACHE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| expand_user_path(&s, &home))
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                let base = std::env::var("XDG_CACHE_HOME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| expand_user_path(&s, &home))
                    .unwrap_or_else(|| home.join(".cache"));
                Some(base.join("magpie"))
            });

        Self {
            antigravity_desktop_dirs: desktop_dirs,
            antigravity_cli_dirs: cli_dirs,
            orca_sessions_parents: orca_parents,
            codex_dirs,
            claude_dirs,
            cowork_dirs,
            dsh_dirs,
            trae_dirs,
            opencode_dirs,
            gemini_cli_dirs,
            magpie_config_dir,
            magpie_cache_dir,
            sources_config_path: Some(default_sources_config_path()),
        }
    }

    /// Returns a clone with custom entries from `sources.json` (if configured and valid) merged in.
    /// Hot-reloaded on every discovery pass so users can add relocated drives without restarting.
    pub fn resolved(&self) -> Self {
        let mut cfg = self.clone();
        let Some(ref path) = self.sources_config_path else {
            return cfg;
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return cfg;
        };
        let Ok(ov) = serde_json::from_str::<SourcesOverrideFile>(&raw) else {
            return cfg;
        };
        let home = home_dir();

        for s in ov.antigravity {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_unique(&mut cfg.antigravity_desktop_dirs, p);
            }
        }
        for s in ov.antigravity_cli {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_unique(&mut cfg.antigravity_cli_dirs, p);
            }
        }
        for s in ov.orca {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_unique(&mut cfg.orca_sessions_parents, p);
            }
        }
        for s in ov.codex {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_root_with_subdirs(&mut cfg.codex_dirs, p, &["sessions", "archived_sessions"], true);
            }
        }
        for s in ov.claude_code {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_root_with_subdirs(&mut cfg.claude_dirs, p, &["projects"], true);
            }
        }
        for s in ov.cowork {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_root_with_subdirs(&mut cfg.cowork_dirs, p, &["local-agent-mode-sessions"], true);
            }
        }
        for s in ov.dsh {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_root_with_subdirs(&mut cfg.dsh_dirs, p, &["sessions"], true);
            }
        }
        for s in ov.trae {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_root_with_subdirs(&mut cfg.trae_dirs, p, &["sessions"], true);
            }
        }
        for s in ov.opencode {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_root_with_subdirs(
                    &mut cfg.opencode_dirs,
                    p,
                    &["storage/message", "opencode/storage/message"],
                    true,
                );
            }
        }
        for s in ov.gemini_cli {
            let p = expand_user_path(&s, &home);
            if !p.as_os_str().is_empty() {
                push_root_with_subdirs(&mut cfg.gemini_cli_dirs, p, &["tmp", ".gemini/tmp"], true);
            }
        }
        if let Some(m) = ov.magpie {
            let p = expand_user_path(&m, &home);
            if !p.as_os_str().is_empty() {
                cfg.magpie_config_dir = Some(p);
            }
        }

        cfg
    }

    pub fn summary_roots(&self) -> Vec<(&'static str, Vec<PathBuf>)> {
        vec![
            ("antigravity", self.antigravity_desktop_dirs.clone()),
            ("antigravity-cli", self.antigravity_cli_dirs.clone()),
            ("orca", self.orca_sessions_parents.clone()),
            ("codex", self.codex_dirs.clone()),
            ("claude-code", self.claude_dirs.clone()),
            ("cowork-3p", self.cowork_dirs.clone()),
            ("deepseek-harness", self.dsh_dirs.clone()),
            ("trae-cli", self.trae_dirs.clone()),
            ("opencode", self.opencode_dirs.clone()),
            ("gemini-cli", self.gemini_cli_dirs.clone()),
        ]
    }
}

pub fn default_sources_config_path() -> PathBuf {
    let home = home_dir();
    if let Ok(v) = std::env::var("ATM_SOURCES_CONFIG") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return expand_user_path(trimmed, &home);
        }
    }
    let cfg_dir = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|s| expand_user_path(&s, &home))
        .unwrap_or_else(|| home.join(".config"))
        .join("agent-token-monitor");
    cfg_dir.join("sources.json")
}

pub fn home_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(v) = std::env::var("USERPROFILE") {
            let t = v.trim();
            if !t.is_empty() {
                return PathBuf::from(t);
            }
        }
        if let Ok(v) = std::env::var("HOME") {
            let t = v.trim();
            if !t.is_empty() {
                return PathBuf::from(t);
            }
        }
        if let (Ok(drive), Ok(path)) = (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH")) {
            let combined = format!("{}{}", drive.trim(), path.trim());
            if !combined.is_empty() {
                return PathBuf::from(combined);
            }
        }
        PathBuf::from(".")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(v) = std::env::var("HOME") {
            let t = v.trim();
            if !t.is_empty() {
                return PathBuf::from(t);
            }
        }
        if let Ok(v) = std::env::var("USERPROFILE") {
            let t = v.trim();
            if !t.is_empty() {
                return PathBuf::from(t);
            }
        }
        PathBuf::from(".")
    }
}

pub fn expand_user_path(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }

    // Expand Windows-style %VAR% placeholders.
    let mut expanded = String::with_capacity(trimmed.len());
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '%') {
                let end = i + 1 + rel_end;
                let var_name: String = chars[i + 1..end].iter().collect();
                if !var_name.is_empty() {
                    if let Ok(val) = std::env::var(&var_name) {
                        expanded.push_str(&val);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        expanded.push(chars[i]);
        i += 1;
    }

    // Expand leading ~ / ~/ / ~\.
    if expanded == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = expanded.strip_prefix("~/").or_else(|| expanded.strip_prefix("~\\")) {
        return home.join(rest);
    }
    PathBuf::from(expanded)
}

fn env_paths(key: &str, home: &Path) -> Vec<PathBuf> {
    let Ok(val) = std::env::var(key) else {
        return Vec::new();
    };
    std::env::split_paths(&val)
        .filter_map(|p| {
            let s = p.to_string_lossy();
            let expanded = expand_user_path(&s, home);
            if expanded.as_os_str().is_empty() {
                None
            } else {
                Some(expanded)
            }
        })
        .collect()
}

fn push_unique(out: &mut Vec<PathBuf>, path: PathBuf) {
    if path.as_os_str().is_empty() {
        return;
    }
    let norm = |p: &Path| -> String {
        let s = p.to_string_lossy();
        #[cfg(target_os = "windows")]
        {
            s.replace('\\', "/").to_lowercase()
        }
        #[cfg(not(target_os = "windows"))]
        {
            s.into_owned()
        }
    };
    let key = norm(&path);
    if !out.iter().any(|existing| norm(existing) == key) {
        out.push(path);
    }
}

fn push_root_with_subdirs(
    out: &mut Vec<PathBuf>,
    root: PathBuf,
    subdirs: &[&str],
    fallback_to_root: bool,
) {
    if root.as_os_str().is_empty() {
        return;
    }
    let leaf = root
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let already_leaf = subdirs.iter().any(|sub| {
        sub.rsplit(['/', '\\'])
            .next()
            .map(|sl| sl.eq_ignore_ascii_case(&leaf))
            .unwrap_or(false)
    });
    if already_leaf {
        push_unique(out, root);
        return;
    }
    let mut found_existing = false;
    for sub in subdirs {
        let candidate = root.join(sub);
        if candidate.is_dir() {
            found_existing = true;
        }
        push_unique(out, candidate);
    }
    if fallback_to_root && !found_existing {
        push_unique(out, root);
    }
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
                    let base = PathBuf::from(v.trim());
                    push_unique(&mut out, base.join("orca/agy-sessions"));
                    push_unique(&mut out, base.join("Orca/agy-sessions"));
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
    let canon = std::fs::canonicalize(&path)
        .unwrap_or_else(|_| path.clone())
        .to_string_lossy()
        .into_owned();
    #[cfg(target_os = "windows")]
    let path_key = format!("{}|{}", source, canon.to_lowercase());
    #[cfg(not(target_os = "windows"))]
    let path_key = format!("{}|{}", source, canon);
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
    let resolved = cfg.resolved();
    let mut files = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    let (ag_files, summaries, title_fallbacks) = antigravity::discover(&resolved, &mut seen_ids);
    files.extend(ag_files);
    files.extend(codex::discover(&resolved, &mut seen_ids));
    files.extend(claude::discover(&resolved, &mut seen_ids));
    files.extend(dsh::discover(&resolved, &mut seen_ids));
    files.extend(trae::discover(&resolved, &mut seen_ids));
    files.extend(opencode::discover(&resolved, &mut seen_ids));
    files.extend(gemini_cli::discover(&resolved, &mut seen_ids));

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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn sources_json_expands_tilde_env_aliases_and_subdirs() {
        let tmp = TempDir::new().unwrap();
        let codex_root = tmp.path().join("relocated-codex");
        std::fs::create_dir_all(codex_root.join("sessions")).unwrap();
        std::fs::create_dir_all(codex_root.join("archived_sessions")).unwrap();

        let test_var = "ATM_TEST_RELOC_ROOT_1";
        std::env::set_var(test_var, codex_root.to_string_lossy().as_ref());

        let sources_path = tmp.path().join("sources.json");
        let json = serde_json::json!({
            "codex": [format!("%{test_var}%")],
            "claude-code": ["~/my-claude"],
            "deepseek-harness": [tmp.path().join("dsh-data").to_string_lossy()],
            "cowork-3p": [tmp.path().join("cowork-root").join("local-agent-mode-sessions").to_string_lossy()]
        });
        std::fs::write(&sources_path, serde_json::to_string(&json).unwrap()).unwrap();

        let mut cfg = DiscoveryConfig::empty();
        cfg.sources_config_path = Some(sources_path);
        let resolved = cfg.resolved();

        assert!(resolved.codex_dirs.contains(&codex_root.join("sessions")));
        assert!(resolved.codex_dirs.contains(&codex_root.join("archived_sessions")));
        assert!(!resolved.codex_dirs.contains(&codex_root));

        let home = home_dir();
        assert!(resolved.claude_dirs.contains(&home.join("my-claude").join("projects")));
        assert!(resolved.dsh_dirs.contains(&tmp.path().join("dsh-data").join("sessions")));
        assert!(resolved.dsh_dirs.contains(&tmp.path().join("dsh-data")));
        assert!(resolved
            .cowork_dirs
            .contains(&tmp.path().join("cowork-root").join("local-agent-mode-sessions")));

        std::env::remove_var(test_var);
    }

    #[test]
    fn discover_all_follows_directory_junction_or_symlink() {
        let tmp = TempDir::new().unwrap();
        let target_dir = tmp.path().join("offloaded_codex");
        let scan_root = tmp.path().join("scan_root");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::create_dir_all(&scan_root).unwrap();
        std::fs::write(target_dir.join("rollout-test.jsonl"), "{}\n").unwrap();

        let link_path = scan_root.join("sessions");
        #[cfg(target_os = "windows")]
        {
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    link_path.to_string_lossy().as_ref(),
                    target_dir.to_string_lossy().as_ref(),
                ])
                .status()
                .expect("run mklink /J");
            assert!(status.success(), "mklink /J failed with status {status}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target_dir, &link_path).expect("create symlink");
        }

        let mut cfg = DiscoveryConfig::empty();
        cfg.codex_dirs.push(scan_root);
        let res = discover_all(&cfg);
        assert_eq!(res.files.len(), 1);
        assert_eq!(res.files[0].source, "codex");
        assert!(res.files[0]
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "rollout-test.jsonl"));
    }
}
