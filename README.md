# Agent Token Monitor

A high-performance, local-first **Multi-Agent Token & API Value Telemetry Server + Native macOS App** written in **Rust** (`axum` + `rusqlite` + `rayon` + `zstd`) with an embedded zero-CDN dark web dashboard (`http://127.0.0.1:18924`) and a native Cocoa/`WKWebView` macOS Desktop + Menu Bar App (`AgentTokenMonitor.app`).

---

## Supported Local Agent Sources (Auto-Discovered)

| Source ID | Agent / Tool | Discovered Local Paths & Formats |
| --- | --- | --- |
| `antigravity` | Antigravity Desktop / IDE | `~/.gemini/antigravity`, `~/.gemini/antigravity-ide` (`conversations/*.db` WAL Protobuf + `brain/*/transcript.jsonl`) |
| `antigravity-cli` | `agy` CLI / ACP / Orca | `~/.gemini/antigravity-cli`, `~/.gemini/antigravity-acp`, Orca `agy-sessions/*` (`*.db` + `transcript.jsonl`) |
| `codex` | OpenAI Codex CLI / App | `~/.codex/sessions`, `~/.codex/archived_sessions` (`*.jsonl`, `*.jsonl.zst` with cross-archive `response_id` dedup) |
| `claude-code` | Claude Code | `~/.claude/projects/**/*.jsonl` (streaming chunk dedup + `cache_creation_input_tokens`) |
| `cowork-3p` | Claude Cowork-3p | `~/Library/Application Support/Claude-3p/local-agent-mode-sessions/**/.claude/projects/**/*.jsonl` |
| `deepseek-harness` | DeepSeek Harness (`dsh`) | `~/.dsh/sessions/**/session*.jsonl(.zstd/.zst)` |
| `trae-cli` | Trae CLI / Coco | `~/Library/Caches/coco/sessions/*/traces.jsonl`, `~/.trae/sessions/**/*.jsonl` |
| `opencode` | OpenCode | `~/.local/share/opencode/storage/message/**/*.json` |
| `gemini-cli` | Gemini CLI | `~/.gemini/tmp/**/chats/session-*.json` |

---

## Features

- **Rust + Rayon + Persistent SQLite Cache**:
  - Parses hundreds of `.db`, `.jsonl`, and `.jsonl.zst`/`.zstd` files in parallel across CPU cores.
  - Persists parsed per-file telemetry in `~/.cache/agent-token-monitor/scan_cache.db` keyed by `(dev, ino, mtime_ns, size, wal_mtime_ns, wal_size)` + in-memory cache for sub-millisecond hot scans.
  - Inode-based deduplication avoids double-counting APFS case-insensitive paths or symlinks.
- **Accurate Multi-Vendor Pricing (with `cache_write`)**:
  - Built-in real API rates for Gemini 4 (`Neon`, `Hydrogen`, `Carbon`, `Argon`, `Flash`), Claude (`Opus 5.5`, `Sonnet 5.5`, `Haiku 5.5`, `4.5/4.6`), GPT-5/6/Codex, and DeepSeek.
  - Optional user overrides in `~/.config/agent-token-monitor/pricing.json` (hot-reloaded).
  - Manual **OpenRouter price sync** via UI button (`⇄ 同步单价`), `POST /api/pricing/sync`, or `agent-token-monitor pricing-sync`.
- **Interactive Dashboard & Native macOS App**:
  - Dynamic source filter chips, Model vs Tool Donut toggle, 5-part cost breakdown (`input`, `cache_read`, `cache_write`, `output`, `image`), adaptive trend chart, sortable model table, live call feed, session ranking, CSV export, and PNG snapshot.
  - Runs on `http://127.0.0.1:18924` (coexists cleanly with legacy `antigravity-token-monitor` on `18923`).

---

## Quick Start

### 1. CLI & Web Server

```bash
cd /Users/zippo/develop/workspace/agent-token-monitor
cargo run --release -- scan
cargo run --release -- stats --preset today
cargo run --release -- serve --host 127.0.0.1 --port 18924
```

### 2. Native macOS App (`/Applications/AgentTokenMonitor.app`)

Requires **macOS 12+**, **Rust (`cargo`)**, and **Xcode Command Line Tools (`swiftc`)**:

```bash
chmod +x build.sh
./build.sh
```

---

## HTTP API Reference

| Endpoint | Description |
| --- | --- |
| `GET /` | Serves the embedded dashboard UI (`web/index.html`) |
| `GET /api/health` | Health check returning `{"ok":true,"version":"0.1.0"}` |
| `GET /api/stats?preset=today&source=all&tz=local` | Aggregated JSON (`meta`, `summary`, `models`, `tools`, `trend`, `windows`, `recent_calls`). `source` accepts `all` or comma-separated source IDs (`codex,antigravity-cli`). |
| `GET /api/sources` | Per-agent source breakdown and file counts |
| `GET /api/export.csv?...` | UTF-8 BOM CSV export matching active filters |
| `POST /api/pricing/sync` | Fetches latest OpenRouter model prices to `~/.cache/agent-token-monitor/openrouter_pricing.json` |

### Environment Overrides

- `ANTIGRAVITY_DIR`: Override Desktop Antigravity root (default `~/.gemini/antigravity`)
- `ANTIGRAVITY_CLI_DIR`: Override `agy` CLI root (default `~/.gemini/antigravity-cli`)
- `ORCA_AGY_SESSIONS_DIR`: Override Orca `agy-sessions` parent directory (`:`-separated)
- `ANTIGRAVITY_EXTRA_DIRS`: Extra CLI directories (`:`-separated)
