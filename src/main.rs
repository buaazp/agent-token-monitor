mod adapters;
mod cache;
mod engine;
mod fx;
mod model;
mod pricing;
mod protobuf;
mod server;

use adapters::{home_dir, DiscoveryConfig};
use anyhow::Result;
use clap::{Parser, Subcommand};
use engine::TelemetryEngine;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "agent-token-monitor", version, about = "Local-first multi-agent Token & API value monitor")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the HTTP telemetry server & web dashboard
    Serve {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 18924)]
        port: u16,
    },
    /// Print aggregated token and cost statistics to the terminal
    Stats {
        #[arg(long, default_value = "today")]
        preset: String,
        #[arg(long, default_value = "all")]
        source: String,
        #[arg(long)]
        json: bool,
    },
    /// Run a scan across all local agent directories and show timing
    Scan,
    /// Fetch latest public model prices from OpenRouter into local cache
    PricingSync,
    /// Fetch latest USD->CNY exchange rate into local cache
    FxSync,
}

fn default_paths() -> (PathBuf, PathBuf, PathBuf, PathBuf) {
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

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let (cache_db, pricing_override, or_cache, fx_cache) = default_paths();
    let engine = Arc::new(TelemetryEngine::new(
        DiscoveryConfig::default_for_home(),
        Some(&cache_db),
        pricing_override,
        or_cache,
        fx_cache,
    )?);

    match cli.command.unwrap_or(Commands::Serve {
        host: "127.0.0.1".to_string(),
        port: 18924,
    }) {
        Commands::Serve { host, port } => {
            server::run_server(engine, &host, port).await?;
        }
        Commands::Scan => {
            let (files, recs, ms) = engine.refresh_snapshot();
            let payload = engine.compute_payload("today", "all", None, None, None, false);
            println!(
                "Scanned {} files -> {} unique calls in {:.2}ms (reparsed={}, today={:.2}M tok, ${:.2})",
                files,
                recs,
                ms,
                payload.meta.reparsed,
                payload.summary.grand_total as f64 / 1e6,
                payload.summary.cost_total
            );
            let mut tools = payload.meta.sources.values().collect::<Vec<_>>();
            tools.sort_by(|a, b| b.tokens.cmp(&a.tokens));
            for t in tools {
                println!(
                    "  {:18} files={:4} today_calls={:5} today_tok={:7.2}M today_cost=${:.2}",
                    t.label,
                    t.files_count,
                    t.calls,
                    t.tokens as f64 / 1e6,
                    t.cost_usd
                );
            }
        }
        Commands::Stats {
            preset,
            source,
            json,
        } => {
            let payload = engine.compute_payload(&preset, &source, None, None, None, true);
            if json {
                println!("{}", serde_json::to_string_pretty(&payload)?);
            } else {
                println!(
                    "[{}] {} ({} ~ {}) | calls={} | tokens={:.2}M | cost=${:.2} (no-cache=${:.2})",
                    payload.meta.source,
                    payload.meta.range_label,
                    payload.meta.start_str,
                    payload.meta.end_str,
                    payload.summary.calls,
                    payload.summary.grand_total as f64 / 1e6,
                    payload.summary.cost_total,
                    payload.summary.no_cache_total
                );
                println!("\nTools:");
                for t in &payload.tools {
                    println!(
                        "  {:18} calls={:5} total={:7.2}M cost=${:7.2} cache_hit={:.1}%",
                        t.label,
                        t.calls,
                        t.total as f64 / 1e6,
                        t.cost_usd,
                        t.cache_hit_rate
                    );
                }
                println!("\nTop Models:");
                for m in payload.models.iter().take(10) {
                    println!(
                        "  {:32} calls={:5} total={:7.2}M cost=${:.2}",
                        m.name,
                        m.calls,
                        m.total as f64 / 1e6,
                        m.cost_usd
                    );
                }
            }
        }
        Commands::PricingSync => {
            let val = pricing::fetch_openrouter_models().await?;
            let res = engine.apply_openrouter_pricing(&val)?;
            println!(
                "Synced {} OpenRouter model rates at {}",
                res.models_synced, res.updated_at
            );
        }
        Commands::FxSync => {
            let (source, rate, date) = fx::fetch_live_usd_cny().await?;
            let res = engine.apply_fx_rate(source, rate, date)?;
            println!(
                "Synced USD->CNY rate {:.4} from {} (date={}, at={})",
                res.rate, res.source, res.date, res.fetched_at
            );
        }
    }

    Ok(())
}
