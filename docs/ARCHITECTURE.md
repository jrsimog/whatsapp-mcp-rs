# Architecture and Design Decisions

This document explains the modular vertical-slice structure, concurrency model, storage engine, networking lifecycle, background subsystems, and Architecture Decision Records (`ADR-001` through `ADR-009`) behind `whatsapp-mcp-rs` (`main`, built on `whatsapp-rust 0.9` and `rmcp 3.12`).

## 1. Hexagonal Architecture and Modular Slices

`whatsapp-mcp-rs` separates protocol transport, local SQLite persistence, edge security, control-plane HTTP routes, and MCP tool presentation behind clean hexagonal boundaries (`WhatsAppGateway`). Every former single-file monolith is decomposed into cohesive domain-scoped submodules with strict `unsafe_code = "forbid"`, `unwrap_used = "deny"`, and `dbg_macro = "deny"` compiler lints.

```mermaid
flowchart LR
    McpStdio["mcp::server (stdio JSON-RPC + ToolRouter merge)"] --> Security["domain::{security, telemetry, media_inspector}"]
    DaemonHttp["daemon::{http_api, extended_api, web} (Axum + /mcp)"] --> Security
    McpStdio --> GatewayPort["ports::WhatsAppGateway (59 async ops)"]
    DaemonHttp --> GatewayPort
    McpStdio --> Store["storage::sqlite (Writer + 2-6 WAL Readers)"]
    DaemonHttp --> Store
    GatewayPort --> NativeAdapter["adapters::whatsapp_native (whatsapp-rust 0.9)"]
    GatewayPort --> HttpAdapter["adapters::http_gateway (reqwest 30s timeout)"]
    NativeAdapter --> Store
    NativeAdapter --> SessionDb["session.db (Signal state + lid_pn_mapping)"]
    NativeAdapter --> Webhooks["domain::webhooks (SSRF + DNS-pinned HMAC)"]
    NativeAdapter --> Updater["domain::updater (Background SHA-256 Stager)"]
    Security --> Domain["domain::{browser, chat_lock, jid, media, models, pairing, protocol, qr, vault}"]
    GatewayPort --> Domain
```

### Module Responsibilities

| Module Directory / File | Role | External Dependencies & Internal Slices |
| :--- | :--- | :--- |
| `src/domain/` | Pure domain rules and subsystems: `browser.rs`, `chat_lock.rs`, `jid.rs`, `media.rs`, `media_inspector.rs`, `models.rs`, `pairing.rs`, `protocol.rs`, `qr.rs`, `security.rs`, `telemetry.rs`, `updater.rs`, `vault.rs`, `webhooks.rs` | Zero WhatsApp socket or SQLite schema coupling |
| `src/ports/gateway.rs` | `WhatsAppGateway` trait defining **59** asynchronous transport operations across messaging, media, chat organization, calls/statuses/polls/events, groups, contacts, business, session relinking, and updates | Decouples callers from network implementation and enables deterministic mock testing |
| `src/adapters/whatsapp_native/` | Native protocol adapter split into `mod.rs`, `supervisor.rs`, `events.rs`, `extractor.rs`, `media_ops.rs`, `ops_messaging.rs`, `ops_chats_social.rs`, `ops_groups_contacts.rs`, `gateway.rs`, `tests.rs` | Isolates `whatsapp-rust 0.9`, `PqSignalPolicy::FollowServer`, stealth `unavailable` presence, `StickerMessage` forwarding, `SessionFileLock`, and `waproto` types |
| `src/adapters/http_gateway.rs` | HTTP client implementation of `WhatsAppGateway` for `mcp`, `health`, `stats`, `unlock`, `lock`, and `doctor` subcommands | Isolates `reqwest` serialization, Bearer header injection, and 30-second timeouts |
| `src/storage/sqlite/` | Modular storage split into `mod.rs`, `types.rs`, `schema.rs`, `chats.rs`, `messages.rs`, `contacts_lid.rs`, `extras.rs`, `session_inspector.rs` | Dedicated writer + 2-6 `SQLITE_OPEN_READ_ONLY` WAL reader pool, FTS5 triggers, auto-unarchive, poison-safe locks, and `read_async`/`write_async` |
| `src/mcp/server/` | Composable `rmcp 3.12` server split into `mod.rs`, `args.rs`, `discovery.rs`, `handler.rs`, `tools_read.rs`, `tools_messaging.rs`, `tools_media_actions.rs`, `tools_chats_social.rs`, `tools_groups_contacts.rs` | `ToolRouter::merge`, 68 tools, `--toolsets lean` (14 tools), bilingual `discover_tools`, MCP `2026-07-28` live resource subscriptions |
| `src/daemon/http_api/`, `src/daemon/extended_api/`, `src/daemon/web/` | Axum `0.8` control plane (`mod.rs`, `payloads.rs`, `core_routes.rs`, `lock_routes.rs`, `pairing_ui.rs`), extended routes (`chats_messages.rs`, `social_groups.rs`, `contacts_business.rs`), and embedded HTML UI (`pairing.html`, `unlock.html` via `include_str!`) | Global `enforce_host_origin_mw` (`AllowedHostsPolicy`), Bearer auth, `/mcp` Streamable HTTP, `/qr*`, and `/unlock` |

