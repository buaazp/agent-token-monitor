pub mod adapters;
pub mod cache;
pub mod engine;
pub mod fx;
pub mod magpie;
pub mod model;
pub mod pricing;
pub mod protobuf;
pub mod server;

use adapters::home_dir;
use std::path::PathBuf;

pub fn default_paths() -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let home = home_dir();
    let cache_dir = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache"))
        .join("agent-token-monitor");
    let cfg_dir = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("agent-token-monitor");

    (
        cache_dir.join("scan_cache.db"),
        cfg_dir.join("pricing.json"),
        cache_dir.join("openrouter_pricing.json"),
        cache_dir.join("fx_rates.json"),
    )
}
