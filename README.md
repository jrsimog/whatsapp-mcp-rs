<div align="center">

<p align="center">
  <img src="https://raw.githubusercontent.com/jrsimog/whatsapp-mcp-rs/main/docs/assets/logo.png" alt="whatsapp-mcp-rs logo" width="200" />
</p>

<h1 align="center">whatsapp-mcp-rs</h1>

**Single-binary native Rust WhatsApp daemon and Model Context Protocol server.**

Built for low memory overhead, millisecond full-text search, layered anti-ban and prompt-injection security, 88 bilingual MCP tools across 8 composable toolsets, and zero-collision developer networking.

[![WhatsApp MCP Native Rust](https://raw.githubusercontent.com/jrsimog/whatsapp-mcp-rs/main/docs/assets/badge.svg)](https://jrsimog.github.io/whatsapp-mcp-rs/)
[![pactox](https://raw.githubusercontent.com/jrsimog/whatsapp-mcp-rs/main/docs/assets/pactox-badge.svg)](https://github.com/jrsimog/pactox)
[![CI](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/jrsimog/whatsapp-mcp-rs/badge)](https://scorecard.dev/viewer/?uri=github.com/jrsimog/whatsapp-mcp-rs)
[![Supply Chain](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/supply-chain.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/supply-chain.yml)
[![Binary Size](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/binary-size.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/binary-size.yml)
[![Coverage](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/coverage.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/coverage.yml)
[![MCP Contract](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/mcp-contract.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/mcp-contract.yml)
[![Release](https://img.shields.io/github/v/release/jrsimog/whatsapp-mcp-rs?include_prereleases&sort=semver)](https://github.com/jrsimog/whatsapp-mcp-rs/releases)
[![Crates.io](https://img.shields.io/crates/v/whatsapp-mcp-rs.svg?logo=rust&logoColor=white)](https://crates.io/crates/whatsapp-mcp-rs)
[![npm](https://img.shields.io/npm/v/whatsapp-mcp-rs.svg?logo=npm&logoColor=white)](https://www.npmjs.com/package/whatsapp-mcp-rs)
[![PyPI](https://img.shields.io/pypi/v/whatsapp-mcp-rs.svg?logo=pypi&logoColor=white)](https://pypi.org/project/whatsapp-mcp-rs/)
[![GHCR](https://img.shields.io/badge/ghcr.io-whatsapp--mcp--rs-2496ED.svg?logo=docker&logoColor=white)](https://github.com/jrsimog/whatsapp-mcp-rs/pkgs/container/whatsapp-mcp-rs)
[![Homebrew](https://img.shields.io/badge/Homebrew-jrsimog%2Ftap-FBB040.svg?logo=homebrew&logoColor=white)](https://github.com/jrsimog/homebrew-tap)
[![MCP Registry](https://img.shields.io/badge/MCP%20Registry-io.github.jrsimog%2Fwhatsapp--mcp--rs-8A2BE2.svg?logo=modelcontextprotocol&logoColor=white)](https://registry.modelcontextprotocol.io/v0/servers?search=io.github.jrsimog%2Fwhatsapp-mcp-rs)
[![MCP](https://img.shields.io/badge/MCP-2025--11--25%20%7C%202026--07--28-8A2BE2?logo=modelcontextprotocol&logoColor=white)](https://modelcontextprotocol.io/)
[![Rust](https://img.shields.io/badge/rust-1.95%2B-orange?logo=rust&logoColor=white)](#prerequisites)
[![Platform](https://img.shields.io/badge/validated%20on-Linux%20%7C%20macOS%20%7C%20Windows-success)](#platform-and-environment)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Support-FF5E5B.svg?logo=kofi&logoColor=white)](https://ko-fi.com/jrsimog)
[![M8ven Verified](https://m8ven.ai/badge/mcp/jrsimog-whatsapp-mcp-rs-swmajw?v=d654532b992ea21807db568475e3c25a&variant=verified)](https://m8ven.ai/mcp/jrsimog-whatsapp-mcp-rs-swmajw?s=readme)

[![Install in VS Code](https://img.shields.io/badge/VS_Code-Install_Server-0098FF?style=flat-square&logo=visualstudiocode&logoColor=white)](https://vscode.dev/redirect/mcp/install?name=whatsapp-mcp-rs&config=%7B%22type%22%3A%22stdio%22%2C%22command%22%3A%22npx%22%2C%22args%22%3A%5B%22-y%22%2C%22whatsapp-mcp-rs%22%2C%22mcp%22%5D%7D)
[![Install in VS Code Insiders](https://img.shields.io/badge/VS_Code_Insiders-Install_Server-24bfa5?style=flat-square&logo=visualstudiocode&logoColor=white)](https://insiders.vscode.dev/redirect/mcp/install?name=whatsapp-mcp-rs&config=%7B%22type%22%3A%22stdio%22%2C%22command%22%3A%22npx%22%2C%22args%22%3A%5B%22-y%22%2C%22whatsapp-mcp-rs%22%2C%22mcp%22%5D%7D)

[Website](https://jrsimog.github.io/whatsapp-mcp-rs/) | [Architecture](docs/ARCHITECTURE.md) | [Security Model](docs/SECURITY.md) | [Technical Reference](docs/REFERENCE.md) | [Benchmark Study](docs/BENCHMARK.md) | [Troubleshooting](docs/TROUBLESHOOTING.md) | [Changelog](CHANGELOG.md)

</div>

---

## Why `whatsapp-mcp-rs`

Connecting an AI assistant to personal messaging requires strict security boundaries, predictable resource usage, anti-ban discipline, and reliable identity tracking across thousands of threads. `whatsapp-mcp-rs` delivers all of those in a single compiled pure-Rust binary:

- **Minimal Footprint:** Single native binary (**~6.1 MB** private daemon RAM `Private_Dirty`, **5.70 ms** cold MCP initialization, **0.0%** idle CPU, and **zero swap**), with zero runtime browser, Node, Python, or CGO dependencies.
- **Fast Local Search & Conversation Intelligence:** Embedded SQLite WAL (split writer + **2 to 6** read-only WAL readers + `spawn_blocking` offload), `FTS5` with accent folding (`unicode61 remove_diacritics 2`), fuzzy multi-token contact matching, unanswered-chat triage (`list_unanswered_chats`), conversation analytics (`get_chat_analytics`), and clean Markdown/JSONL/TXT exports (`export_chat`).
- **Unified Contact Identity:** Synchronizes **@lid to @s.whatsapp.net** mappings read-only from `session.db` so direct chats, group messages, quote isolation checks, and address-book names stay linked cleanly.
- **Defense-in-Depth & Anti-Ban Security:** Dual-scope constant-time Bearer tokens (`--api-token` + `--read-only-api-token`), fail-closed non-loopback binds (`--allow-remote` + token `>= 16` chars), global `Host`/`Origin` DNS-rebinding middleware (`--allowed-hosts`), runtime outbound kill-switch (`--kill-switch`, `set_outbound_kill_switch`), per-minute & 24-hour send budgets (`--max-sends-per-minute`, `--max-sends-per-day`) with 3-strike 60s circuit breaker and CSPRNG human jitter (`--send-jitter-ms`), cross-chat reply-quote isolation, path-sandboxed & size-capped uploads (`--send-dirs`, `--max-media-mb`), automatic media TTL retention cleanup (`--media-retention-days`), optional two-step `--confirm-send` with resolved recipient display names, hardened two-layer random-nonce prompt-injection fencing (`--untrusted-fence compat|strict|off`) with ANSI/Unicode-smuggling/homoglyph/Base64/hidden-CSS/remote-image-beacon defanging and pure-Rust Office/PDF/EPUB/Publisher inspection, 100% invisible restricted/locked chats with zero-oracle PBKDF2 local unlock, and compile-time `unsafe_code = "forbid"` / `unwrap_used = "deny"` lints.
- **88 Bilingual Tools & Full MCP `2026-07-28` Spec:** Exposes **52 default annotated tools** (`--toolsets default`), an **ultra-compact 14-tool `--toolsets lean`** profile with bilingual `discover_tools`, a **19-tool `--toolsets core`** read-only surface, and opt-in **`groups` (14)**, **`contacts` (11)**, **`business` (6)**, and **`automation` (4)** toolsets (**88 tools total**). Ships static **MCP Resources** (`whatsapp://health`, `whatsapp://chats/recent`, `whatsapp://chats/unread`, `whatsapp://outbox/scheduled`) with live **`resources/subscribe`** push notifications, parameterized **Resource Templates** (`whatsapp://chat/{jid}/messages`, `whatsapp://chat/{jid}/analytics`), **Argument Completions** (`completion/complete`), **5 MCP Prompts** (`unread_digest`, `chat_summary`, `draft_reply`, `awaiting_replies`, `group_briefing`), and multimodal inspection for images, stickers, PDFs, video keyframes, and inline audio (`<= 5 MB`).
- **Rich Protocol Coverage:** Persistent SQLite scheduled outbox (`schedule_message`), static/animated/audio `.webp` stickers (`send_sticker` with optional `audio_path`), uncompressed document sends (`as_document: true`), view-once images/videos/voice notes (`view_once: true`), pure-Rust VoIP call rejection (`reject_call`, `--auto-reject-calls`) and reusable call links (`create_call_link`), WhatsApp Business labels (`list_labels`, `manage_label`, `set_chat_labels`), WhatsApp Communities (`list_communities`, `manage_community`), Group governance (`update_group_settings`, `handle_group_membership_requests`, `join_group_by_invite`), and Channel post feeds (`get_newsletter_messages`).
- **Signed Webhooks, Encrypted Vaults & Staged Auto-Updater:** Optional `--webhook-url` streams HMAC-SHA256 signed `message`, `connection`, and `call` events with replay-window verification (`verify_webhook_signature_with_tolerance`) and DNS-pinned SSRF protection; `vault export --encrypt` / `vault merge` creates atomic `0600` `.wmv` schema v2 backups encrypted at rest with PBKDF2-HMAC-SHA256 (600,000 rounds) + AES-256-GCM; `StagedUpdater` verifies SHA-256 digests in the background and swaps binaries atomically only on explicit user confirmation (`apply_update(confirm_restart: true)`).
- **Continuous MCP Contract Governance (`pactox`):** Every pull request and push to `main` audits the live `stdio` server against [`mcp.lock.json`](mcp.lock.json) and [`.pactox.toml`](.pactox.toml) using [`pactox`](https://github.com/jrsimog/pactox) (**100/100 Grade A**, `~9,447` tokens/turn under the `9,500` budget ceiling), blocking breaking schema changes, multi-LLM JSON Schema rejections (Claude, Gemini, OpenAI, Cursor, VS Code), invisible Unicode/ANSI tool-poisoning bytes, and token bloat while publishing SARIF 2.1.0 results to GitHub Code Scanning.

---

## Install Anywhere

Every release distributes SHA-256 verified native binaries across all major developer ecosystems:

### `npx` / Node.js (zero-dependency native binary wrapper)

```bash
npx -y whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store
# Or install globally:
npm install -g whatsapp-mcp-rs
```

### `uvx` / `pipx` / PyPI (zero-dependency Python wheel wrapper)

```bash
uvx whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store
# Or install globally:
pipx install whatsapp-mcp-rs
```

### Cargo / `cargo-binstall`

```bash
cargo binstall whatsapp-mcp-rs
# Or compile from crates.io:
cargo install whatsapp-mcp-rs --locked
```

### Homebrew (macOS & Linux)

```bash
brew install jrsimog/tap/whatsapp-mcp-rs
```

### One-Line Shell Installer (Linux & macOS with SHA-256 verification)

```bash
curl -fsSL https://raw.githubusercontent.com/jrsimog/whatsapp-mcp-rs/main/install.sh | sh
```

### Ubuntu / Debian `.deb` Package (`amd64` / `arm64`, includes `systemd --user` unit & completions)

```bash
curl -fsSLO https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v0.5.1/whatsapp-mcp-rs_0.5.1_amd64.deb
curl -fsSLO https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v0.5.1/whatsapp-mcp-rs_0.5.1_amd64.deb.sha256
sha256sum -c whatsapp-mcp-rs_0.5.1_amd64.deb.sha256
sudo apt install ./whatsapp-mcp-rs_0.5.1_amd64.deb
whatsapp-mcp qr
whatsapp-mcp on
```

### Docker / GHCR (non-root image with `ffmpeg` & `poppler-utils` preinstalled)

```bash
docker pull ghcr.io/jrsimog/whatsapp-mcp-rs:latest
docker run -it --rm -v wa-data:/data -p 127.0.0.1:18785:18785 \
  ghcr.io/jrsimog/whatsapp-mcp-rs:latest daemon --store-dir /data --pair-phone 15550001111
```

---

## Verified System Profile

Measured live on **Linux `x86_64`** (14-thread laptop CPU, `rustc 1.96.0`) over the empirical baseline corpus of **55,789 messages**, **313 chats**, **2,280 contacts**, and **2,629 LID mappings**. Full kernel accounting methodology, Criterion microbenchmarks (`benches/core_benchmarks.rs`), [`pactox`](https://github.com/jrsimog/pactox) contract audit verification (**100/100 Grade A**), 78-case bilingual tool-selection evals, and reproducibility steps are documented in [docs/BENCHMARK.md](docs/BENCHMARK.md).

| Indicator | Measured Baseline Value |
| :--- | :--- |
| Daemon private RAM (`Private_Dirty`) | **6.1 MB** (`23.0 MB` PSS, `25.6 MB` RSS, `0 KB` swap) |
| Stdio MCP client private RAM | **6.9 MB** (`13.2 MB` PSS, `19.8 MB` RSS, `0 KB` swap) |
| Cold MCP `initialize` / `tools/list` | **5.70 ms** / **1.18 ms** |
| Chat metadata (`get_chat`, `list_chats` 50) | **1.25 ms** / **4.29 ms** |
| Global recent messages (20 items) | **4.55 ms** (`5.3 KB`) |
| FTS5 full-text search (55.7k rows, 20 items) | **15.4 to 38.3 ms** (`7.2 to 11.2 KB`) |

---

## Architecture Overview

`whatsapp-mcp-rs` isolates pure domain rules, split SQLite WAL storage, scheduled outbox delivery, MCP transport (`stdio` + `/mcp`), Axum HTTP routes, signed webhooks, staged background updates, and native `whatsapp-rust 0.9` (`voip-control`) supervision behind clean hexagonal boundaries (`WhatsAppGateway`).

```mermaid
flowchart LR
    Clients["MCP Hosts (stdio or Streamable HTTP /mcp)"] -->|"Dual-Scope Bearer + Host/Origin + Nonce Fence"| Security["SecurityPolicy + OutboundSafetyController"]
    Security --> McpServer["rmcp Server (88 Tools + Templates + Completions)"]
    McpServer -->|"2-6 WAL Readers / Dedicated Writer"| Sqlite["SQLite WAL + FTS5 + Scheduled Outbox"]
    McpServer -->|"Mutating Actions"| Api["Axum Control Plane (127.0.0.1:18785 + Fallback)"]
    Scheduler["Outbox Scheduler Worker"] -->|"Kill-Switch + Budget + Jitter"| Api
    Api -->|"One-Time Token + Single WS + Relink"| Qr["Browser UI (/qr, /unlock)"]
    Api -->|"WhatsAppGateway Port (75 ops)"| Native["Native Protocol Supervisor (whatsapp-rust 0.9)"]
    Native -->|"Read-Only LID Sync"| Session["session.db"]
    Native -->|"SSRF + DNS-Pinned HMAC"| Webhooks["WebhookDispatcher"]
    Native -->|"Background SHA-256 Stage"| Updater["StagedUpdater"]
    Native <-->|"Multi-Device Noise / VoIP / WS"| Wa["WhatsApp Servers"]
```

Deep architectural explanations, supervision state machines, `EXPLAIN QUERY PLAN` analysis, and Architecture Decision Records (`ADR-001` through `ADR-014`) live in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Quick Start

### Prerequisites

- **Rust `1.95+`** when building from source (`.tool-versions` pins `1.96.0`; prebuilt binaries require zero toolchain dependencies)
- Optional local media tools: `ffmpeg` / `ffprobe` (audio transcoding, video keyframes/metadata), `poppler-utils` (`pdftotext` / `pdftoppm` for PDF page rendering; pure-Rust extractors cover `.md`, `.txt`, `.json`, `.yaml`, `.toml`, `.docx`, `.odt`, `.rtf`, `.doc`, `.xlsx`, `.ods`, `.csv`, `.tsv`, `.xls`, `.pptx`, `.odp`, `.epub`, `.pub`, and PDF metadata/stream fallback natively), and `whisper` CLI (local voice-note transcription)

### 1. Start Daemon and Link Account

- **Compact Browser QR Popup (default):**
  ```bash
  whatsapp-mcp-rs daemon --store-dir ~/.config/whatsapp-mcp-rs/store
  ```
  Opens a single-socket responsive `180x180 px` SVG QR popup that displays a green `OK` badge and auto-closes once linked (if expired, click **Relink Session** to trigger an in-process reset and fresh QR code). Choose a browser with `--browser chrome|chromium|brave|edge|firefox|safari|system` or `--browser-bin <PATH>`, and inspect installed browsers with `whatsapp-mcp-rs browsers`.
- **Terminal Compact QR (headless/SSH):** pass `--qr-mode terminal` (or `--qr-mode auto`, which picks `web` when a GUI session is detected and `none` in headless environments; the Debian `systemd --user` unit uses `--qr-mode auto`).
- **Safe Logged-Out Relink:** pass `--auto-relink-on-logout` (`WA_AUTO_RELINK_ON_LOGOUT`) or `--no-auto-relink` (`WA_NO_AUTO_RELINK`) to control 1-shot anti-ban auto-relink on `LoggedOut` while preserving `messages.db` and `scheduled_messages`.
- **8-Character Phone Pairing Code (no camera):** pass `--pair-phone 15550001111`.
- **Restricted/Locked Chats (optional):** configure a local PBKDF2 verifier with `whatsapp-mcp-rs set-lock-code` (or sync WhatsApp Chat Lock settings automatically via `HistorySync`), and unlock temporarily via browser (`unlock_locked_chats`) or terminal (`whatsapp-mcp-rs unlock` / `lock`). Locked chats stay 100% invisible across every MCP tool, completion, and resource until unlocked.

Verify health at any time with:

```bash
whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store
```

### 2. Connect Your MCP Client

**One-Click Install in VS Code**

[![Install in VS Code](https://img.shields.io/badge/VS_Code-Install_Server-0098FF?style=flat-square&logo=visualstudiocode&logoColor=white)](https://vscode.dev/redirect/mcp/install?name=whatsapp-mcp-rs&config=%7B%22type%22%3A%22stdio%22%2C%22command%22%3A%22npx%22%2C%22args%22%3A%5B%22-y%22%2C%22whatsapp-mcp-rs%22%2C%22mcp%22%5D%7D)
[![Install in VS Code Insiders](https://img.shields.io/badge/VS_Code_Insiders-Install_Server-24bfa5?style=flat-square&logo=visualstudiocode&logoColor=white)](https://insiders.vscode.dev/redirect/mcp/install?name=whatsapp-mcp-rs&config=%7B%22type%22%3A%22stdio%22%2C%22command%22%3A%22npx%22%2C%22args%22%3A%5B%22-y%22%2C%22whatsapp-mcp-rs%22%2C%22mcp%22%5D%7D)

Or configure `.vscode/mcp.json` manually:

```json
{
  "servers": {
    "whatsapp-mcp-rs": {
      "type": "stdio",
      "command": "npx",
      "args": ["-y", "whatsapp-mcp-rs", "mcp"]
    }
  }
}
```

> **VS Code / Copilot tip:** if you combine multiple MCP servers, append `"--toolsets", "lean"` to `args` to expose only the 14 daily tools plus `discover_tools` and stay well below VS Code's 128-tool cap.

**Option A: `stdio` Transport for Claude Desktop, Claude Code, and Cursor (zero-config `.api_url` autodiscovery)**

```json
{
  "mcpServers": {
    "whatsapp": {
      "command": "npx",
      "args": ["-y", "whatsapp-mcp-rs", "mcp", "--store-dir", "/home/you/.config/whatsapp-mcp-rs/store"]
    }
  }
}
```

**Option B: Streamable HTTP `/mcp` (supports full `--api-token` or read-only `--read-only-api-token`)**

```json
{
  "mcpServers": {
    "whatsapp": {
      "type": "http",
      "url": "http://127.0.0.1:18785/mcp",
      "headers": {
        "Authorization": "Bearer YOUR_API_TOKEN"
      }
    }
  }
}
```

---

## Toolsets and Security Profiles

Every registered tool carries official MCP `ToolAnnotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`). Startup presets scope the active schema surface: **`--toolsets default`** enables **52** tools (`53` with `--confirm-send`), **`--toolsets lean`** shrinks to **14** daily tools with `discover_tools` included, **`--toolsets core`** exposes **19** read-only/local tools, and **`--toolsets all`** exposes **87** (`88` with `--confirm-send`) tools across all 8 toolsets:

| Toolset | Tools Included | Default Role |
| :--- | :--- | :--- |
| **`core`** (19 tools, default) | `discover_tools`, `get_health`, `get_usage_stats`, `search_contacts`, `list_messages`, `list_chats`, `get_chat`, `get_direct_chat_by_contact`, `get_contact_chats`, `get_last_interaction`, `get_message_context`, `list_unanswered_chats`, `get_chat_analytics`, `list_groups`, `list_calls`, `list_statuses`, `get_poll_results`, `unlock_locked_chats`, `lock_locked_chats` | Bilingual discovery, FTS5 & fuzzy contact search, unanswered triage, chat analytics, calls, statuses, poll tallies, telemetry, and locked-chat gate |
| **`messaging`** (9 + optional 1, default) | `send_message`, `send_location`, `send_contact`, `react_message`, `send_poll`, `vote_poll`, `create_event`, `respond_event`, `mark_read`, `confirm_send` | Outbound text, locations, vCards, reactions, polls/votes, events/RSVPs, read receipts, two-step commit |
| **`media`** (6 tools, default) | `send_file`, `send_audio_message`, `send_sticker`, `download_media`, `post_status`, `revoke_status` | Sandboxed uploads (`as_document`, `view_once`), voice notes, static/animated/audio `.webp` stickers, multimodal downloads, and statuses |
| **`admin`** (18 tools, default) | `edit_message`, `delete_message`, `forward_message`, `fetch_history`, `export_chat`, `reject_call`, `archive_chat`, `pin_chat`, `mute_chat`, `lock_chat`, `star_message`, `mark_chat_as_read`, `delete_message_for_me`, `clear_chat`, `delete_chat`, `relink_session`, `check_update`, `apply_update` | Edits/revokes, history backfill, clean chat exports, VoIP call rejection, chat organization, hot relink, and staged updates |
| **`groups`** (14 tools, opt-in) | `get_group_info`, `create_group`, `update_group_subject`, `update_group_description`, `manage_group_participants`, `get_group_invite_link`, `get_group_membership_requests`, `handle_group_membership_requests`, `update_group_settings`, `join_group_by_invite`, `leave_group`, `create_call_link`, `list_communities`, `manage_community` | Group lifecycle, governance settings, join-request approval, invite preview/join, VoIP call links, and WhatsApp Communities |
| **`contacts`** (11 tools, opt-in) | `save_contact`, `remove_contact`, `check_numbers`, `check_presence`, `list_blocked_contacts`, `set_contact_blocked`, `get_profile_picture`, `update_profile`, `list_newsletters`, `manage_newsletter`, `get_newsletter_messages` | Address book, number checks, on-demand presence/last seen, blocklist, profile pictures/status, and WhatsApp Channels + post feeds |
| **`business`** (6 tools, opt-in) | `get_business_catalog`, `get_business_collections`, `get_business_order`, `list_labels`, `manage_label`, `set_chat_labels` | WhatsApp Business catalog, collections, orders, and chat label taxonomy/tagging |
| **`automation`** (4 tools, opt-in) | `schedule_message`, `list_scheduled_messages`, `cancel_scheduled_message`, `set_outbound_kill_switch` | Durable SQLite scheduled outbox and runtime outbound emergency kill-switch |

Four hardened runtime profiles cover common threat postures:

```bash
# 1. Strict read-only analyst (0 write tools in tools/list, minimal tokens)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --read-only --toolsets core

# 2. Scoped assistant with anti-ban budgets, upload cap, and 2-step recipient confirmation
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store \
  --allow-chats 15550002222@s.whatsapp.net --send-dirs ~/Documents/share \
  --max-sends-per-day 150 --send-jitter-ms 800 --max-media-mb 25 --confirm-send

# 3. Zero-trust lean assistant (14 daily tools + always-on random-nonce fencing + 2-step confirm)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store \
  --toolsets lean --untrusted-fence strict --confirm-send

# 4. Encrypted backup export (AES-256-GCM + PBKDF2-HMAC-SHA256 600k iterations)
WA_VAULT_PASSPHRASE="your-strong-passphrase" \
  whatsapp-mcp-rs vault export --store-dir ~/.config/whatsapp-mcp-rs/store --output backup.wmv --encrypt
```

See [docs/SECURITY.md](docs/SECURITY.md) for the complete threat matrix (`T1` to `T14`), trust boundaries, and `audit.jsonl` specification, and [docs/REFERENCE.md](docs/REFERENCE.md) for full parameter tables, CLI flags, environment variables, HTTP routes, and outbound webhooks.

---

## Badge for Audited Projects

If you integrate or audit your workflows with `whatsapp-mcp-rs`, add the official badge:

```markdown
[![WhatsApp MCP Native Rust](https://jrsimog.github.io/whatsapp-mcp-rs/assets/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs)
```

---

## Platform and Environment

`whatsapp-mcp-rs` is validated in CI across **Linux (`ubuntu-latest`)**, **macOS (`macos-15`)**, and **Windows (`windows-latest`)**, and was live-benchmarked on Linux (`x86_64`) under `systemd --user` supervision utilizing `/proc/self/smaps_rollup` telemetry, Unix `0700`/`0600` permission enforcement, and local browser popup integration. Its core daemon, bundled SQLite WAL + FTS5 store, and MCP servers run natively across platforms while Linux-specific process metrics degrade cleanly on non-Linux hosts.

---

## Documentation Map

Follows the Diataxis documentation structure:

| Document | Diataxis Category | What You Will Find |
| :--- | :--- | :--- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Explanation | Modular hexagonal slices, supervision & relink state machine, split WAL reader pool + scheduled outbox worker, read-only LID sync, webhooks, staged updater, query plans, and `ADR-001` to `ADR-014` |
| [docs/SECURITY.md](docs/SECURITY.md) | How-To / Security | Trust boundaries, threat matrix (`T1` to `T14`), dual-scope tokens, anti-ban kill-switch/circuit-breaker/jitter, cross-chat quote isolation, schema v2 AES-256-GCM vaults, and hardened profiles |
| [docs/REFERENCE.md](docs/REFERENCE.md) | Reference | All 88 MCP tools across 8 toolsets + `lean` preset, MCP `2026-07-28` resources/templates/completions/prompts, 12 CLI subcommands, configuration precedence, env vars, HTTP endpoints, and webhooks |
| [docs/BENCHMARK.md](docs/BENCHMARK.md) | Empirical Study | Kernel memory methodology (`Private_Dirty` vs `PSS` vs `RSS`), 55.7k-message corpus metrics, Criterion hot-path benchmarks, `pactox` MCP contract budget audit, 78-case bilingual tool-selection evals, stress suite, and reproducibility commands |
| [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) | How-To / Runbook | Practical fixes for Signal "Waiting for this message" relinks, PDF/audio/video dependencies, remote bind rules, Host/Origin 403 errors, locked chats, kill-switch/circuit-breaker resets, encrypted vaults, and webhooks |
| [SECURITY.md](SECURITY.md) | Policy | Coordinated vulnerability disclosure policy, supported versions, and cryptographic verification guarantees |
| [CHANGELOG.md](CHANGELOG.md) | Release Notes | `v0.5.1`, `v0.5.0`, `v0.4.0`, and `v0.3.0` release history |

---

## Support

If `whatsapp-mcp-rs` saves you time or powers your daily AI workflows, you can support ongoing development on [Ko-fi](https://ko-fi.com/jrsimog) or via [PayPal](https://paypal.me/jrsimog).

---

## License

Released under the [MIT License](LICENSE).
