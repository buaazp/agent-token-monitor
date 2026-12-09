# Architecture — Agent Token Monitor

## Overview

`agent-token-monitor` is structured as a single static Rust binary embedding the HTML/CSS/JS frontend (`include_str!("../web/index.html")`), paired with a lightweight Swift Cocoa + `WKWebView` + `NSStatusBar` wrapper on macOS.

```text
agent-token-monitor/
├── Cargo.toml
├── build.sh                         # Release build + icns + Swift wrapper -> /Applications/AgentTokenMonitor.app
├── macos/
│   └── AgentTokenMonitorApp.swift   # Menu bar telemetry, customizable window/metrics & WKWebView shell
├── web/
│   └── index.html                   # Embedded single-file dark dashboard UI
├── docs/
│   ├── ARCHITECTURE.md
│   └── assets/                      # Dashboard screenshots used in READMEs
└── src/
    ├── main.rs                      # Clap CLI (serve, stats, scan, pricing-sync, fx-sync)
    ├── model.rs                     # Unified UsageRecord (with stream_sec), SessionMeta, API payloads
    ├── cache.rs                     # SQLite WAL + in-memory file signature cache (PARSER_VERSION = 3)
    ├── pricing.rs                   # Model normalization, builtin rates, pricing.json, OpenRouter sync
    ├── fx.rs                        # USD->CNY FX sync (Frankfurter ECB -> ExchangeRate-API + atomic cache)
    ├── protobuf.rs                  # Zero-dep Antigravity protobuf + SQLite RO WAL reader
    ├── engine.rs                    # Rayon parallel scan, global dedup, TPS/cost aggregation & CSV builder
    ├── server.rs                    # Axum HTTP server (binds port before async cache warmup)
    └── adapters/
        ├── mod.rs                   # DiscoveryConfig, zstd/plain reader, inode identity
        ├── antigravity.rs           # Desktop/IDE + agy CLI/ACP/Orca + transcript fallback
        ├── codex.rs                 # Codex rollout .jsonl / .jsonl.zst + token_count fallback
        ├── claude.rs                # Claude Code + Cowork-3p streaming chunk dedup
        ├── dsh.rs                   # DeepSeek Harness session*.jsonl.zstd + stream delta duration
        ├── trae.rs                  # Trae / Coco traces.jsonl
        ├── opencode.rs              # OpenCode message JSONs
        └── gemini_cli.rs            # Gemini CLI session JSONs
```

## Caching & Deduplication Guarantees

1. **Inode-Based File Identity (`stat_identity` / `path_identity_key`)**:
   - Uses `(st_dev, st_ino)` on Unix so macOS case-insensitive APFS aliases (e.g. `orca` vs `Orca`) or symlinks are never scanned twice.
   - Empty 0-byte `-wal` sidecars are normalized to `(0, 0)` so read-only SQLite opens never trigger spurious cache invalidation.
2. **Two-Tier Cache (`ScanCache`, `PARSER_VERSION = 3`)**:
   - Startup preloads `~/.cache/agent-token-monitor/scan_cache.db` into memory (`HashMap`).
   - Subsequent polls compare `(dev, ino, mtime_ns, size, wal_mtime_ns, wal_size)` purely in memory; unchanged files require zero SQLite queries and zero disk reads.
   - Cache misses are parsed in parallel via `rayon::into_par_iter()` and written back in a single SQLite transaction.
   - `/api/stats?refresh=false` allows multi-window status bar updates to query cached snapshots in memory without triggering redundant filesystem walks.
3. **Per-Adapter & Global Deduplication**:
   - **Antigravity**: `.db` takes precedence over `brain/*/transcript.jsonl`; if `.db` yields 0 records (e.g., empty/corrupt), automatically falls back to `transcript.jsonl`.
   - **Codex**: `token_usage_record` takes precedence over `event_msg.token_count`, `uncached_input = input_tokens - cached_input_tokens - cache_write_input_tokens`, and `response_id` deduplicates across `sessions/` and `archived_sessions/`.
   - **Claude Code / Cowork-3p**: Keeps only the final streaming chunk per `requestId`/`message.id` and accounts `cache_creation_input_tokens` separately under `cache_write`.
4. **Non-Blocking Startup**:
   - `server::run_server` binds `127.0.0.1:18924` before spawning `engine.refresh_snapshot()` on a blocking thread pool task, ensuring `/api/health` and `/` return immediately.

## Streaming TPS, FX Rates & Menu Bar Sync

- **Streaming Duration & TPS**:
  - `protobuf.rs` decodes `gen_metadata` message field `12` (`seconds + nanos / 1e9`) into `UsageRecord.stream_sec`.
  - `adapters/dsh.rs` computes `(last_chunk.time - first_chunk.time) / 1000.0` across `data.stream`.
  - `engine.rs` aggregates `avg_tps` (weighted `sum(output_tokens) / sum(stream_sec)`) and `latest_tps` while filtering samples `< 0.5s` or `> 1000 TPS` outliers.
- **USD→CNY FX Failover (`src/fx.rs`)**:
  - `GET /api/fx` serves the cached rate from `~/.cache/agent-token-monitor/fx_rates.json` (falling back to built-in `7.20`).
  - `POST /api/fx/refresh` and CLI `fx-sync` query Frankfurter (`api.frankfurter.dev/v1/latest?base=USD`), fail over to ExchangeRate-API (`open.er-api.com/v6/latest/USD`), and persist atomically.
- **WKWebView ↔ NSStatusBar Bridge**:
  - `web/index.html` posts `{ action: "syncPrefs", preset, customStart, customEnd, tz, currency, fxRate }` via `window.webkit.messageHandlers.agentTokenMonitor`.
  - Selecting a window preset from the native status bar menu calls `window.__atmApplyPrefsFromNative({ preset })` back into `WKWebView`; selecting `📅 · 自定义区间` opens the dashboard window for date-range editing.