## 2. Supervision Lifecycle and Concurrency Model

The daemon runs cooperative Tokio task trees sharing thread-safe state: the `axum` HTTP control plane, the supervised WhatsApp Web protocol loop inside `NativeWhatsAppAdapter::run_supervisor`, the background release watcher (`StagedUpdater`), and the bounded webhook delivery worker (`WebhookDispatcher`).

```mermaid
stateDiagram-v2
    [*] --> AcquireSessionLock
    AcquireSessionLock --> Starting: SessionFileLock acquired
    Starting --> AwaitingQr: PairingQrCode event
    Starting --> AwaitingPairCode: PairingCode event
    Starting --> Connected: Existing session Connected event
    AwaitingQr --> Connected: PairSuccess or Connected
    AwaitingPairCode --> Connected: PairSuccess or Connected
    Connected --> Reconnecting: Disconnected or transient ConnectFailure
    Reconnecting --> Connected: Exponential BackoffPolicy retry succeeds
    Connected --> LoggedOut: LoggedOut event
    Connected --> ClientOutdated: ClientOutdated event
    Connected --> TemporaryBan: TemporaryBan event
    LoggedOut --> Starting: Hot relink via relink_tx
    ClientOutdated --> [*]: Terminal stop with remediation hint
    TemporaryBan --> [*]: Terminal stop with expiry info
    LoggedOut --> [*]: Graceful shutdown
```

### Bounded Supervision, Relink, and Graceful Shutdown

1. **Exclusive Process Lock (`SessionFileLock`):** `run_supervisor` acquires an OS file lock on `<store_dir>/.session.lock` (`0600`) before opening `session.db`, preventing two daemon instances from corrupting Signal ratchets or causing `StreamReplaced`.
2. **Protocol Fidelity & Stealth Presence:** `NativeWhatsAppAdapter` configures `PqSignalPolicy::FollowServer` and defaults to stealth `unavailable` presence on connect unless `--online-presence` (`WA_ONLINE_PRESENCE=true`) is explicitly enabled.
3. **Hot In-Process Relink (`relink_session`):** Calling `relink_session`, `POST /api/auth/relink`, or clicking **Relink Session** on an expired `/qr` page (`POST /qr/relink`) signals `relink_tx`, deletes only `session.db*` (keeping `messages.db` intact), resets `PairingHub`, and re-enters pairing cleanly without restarting the daemon or dropping `LoggedOut` supervision.
4. **Transient vs. Terminal Classification:** `ConnectionStatus::should_reconnect` applies exponential backoff on transient disconnects while stopping reconnect loops on `ClientOutdated`, `LoggedOut`, and `TemporaryBan` (also emitting `"connection"` webhook events across state transitions in `events.rs`).
5. **Exclusive Browser Pairing & Expired Relink Token:** `PairingHub` uses poison-safe `RwLock` helpers paired with a one-time UUID v4 token and exclusive `SocketLease` (`/qr/ws`). Calling `mark_expired()` rotates an `expired_relink_token` so expired `/qr` tabs can trigger `POST /qr/relink` cleanly once before redirecting to a fresh QR URL.

## 3. Storage Engine, Split WAL Pool, and Identity Resolution

### CQRS-Light Split WAL Pool and Async Offload

`SqliteMessageStore::open` enforces `0700`/`0600` permissions and configures a dedicated writer connection plus a pool of **2 to 6** read-only WAL connections (`OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX`, clamped via `available_parallelism`):

