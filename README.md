<div align="center">

# ⚡ Agent Token Monitor

**高性能、本地优先的多 Agent Token 与 API 价值实时遥测服务端 + 原生 macOS 桌面与状态栏应用**

简体中文 | [English](README.en.md)

![Rust](https://img.shields.io/badge/Rust-1.75%2B-orange?logo=rust)
![macOS](https://img.shields.io/badge/macOS-12%2B-black?logo=apple)
![License](https://img.shields.io/badge/License-MIT-blue)

</div>

使用 **Rust**（`axum` + `rayon` + `rusqlite` + `zstd`）编写的本地只读遥测引擎，内嵌零外部 CDN 暗色数据看板（`http://127.0.0.1:18924`），并配备原生 Swift Cocoa / `WKWebView` / `NSStatusBar` macOS 应用（`AgentTokenMonitor.app`），在一处统一追踪本机所有 AI Coding Agent 的 Token 吞吐、缓存命中、实时 API 价值与输出速率（TPS）。

---

## 界面预览

![仪表盘概览](docs/assets/dashboard-overview.png)

![模型全精度明细、消耗趋势与 Agent 工具汇总](docs/assets/dashboard-analytics.png)

---

## 核心特性

- **极速 Rust 并行扫描与双层缓存**
  - 基于 `rayon` 多核并行解析上千个 `.db`、`.jsonl` 与 `.jsonl.zst`/`.zstd` 日志文件。
  - 采用 **内存 + SQLite WAL（`~/.cache/agent-token-monitor/scan_cache.db`）双层增量缓存**，基于 `(dev, ino, mtime_ns, size, wal_mtime_ns, wal_size)` 校验，热刷新仅重解析活跃会话，延迟通常低于 200ms。
  - 通过 Unix Inode `(st_dev, st_ino)` 去重，杜绝 macOS APFS 大小写不敏感路径或符号链接导致的重复统计。
- **自动发现 9 类本地 Agent 数据源（纯只读）**
  - 无需额外配置，启动即自动发现本机 Antigravity Desktop / IDE、`agy` CLI / Orca、Codex、Claude Code / Cowork-3p、DeepSeek Harness (`dsh`)、Trae / Coco、OpenCode 与 Gemini CLI。
- **三层精确计费模型（含独立缓存写入计费）**
  - 内置主流模型官方 API 费率（Gemini 4、Claude 4.5/5.5、GPT-5/6/Codex、DeepSeek 等），区分未缓存输入、`cache_read`、`cache_write`、输出与思考 Token 以及图像生成费用。
  - 支持 `~/.config/agent-token-monitor/pricing.json` 热加载自定义覆盖，并支持一键从 OpenRouter 同步公开模型定价。
- **实时 USD→CNY 汇率刷新**
  - 主源使用 Frankfurter（欧洲央行官方参考汇率），失败自动回退 ExchangeRate-API，缓存至 `~/.cache/agent-token-monitor/fx_rates.json`，也支持在面板直接手动输入自定义汇率。
- **流式输出速率（TPS）分析**
  - 自动从 Antigravity Protobuf `gen_metadata` 与 DeepSeek Harness 流式分片时间戳提取生成耗时，过滤异常超短或离群样本，计算加权平均与最新 TPS。
- **原生 macOS 状态栏与主窗口双向实时同步**
  - 状态栏支持自由组合显示指标（**Token 用量** / **金额** / **TPS**）及精简纯图标模式（`⚡`）。
  - 状态栏时间窗口（`1D · 今日` / `7D · 近 7 天` / `1W · 本周` / `24h · 近 24 小时` / `5h` / `1h` / `ALL` / `📅 · 自定义区间`）、币种（`$ USD` / `¥ CNY`）及汇率与主窗口保持实时双向同步。
- **隐私安全与零外部 CDN**
  - 前端全部内嵌于单一静态可执行文件，默认完全离线运行，**仅在你手动点击同步模型单价或刷新汇率时发起只读 HTTPS 请求**。

---

## 支持的本地 Agent 数据源

支持自动跟踪符号链接与 Windows NTFS 目录联接（`mklink /J` / `mklink /D`）。

| 来源标识 (`source`) | Agent / 工具 | 自动扫描的本地路径与格式 |
| --- | --- | --- |
| `antigravity` | Antigravity Desktop / IDE | `~/.gemini/antigravity`、`~/.gemini/antigravity-ide`（`conversations/*.db` SQLite WAL Protobuf + `brain/*/transcript.jsonl`） |
| `antigravity-cli` | `agy` CLI / ACP / Orca | `~/.gemini/antigravity-cli`、`~/.gemini/antigravity-acp`、Orca `agy-sessions/*`（macOS `~/Library/Application Support`、Windows `%APPDATA%` / `%LOCALAPPDATA%`） |
| `codex` | OpenAI Codex CLI / App | `~/.codex/sessions`、`~/.codex/archived_sessions`（`*.jsonl`、`*.jsonl.zst`，基于 `response_id` 跨归档去重） |
| `claude-code` | Claude Code | `~/.claude/projects/**/*.jsonl`（流式分片按 `requestId` 去重 + 统计 `cache_creation_input_tokens`） |
| `cowork-3p` | Claude Cowork-3p | macOS `~/Library/Application Support/Claude{,-3p}/local-agent-mode-sessions`；Linux `~/.config/Claude{,-3p}/local-agent-mode-sessions`；Windows `%APPDATA%` / `%LOCALAPPDATA%` 与 MSIX `Packages\Claude_*\LocalCache\{Roaming,Local}\Claude{,-3p}\local-agent-mode-sessions` |
| `deepseek-harness` | DeepSeek Harness (`dsh`) | `~/.dsh/sessions/**/session*.jsonl(.zstd/.zst)` |
| `trae-cli` | Trae CLI / Coco | macOS `~/Library/Caches/coco/sessions`、`~/Library/Application Support/Trae/sessions`；Windows `%LOCALAPPDATA%` / `%APPDATA%` 下的 `coco/sessions`、`Trae/sessions`、`Trae CN/sessions`；以及 `~/.trae/sessions`、`~/.coco/sessions` |
| `opencode` | OpenCode | `$XDG_DATA_HOME/opencode/storage/message`、`~/.local/share/opencode/storage/message`；Windows 另扫描 `%LOCALAPPDATA%` / `%APPDATA%\opencode\storage\message` |
| `gemini-cli` | Gemini CLI | `~/.gemini/tmp/**/chats/session-*.json` |

---

## 快速开始

### 环境要求

- **Rust**：1.75+（用于构建命令行与 Web 遥测服务）
- **macOS 12+ & Xcode Command Line Tools (`swiftc`)**：仅构建原生 `AgentTokenMonitor.app` 需要

### 1. 克隆并运行 CLI / Web 仪表盘

```bash
git clone https://github.com/buaazp/agent-token-monitor.git
cd agent-token-monitor

# 扫描本机全部 Agent 并查看耗时统计
cargo run --release -- scan

# 在终端打印今日统计汇总（支持 --preset last_24h / last_7d / all_time 及 --json）
cargo run --release -- stats --preset today

# 启动本地 HTTP 服务并打开浏览器访问 http://127.0.0.1:18924
cargo run --release -- serve --host 127.0.0.1 --port 18924
```

也可以通过 CLI 手动刷新公开单价与汇率缓存：

```bash
cargo run --release -- pricing-sync
cargo run --release -- fx-sync
```

### 2. 编译安装原生 macOS 应用（`/Applications/AgentTokenMonitor.app`）

```bash
chmod +x build.sh
./build.sh
```

脚本将编译 release 二进制、生成暗色向量应用图标、编译 [AgentTokenMonitorApp.swift](macos/AgentTokenMonitorApp.swift)、打包并签名安装至 `/Applications/AgentTokenMonitor.app` 后自动启动（默认监听 `127.0.0.1:18924`）。

---

## HTTP API 参考

| 接口 | 说明 |
| --- | --- |
| `GET /` | 返回内嵌的暗色监控仪表盘页面（`web/index.html`） |
| `GET /api/health` | 健康检查，返回 `{"ok":true,"version":"0.1.0"}` |
| `GET /api/stats` | 查询汇总遥测数据（`meta`, `summary`, `models`, `tools`, `trend`, `windows`, `recent_calls`），支持参数：<br>• `preset`: `today` / `last_7d` / `since_monday` / `last_24h` / `last_5h` / `last_1h` / `all_time` / `custom`<br>• `source`: `all` 或逗号分隔来源（如 `codex,antigravity-cli`）<br>• `tz`: `local` 或 UTC 偏移小时数（如 `8`、`-8`）<br>• `start` / `end`: 当 `preset=custom` 时传入 RFC3339 或本地时间字符串<br>• `refresh`: `true`（默认）或 `false`（直接读取内存快照，毫秒级响应） |
| `GET /api/sources` | 各 Agent 数据源全量文件数、调用数、Token 与金额分布 |
| `GET /api/export.csv` | 导出符合当前筛选条件与时区的 UTF-8 BOM CSV 报表 |
| `POST /api/pricing/sync` | 从 OpenRouter 拉取最新公开模型价格并保存至 `~/.cache/agent-token-monitor/openrouter_pricing.json` |
| `GET /api/fx` | 获取当前缓存或内置的 USD→CNY 汇率与来源元数据 |
| `POST /api/fx/refresh` | 拉取实时 USD→CNY 汇率（Frankfurter ECB 主源 → ExchangeRate-API 回退）并写入 `~/.cache/agent-token-monitor/fx_rates.json` |

---

## 自定义配置与环境变量

### 自定义模型单价覆盖

创建 `~/.config/agent-token-monitor/pricing.json` 即可覆盖内置或 OpenRouter 单价（单位：USD / 1M Tokens，支持热加载生效）：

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

### 自定义扫描目录（`sources.json`）

如果为了节省 `C:` 盘或系统盘空间将任意 Agent 的 session / 数据库目录手动迁移到了其他盘符（且未创建 Junction / 符号链接），可创建 `~/.config/agent-token-monitor/sources.json`（或通过 `ATM_SOURCES_CONFIG` 指定路径），支持 `~` 与 `%ENV%` 展开，并在每次刷新时自动热加载：

```json
{
  "codex": ["D:\\ai-data\\codex"],
  "claude_code": ["D:\\ai-data\\claude\\projects"],
  "antigravity": ["D:\\ai-data\\antigravity"],
  "antigravity_cli": ["D:\\ai-data\\antigravity-cli"],
  "cowork": ["%LOCALAPPDATA%\\Claude-3p\\local-agent-mode-sessions"]
}
```

支持的键名：`antigravity`、`antigravity_cli`、`orca`、`codex`、`claude_code`、`cowork`、`dsh`、`trae`、`opencode`、`gemini_cli`（同时兼容连字符及常见别名）。填写根目录（如 `D:\ai-data\codex`）时会自动展开对应的子目录（如 `sessions`、`archived_sessions`）。

运行 `agent-token-monitor scan --verbose` 可查看实际解析出的全部扫描目录及其存在状态（`[OK]` / `[--]`）。

### 环境变量覆盖扫描目录

（多目录在 Unix 使用 `:` 分隔，在 Windows 使用 `;` 分隔）

- `ANTIGRAVITY_DIR` / `ANTIGRAVITY_APP_DATA_DIR`：补充/覆盖 Antigravity Desktop 根目录（默认 `~/.gemini/antigravity`）
- `ANTIGRAVITY_CLI_DIR`：补充/覆盖 `agy` CLI 根目录（默认 `~/.gemini/antigravity-cli`）
- `ANTIGRAVITY_GEMINI_DIR`：补充共享 `.gemini` 根目录（自动展开 `antigravity`、`antigravity-cli`、`tmp` 等）
- `ANTIGRAVITY_EXTRA_DIRS`：额外补充 Antigravity / `agy` 根目录
- `ORCA_AGY_SESSIONS_DIR`：补充 Orca `agy-sessions` 父目录
- `CODEX_HOME`：补充 Codex 根目录（自动展开 `sessions`、`archived_sessions`）
- `CLAUDE_CONFIG_DIR`：补充 Claude Code 根目录（自动展开 `projects`）
- `COWORK_SESSIONS_DIR` / `CLAUDE_DESKTOP_DIR`：补充 Cowork-3p / Claude Desktop 目录
- `DSH_HOME` / `DSH_SESSIONS_DIR`：补充 DeepSeek Harness 目录
- `TRAE_HOME` / `COCO_HOME` / `TRAE_SESSIONS_DIR`：补充 Trae / Coco 目录
- `OPENCODE_DATA_DIR`：补充 OpenCode 数据目录
- `GEMINI_CLI_HOME` / `GEMINI_HOME`：补充 Gemini CLI 目录
- `ATM_SOURCES_CONFIG`：指定自定义 `sources.json` 文件路径

---

## 技术架构与开源协议

- 详细模块拆解、Protobuf 解析细节、缓存策略与双向通信机制请参阅 [架构设计文档](docs/ARCHITECTURE.md)。
- 本项目基于 [MIT License](LICENSE) 开源。
