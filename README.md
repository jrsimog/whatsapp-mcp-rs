<div align="center">

<p align="center">
  <img src="docs/assets/logo.png" alt="whatsapp-mcp-rs logo" width="200" />
</p>

<h1 align="center">whatsapp-mcp-rs</h1>

**Single-binary native Rust WhatsApp daemon and Model Context Protocol server.**

Built for low memory overhead, millisecond full-text search, layered security, zero-collision developer networking, and live observability.

[![CI](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml)
[![Release](https://img.shields.io/badge/version-0.4.0-blue)](https://github.com/jrsimog/whatsapp-mcp-rs/releases)
[![Rust](https://img.shields.io/badge/rust-1.96%2B-orange)](#prerequisites)
[![Platform](https://img.shields.io/badge/validated%20on-Linux%20x86__64-success)](#platform-and-environment)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
[![M8ven Verified](https://m8ven.ai/badge/mcp/jrsimog-whatsapp-mcp-rs-swmajw?v=d654532b992ea21807db568475e3c25a&variant=verified)](https://m8ven.ai/mcp/jrsimog-whatsapp-mcp-rs-swmajw?s=readme)

[Architecture](docs/ARCHITECTURE.md) | [Security Model](docs/SECURITY.md) | [Technical Reference](docs/REFERENCE.md) | [Benchmark Study](docs/BENCHMARK.md) | [Changelog](CHANGELOG.md)

</div>

---

## Why `whatsapp-mcp-rs`

Connecting an AI assistant to personal messaging requires strict security boundaries, predictable resource usage, and reliable identity tracking across thousands of threads. `whatsapp-mcp-rs` delivers all of those in a single compiled binary:

- **Minimal Footprint:** **28 MB** optimized binary (25 MB v0.3.0 baseline), **6.1 MB** private daemon RAM (`Private_Dirty`), **5.70 ms** cold MCP initialization, **0.0%** idle CPU, and **zero swap**.
- **Fast Local Search at Scale:** Embedded SQLite WAL + `FTS5` with accent folding (`unicode61 remove_diacritics 2`) searches **55,789 messages** in **15.4 to 38.3 ms** and cleans search tokens atomically when messages are revoked.
- **Unified Contact Identity:** Synchronizes **@lid to @s.whatsapp.net** mappings read-only from `session.db` so direct chats, group messages, and address-book names stay linked cleanly.
- **Zero-Collision Developer Networking:** Defaults to port `18785`, falls back to an available ephemeral port when occupied, and writes `store/.api_url` (`0600`) so clients discover the active daemon automatically.
- **Defense-in-Depth Security:** Loopback-only listeners, Bearer tokens (`0700`/`0600`), path-sandboxed file uploads (`--send-dirs` plus credential/store denylisting), `--read-only`, `--allow-chats`, anti-ban outbound rate limiting (`--max-sends-per-minute`), optional two-step `--confirm-send`, Unicode spoofing scrubbing, append-only `audit.jsonl`, official MCP `ToolAnnotations`, and 100% invisible restricted/locked chats with PBKDF2 local browser/CLI unlock (6 min default, 6 to 9 min quick buttons, and custom 3 to 15 min slider).
- **Lean Token Budget & Full MCP Spec:** Exposes **43 default annotated tools** (`--toolsets default`), an **ultra-lean 16-tool `--toolsets core`** profile, opt-in **`groups`**, **`contacts`**, and **`business`** toolsets (63 total), plus **MCP Resources** (`whatsapp://health`, `whatsapp://chats/recent`, `whatsapp://chats/unread`), **MCP Prompts** (`unread_digest`, `chat_summary`, `draft_reply`), and inline image vision support (`download_media(inline_image: true)`).
- **Multi-Browser Local UI:** Auto-detects Chrome, Chromium, Brave, Edge, Firefox, and Safari (`whatsapp-mcp-rs browsers`, `--browser`, `--browser-bin`) for both QR pairing and secure locked-chat unlocking.
- **Built-In Telemetry and Auditing:** `stats` (`get_usage_stats`) and `doctor` expose live kernel memory, disk usage, per-tool p50/p95 latency, and permission checks without external monitoring tools.

---

## Verified System Profile

Measured live on **Linux `x86_64`** (14-thread laptop CPU, `rustc 1.96.0`) over **55,789 messages**, **313 chats**, **2,280 contacts**, and **2,629 LID mappings**. Full kernel accounting methodology, query plans, and reproducibility steps are documented in [docs/BENCHMARK.md](docs/BENCHMARK.md).

| Indicator | Measured Value |
| :--- | :--- |
| Compiled release binary (`v0.4.0` / `v0.3.0` baseline) | **28 MB** / **25 MB** |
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

## Releases and Prebuilt Binaries

Every tagged release (`v*`) publishes single-file prebuilt binaries with `SHA256SUMS.txt` and `MD5SUMS.txt` via [GitHub Actions](.github/workflows/release.yml) on [GitHub Releases](https://github.com/jrsimog/whatsapp-mcp-rs/releases), so MCP hosts such as Claude Desktop, Claude Code, and Cursor can run `whatsapp-mcp-rs` without installing a Rust toolchain.

### Latest Release: `v0.4.0`

| Platform | Target / Format | Release Asset |
| :--- | :--- | :--- |
| Ubuntu / Debian (64-bit Intel/AMD) | `.deb` (`amd64`, global `whatsapp-mcp` + `whatsapp-mcp-rs`, bash/zsh/fish completions, `systemd --user` unit) | `whatsapp-mcp-rs_0.4.0_amd64.deb` |
| Ubuntu / Debian (ARM64) | `.deb` (`arm64`, global `whatsapp-mcp` + `whatsapp-mcp-rs`, bash/zsh/fish completions, `systemd --user` unit) | `whatsapp-mcp-rs_0.4.0_arm64.deb` |
| Linux (Intel/AMD 64-bit) | `x86_64-unknown-linux-gnu` | `whatsapp-mcp-rs-v0.4.0-x86_64-unknown-linux-gnu.tar.gz` |
| Linux (ARM64 / Raspberry Pi / Graviton) | `aarch64-unknown-linux-gnu` | `whatsapp-mcp-rs-v0.4.0-aarch64-unknown-linux-gnu.tar.gz` |
| macOS (Apple Silicon M1-M4) | `aarch64-apple-darwin` | `whatsapp-mcp-rs-v0.4.0-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `x86_64-apple-darwin` | `whatsapp-mcp-rs-v0.4.0-x86_64-apple-darwin.tar.gz` |
| Windows (64-bit) | `x86_64-pc-windows-msvc` | `whatsapp-mcp-rs-v0.4.0-x86_64-pc-windows-msvc.zip` |

**One-line installer (Linux & macOS with automatic SHA-256 verification):**

```bash
curl -fsSL https://raw.githubusercontent.com/jrsimog/whatsapp-mcp-rs/main/install.sh | sh
```

**Ubuntu / Debian `.deb` install (`amd64` example, resolves dependencies and installs global `whatsapp-mcp` + `whatsapp-mcp-rs` commands and bash/zsh/fish completions):**

```bash
curl -fsSLO https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v0.4.0/whatsapp-mcp-rs_0.4.0_amd64.deb
curl -fsSLO https://github.com/jrsimog/whatsapp-mcp-rs/releases/download/v0.4.0/whatsapp-mcp-rs_0.4.0_amd64.deb.sha256
sha256sum -c whatsapp-mcp-rs_0.4.0_amd64.deb.sha256
sudo apt install ./whatsapp-mcp-rs_0.4.0_amd64.deb
# Link account and enable background systemd --user service:
whatsapp-mcp qr
whatsapp-mcp on
```

**Docker (non-root minimal image, supports dynamic host port or `--network host`):**

```bash
docker build -t whatsapp-mcp-rs .
# Fixed loopback port on host:
docker run -it --rm -v wa-data:/data -p 127.0.0.1:18785:18785 whatsapp-mcp-rs daemon --store-dir /data --pair-phone 15550001111
# Or dynamic host port (inspect with `docker port <container> 18785`), or `--network host` (auto-discovers dynamic port in /data/.api_url):
docker run -it --rm -v wa-data:/data -p 127.0.0.1:0:18785 whatsapp-mcp-rs daemon --store-dir /data --pair-phone 15550001111
```

**Highlights in `v0.4.0`:**
- Multi-browser support (`browsers`, `--browser`, `--browser-bin`) across Chrome, Chromium, Brave, Edge, Firefox, Safari, and OS opener.
- Real chat state in SQLite and MCP (`unread_count`, `marked_as_unread`, `is_archived`, `is_pinned`, `mute_until`, `is_locked`, `is_starred`) with `unread_only`, `include_archived`, `archived_only`, `locked_only`, and `starred_only` filters.
- 100% invisible restricted/locked chats with zero-oracle plausible deniability (universal local `/unlock` locker with automatic `es`/`en` locale detection, constant-time dummy PBKDF2 when unconfigured, password-manager-proof secret input, `6/7/8/9 min` presets, custom `3-15 min` progress slider, and 5-attempt / 60s lockout) plus hidden-echo CLI (`set-lock-code`, `unlock`, `lock`) (`T7`).
- Full chat/message organization, call log (`list_calls`), Status/Story tools, poll voting and vote decryption (`vote_poll`, `get_poll_results`), WhatsApp events, `send_location`, `send_contact`, FTS5 extraction for vCards/locations/events, inline image vision (`download_media(inline_image: true)`), MIME extension preservation, anti-ban rate limiting (`--max-sends-per-minute`), MCP Resources & Prompts, and opt-in `groups`, `contacts`, and `business` toolsets.
- Prebuilt archives for Linux, macOS, Windows, Ubuntu/Debian `.deb` packages (`amd64`/`arm64`), `install.sh`, and `Dockerfile`.

See [CHANGELOG.md](CHANGELOG.md) for the full release history.

---

## Quick Start

### Prerequisites

- **Rust `1.96+`** (a `.tool-versions` file pins `1.96.0`)
- Optional: `ffmpeg` (non-Opus audio conversion to voice notes) and `whisper` CLI (local audio transcription)

### 1. Install or Build

Download a prebuilt archive or `.deb` package from [GitHub Releases](https://github.com/jrsimog/whatsapp-mcp-rs/releases) (Ubuntu/Debian `.deb`, Linux `x86_64`/`aarch64`, macOS Apple Silicon/Intel, and Windows `x86_64`), or build from source:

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
  Opens a single-socket responsive `180x180 px` SVG QR popup that displays a green `OK` badge and auto-closes once linked. Choose a browser with `--browser chrome|chromium|brave|edge|firefox|safari|system` or `--browser-bin <PATH>`, and inspect installed browsers with `whatsapp-mcp-rs browsers`.
- **Terminal Compact QR (headless/SSH):** pass `--qr-mode terminal`.
- **8-Character Phone Pairing Code (no camera):** pass `--pair-phone 15550001111`.
- **Restricted/Locked Chats (optional):** configure a local PBKDF2 verifier with `whatsapp-mcp-rs set-lock-code` (or sync WhatsApp Chat Lock settings automatically via `HistorySync`), and unlock temporarily via browser (`unlock_locked_chats`) or terminal (`whatsapp-mcp-rs unlock` / `lock`). Locked chats stay 100% invisible across every MCP tool until unlocked.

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
| **`core`** (16 tools, default) | `get_health`, `get_usage_stats`, `search_contacts`, `list_messages`, `list_chats`, `get_chat`, `get_direct_chat_by_contact`, `get_contact_chats`, `get_last_interaction`, `get_message_context`, `list_groups`, `list_calls`, `list_statuses`, `get_poll_results`, `unlock_locked_chats`, `lock_locked_chats` | Read-only local search, unread/archived/pinned state, calls, statuses, poll results, telemetry, and local locked-chat gate |
| **`messaging`** (9 + optional 1, default) | `send_message`, `send_location`, `send_contact`, `react_message`, `send_poll`, `vote_poll`, `create_event`, `respond_event`, `mark_read`, `confirm_send` | Outbound text, locations, vCard contacts, reactions, polls/votes, events/RSVPs, read receipts, two-step commit |
| **`media`** (5 tools, default) | `send_file`, `send_audio_message`, `download_media`, `post_status`, `revoke_status` | Sandboxed uploads, voice notes, encrypted CDN downloads, and status publishing |
| **`admin`** (13 tools, default) | `edit_message`, `delete_message`, `forward_message`, `fetch_history`, `archive_chat`, `pin_chat`, `mute_chat`, `lock_chat`, `star_message`, `mark_chat_as_read`, `delete_message_for_me`, `clear_chat`, `delete_chat` | Message edits/revokes, history backfill, and full chat/message organization |
| **`groups`** (8 tools, opt-in) | `get_group_info`, `create_group`, `update_group_subject`, `update_group_description`, `manage_group_participants`, `get_group_invite_link`, `get_group_membership_requests`, `leave_group` | Full group creation, metadata, members/admins, invite links, and join requests |
| **`contacts`** (8 tools, opt-in) | `save_contact`, `remove_contact`, `list_blocked_contacts`, `set_contact_blocked`, `get_profile_picture`, `update_profile`, `list_newsletters`, `manage_newsletter` | Address book, your own blocklist, profile pictures, profile updates, and Channels |
| **`business`** (3 tools, opt-in) | `get_business_catalog`, `get_business_collections`, `get_business_order` | WhatsApp Business catalog, collections, and order lookup |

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

See [docs/SECURITY.md](docs/SECURITY.md) for the complete threat matrix (`T1` to `T7`), trust boundaries, and `audit.jsonl` specification, and [docs/REFERENCE.md](docs/REFERENCE.md) for full parameter tables, CLI flags, environment variables, and HTTP routes.

---

## Platform and Environment

`whatsapp-mcp-rs` was **developed, benchmarked, and validated on Linux (`x86_64`)** under `systemd --user` supervision, utilizing Linux `/proc/self/smaps_rollup` telemetry, Unix `0700`/`0600` file-permission enforcement, and Chromium `--app` popup integration. Its core Rust daemon, bundled SQLite WAL + FTS5 store, and MCP servers compile natively across platforms while Linux-specific integrations degrade gracefully on non-Linux hosts.

---

## Documentation Map

Follows the Diataxis documentation structure:

| Document | Diataxis Category | What You Will Find |
| :--- | :--- | :--- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Explanation | Hexagonal boundaries, supervision state machine, SQLite WAL + FTS5 triggers, read-only LID sync, query plans, and `ADR-001` to `ADR-006` |
| [docs/SECURITY.md](docs/SECURITY.md) | How-To / Security | Trust boundaries, threat matrix (`T1` to `T7`), upload sandbox, `--confirm-send` sequence flow, restricted-chat PBKDF2 unlock, `audit.jsonl` spec, and hardened profiles |
| [docs/REFERENCE.md](docs/REFERENCE.md) | Reference | All 63 MCP tools across 7 toolsets, MCP Resources & Prompts, CLI subcommands, configuration precedence, env vars, and HTTP endpoints |
| [docs/BENCHMARK.md](docs/BENCHMARK.md) | Empirical Study | Kernel memory methodology (`Private_Dirty` vs `PSS` vs `RSS`), 55.7k-message corpus metrics, execution plans, and reproducibility commands |
| [CHANGELOG.md](CHANGELOG.md) | Release Notes | Version-by-version release history (`v0.4.0`, `v0.3.0`) and breaking or opt-in changes |

---

## License

Released under the [MIT License](LICENSE).
