<div align="center">

<p align="center">
  <img src="docs/assets/logo.png" alt="whatsapp-mcp-rs logo" width="200" />
</p>

<h1 align="center">whatsapp-mcp-rs</h1>

**Single-binary native Rust WhatsApp daemon and Model Context Protocol server.**

Built for low memory overhead, millisecond full-text search, layered security, zero-collision developer networking, and live observability.

[![CI](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/ci.yml)
[![Supply Chain](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/supply-chain.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/supply-chain.yml)
[![Binary Size](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/binary-size.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/binary-size.yml)
[![Coverage](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/coverage.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/coverage.yml)
[![MCP Contract](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/mcp-contract.yml/badge.svg)](https://github.com/jrsimog/whatsapp-mcp-rs/actions/workflows/mcp-contract.yml)
[![MCP](https://img.shields.io/badge/MCP-2025--11--25%20%7C%202026--07--28-8A2BE2?logo=modelcontextprotocol&logoColor=white)](https://modelcontextprotocol.io/)
[![Release](https://img.shields.io/badge/version-0.4.0-blue)](https://github.com/jrsimog/whatsapp-mcp-rs/releases)
[![Rust](https://img.shields.io/badge/rust-1.96%2B-orange)](#prerequisites)
[![Platform](https://img.shields.io/badge/validated%20on-Linux%20x86__64-success)](#platform-and-environment)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
[![M8ven Verified](https://m8ven.ai/badge/mcp/jrsimog-whatsapp-mcp-rs-swmajw?v=d654532b992ea21807db568475e3c25a&variant=verified)](https://m8ven.ai/mcp/jrsimog-whatsapp-mcp-rs-swmajw?s=readme)

[Architecture](docs/ARCHITECTURE.md) | [Security Model](docs/SECURITY.md) | [Technical Reference](docs/REFERENCE.md) | [Benchmark Study](docs/BENCHMARK.md) | [Troubleshooting](docs/TROUBLESHOOTING.md) | [Changelog](CHANGELOG.md)

</div>

---

## Why `whatsapp-mcp-rs`

Connecting an AI assistant to personal messaging requires strict security boundaries, predictable resource usage, and reliable identity tracking across thousands of threads. `whatsapp-mcp-rs` delivers all of those in a single compiled binary:

- **Minimal Footprint:** **28 MB** optimized `v0.4.0` binary (25 MB `v0.3.0` baseline), **6.1 MB** private daemon RAM (`Private_Dirty`), **5.70 ms** cold MCP initialization, **0.0%** idle CPU, and **zero swap**.
- **Fast Local Search at Scale:** Embedded SQLite WAL (split writer + **2 to 6** read-only WAL readers + `spawn_blocking` offload) and `FTS5` with accent folding (`unicode61 remove_diacritics 2`) searches **55,789 messages** in **15.4 to 38.3 ms** and cleans search tokens atomically when messages are revoked.
- **Unified Contact Identity:** Synchronizes **@lid to @s.whatsapp.net** mappings read-only from `session.db` so direct chats, group messages, and address-book names stay linked cleanly.
- **Zero-Collision Developer Networking:** Defaults to port `18785`, falls back to an available ephemeral port when occupied, and writes `store/.api_url` (`0600`) so clients discover the active daemon automatically.
- **Defense-in-Depth Security:** Fail-closed non-loopback binds (`--allow-remote` + token `>= 16` chars), global `Host`/`Origin` DNS-rebinding middleware (`--allowed-hosts`), Bearer tokens (`0700`/`0600`), path-sandboxed file uploads (`--send-dirs` plus credential/store denylisting), `--read-only`, `--allow-chats`, anti-ban rate limiting (`--max-sends-per-minute`), duplicate-send & in-flight mutation guard (`--dedup-window-secs`), exclusive `SessionFileLock` (`store/.session.lock`), optional two-step `--confirm-send`, two-layer random-nonce prompt-injection fencing (`--untrusted-fence compat|strict|off`), append-only `audit.jsonl`, official MCP `ToolAnnotations`, 100% invisible restricted/locked chats with PBKDF2 local unlock, and compile-time `unsafe_code = "forbid"` / `unwrap_used = "deny"` lints.
- **Lean Token Budget & MCP `2026-07-28` Spec:** Exposes **47 default annotated tools** (`--toolsets default`), an **ultra-compact 14-tool `--toolsets lean`** profile with bilingual `discover_tools`, a **17-tool `--toolsets core`** read-only surface, opt-in **`groups` (8)**, **`contacts` (9)**, and **`business` (3)** toolsets (**68 tools total**), **MCP Resources** (`whatsapp://health`, `whatsapp://chats/recent`, `whatsapp://chats/unread`) with live **`resources/subscribe`** push notifications (`notifications/resources/updated`), **MCP Prompts** (`unread_digest`, `chat_summary`, `draft_reply`), and multimodal inspection for images, PDFs (`pdftotext`/`pdftoppm`), video keyframes, and inline audio (`<= 5 MB`).
- **Background Staged Auto-Updater:** Checks GitHub Releases asynchronously every 6 hours (`WA_NO_UPDATE_CHECK=1` to opt out), verifies SHA-256 digests in constant time before staging, supersedes unapplied staged releases directly to the latest version (preserving any prior verified binary if a newer download or checksum fails, blocking downgrades, and cleaning obsolete `.updates/v*` directories), surfaces pending restarts in MCP `initialize` instructions and once per staged version on active tool calls, never disrupts active sessions, and performs atomic binary replacement only when the user confirms (`apply_update(confirm_restart: true)`).
- **Signed SSRF-Guarded Webhooks & Portable Vaults:** Optional `--webhook-url` streams HMAC-SHA256 signed events over a bounded async queue with SSRF + DNS-pinned validation, while `vault export` / `vault merge` creates atomic `0600` `.wmv` backups with SHA-256 and optional HMAC-SHA256 verification.
- **Multi-Browser Local UI & Built-In Telemetry:** Auto-detects Chrome, Chromium, Brave, Edge, Firefox, and Safari (`whatsapp-mcp-rs browsers`, `--browser`, `--browser-bin`) for QR pairing (including in-page **Relink Session** recovery) and locked-chat unlocking; `stats` and `doctor` surface live RAM/disk telemetry, p50/p95 latencies, `session.db` E2EE health, and staged updates.

---

## Verified System Profile

Measured live on **Linux `x86_64`** (14-thread laptop CPU, `rustc 1.96.0`) over the empirical baseline corpus of **55,789 messages**, **313 chats**, **2,280 contacts**, and **2,629 LID mappings**. Full kernel accounting methodology, Criterion microbenchmarks (`benches/core_benchmarks.rs`), 56-case tool-selection evals, and reproducibility steps are documented in [docs/BENCHMARK.md](docs/BENCHMARK.md).

| Indicator | Measured Baseline Value |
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

`whatsapp-mcp-rs` isolates business domain rules, split SQLite WAL storage, MCP transport (`stdio` + `/mcp`), Axum HTTP routes, signed webhooks, staged background updates, and native `whatsapp-rust 0.9` supervision behind clean hexagonal boundaries (`WhatsAppGateway`).

```mermaid
flowchart LR
    Clients["MCP Hosts (stdio or Streamable HTTP /mcp)"] -->|"Bearer + Host/Origin Policy + Fencing"| Security["SecurityPolicy + OutboundMutationGuard"]
    Security --> McpServer["rmcp Server (ToolRouter merge + Subscriptions)"]
    McpServer -->|"2-6 WAL Readers / Dedicated Writer"| Sqlite["SQLite WAL + FTS5"]
    McpServer -->|"Mutating Actions"| Api["Axum Control Plane (127.0.0.1:18785 + Fallback)"]
    Api -->|"One-Time Token + Single WS + Relink"| Qr["Browser UI (/qr, /unlock)"]
    Api -->|"WhatsAppGateway Port"| Native["Native Protocol Supervisor (whatsapp-rust 0.9)"]
    Native -->|"Read-Only LID Sync"| Session["session.db"]
    Native -->|"SSRF + DNS-Pinned HMAC"| Webhooks["WebhookDispatcher"]
    Native -->|"Background SHA-256 Stage"| Updater["StagedUpdater"]
    Native <-->|"Multi-Device Noise / WS"| Wa["WhatsApp Servers"]
```

Deep architectural explanations, supervision state machines, `EXPLAIN QUERY PLAN` analysis, and Architecture Decision Records (`ADR-001` through `ADR-009`) live in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Releases and Prebuilt Binaries

Every tagged release (`v*`) publishes single-file prebuilt binaries with `SHA256SUMS.txt` and `MD5SUMS.txt` plus SLSA build provenance attestations via [GitHub Actions](.github/workflows/release.yml) on [GitHub Releases](https://github.com/jrsimog/whatsapp-mcp-rs/releases), alongside multi-arch container images on `ghcr.io/jrsimog/whatsapp-mcp-rs` via [Docker GHCR](.github/workflows/docker.yml).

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

**Docker (non-root image with `ffmpeg` and `poppler-utils` preinstalled; sets `WA_ALLOW_REMOTE=true` inside container namespace alongside `WA_MCP_API_BIND=0.0.0.0:18785`, supporting loopback port publish or `--network host`):**

```bash
docker build -t whatsapp-mcp-rs .
# Or pull published multi-arch GHCR image:
# docker pull ghcr.io/jrsimog/whatsapp-mcp-rs:latest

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

**Highlights on `main` (Unreleased):**
- Vertical-slice modular codebase (`src/storage/sqlite/`, `src/adapters/whatsapp_native/`, `src/mcp/server/`, `src/daemon/{http_api,extended_api,web}/`) with split WAL reader pool and `whatsapp-rust 0.9` (`PqSignalPolicy::FollowServer`, stealth `unavailable` presence, hot `relink_session`).
- Background staged auto-updater (`check_update` / `apply_update`, safe release superseding, and once-per-version MCP notices), 14-tool `--toolsets lean` + bilingual `discover_tools`, MCP `2026-07-28` live resource subscriptions, multimodal PDF/video/audio inspection, signed SSRF+DNS-pinned webhooks, `vault export`/`merge`, two-layer nonce fencing (`--untrusted-fence`), fail-closed remote bind, `Host`/`Origin` middleware, Criterion benchmarks, 56-case evals, `pactox` MCP contract audit (`mcp-contract.yml`, `mcp.lock.json`), `cargo-nextest`, `cargo-deny`, binary-size/coverage workflows, and cross-platform + CLI E2E CI.

See [CHANGELOG.md](CHANGELOG.md) for the complete release history.

---

## Quick Start

### Prerequisites

- **Rust `1.96+`** (a `.tool-versions` file pins `1.96.0`; `Cargo.toml` specifies `rust-version = "1.95"`)
- Optional media tools: `ffmpeg` / `ffprobe` (audio conversion, video keyframes/metadata), `poppler-utils` (`pdftotext` / `pdftoppm` for local PDF extraction and page rendering), and `whisper` CLI (local voice-note transcription)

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
  Opens a single-socket responsive `180x180 px` SVG QR popup that displays a green `OK` badge and auto-closes once linked (if expired, click **Relink Session** to trigger an in-process reset and fresh QR code). Choose a browser with `--browser chrome|chromium|brave|edge|firefox|safari|system` or `--browser-bin <PATH>`, and inspect installed browsers with `whatsapp-mcp-rs browsers`.
- **Terminal Compact QR (headless/SSH):** pass `--qr-mode terminal`.
- **8-Character Phone Pairing Code (no camera):** pass `--pair-phone 15550001111`.
- **Restricted/Locked Chats (optional):** configure a local PBKDF2 verifier with `whatsapp-mcp-rs set-lock-code` (or sync WhatsApp Chat Lock settings automatically via `HistorySync`), and unlock temporarily via browser (`unlock_locked_chats`) or terminal (`whatsapp-mcp-rs unlock` / `lock`). Locked chats stay 100% invisible across every MCP tool and resource until unlocked.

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

Every registered tool carries official MCP `ToolAnnotations` (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`). Startup presets scope the active schema surface: **`--toolsets default`** enables **47** tools (`48` with `--confirm-send`), **`--toolsets lean`** shrinks to **14** daily tools with `discover_tools` included, **`--toolsets core`** exposes **17** read-only tools, and **`--toolsets all`** exposes **67** (`68` with `--confirm-send`) tools across all 7 toolsets:

| Toolset | Tools Included | Default Role |
| :--- | :--- | :--- |
| **`core`** (17 tools, default) | `discover_tools`, `get_health`, `get_usage_stats`, `search_contacts`, `list_messages`, `list_chats`, `get_chat`, `get_direct_chat_by_contact`, `get_contact_chats`, `get_last_interaction`, `get_message_context`, `list_groups`, `list_calls`, `list_statuses`, `get_poll_results`, `unlock_locked_chats`, `lock_locked_chats` | Bilingual tool discovery, read-only local search, unread/archived/pinned state, calls, statuses, poll results, telemetry, and local locked-chat gate |
| **`messaging`** (9 + optional 1, default) | `send_message`, `send_location`, `send_contact`, `react_message`, `send_poll`, `vote_poll`, `create_event`, `respond_event`, `mark_read`, `confirm_send` | Outbound text, locations, vCard contacts, reactions, polls/votes, events/RSVPs, read receipts, two-step commit |
| **`media`** (5 tools, default) | `send_file`, `send_audio_message`, `download_media`, `post_status`, `revoke_status` | Sandboxed uploads, voice notes, encrypted CDN downloads with multimodal inspection, and status publishing |
| **`admin`** (16 tools, default) | `edit_message`, `delete_message`, `forward_message`, `fetch_history`, `archive_chat`, `pin_chat`, `mute_chat`, `lock_chat`, `star_message`, `mark_chat_as_read`, `delete_message_for_me`, `clear_chat`, `delete_chat`, `relink_session`, `check_update`, `apply_update` | Message edits/revokes, history backfill, chat/message organization, hot session relink, and staged release updates |
| **`groups`** (8 tools, opt-in) | `get_group_info`, `create_group`, `update_group_subject`, `update_group_description`, `manage_group_participants`, `get_group_invite_link`, `get_group_membership_requests`, `leave_group` | Full group creation, metadata, members/admins, invite links, and join requests |
| **`contacts`** (9 tools, opt-in) | `save_contact`, `remove_contact`, `check_numbers`, `list_blocked_contacts`, `set_contact_blocked`, `get_profile_picture`, `update_profile`, `list_newsletters`, `manage_newsletter` | Address book, WhatsApp registration check, blocklist, profile pictures/updates, and Channels |
| **`business`** (3 tools, opt-in) | `get_business_catalog`, `get_business_collections`, `get_business_order` | WhatsApp Business catalog, collections, and order lookup |

Four hardened runtime profiles cover common threat postures:

```bash
# 1. Strict read-only analyst (0 write tools in tools/list, minimal tokens)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --read-only --toolsets core

# 2. Scoped assistant (chat allowlist, upload folder sandbox, 2-step confirmation)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store \
  --allow-chats 15550002222@s.whatsapp.net --send-dirs ~/Documents/share --confirm-send

# 3. Zero-trust lean assistant (14 daily tools + always-on random-nonce fencing + 2-step confirm)
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store \
  --toolsets lean --untrusted-fence strict --confirm-send

# 4. Inspect live resource consumption, per-tool latencies, and security posture
whatsapp-mcp-rs stats --store-dir ~/.config/whatsapp-mcp-rs/store --window-hours 24
whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store
```

See [docs/SECURITY.md](docs/SECURITY.md) for the complete threat matrix (`T1` to `T11`), trust boundaries, and `audit.jsonl` specification, and [docs/REFERENCE.md](docs/REFERENCE.md) for full parameter tables, CLI flags, environment variables, HTTP routes, and outbound webhooks.

---

## Platform and Environment

`whatsapp-mcp-rs` is validated in CI across **Linux (`ubuntu-latest`)**, **macOS (`macos-15`)**, and **Windows (`windows-latest`)**, and was live-benchmarked on Linux (`x86_64`) under `systemd --user` supervision utilizing `/proc/self/smaps_rollup` telemetry, Unix `0700`/`0600` permission enforcement, and local browser popup integration. Its core daemon, bundled SQLite WAL + FTS5 store, and MCP servers run natively across platforms while Linux-specific process metrics degrade cleanly on non-Linux hosts.

---

## Documentation Map

Follows the Diataxis documentation structure:

| Document | Diataxis Category | What You Will Find |
| :--- | :--- | :--- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Explanation | Modular hexagonal slices, supervision & relink state machine, split WAL reader pool + FTS5 triggers, read-only LID sync, webhooks, staged updater, query plans, and `ADR-001` to `ADR-009` |
| [docs/SECURITY.md](docs/SECURITY.md) | How-To / Security | Trust boundaries, threat matrix (`T1` to `T11`), two-layer nonce fencing, upload sandbox, `--confirm-send` flow, restricted-chat PBKDF2 unlock, SSRF/HMAC webhooks, `audit.jsonl` spec, and hardened profiles |
| [docs/REFERENCE.md](docs/REFERENCE.md) | Reference | All 68 MCP tools across 7 toolsets + `lean` preset, MCP `2026-07-28` live subscriptions & Prompts, 10 CLI subcommands (`vault`, `doctor`, etc.), configuration precedence, env vars, HTTP endpoints, and webhook contracts |
| [docs/BENCHMARK.md](docs/BENCHMARK.md) | Empirical Study | Kernel memory methodology (`Private_Dirty` vs `PSS` vs `RSS`), 55.7k-message corpus metrics, Criterion hot-path benchmarks (`benches/core_benchmarks.rs`), 56-case tool-selection evals, stress suite, and reproducibility commands |
| [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) | How-To / Runbook | Practical fixes for Signal "Waiting for this message" relinks, PDF/audio/video dependencies, remote bind rules, Host/Origin 403 errors, locked chats, port collisions, staged updates, vault backups, and webhooks |
| [CHANGELOG.md](CHANGELOG.md) | Release Notes | Unreleased `main` improvements and release history (`v0.4.0`, `v0.3.0`) |

---

## License

Released under the [MIT License](LICENSE).
