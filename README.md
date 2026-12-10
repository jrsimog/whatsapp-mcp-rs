<div align="center">

# whatsapp-mcp-rs

**Single-binary native Rust WhatsApp daemon and Model Context Protocol server.**

Built for low memory overhead, millisecond full-text search, layered security, zero-collision developer networking, and live observability.

[![CI](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml)
[![Release](https://img.shields.io/badge/version-0.3.0-blue)](#)
[![Rust](https://img.shields.io/badge/rust-1.96%2B-orange)](#prerequisites)
[![Platform](https://img.shields.io/badge/validated%20on-Linux%20x86__64-success)](#platform-and-environment)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
[![M8ven Verified](https://m8ven.ai/badge/mcp/jrsimog-whatsapp-mcp-rs-swmajw?v=d654532b992ea21807db568475e3c25a&variant=verified)](https://m8ven.ai/mcp/jrsimog-whatsapp-mcp-rs-swmajw?s=readme)

[Architecture](docs/ARCHITECTURE.md) | [Security Model](docs/SECURITY.md) | [Technical Reference](docs/REFERENCE.md) | [Benchmark Study](docs/BENCHMARK.md)

</div>

---

## Why `whatsapp-mcp-rs`

Connecting an AI assistant to personal messaging requires strict security boundaries, predictable resource usage, and reliable identity tracking across thousands of threads. `whatsapp-mcp-rs` delivers all of those in a single compiled binary:

- **Minimal Footprint:** **25 MB** optimized binary, **6.1 MB** private daemon RAM (`Private_Dirty`), **5.70 ms** cold MCP initialization, **0.0%** idle CPU, and **zero swap**.
- **Fast Local Search at Scale:** Embedded SQLite WAL + `FTS5` with accent folding (`unicode61 remove_diacritics 2`) searches **55,789 messages** in **15.4 to 38.3 ms** and cleans search tokens atomically when messages are revoked.
- **Unified Contact Identity:** Synchronizes **@lid to @s.whatsapp.net** mappings read-only from `session.db` so direct chats, group messages, and address-book names stay linked cleanly.
- **Zero-Collision Developer Networking:** Defaults to port `18785`, falls back to an available ephemeral port when occupied, and writes `store/.api_url` (`0600`) so clients discover the active daemon automatically.
- **Defense-in-Depth Security:** Loopback-only listeners, Bearer tokens (`0700`/`0600`), path-sandboxed file uploads (`--send-dirs` plus credential/store denylisting), `--read-only`, `--allow-chats`, optional two-step `--confirm-send`, Unicode spoofing scrubbing, append-only `audit.jsonl`, and official MCP `ToolAnnotations`.
- **Lean Token Budget:** Exposes **22 default annotated tools** (`3,951` schema tokens) or a **11-tool `--toolsets core`** profile, with compact JSON outputs cutting search payloads by roughly 75%.
- **Built-In Telemetry and Auditing:** `stats` (`get_usage_stats`) and `doctor` expose live kernel memory, disk usage, per-tool p50/p95 latency, and permission checks without external monitoring tools.

---

## Verified System Profile

Measured live on **Linux `7.0.0-44-generic x86_64`** (Intel Core Ultra 7 255U, `rustc 1.96.0`) over **55,789 messages**, **313 chats**, **2,280 contacts**, and **2,629 LID mappings**. Full kernel accounting methodology, query plans, and reproducibility steps are documented in [docs/BENCHMARK.md](docs/BENCHMARK.md).

| Indicator | Measured Value |
| :--- | :--- |
| Compiled release binary | **25 MB** |
| Daemon private RAM (`Private_Dirty`) | **6.1 MB** (`23.0 MB` PSS, `25.6 MB` RSS, `0 KB` swap) |
| Stdio MCP client private RAM | **6.9 MB** (`13.2 MB` PSS, `19.8 MB` RSS, `0 KB` swap) |
| Cold MCP `initialize` / `tools/list` | **5.70 ms** / **1.18 ms** |
| Chat metadata (`get_chat`, `list_chats` 50) | **1.25 ms** / **4.29 ms** |
| Global recent messages (20 items) | **4.55 ms** (`5.3 KB`) |
| FTS5 full-text search (55.7k rows, 20 items) | **15.4 to 38.3 ms** (`7.2 to 11.2 KB`) |

---

## Architecture Overview

`whatsapp-mcp-rs` isolates business domain rules, SQLite WAL storage, MCP transport, HTTP control plane, and WhatsApp protocol supervision behind clean hexagonal boundaries (`WhatsAppGateway`).

```mermaid
flowchart LR
    Clients["MCP Hosts (stdio or Streamable HTTP /mcp)"] -->|"Auto .api_url + .api_token"| Security["SecurityPolicy (Toolsets, Allowlists, Sandbox, Scrubbing)"]
    Security --> McpServer["rmcp Server + Telemetry"]
    McpServer -->|"Indexed Reads"| Sqlite["SQLite WAL + FTS5"]
    McpServer -->|"Mutating Actions"| Api["Axum Control Plane (127.0.0.1:18785 + Fallback)"]
    Api -->|"One-Time Token + Single WS"| Qr["Browser QR Popup (/qr)"]
    Api -->|"WhatsAppGateway Port"| Native["Native Protocol Supervisor"]
    Native -->|"Read-Only LID Sync"| Session["session.db"]
    Native <-->|"Multi-Device Noise / WS"| Wa["WhatsApp Servers"]
```

Deep architectural explanations, state machines, `EXPLAIN QUERY PLAN` analysis, and Architecture Decision Records (`ADR-001` through `ADR-006`) live in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Quick Start

### Prerequisites

- **Rust `1.96+`** (a `.tool-versions` file pins `1.96.0`)
- Optional: `ffmpeg` (non-Opus audio conversion to voice notes) and `whisper` CLI (local audio transcription)

### 1. Build

```bash
git clone https://github.com/jrsimog/whatsapp-mcp-rs.git
cd whatsapp-mcp-rs
cargo build --release
```

### 2. Start Daemon and Link Account

- **Compact Browser QR Popup (default):**
  ```bash
  ./target/release/whatsapp-mcp-rs daemon --store-dir ~/.config/whatsapp-mcp-rs/store
  ```
  Opens a single-socket responsive `180x180 px` SVG QR popup that displays a green `OK` badge and auto-closes once linked.
- **Terminal Compact QR (headless/SSH):** pass `--qr-mode terminal`.
- **8-Character Phone Pairing Code (no camera):** pass `--pair-phone 15550001111`.

For always-on local background supervision under Linux `systemd --user`, configure `--qr-mode none` in your user service unit and verify health with:

```bash
./target/release/whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store
```

### 3. Connect Your MCP Client

**Option A: `stdio` Transport (zero-config `.api_url` autodiscovery)**

```json
{
  "mcpServers": {
    "whatsapp": {
      "command": "/path/to/whatsapp-mcp-rs/target/release/whatsapp-mcp-rs",
      "args": ["mcp", "--store-dir", "/path/to/whatsapp-mcp-rs/store"]
    }
  }
}
```

**Option B: Streamable HTTP `/mcp` (shared daemon session with Bearer auth)**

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

Every registered tool carries official MCP `ToolAnnotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) and can be scoped at startup by removing entire categories or mutating operations from the router:

| Toolset | Tools Included | Default Role |
| :--- | :--- | :--- |
| **`core`** (11 tools) | `get_health`, `get_usage_stats`, `search_contacts`, `list_messages`, `list_chats`, `get_chat`, `get_direct_chat_by_contact`, `get_contact_chats`, `get_last_interaction`, `get_message_context`, `list_groups` | Read-only local search, metadata, and live telemetry |
| **`messaging`** (4 + optional 1) | `send_message`, `react_message`, `send_poll`, `mark_read`, `confirm_send` | Outbound text, reactions, polls, read receipts, two-step commit |
| **`media`** (3 tools) | `send_file`, `send_audio_message`, `download_media` | Sandboxed uploads, voice notes, encrypted CDN downloads |
| **`admin`** (4 tools) | `edit_message`, `delete_message`, `forward_message`, `fetch_history` | Message edits, revokes with FTS5 purge, forwarding, history sync |

Three hardened runtime profiles cover common threat postures:

```bash
# 1. Strict read-only analyst (0 write tools in tools/list, minimal tokens)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --read-only --toolsets core

# 2. Scoped assistant (chat allowlist, upload folder sandbox, 2-step confirmation)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store \
  --allow-chats 15550002222@s.whatsapp.net --send-dirs ~/Documents/share --confirm-send

# 3. Inspect live resource consumption, per-tool latencies, and security posture
whatsapp-mcp-rs stats --store-dir ~/.config/whatsapp-mcp-rs/store --window-hours 24
whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store
```

See [docs/SECURITY.md](docs/SECURITY.md) for the complete threat matrix (`T1` to `T6`), trust boundaries, and `audit.jsonl` specification, and [docs/REFERENCE.md](docs/REFERENCE.md) for full parameter tables, CLI flags, environment variables, and HTTP routes.

---

## Platform and Environment

`whatsapp-mcp-rs` was **developed, benchmarked, and validated on Linux (`x86_64`)** under `systemd --user` supervision, utilizing Linux `/proc/self/smaps_rollup` telemetry, Unix `0700`/`0600` file-permission enforcement, and Chromium `--app` popup integration. Its core Rust daemon, bundled SQLite WAL + FTS5 store, and MCP servers compile natively across platforms while Linux-specific integrations degrade gracefully on non-Linux hosts.

---

## Documentation Map

Follows the Diataxis documentation structure:

| Document | Diataxis Category | What You Will Find |
| :--- | :--- | :--- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Explanation | Hexagonal boundaries, supervision state machine, SQLite WAL + FTS5 triggers, read-only LID sync, query plans, and `ADR-001` to `ADR-006` |
| [docs/SECURITY.md](docs/SECURITY.md) | How-To / Security | Trust boundaries, threat matrix (`T1` to `T6`), upload sandbox, `--confirm-send` sequence flow, `audit.jsonl` spec, and hardened profiles |
| [docs/REFERENCE.md](docs/REFERENCE.md) | Reference | All 23 MCP tools with parameters and annotations, CLI subcommands, configuration precedence, env vars, and HTTP endpoints |
| [docs/BENCHMARK.md](docs/BENCHMARK.md) | Empirical Study | Kernel memory methodology (`Private_Dirty` vs `PSS` vs `RSS`), 55.7k-message corpus metrics, execution plans, and reproducibility commands |

---

## License

Released under the [MIT License](LICENSE).
