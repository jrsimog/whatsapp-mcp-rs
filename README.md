<div align="center">

# whatsapp-mcp-rs

**Single-binary native Rust WhatsApp daemon and Model Context Protocol server.**

Built on `whatsapp-rust`, `rmcp`, `axum`, and embedded SQLite WAL + FTS5.

[![CI](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml)
[![Version](https://img.shields.io/badge/version-0.3.0-blue)](#)
[![Rust](https://img.shields.io/badge/rust-1.96%2B-orange)](#)
[![Platform](https://img.shields.io/badge/tested%20on-Linux%20x86__64-success)](#platform--environment)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)

</div>

Connect AI assistants such as Claude Code, Cursor, Codex, and Antigravity to your WhatsApp account with sub-10 MB private memory, millisecond full-text search, layered prompt-injection defenses, automatic port conflict recovery, and built-in telemetry.

---

## Key Benefits

- **Single Native Static Runtime:** One 25 MB compiled binary provides the persistent WhatsApp Web daemon, local HTTP control API, interactive pairing UI, Streamable HTTP MCP server, stdio MCP bridge, telemetry inspector, and health auditor.
- **Minimal Footprint and Instant Startup:** Around **6.1 MB** of private daemon RAM (`Private_Dirty`), **5.7 ms** cold MCP initialization, **0.0%** idle CPU, and **zero swap**.
- **Sub-40 ms Full-Text Search Across 55,000+ Messages:** Embedded SQLite WAL mode with `FTS5` `unicode61 remove_diacritics 2` indexes accents cleanly (searching `tramite` matches `trámite`) without external database processes.
- **Complete Identity Continuity:** Automatically synchronizes Linked Identifier mappings (`@lid` to `@s.whatsapp.net`) from `session.db` in read-only mode and joins bidirectional contacts so DMs and groups stay unified.
- **Zero-Collision Developer Networking:** Defaults to loopback port `18785` instead of crowded `8080`/`8085` dev ports, automatically binds an available ephemeral port if already taken, and writes `.api_url` (`0600`) for zero-config client autodiscovery.
- **Defense-in-Depth Security:** Loopback-only binding, per-store random Bearer tokens (`0700`/`0600`), path-sandboxed file uploads (`--send-dirs` plus unconditional store/credential denylisting), `--read-only` mode, `--allow-recipients` and `--allow-chats` allowlists, optional two-step `--confirm-send`, Unicode bidi/spoofing scrubber, real FTS5 purge on message revokes, append-only `audit.jsonl`, and official MCP risk annotations on every tool.
- **Token-Efficient Payloads:** Compact JSON serialization, `omit_none` optional fields, default exclusion of neighboring context and status broadcasts, and configurable `--toolsets` keep prompt context lean.
- **Flexible Transports and Pairing:** Supports both `stdio` MCP and Bearer-authenticated Streamable HTTP `/mcp`, plus responsive compact WebSocket browser QR popup, compact terminal QR, and 8-character phone pairing codes.
- **Built-in Observability:** Includes `stats` (`get_usage_stats`) for live RAM, CPU, disk, per-tool p50/p95 latency, and token tracking, plus `doctor` for one-command security and storage diagnostics.

---

## Measured Footprint and Latency

All measurements below were collected live on **Linux `x86_64`** running `whatsapp-mcp-rs v0.3.0` against an active local store containing **55,789 messages**, **313 chats**, **2,280 contacts**, and **2,629 LID mappings**. Full breakdown and methodology are available in [docs/BENCHMARK.md](docs/BENCHMARK.md).

### Resource Consumption

| Metric | Measured Value | Notes |
| :--- | :--- | :--- |
| Compiled release binary | **25 MB** | LTO + symbol stripping enabled |
| Daemon private dirty RAM | **6.1 MB** | `Private_Dirty` via `/proc/self/smaps_rollup` |
| Daemon total PSS / RSS | **23.0 MB / 25.6 MB** | Includes memory-mapped SQLite pages, 0 KB swap |
| Daemon idle CPU | **0.0%** | 120 ms cumulative CPU time after startup and queries |
| Stdio MCP client RAM | **6.9 MB private / 13.2 MB PSS** | Per active stdio client session |
| Cold MCP `initialize` | **5.70 ms** | Ready for JSON-RPC immediately |
| `tools/list` latency | **1.18 ms** | 22 active tools, ~3,951 estimated tokens |
| Local store disk usage | **37.6 MB total** | `messages.db` 23.55 MB, WAL 7.50 MB, `session.db` 6.53 MB |

### Query Latency and Payload Footprint

| Operation | Measured Latency | Payload Size | Estimated Tokens |
| :--- | ---: | ---: | ---: |
| `get_chat` | **1.25 ms** | 224 B | ~56 |
| `get_last_interaction` | **1.31 ms** | 341 B | ~85 |
| `get_health` | **2.66 ms** | 438 B | ~109 |
| `list_messages` (recent 20) | **4.55 ms** | 5.3 KB | ~1,332 |
| `list_chats` (50 chats, sorted) | **4.29 ms** | 10.8 KB | ~2,707 |
| `get_usage_stats` (24h window) | **4.75 ms** | 958 B | ~239 |
| `search_contacts` | **8.88 ms** | 1.8 KB | ~440 |
| `list_messages` (FTS5 across 55.7k rows) | **15.4 to 38.3 ms** | 7.2 to 11.2 KB | ~1,792 to 2,792 |

---

## Architecture

```mermaid
flowchart LR
    Clients["MCP Clients (stdio or Streamable HTTP /mcp)"] -->|".api_token + .api_url discovery"| Security["SecurityPolicy (Toolsets, Allowlists, Send Sandbox, Scrubbing, 2-Step Confirm)"]
    Security --> McpLayer["rmcp 3.12 Handler + Telemetry"]
    McpLayer -->|"Read Queries"| Store["SQLite WAL + FTS5 (messages.db + tool_usage)"]
    McpLayer -->|"Write Actions"| ControlApi["Axum Control API (127.0.0.1:18785 + Ephemeral Fallback)"]
    ControlApi -->|"Exclusive WS + One-Time Token"| QrUi["Compact Responsive Browser QR (/qr)"]
    ControlApi -->|"WhatsAppGateway Port"| Adapter["whatsapp-rust 0.8 Adapter + Supervised Backoff"]
    Adapter -->|"Read-Only Sync (2,629+ LIDs)"| SessionDb["Signal Session Store (session.db)"]
    Adapter <-->|"Noise / Multi-Device WebSocket"| WhatsApp["WhatsApp Servers"]
    Security -->|"Append-Only JSONL"| Audit["audit.jsonl (0600)"]
```

Core design principles:
1. **Hexagonal Isolation:** Business domain (`domain`), storage (`storage`), MCP transport (`mcp`), and WhatsApp transport (`adapters`) communicate through the `WhatsAppGateway` trait, keeping protocol upgrades localized.
2. **Protocol Resilience:** Tracks live WhatsApp Web versions automatically via `sw.js` with caching and manual `--wa-version` / `WA_VERSION` override, plus bounded exponential reconnect backoff and explicit terminal state reporting (`ClientOutdated`, `LoggedOut`, `TemporaryBan`, `StreamReplaced`).
3. **Single-Socket Browser Pairing:** Generates a fresh one-time URL token per session and allows at most one active WebSocket receiver on `/qr/ws`, rendering a crisp `180x180 px` SVG QR inside a compact window that displays a green `OK` banner and closes automatically upon linking.

---

## Security Model

1. **Loopback-Only Binding and Secret File Permissions:** HTTP listeners bind strictly to `127.0.0.1` by default, while `store/` enforces `0700` and `.api_token`, `.api_url`, SQLite databases, `audit.jsonl`, and downloaded media enforce `0600` on Unix.
2. **Bearer Authentication and Origin Validation:** Both `/api/*` and `/mcp` require the random UUID Bearer token from `.api_token`, and Streamable HTTP `/mcp` validates `Host` (loopback only) and rejects cross-site browser `Origin` headers.
3. **Outbound File Sandboxing:** `send_file` and `send_audio_message` canonicalize paths, reject symlinks or directories outside `--send-dirs` when set, and **unconditionally block** the `store/` directory, `.api_token`, `.api_url`, `.env*`, `.ssh`, `.gnupg`, `.aws`, `.kube`, `.config/gcloud`, and `/etc/shadow`.
4. **Read-Only and Scope Allowlists:** `--read-only` completely removes all mutating tools from the MCP router. `--allow-recipients` restricts outbound recipients, and `--allow-chats` scopes both reads and writes to approved chats.
5. **Optional Two-Step Confirmation:** Enabling `--confirm-send` switches outbound text, file, audio, poll, forward, and delete tools into draft mode returning a single-use 5-minute `confirm_token` for `confirm_send`.
6. **Prompt-Injection Defenses:** Inbound text fields scrub hidden Unicode directional overrides (`U+202A..=U+202E`, `U+2066..=U+2069`), zero-width characters, and unsafe ASCII controls while keeping accents and emojis intact. Message revokes purge content, media metadata, and FTS5 index entries cleanly.
7. **Official MCP Annotations and Audit Trail:** All 23 tools publish `read_only_hint`, `destructive_hint`, `idempotent_hint`, and `open_world_hint`. Every mutating invocation records timestamp, actor, target, outcome, and latency to `audit.jsonl`.

---

## Platform and Environment

`whatsapp-mcp-rs` was **developed, benchmarked, and validated on Linux (`x86_64`)**, including native `systemd --user` service supervision, `/proc/self/*` process telemetry (`Private_Dirty`, `PSS`, `RSS`, `Threads`, `cpu_time_ms`), Unix `0700`/`0600` secret enforcement, and Chromium `--app` popup launching for QR pairing.

Because the codebase is pure Rust with bundled SQLite (`rusqlite`) and Rustls TLS, the core daemon and MCP server also build on macOS and Windows, with Linux-specific `/proc` and permission checks degrading cleanly on non-Linux hosts.

---

## Quick Start

### Prerequisites

- **Rust `1.96+`** (a `.tool-versions` file pins `1.96.0` for `asdf` or `mise` users)
- Optional: `ffmpeg` (converts non-Opus audio files into Ogg Opus voice notes)
- Optional: `whisper` CLI (local voice-note transcription when `download_media(..., transcribe: true)` is called)

### 1. Build

```bash
git clone https://github.com/jrsimog/whatsapp-mcp-rs.git
cd whatsapp-mcp-rs
cargo build --release
```

The optimized binary is written to `./target/release/whatsapp-mcp-rs`.

### 2. Link Your WhatsApp Account

**Interactive Browser QR Popup (default):**

```bash
./target/release/whatsapp-mcp-rs daemon --store-dir ~/.config/whatsapp-mcp-rs/store
```

On first run, this opens a compact `180x180 px` SVG QR pairing popup secured by a one-time token and exclusive WebSocket. Scan it under **WhatsApp -> Linked Devices -> Link a Device**. Once connected, the window displays **OK** and closes automatically.

**Terminal Compact QR (headless or SSH):**

```bash
./target/release/whatsapp-mcp-rs daemon --store-dir ~/.config/whatsapp-mcp-rs/store --qr-mode terminal
```

**8-Character Phone Pairing Code (no camera scan):**

```bash
./target/release/whatsapp-mcp-rs daemon --store-dir ~/.config/whatsapp-mcp-rs/store --pair-phone 15550001111
```

### 3. Run in Background (`systemd --user` on Linux)

Create `~/.config/systemd/user/whatsapp-bridge.service`:

```ini
[Unit]
Description=WhatsApp MCP Daemon
After=network-online.target

[Service]
Type=simple
WorkingDirectory=%h/.config/whatsapp-mcp-rs
ExecStart=%h/path/to/whatsapp-mcp-rs/target/release/whatsapp-mcp-rs daemon --store-dir %h/.config/whatsapp-mcp-rs/store --qr-mode none
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
```

Enable and start it:

```bash
systemctl --user daemon-reload
systemctl --user enable --now whatsapp-bridge
```

---

## Connecting MCP Clients

### Option A: `stdio` Transport (Zero-Config Port Autodiscovery)

Notice that `--api-url` is omitted below. The MCP process automatically reads `store/.api_url` written by the daemon, so even if port `18785` is busy and the daemon picks a free port, every MCP client reconnects seamlessly.

```json
{
  "mcpServers": {
    "whatsapp": {
      "command": "/path/to/whatsapp-mcp-rs/target/release/whatsapp-mcp-rs",
      "args": [
        "mcp",
        "--store-dir",
        "/path/to/whatsapp-mcp-rs/store"
      ]
    }
  }
}
```

Or via Claude Code CLI:

```bash
claude mcp add --transport stdio whatsapp -- /path/to/whatsapp-mcp-rs/target/release/whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store
```

Hardened examples:

```bash
# Strict read-only mode (all write tools removed from tools/list)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --read-only

# Lean context (11 core read tools only)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --toolsets core

# Two-step confirmation + sandboxed outbound files
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --confirm-send --send-dirs ~/Documents/share
```

### Option B: Streamable HTTP `/mcp` (Shared Daemon Session)

The daemon also serves Streamable HTTP MCP on `http://127.0.0.1:18785/mcp` (or the active URL in `store/.api_url`), authenticated with `Authorization: Bearer <token>` from `store/.api_token`:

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

## Complete MCP Tools Reference

By default `whatsapp-mcp-rs` exposes **22 active tools** (`confirm_send` is added when `--confirm-send` is enabled, making **23 total registered tools**). Every tool includes MCP `ToolAnnotations` describing its safety profile.

### `core` Toolset (11 Tools, Read-Only Local Index and Status)

| Tool | Description | Key Parameters | Risk |
| :--- | :--- | :--- | :--- |
| `get_health` | Protocol connection status, `connected_jid`, `version_source`, reconnect stats, and SQLite counts | none | read-only |
| `get_usage_stats` | Live RAM/CPU/disk usage, SQLite index counts, and per-tool call count, p50/p95 latency, and token metrics | `window_hours` | read-only |
| `search_contacts` | Search contacts by name or phone number with LID name resolution | `query` | read-only |
| `list_messages` | List or full-text FTS5 search messages (accent-insensitive) with date, sender, and chat filters | `query`, `chat_jid`, `sender_phone_number`, `after`, `before`, `limit`, `page`, `include_context` | read-only |
| `list_chats` | List chats sorted by recent activity or display name, excluding status broadcasts by default | `query`, `limit`, `page`, `include_last_message`, `sort_by`, `include_broadcasts` | read-only |
| `get_chat` | Retrieve chat metadata and optional latest message by JID | `chat_jid`, `include_last_message` | read-only |
| `get_direct_chat_by_contact` | Resolve a direct 1:1 chat by contact phone number | `sender_phone_number` | read-only |
| `get_contact_chats` | List all direct and group chats shared with a contact JID | `jid`, `limit`, `page` | read-only |
| `get_last_interaction` | Fetch the latest message involving a specific contact or chat JID | `jid` | read-only |
| `get_message_context` | Retrieve neighboring messages and reactions before and after a message ID | `message_id`, `before`, `after` | read-only |
| `list_groups` | List participating WhatsApp groups with subject and participant count | none | read-only |

### `messaging` Toolset (4 Default Tools + Optional `confirm_send`)

| Tool | Description | Key Parameters | Risk |
| :--- | :--- | :--- | :--- |
| `send_message` | Send text to a contact or group, with optional quote reply, `@mentions`, and typing indicator | `recipient`, `message`, `reply_to_message_id`, `mentions`, `typing_seconds` | additive |
| `react_message` | Add or remove (empty string) an emoji reaction on a message | `chat_jid`, `message_id`, `emoji`, `sender_jid`, `from_me` | additive |
| `send_poll` | Create and send an interactive WhatsApp poll (2 to 12 choices) | `recipient`, `question`, `options`, `selectable_count` | additive |
| `mark_read` | Send read receipts for one or more message IDs in a chat | `chat_jid`, `message_ids`, `sender_jid` | additive |
| `confirm_send` | Execute a staged outbound action when `--confirm-send` is enabled (single-use token) | `confirm_token` | destructive |

### `media` Toolset (3 Tools)

| Tool | Description | Key Parameters | Risk |
| :--- | :--- | :--- | :--- |
| `send_file` | Upload and send an image, video, audio, or document (PDFs preserve exact filename and MIME type) | `recipient`, `media_path`, `caption` | additive |
| `send_audio_message` | Send an audio file as an Ogg Opus voice note (PTT), auto-converting via `ffmpeg` if needed | `recipient`, `media_path` | additive |
| `download_media` | Download and decrypt media locally, auto-recovering expired CDN paths via phone reupload and optional Whisper transcription | `message_id`, `chat_jid`, `transcribe` | idempotent |

### `admin` Toolset (4 Tools)

| Tool | Description | Key Parameters | Risk |
| :--- | :--- | :--- | :--- |
| `edit_message` | Edit the text content of a previously sent message | `chat_jid`, `message_id`, `new_text` | destructive |
| `delete_message` | Revoke a message for everyone (or as group admin with `admin_sender_jid`) and purge local FTS5 text | `chat_jid`, `message_id`, `admin_sender_jid` | destructive |
| `forward_message` | Forward a stored text or media message to another recipient without re-uploading | `source_chat_jid`, `message_id`, `target_recipient` | additive |
| `fetch_history` | Request older message history on demand from your primary phone | `chat_jid`, `count` | idempotent |

---

## CLI Subcommands and Observability

| Subcommand | Purpose | Example |
| :--- | :--- | :--- |
| `daemon` | Run WhatsApp Web protocol session, HTTP API, optional `/mcp`, and QR UI | `whatsapp-mcp-rs daemon --store-dir ./store` |
| `mcp` | Run stdio MCP server backed by local SQLite and daemon API | `whatsapp-mcp-rs mcp --store-dir ./store` |
| `health` | Print live protocol status and SQLite store counts in JSON | `whatsapp-mcp-rs health --store-dir ./store` |
| `stats` | Display RAM (`Private_Dirty`, `PSS`, `RSS`), CPU, disk sizes, and per-tool p50/p95 latency + tokens (`--json` supported) | `whatsapp-mcp-rs stats --store-dir ./store --window-hours 24` |
| `doctor` | Audit permissions (`700`/`600`), `.api_token`, `.api_url`, WAL store, LID sync, daemon health, `ffmpeg`, and `whisper` | `whatsapp-mcp-rs doctor --store-dir ./store` |

Sample `stats` output from a live session:

```text
=== whatsapp-mcp-rs v0.3.0 — Consumo y Uso (24h) ===
Proceso PID Some(2705443) | Threads: Some(17) | CPU acumulada: Some(120) ms
RAM privada real (Private_Dirty): 6376 KB | PSS: 21804 KB | RSS: 26940 KB | Swap: 0 KB
Disco store: messages.db=23.55 MB, WAL=7.50 MB, session.db=6.53 MB, audit=0.0 KB, media=0.00 MB
Indice SQLite: 313 chats | 55789 mensajes | 2280 contactos | 2629 mapeos LID | 0 reacciones
Uso ventana (24h): 13 llamadas | 0 errores | 61560 bytes (~15384 tokens estimados)
```

---

## Complete Configuration Reference

All CLI flags accept matching environment variables:

| CLI Flag | Environment Variable | Applies To | Default | Description |
| :--- | :--- | :--- | :--- | :--- |
| `--store-dir` | `WA_MCP_STORE_DIR` | All | `./store` | Store directory for databases, tokens, `audit.jsonl`, and media |
| `--api-bind` | `WA_MCP_API_BIND` | `daemon` | `127.0.0.1:18785` | Preferred loopback bind address for HTTP API and `/mcp` |
| `--strict-port` | `WA_MCP_STRICT_PORT` | `daemon` | `false` | Fail instead of binding a free ephemeral port if `--api-bind` is busy |
| `--api-url` | `WA_MCP_API_URL` | `mcp`, `health`, `stats`, `doctor` | Auto `.api_url` / `http://127.0.0.1:18785` | Explicit daemon base URL override |
| `--api-token` | `WA_MCP_API_TOKEN` | All | `store/.api_token` | Explicit Bearer token (auto-generated UUID v4 if absent) |
| `--enable-http-mcp` | `WA_ENABLE_HTTP_MCP` | `daemon` | `true` | Serve Streamable HTTP MCP endpoint at `/mcp` |
| `--toolsets` | `WA_MCP_TOOLSETS` | `daemon`, `mcp` | `all` | Comma-separated active toolsets: `all`, `core`, `messaging`, `media`, `admin` |
| `--read-only` | `WA_MCP_READ_ONLY` | `daemon`, `mcp` | `false` | Remove all mutating tools and reject HTTP writes |
| `--allow-recipients` | `WA_ALLOW_RECIPIENTS` | `daemon`, `mcp` | Unset | Comma-separated phone numbers or JIDs allowed as outbound targets |
| `--allow-chats` | `WA_ALLOW_CHATS` | `daemon`, `mcp` | Unset | Comma-separated chat JIDs allowed for both reads and writes |
| `--send-dirs` | `WA_SEND_DIRS` | `daemon`, `mcp` | Unset | Colon-separated root directories permitted for outbound files |
| `--confirm-send` | `WA_CONFIRM_SEND` | `daemon`, `mcp` | `false` | Require single-use `confirm_token` confirmation before sending or deleting |
| `--no-scrub` | `WA_NO_SCRUB` | `daemon`, `mcp` | `false` | Disable inbound Unicode directional/control scrubbing |
| `--qr-mode` | `WA_QR_MODE` | `daemon` | `web` | Pairing display mode: `web`, `terminal`, or `none` |
| `--pair-phone` | `WA_PAIR_PHONE` | `daemon` | Unset | Digits with country code to link using an 8-character code |
| `--device-name` | `WA_DEVICE_NAME` | `daemon` | `whatsapp-mcp-rs` | Linked device label shown in WhatsApp on your phone |
| `--device-platform` | `WA_DEVICE_PLATFORM` | `daemon` | `desktop` | Linked device icon (`desktop`, `chrome`, `firefox`, `safari`, `edge`, `opera`, `catalina`) |
| `--wa-version` | `WA_VERSION` | `daemon` | Auto `sw.js` | Manual WhatsApp Web client version override (`MAJOR.MINOR.PATCH`) |

---

## HTTP Control Endpoints

All `/api/*` and `/mcp` endpoints enforce `Authorization: Bearer <token>`:

- `GET /api/health` : Protocol connectivity, active JID, reconnect counters, and SQLite counts
- `GET /api/stats?window_hours=24` : Live RAM/CPU/disk usage and per-tool latency/token summary
- `GET /api/groups` : Participating groups list
- `POST /api/send` : Send text (with optional reply/mentions/typing) or media file
- `POST /api/send-audio` : Send Ogg Opus voice note
- `POST /api/send-poll` : Create interactive poll
- `POST /api/download` : Download encrypted media (with optional local Whisper transcription)
- `POST /api/react`, `/api/edit`, `/api/delete`, `/api/forward`, `/api/mark-read`, `/api/fetch-history`
- `POST|GET /mcp` : Streamable HTTP MCP transport (`Host` loopback check + `Origin` validation)
- `GET /qr` and `GET /qr/ws` : One-time token and exclusive WebSocket browser pairing popup

---

## Development Checks

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## License

Released under the [MIT License](LICENSE).
