<div align="center">

# ⚡ Agent Token Monitor

**High-Performance, Local-First Multi-Agent Token & API Value Telemetry Server + Native macOS App**

[简体中文](README.md) | English

![Rust](https://img.shields.io/badge/Rust-1.75%2B-orange?logo=rust)
![macOS](https://img.shields.io/badge/macOS-12%2B-black?logo=apple)
![License](https://img.shields.io/badge/License-MIT-blue)

</div>

A local, read-only telemetry engine built in **Rust** (`axum` + `rayon` + `rusqlite` + `zstd`) with an embedded zero-CDN dark web dashboard (`http://127.0.0.1:18924`) and a lightweight native Cocoa / `WKWebView` / `NSStatusBar` macOS application (`AgentTokenMonitor.app`). Track token throughput, cache efficiency, estimated API value, and streaming TPS across all your local AI coding agents in one place.

---

## Screenshots

![Dashboard Overview](docs/assets/dashboard-overview.png)

![Models, Trend & Multi-Agent Tools](docs/assets/dashboard-analytics.png)

---

## Features

- **Fast Parallel Scanning & Two-Tier Cache**
  - Parses thousands of `.db`, `.jsonl`, and `.jsonl.zst`/`.zstd` session files concurrently using `rayon`.
  - Maintains an in-memory map backed by a persistent SQLite WAL cache (`~/.cache/agent-token-monitor/scan_cache.db`) keyed on `(dev, ino, mtime_ns, size, wal_mtime_ns, wal_size)` for sub-200ms incremental refreshes.
  - Uses Unix `(st_dev, st_ino)` identity to avoid double-counting APFS case-insensitive path aliases or symlinks.
- **Auto-Discovery Across 9 Local Agent Sources (Read-Only)**
  - Automatically scans Antigravity Desktop / IDE, `agy` CLI / ACP / Orca, OpenAI Codex, Claude Code, Claude Cowork-3p, DeepSeek Harness (`dsh`), Trae / Coco, OpenCode, and Gemini CLI with zero configuration.
- **Three-Layer Accurate Pricing (with `cache_write`)**
  - Built-in real API rates for Gemini 4, Claude 4.5/5.5, GPT-5/6/Codex, and DeepSeek, tracking uncached input, `cache_read`, `cache_write`, output/thinking tokens, and image generation costs.
  - Supports hot-reloaded user overrides via `~/.config/agent-token-monitor/pricing.json` plus manual OpenRouter catalog synchronization.
- **Live USD→CNY FX Sync**
  - Fetches live rates from Frankfurter (ECB) with automatic ExchangeRate-API fallback, atomically cached to `~/.cache/agent-token-monitor/fx_rates.json`, alongside direct inline manual rate editing.
- **Streaming Throughput (TPS) Analytics**
  - Extracts generation duration from Antigravity Protobuf `gen_metadata` and DeepSeek Harness stream chunks to compute weighted average and latest TPS.
- **Native macOS App & Bidirectional Menu Bar Sync**
  - Freely compose menu bar metrics (**Tokens** / **Cost** / **TPS**) or switch to a minimal `⚡` icon.
  - Time window (`1D` / `7D` / `1W` / `24h` / `5h` / `1h` / `ALL` / `📅` custom range), currency (`$ USD` / `¥ CNY`), and FX rate stay synchronized in real time between the dashboard window and the macOS menu bar.
- **Privacy-First & Zero External CDNs**
  - All HTML/CSS/JS is compiled directly into the static Rust binary. Offline by default—outbound HTTPS requests happen only when you explicitly click price sync or FX refresh.

---

## Supported Local Agent Sources

Automatically follows symlinks and Windows NTFS directory junctions (`mklink /J` / `mklink /D`).

| Source ID | Agent / Tool | Discovered Local Paths & Formats |
| --- | --- | --- |
| `antigravity` | Antigravity Desktop / IDE | `~/.gemini/antigravity`, `~/.gemini/antigravity-ide` (`conversations/*.db` WAL Protobuf + `brain/*/transcript.jsonl`) |
| `antigravity-cli` | `agy` CLI / ACP / Orca | `~/.gemini/antigravity-cli`, `~/.gemini/antigravity-acp`, Orca `agy-sessions/*` (macOS `~/Library/Application Support`, Windows `%APPDATA%` / `%LOCALAPPDATA%`) |
| `codex` | OpenAI Codex CLI / App | `~/.codex/sessions`, `~/.codex/archived_sessions` (`*.jsonl`, `*.jsonl.zst` with cross-archive `response_id` dedup) |
| `claude-code` | Claude Code | `~/.claude/projects/**/*.jsonl` (streaming chunk dedup by `requestId` + `cache_creation_input_tokens`) |
| `cowork-3p` | Claude Cowork-3p | macOS `~/Library/Application Support/Claude{,-3p}/local-agent-mode-sessions`; Linux `~/.config/Claude{,-3p}/local-agent-mode-sessions`; Windows `%APPDATA%` / `%LOCALAPPDATA%` and MSIX `Packages\Claude_*\LocalCache\{Roaming,Local}\Claude{,-3p}\local-agent-mode-sessions` |
| `deepseek-harness` | DeepSeek Harness (`dsh`) | `~/.dsh/sessions/**/session*.jsonl(.zstd/.zst)` |
| `trae-cli` | Trae CLI / Coco | macOS `~/Library/Caches/coco/sessions`, `~/Library/Application Support/Trae/sessions`; Windows `%LOCALAPPDATA%` / `%APPDATA%` (`coco/sessions`, `Trae/sessions`, `Trae CN/sessions`); plus `~/.trae/sessions`, `~/.coco/sessions` |
| `opencode` | OpenCode | `$XDG_DATA_HOME/opencode/storage/message`, `~/.local/share/opencode/storage/message`; Windows also checks `%LOCALAPPDATA%` / `%APPDATA%\opencode\storage\message` |
| `gemini-cli` | Gemini CLI | `~/.gemini/tmp/**/chats/session-*.json` |

---

## Quick Start

### Prerequisites

- **Rust**: 1.75+
- **macOS 12+ & Xcode Command Line Tools (`swiftc`)**: Required only for building the native `.app` bundle

### 1. CLI & Web Dashboard

```bash
git clone https://github.com/buaazp/agent-token-monitor.git
cd agent-token-monitor

# Scan all local agent directories and print timing summary
cargo run --release -- scan

# Print aggregated stats in the terminal (supports today, last_24h, last_7d, all_time, --json)
cargo run --release -- stats --preset today

# Start the local HTTP server at http://127.0.0.1:18924
cargo run --release -- serve --host 127.0.0.1 --port 18924
```

Manual cache updates via CLI:

```bash
cargo run --release -- pricing-sync
cargo run --release -- fx-sync
```

### 2. Native macOS App (`/Applications/AgentTokenMonitor.app`)

```bash
chmod +x build.sh
./build.sh
```

`build.sh` compiles the release Rust binary, generates a dark vector `.icns` icon, compiles [AgentTokenMonitorApp.swift](macos/AgentTokenMonitorApp.swift), ad-hoc codesigns and installs `/Applications/AgentTokenMonitor.app`, and launches it immediately.

---

## HTTP API Reference

| Endpoint | Description |
| --- | --- |
| `GET /` | Serves the embedded dark dashboard UI (`web/index.html`) |
| `GET /api/health` | Health check returning `{"ok":true,"version":"0.1.0"}` |
| `GET /api/stats` | Returns `meta`, `summary`, `models`, `tools`, `trend`, `windows`, and `recent_calls`. Query params:<br>• `preset`: `today`, `last_7d`, `since_monday`, `last_24h`, `last_5h`, `last_1h`, `all_time`, `custom`<br>• `source`: `all` or comma-separated source IDs (`codex,antigravity-cli`)<br>• `tz`: `local` or numeric UTC offset hours (e.g. `8`, `-8`)<br>• `start` / `end`: RFC3339 or local timestamp strings when `preset=custom`<br>• `refresh`: `true` (default) or `false` (serves in-memory snapshot without rescanning) |
| `GET /api/sources` | Per-source file counts, calls, tokens, and cost breakdown |
| `GET /api/export.csv` | UTF-8 BOM CSV export matching active filters |
| `POST /api/pricing/sync` | Fetches latest OpenRouter model prices to `~/.cache/agent-token-monitor/openrouter_pricing.json` |
| `GET /api/fx` | Returns cached or built-in USD→CNY FX rate and provenance |
| `POST /api/fx/refresh` | Refreshes USD→CNY rate (Frankfurter ECB → ExchangeRate-API fallback) and saves `~/.cache/agent-token-monitor/fx_rates.json` |

---

## Custom Pricing & Environment Overrides

### Custom Pricing Overrides

Create `~/.config/agent-token-monitor/pricing.json` (USD per 1M tokens, hot-reloaded on every query):

```json
{
  "my-custom-model": {
    "input": 2.0,
    "cache_read": 0.2,
    "cache_write": 2.5,
    "output": 12.0
  }
}
```

### Custom Scan Directories (`sources.json`)

If you relocated any agent's session or database directory to another drive without a junction/symlink, create `~/.config/agent-token-monitor/sources.json` (or point `ATM_SOURCES_CONFIG` at a custom path). Supports `~` and `%ENV%` expansion and hot-reloads on every refresh:

```json
{
  "codex": ["D:\\ai-data\\codex"],
  "claude_code": ["D:\\ai-data\\claude\\projects"],
  "antigravity": ["D:\\ai-data\\antigravity"],
  "antigravity_cli": ["D:\\ai-data\\antigravity-cli"],
  "cowork": ["%LOCALAPPDATA%\\Claude-3p\\local-agent-mode-sessions"]
}
```

Supported keys: `antigravity`, `antigravity_cli`, `orca`, `codex`, `claude_code`, `cowork`, `dsh`, `trae`, `opencode`, `gemini_cli` (hyphenated names and common aliases are also accepted). Root paths automatically expand to canonical subdirectories (e.g. `sessions`, `archived_sessions`).

Run `agent-token-monitor scan --verbose` to inspect every resolved scan directory and whether it exists (`[OK]` / `[--]`).

### Environment Variables

(Use `:` on Unix and `;` on Windows for multi-path lists.)

- `ANTIGRAVITY_DIR` / `ANTIGRAVITY_APP_DATA_DIR`: Add/override Antigravity Desktop root (default `~/.gemini/antigravity`)
- `ANTIGRAVITY_CLI_DIR`: Add/override `agy` CLI root (default `~/.gemini/antigravity-cli`)
- `ANTIGRAVITY_GEMINI_DIR`: Add shared `.gemini` root (expands `antigravity`, `antigravity-cli`, `tmp`, etc.)
- `ANTIGRAVITY_EXTRA_DIRS`: Extra Antigravity/`agy` directories
- `ORCA_AGY_SESSIONS_DIR`: Add Orca `agy-sessions` parent directory
- `CODEX_HOME`: Add Codex root (expands `sessions`, `archived_sessions`)
- `CLAUDE_CONFIG_DIR`: Add Claude Code root (expands `projects`)
- `COWORK_SESSIONS_DIR` / `CLAUDE_DESKTOP_DIR`: Add Cowork-3p / Claude Desktop directories
- `DSH_HOME` / `DSH_SESSIONS_DIR`: Add DeepSeek Harness directories
- `TRAE_HOME` / `COCO_HOME` / `TRAE_SESSIONS_DIR`: Add Trae / Coco directories
- `OPENCODE_DATA_DIR`: Add OpenCode data directory
- `GEMINI_CLI_HOME` / `GEMINI_HOME`: Add Gemini CLI directories
- `ATM_SOURCES_CONFIG`: Override `sources.json` path

---

## Architecture & License

- See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the crate layout, Protobuf wire decoding, caching guarantees, FX failover, TPS calculation, and `WKWebView` ↔ `NSStatusBar` IPC details.
- Released under the [MIT License](LICENSE).
