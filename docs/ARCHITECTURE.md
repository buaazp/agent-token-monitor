# Architecture — Agent Token Monitor

## Overview

`agent-token-monitor` is structured as a single static Rust binary embedding the HTML/CSS/JS frontend (`include_str!("../web/index.html")`), paired with a lightweight Swift Cocoa + `WKWebView` + `NSStatusBar` wrapper on macOS.

```text
agent-token-monitor/
├── Cargo.toml
├── build.sh                         # Release build + icns + Swift wrapper -> /Applications/AgentTokenMonitor.app
├── macos/
│   └── AgentTokenMonitorApp.swift   # Menu bar summary + WKWebView shell with retry
├── web/
│   └── index.html                   # Embedded single-file dashboard UI
├── docs/
│   └── ARCHITECTURE.md
└── src/
    ├── main.rs                      # Clap CLI (serve, stats, scan, pricing-sync)
    ├── model.rs                     # Unified UsageRecord, SessionMeta, API payload structs
    ├── cache.rs                     # SQLite WAL + in-memory file signature cache
    ├── pricing.rs                   # Model normalization, builtin rates, pricing.json, OpenRouter sync
    ├── protobuf.rs                  # Zero-dep Antigravity protobuf + SQLite RO WAL reader
    ├── engine.rs                    # Rayon parallel scan, global dedup, aggregation & CSV builder
    ├── server.rs                    # Axum HTTP server (binds port before async cache warmup)
    └── adapters/
        ├── mod.rs                   # DiscoveryConfig, zstd/plain reader, inode identity
        ├── antigravity.rs           # Desktop/IDE + agy CLI/ACP/Orca + transcript fallback
        ├── codex.rs                 # Codex rollout .jsonl / .jsonl.zst + token_count fallback
        ├── claude.rs                # Claude Code + Cowork-3p streaming chunk dedup
        ├── dsh.rs                   # DeepSeek Harness session*.jsonl.zstd
        ├── trae.rs                  # Trae / Coco traces.jsonl
        ├── opencode.rs              # OpenCode message JSONs
        └── gemini_cli.rs            # Gemini CLI session JSONs
```

## Caching & Deduplication Guarantees

1. **Inode-based File Identity (`stat_identity` / `path_identity_key`)**:
   - Uses `(st_dev, st_ino)` on Unix so macOS case-insensitive APFS aliases (e.g. `orca` vs `Orca`) or symlinks are never scanned twice.
2. **Two-Tier Cache (`ScanCache`)**:
   - Startup preloads `~/.cache/agent-token-monitor/scan_cache.db` into memory (`HashMap`).
   - Subsequent polls compare `(dev, ino, mtime_ns, size, wal_mtime_ns, wal_size)` purely in memory; unchanged files require zero SQLite queries and zero disk reads.
   - Cache misses are parsed in parallel via `rayon::into_par_iter()` and written back in a single SQLite transaction.
3. **Per-Adapter & Global Deduplication**:
   - **Antigravity**: `.db` takes precedence over `brain/*/transcript.jsonl`; if `.db` yields 0 records (e.g., empty/corrupt), automatically falls back to `transcript.jsonl`.
   - **Codex**: `token_usage_record` takes precedence over `event_msg.token_count`, `uncached_input = input_tokens - cached_input_tokens - cache_write_input_tokens`, and `response_id` deduplicates across `sessions/` and `archived_sessions/`.
   - **Claude Code / Cowork-3p**: Keeps only the final streaming chunk per `requestId`/`message.id` and accounts `cache_creation_input_tokens` separately under `cache_write`.
4. **Non-Blocking Startup**:
   - `server::run_server` binds `127.0.0.1:18924` before spawning `engine.refresh_snapshot()` on a blocking thread pool task, ensuring `/api/health` and `/` return immediately.
