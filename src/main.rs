use agent_token_monitor::adapters::DiscoveryConfig;
use agent_token_monitor::default_paths;
use agent_token_monitor::engine::TelemetryEngine;
use agent_token_monitor::{fx, pricing, server};
use anyhow::Result;
use clap::{Parser, Subcommand};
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
    Scan {
        /// Print all resolved scan directories and sources.json status
        #[arg(short, long)]
        verbose: bool,
    },
    /// Fetch latest public model prices from OpenRouter into local cache
    PricingSync,
    /// Fetch latest USD->CNY exchange rate into local cache
    FxSync,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let (cache_db, pricing_override, or_cache, fx_cache) = default_paths();
    let discovery_cfg = DiscoveryConfig::default_for_home();
    let engine = Arc::new(TelemetryEngine::new(
        discovery_cfg.clone(),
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
        Commands::Scan { verbose } => {
            if verbose {
                if let Some(ref cfg_path) = discovery_cfg.sources_config_path {
                    let status = if cfg_path.is_file() { "found" } else { "not found" };
                    println!("sources.json: {} ({})", cfg_path.display(), status);
                }
                println!("Resolved scan roots:");
                for (label, dirs) in discovery_cfg.resolved().summary_roots() {
                    println!("  [{label}]");
                    if dirs.is_empty() {
                        println!("    [--] (none)");
                    } else {
                        for d in dirs {
                            let mark = if d.is_dir() { "OK" } else { "--" };
                            println!("    [{mark}] {}", d.display());
                        }
                    }
                }
                println!();
            }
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