- **Writer PRAGMAs:** `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`, `busy_timeout = 5000`, `cache_size = -16000`, `temp_store = MEMORY`.
- **Reader Pool PRAGMAs:** `query_only = ON`, `busy_timeout = 5000`, `cache_size = -16000`, `temp_store = MEMORY`.
- **Idle-First Acquisition & Zero Panics:** `read_conn()` probes reader mutexes with non-blocking `try_lock` starting from a relaxed atomic cursor before falling back cleanly, returning `AppError::Storage` instead of panicking if any mutex is poisoned.
- **Tokio Blocking Offload:** `read_async` and `write_async` offload blocking SQLite calls via `tokio::task::spawn_blocking` so heavy FTS5 or aggregation queries never stall async worker threads.

### FTS5 Indexing and Live Auto-Unarchive

```sql
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    content,
    content='messages',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);
```

Three triggers (`messages_ai`, `messages_ad`, `messages_au`) synchronize inserts, deletes, and updates atomically inside the same transaction. Revoking a message clears `messages.content = ''`, purging its tokens from `messages_fts` immediately. Incoming live messages also execute an atomic auto-unarchive (`is_archived = 0`) inside `src/storage/sqlite/messages.rs`.

### Read-Only Cross-Database LID Synchronization

Multi-device sessions map Linked Identifiers (`@lid`) to phone JIDs (`@s.whatsapp.net`) inside `session.db` (`lid_pn_mapping`). `SqliteMessageStore::sync_lid_mappings_from_session_db` opens `session.db` strictly read-only (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`, `busy_timeout = 2000`) on startup, `Connected`, `HistorySync`, and `mcp` startup when `lid_mappings == 0`, enabling bidirectional JID resolution across both `messages.db` and `SecurityPolicy` allowlists.

### Observed Query Execution Plans (`EXPLAIN QUERY PLAN`)

- **Chat timeline lookup** (`WHERE chat_jid = ? ORDER BY timestamp DESC LIMIT 20`):
  `SEARCH messages USING INDEX idx_messages_chat_ts (chat_jid=?)`
- **FTS5 full-text lookup** (`JOIN messages_fts ... WHERE messages_fts MATCH ? ORDER BY m.timestamp DESC LIMIT 20`):
  `SCAN f VIRTUAL TABLE INDEX 0:M1` -> `SEARCH m USING INTEGER PRIMARY KEY (rowid=?)` -> `USE TEMP B-TREE FOR ORDER BY`

## 4. Zero-Collision Networking and Remote Bind Hardening

1. **Non-Colliding Default:** `--api-bind` defaults to `127.0.0.1:18785` with ephemeral `:0` fallback unless `--strict-port` is enabled, persisting the bound URL in `store/.api_url` (`0600`) and guarding removal on shutdown via `remove_active_api_url_if_matches`.
2. **Fail-Closed Remote Bind:** `validate_bind_security` rejects non-loopback addresses (`0.0.0.0`, LAN IPs, `[::]`) unless `--allow-remote` (`WA_ALLOW_REMOTE=true`) is passed alongside an API Bearer token of at least 16 characters.
3. **DNS-Rebinding Middleware:** Global `enforce_host_origin_mw` inspects `Host` and `Origin` headers against `AllowedHostsPolicy` (`--allowed-hosts` / `MCP_ALLOWED_HOSTS`), rejecting untrusted hosts or `Origin: null` with `403 Forbidden`.

## 5. Background & Extensibility Subsystems

- **Background Staged Auto-Updater (`src/domain/updater.rs`):** Checks GitHub Releases asynchronously every 6 hours (opt out with `WA_NO_UPDATE_CHECK=1`), caps downloads at 128 MiB, verifies SHA-256 against `SHA256SUMS.txt` in constant time before archive extraction, sanitizes asset paths against traversal, and stages files under `store/.updates/`. When an even newer release supersedes an unapplied staged version, it stages directly to the latest release, preserves the prior verified binary on download/checksum failure, blocks version downgrades, and reclaims obsolete `.updates/v*` directories. The MCP server surfaces pending-restart notices via `initialize` instructions and once per staged version on active tool calls while keeping the running version completely unaffected until explicit `apply_update(confirm_restart: true)` confirmation (or running the returned root-owned `sudo install ... && systemctl --user restart whatsapp-mcp-rs` command).
- **Signed Outbound Webhooks (`src/domain/webhooks.rs`):** Asynchronous 256-slot `mpsc` queue with 3 exponential retries, `X-WA-Signature-256` HMAC-SHA256 headers, opt-in body content (`--webhook-include-content`), SSRF blocking, and DNS-pinned `reqwest::ClientBuilder::resolve` socket binding.
- **Portable Integrity-Verified Vault (`src/domain/vault.rs`):** `vault export` / `vault merge` serializes `chats`, `messages`, `contacts`, and `lid_mappings` into `.wmv` schema v1 files with atomic `0600` rename, mandatory SHA-256 digest, optional HMAC-SHA256 passphrase tag, NULL-preserving `chats.last_message_time` merge, and `lid_mappings.phone` preservation.
- **Multimodal Media Inspector (`src/domain/media_inspector.rs`) & MCP `2026-07-28` Subscriptions:** Shell-free local subprocesses extract PDF text/pages (`pdftotext`/`pdftoppm`), video keyframes & audio/video metadata (`ffmpeg`/`ffprobe`), and Whisper transcriptions inside two-layer nonce isolation envelopes; `WhatsAppMcpServer` exposes `resources/subscribe` (`accepted_subscription_filter` + `listen` at `1500 ms` intervals) emitting `notifications/resources/updated`.

## 6. Architecture Decision Records (ADRs)

| ID | Decision | Alternatives Considered | Rationale and Trade-Offs |
| :--- | :--- | :--- | :--- |
| **ADR-001** | Isolate WhatsApp protocol calls behind `WhatsAppGateway` trait (`59` ops) | Call `whatsapp_rust::Client` directly inside HTTP and MCP handlers | Enables fast deterministic mock tests (`http_api_tests`, `mcp_server_tests`) and confines upstream `whatsapp-rust 0.9` updates to `src/adapters/whatsapp_native/`. |
| **ADR-002** | Embedded SQLite WAL + trigger-driven `FTS5` external-content index | External search service or sequential `LIKE '%...%'` scans | Zero external daemons, 15 to 39 ms accent-insensitive queries over 55k+ messages, and atomic index purge on message deletion. |
| **ADR-003** | Synchronize `lid_pn_mapping` via read-only `OpenFlags` from `session.db` | Replicate Signal events manually or open `session.db` read-write from SQLite message store | Avoids write contention with the protocol engine while resolving thousands of `@lid` aliases across restarts. |
| **ADR-004** | Serve both `stdio` MCP and Streamable HTTP `/mcp` inside daemon | Per-client `stdio` only or HTTP only | `stdio` offers isolated per-client policies while `/mcp` shares the single daemon process under Bearer and `Host`/`Origin` enforcement. |
| **ADR-005** | Default to port `18785` with `AddrInUse` fallback to `:0` + `.api_url` | Fixed port `8085` failing startup when occupied | Eliminates port collisions on developer workstations while preserving deterministic failure via `--strict-port`. |
| **ADR-006** | Prune `--read-only`, `--toolsets`, and `--confirm-send` via `ToolRouter::remove_route` | Keep all 68 tools in `tools/list` and reject disallowed calls at runtime | Reduces LLM schema token budget from `67`/`68` (`all`) to `47` (`default`), `17` (`core`), or `14` (`lean` + `discover_tools` on-demand discovery). |
| **ADR-007** | Decompose monoliths into domain-scoped slices and composable `ToolRouter::merge` | Keep single-file monolithic adapter, storage, MCP server, and HTTP router modules | Keeps modules small and maintainable, moves browser HTML into `src/daemon/web/`, and lets each MCP/HTTP domain slice compile and test cleanly. |
| **ADR-008** | Split SQLite WAL into dedicated writer + 2-6 read-only WAL reader pool with `spawn_blocking` offload | Single shared `Arc<Mutex<Connection>>` serialization | Concurrent FTS5 searches and resource polling execute in parallel without blocking inbound writes or async Tokio worker threads. |
| **ADR-009** | Background staged auto-updater with mandatory SHA-256 verification and manual restart confirm | Unattended auto-restart or manual download-only checks | Active MCP/daemon sessions never drop mid-task while keeping verified upgrades ready in `store/.updates/` until the user calls `apply_update(confirm_restart: true)`. |
