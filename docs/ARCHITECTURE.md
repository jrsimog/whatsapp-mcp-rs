# Architecture and Design Decisions

This document explains the modular vertical-slice structure, concurrency model, storage engine, scheduled outbox worker, networking lifecycle, background subsystems, and Architecture Decision Records (`ADR-001` through `ADR-014`) behind `whatsapp-mcp-rs` (`v0.5.1`, built on `whatsapp-rust 0.9` with `voip-control` and `rmcp 3.12`).

## 1. Hexagonal Architecture and Modular Slices

`whatsapp-mcp-rs` separates protocol transport, local SQLite persistence, edge and anti-ban security, control-plane HTTP routes, background outbox scheduling, and MCP tool presentation behind clean hexagonal boundaries (`WhatsAppGateway`). Every former single-file monolith is decomposed into cohesive domain-scoped submodules with strict `unsafe_code = "forbid"`, `unwrap_used = "deny"`, and `dbg_macro = "deny"` compiler lints.

```mermaid
flowchart LR
    McpStdio["mcp::server (stdio JSON-RPC + ToolRouter merge)"] --> Security["domain::{security, telemetry, media_inspector}"]
    DaemonHttp["daemon::{http_api, extended_api, web} (Axum + dual-scope /mcp)"] --> Security
    Scheduler["daemon::scheduler (Durable Outbox Worker)"] --> Security
    McpStdio --> GatewayPort["ports::WhatsAppGateway (75 async ops)"]
    DaemonHttp --> GatewayPort
    Scheduler --> GatewayPort
    McpStdio --> Store["storage::sqlite (Writer + 2-6 WAL Readers)"]
    DaemonHttp --> Store
    Scheduler --> Store
    GatewayPort --> NativeAdapter["adapters::whatsapp_native (whatsapp-rust 0.9 + voip-control)"]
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
| `src/domain/` | Pure domain rules and subsystems: `auto_relink.rs`, `browser.rs`, `chat_lock.rs`, `doc_extract/`, `jid.rs`, `media.rs`, `media_inspector.rs`, `models.rs`, `pairing.rs`, `presence.rs`, `prompt_guard.rs`, `protocol.rs`, `qr.rs`, `security.rs`, `telemetry.rs`, `text.rs`, `updater.rs`, `vault.rs`, `webhooks.rs` | Zero WhatsApp socket or SQLite schema coupling |
| `src/ports/gateway.rs` | `WhatsAppGateway` trait defining **75** asynchronous transport operations across messaging, view-once/document/sticker media, chat organization, VoIP calls/links, statuses/polls/events, groups, communities, contacts, on-demand presence, channels, business labels/catalog, session relinking, kill-switch control, and updates | Decouples callers from network implementation and enables deterministic mock testing |
| `src/adapters/whatsapp_native/` | Native protocol adapter split into `mod.rs`, `supervisor/{mod,helpers}.rs`, `retry_backend.rs`, `events.rs`, `extractor.rs`, `media_ops.rs`, `ops_messaging.rs`, `ops_chats_social.rs`, `ops_groups.rs`, `ops_contacts_business.rs`, `ops_session_presence.rs`, `ops_v5.rs`, `gateway.rs`, `tests.rs` | Isolates `whatsapp-rust 0.9` (`voip-control`), `PqSignalPolicy::FollowServer`, `SelfChatRetryBackend` (`DeviceSentMessage` self-chat retry envelope), stealth `unavailable` presence, `StickerMessage` & `ViewOnce` encoding, `SessionFileLock`, and `waproto` types |
| `src/adapters/http_gateway.rs` | HTTP client implementation of `WhatsAppGateway` for `mcp`, `health`, `stats`, `unlock`, `lock`, and `doctor` subcommands | Isolates `reqwest` serialization, Bearer header injection, 30-second default timeouts, and interactive unlock/relink wait overrides |
| `src/storage/sqlite/` | Modular storage split into `mod.rs`, `types.rs`, `schema.rs`, `chats.rs`, `messages.rs`, `contacts_lid.rs`, `extras.rs`, `intelligence.rs`, `outbox.rs`, `session_inspector.rs` | Dedicated writer + 2-6 `SQLITE_OPEN_READ_ONLY` WAL reader pool, FTS5 triggers, fuzzy contact ranking, unanswered triage, chat analytics, chat exports, durable `scheduled_messages` outbox, auto-unarchive, poison-safe locks, and `read_async`/`write_async` |
| `src/mcp/server/` | Composable `rmcp 3.12` server split into `mod.rs`, `args.rs`, `discovery.rs`, `handler.rs`, `tools_read.rs`, `tools_messaging.rs`, `tools_media_actions.rs`, `tools_chats_social.rs`, `tools_groups_contacts.rs`, `tools_contacts_business.rs`, `tools_presence.rs`, `tools_automation.rs`, `tools_governance.rs` | `ToolRouter::merge`, **88** tools across **8** toolsets, `--toolsets lean` (14 tools), bilingual `discover_tools`, MCP `2026-07-28` live resource subscriptions, resource templates, argument completions, and 5 prompts |
| `src/daemon/http_api/`, `src/daemon/extended_api/`, `src/daemon/scheduler.rs`, `src/daemon/web/` | Axum `0.8` control plane (`mod.rs`, `payloads.rs`, `core_routes.rs`, `lock_routes.rs`, `pairing_ui.rs`), extended routes (`chats_messages.rs`, `social_groups.rs`, `contacts_business.rs`, `v5_routes.rs`), outbox worker (`scheduler.rs`), and embedded HTML UI (`pairing.html`, `unlock.html`) | Global `enforce_host_origin_mw`, dual-scope Bearer routing (`Full` vs `ReadOnly` `/mcp` service), `/qr*`, and `/unlock` |

## 2. Supervision Lifecycle and Concurrency Model

The daemon runs cooperative Tokio task trees sharing thread-safe state: the `axum` HTTP control plane, the supervised WhatsApp Web protocol loop inside `NativeWhatsAppAdapter::run_supervisor`, the durable scheduled outbox worker (`spawn_scheduled_outbox_worker`), the periodic media retention cleaner, the background release watcher (`StagedUpdater`), and the bounded webhook delivery worker (`WebhookDispatcher`).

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
2. **Protocol Fidelity, Stealth Presence & Auto Call Rejection:** `NativeWhatsAppAdapter` configures `PqSignalPolicy::FollowServer`, defaults to stealth `unavailable` presence on connect unless `--online-presence` (`WA_ONLINE_PRESENCE=true`) is explicitly enabled, emits `"call"` webhook notifications on `IncomingCall`, and optionally declines incoming calls automatically over pure-Rust VoIP signaling when `--auto-reject-calls` (`WA_AUTO_REJECT_CALLS=true`) is enabled.
3. **Hot In-Process Relink (`relink_session`) & Safe 1-Shot Auto-Relink:** Calling `relink_session`, `POST /api/auth/relink`, or clicking **Relink Session** on an expired `/qr` page (`POST /qr/relink`) signals `relink_tx`, deletes only `session.db*` (keeping `messages.db` and `scheduled_messages` intact), resets `PairingHub`, and re-enters pairing cleanly returning `qr_url` promptly without restarting the daemon. When enabled (`--auto-relink-on-logout` or default with GUI `--qr-mode auto`), `LoggedOut` triggers a single automatic relink attempt guarded against loops; `TemporaryBan`, `ClientOutdated`, `StreamReplaced`, and `AccountLocked` never wipe session files.
4. **In-Memory On-Demand Presence (`src/domain/presence.rs`):** `PresenceCache` and `PresenceHub` track bounded contact presence updates (max 512 entries, 20s TTL, 20s per-JID probe cooldown) with RAII subscription cleanup, honoring `stealth_presence` reciprocity and strict zero-oracle lock handling across `check_presence`, `POST /api/presence`, and `whatsapp-mcp-rs presence`.
5. **Transient vs. Terminal Classification:** `ConnectionStatus::should_reconnect` applies exponential backoff on transient disconnects while stopping reconnect loops on `ClientOutdated`, `LoggedOut`, and `TemporaryBan` (emitting `"connection"` webhook events across state transitions in `events.rs`).
6. **Exclusive Browser Pairing & Expired Relink Token:** `PairingHub` pairs a one-time UUID v4 token with an exclusive `SocketLease` (`/qr/ws`). Calling `mark_expired()` rotates an `expired_relink_token` so expired `/qr` tabs can trigger `POST /qr/relink` cleanly once before redirecting to a fresh QR URL.

## 3. Storage Engine, Split WAL Pool, Outbox, and Identity Resolution

### CQRS-Light Split WAL Pool and Async Offload

`SqliteMessageStore::open` enforces `0700`/`0600` permissions and configures a dedicated writer connection plus a pool of **2 to 6** read-only WAL connections (`OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX`, clamped via `available_parallelism`):

- **Writer PRAGMAs:** `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`, `busy_timeout = 5000`, `cache_size = -16000`, `temp_store = MEMORY`.
- **Reader Pool PRAGMAs:** `query_only = ON`, `busy_timeout = 5000`, `cache_size = -16000`, `temp_store = MEMORY`.
- **Idle-First Acquisition & Zero Panics:** `read_conn()` probes reader mutexes with non-blocking `try_lock` starting from a relaxed atomic cursor before falling back cleanly, returning `AppError::Storage` instead of panicking if any mutex is poisoned.
- **Tokio Blocking Offload:** `read_async` and `write_async` offload blocking SQLite calls via `tokio::task::spawn_blocking` so heavy FTS5, analytics, or export queries never stall async worker threads.

### Durable Scheduled Outbox (`scheduled_messages`)

`src/storage/sqlite/outbox.rs` persists future text deliveries in `scheduled_messages` (`idx_scheduled_status_send_at` on `(status, send_at)`):
- On daemon startup, `recover_interrupted_scheduled_messages` resets any rows left in `sending` during a sudden crash back to `pending`.
- `spawn_scheduled_outbox_worker` polls every 2 seconds, pauses automatically when the WhatsApp session is disconnected or when `OutboundSafetyController` engages the runtime kill-switch or circuit breaker, claims up to 8 due items atomically (`status = 'sending'`), applies `reserve_outbound_send()` and CSPRNG human jitter, and transitions rows to `sent` or retries up to 3 times with exponential backoff (`30s`, `90s`) before marking `failed`.

### FTS5 Indexing and Live Auto-Unarchive

```sql
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    content,
    filename,
    content='messages',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);
```

Three triggers (`messages_ai`, `messages_ad`, `messages_au`) synchronize inserts, deletes, and updates atomically inside the same transaction. Revoking a message clears `messages.content = ''`, purging its tokens from `messages_fts` immediately. Incoming live messages also execute an atomic auto-unarchive (`is_archived = 0`) inside `src/storage/sqlite/messages.rs`.

### Read-Only Cross-Database LID Synchronization

Multi-device sessions map Linked Identifiers (`@lid`) to phone JIDs (`@s.whatsapp.net`) inside `session.db` (`lid_pn_mapping`). `SqliteMessageStore::sync_lid_mappings_from_session_db` opens `session.db` strictly read-only (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`, `busy_timeout = 2000`) on startup, `Connected`, `HistorySync`, and `mcp` startup when `lid_mappings == 0`, enabling bidirectional JID resolution across `messages.db`, `validate_reply_quote_isolation`, and `SecurityPolicy` allowlists.

### Observed Query Execution Plans (`EXPLAIN QUERY PLAN`)

- **Chat timeline lookup** (`WHERE chat_jid = ? ORDER BY timestamp DESC LIMIT 20`):
  `SEARCH messages USING INDEX idx_messages_chat_ts (chat_jid=?)`
- **FTS5 full-text lookup** (`JOIN messages_fts ... WHERE messages_fts MATCH ? ORDER BY m.timestamp DESC LIMIT 20`):
  `SCAN f VIRTUAL TABLE INDEX 0:M1` -> `SEARCH m USING INTEGER PRIMARY KEY (rowid=?)` -> `USE TEMP B-TREE FOR ORDER BY`
- **Scheduled outbox due claim** (`WHERE status = 'pending' AND send_at <= ? ORDER BY send_at ASC LIMIT ?`):
  `SEARCH scheduled_messages USING INDEX idx_scheduled_status_send_at (status=? AND send_at<?)`

## 4. Zero-Collision Networking, Dual-Scope Auth, and Remote Bind Hardening

1. **Non-Colliding Default:** `--api-bind` defaults to `127.0.0.1:18785` with ephemeral `:0` fallback unless `--strict-port` is enabled, persisting the bound URL in `store/.api_url` (`0600`) and guarding removal on shutdown via `remove_active_api_url_if_matches`.
2. **Fail-Closed Remote Bind:** `validate_bind_security` rejects non-loopback addresses (`0.0.0.0`, LAN IPs, `[::]`) unless `--allow-remote` (`WA_ALLOW_REMOTE=true`) is passed alongside an API Bearer token of at least 16 characters.
3. **DNS-Rebinding & Dual-Scope Bearer Middleware:** Global `enforce_host_origin_mw` inspects `Host` and `Origin` headers against `AllowedHostsPolicy` (`--allowed-hosts` / `MCP_ALLOWED_HOSTS`), rejecting untrusted hosts or `Origin: null` with `403 Forbidden`, and restricts `--read-only-api-token` callers to non-mutating endpoints while routing `/mcp` requests to a read-only `StreamableHttpService`.

## 5. Background & Extensibility Subsystems

- **Outbound Anti-Ban Safety Controller (`src/domain/security.rs`):** Combines runtime atomic kill-switch, sliding 60-second and 24-hour send budgets with RAII slot refunds, a 3-strike 60-second gateway failure circuit breaker, and CSPRNG send jitter (`ring::rand::SystemRandom`).
- **Background Staged Auto-Updater (`src/domain/updater.rs`):** Checks GitHub Releases asynchronously every 6 hours (`WA_NO_UPDATE_CHECK=1` opts out), caps downloads at 128 MiB, verifies SHA-256 against `SHA256SUMS.txt` in constant time before archive extraction, supersedes unapplied staged versions safely, and surfaces once-per-version MCP update notices while never restarting without `apply_update(confirm_restart: true)`.
- **Signed Outbound Webhooks (`src/domain/webhooks.rs`):** Asynchronous 256-slot `mpsc` queue with 3 exponential retries, `X-WA-Signature-256` HMAC-SHA256 headers (`verify_webhook_signature_with_tolerance`), opt-in body content (`--webhook-include-content`), SSRF blocking, and DNS-pinned `reqwest::ClientBuilder::resolve` socket binding across `message`, `connection`, and `call` events.
- **Portable Encrypted Vault (`src/domain/vault.rs`):** `vault export` / `vault merge` supports schema `v1` (SHA-256 + optional HMAC-SHA256) and schema `v2` (`--encrypt`, `PBKDF2-HMAC-SHA256` 600,000 rounds + `AES-256-GCM` with authenticated header metadata via `ring`) with atomic `0600` `.wmv` creation.
- **Multimodal Media Inspector, Pure-Rust Document Suite & Retention Cleaner (`src/domain/media_inspector.rs`, `src/domain/doc_extract/`):** Pure-Rust bounded readers extract and audit `.pdf`, `.md`, `.txt`/`.log`/`.json`/`.yaml`/`.toml`, `.docx`/`.odt`/`.rtf`/`.doc`, `.xlsx`/`.ods`/`.csv`/`.tsv`/`.xls`, `.pptx`/`.odp`, `.epub`, and `.pub` documents alongside shell-free local subprocesses for PDF page renders (`pdftotext`/`pdftoppm`), video keyframes & metadata (`ffmpeg`/`ffprobe`), and Whisper transcriptions inside two-layer random-nonce prompt-injection envelopes (`src/domain/prompt_guard.rs`), while `prune_expired_media_files` purges aged downloads under `store/media/` without following symlinks.

## 6. Architecture Decision Records (ADRs)

| ID | Decision | Alternatives Considered | Rationale and Trade-Offs |
| :--- | :--- | :--- | :--- |
| **ADR-001** | Isolate WhatsApp protocol calls behind `WhatsAppGateway` trait (`75` ops) | Call `whatsapp_rust::Client` directly inside HTTP and MCP handlers | Enables fast deterministic mock tests (`http_api_tests`, `mcp_server_tests`) and confines `whatsapp-rust 0.9` updates to `src/adapters/whatsapp_native/`. |
| **ADR-002** | Embedded SQLite WAL + trigger-driven `FTS5` external-content index | External search service or sequential `LIKE '%...%'` scans | Zero external daemons, 15 to 39 ms accent-insensitive queries over 55k+ messages, and atomic index purge on message deletion. |
| **ADR-003** | Synchronize `lid_pn_mapping` via read-only `OpenFlags` from `session.db` | Replicate Signal events manually or open `session.db` read-write | Avoids write contention with the protocol engine while resolving thousands of `@lid` aliases across restarts and quote-isolation checks. |
| **ADR-004** | Serve both `stdio` MCP and dual-scope Streamable HTTP `/mcp` inside daemon | Per-client `stdio` only or single-token HTTP only | `stdio` offers isolated per-client policies while `/mcp` shares the single daemon process with separate `Full` and `ReadOnly` Bearer tokens. |
| **ADR-005** | Default to port `18785` with `AddrInUse` fallback to `:0` + `.api_url` | Fixed port `8085` failing startup when occupied | Eliminates port collisions on developer workstations while preserving deterministic failure via `--strict-port`. |
| **ADR-006** | Prune `--read-only`, `--toolsets`, and `--confirm-send` via `ToolRouter::remove_route` | Keep all 88 tools in `tools/list` and reject disallowed calls at runtime | Reduces LLM schema token budget from `87`/`88` (`all`) to `52` (`default`), `19` (`core`), or `14` (`lean` + `discover_tools`). |
| **ADR-007** | Decompose monoliths into domain-scoped slices and composable `ToolRouter::merge` | Keep single-file monolithic adapter, storage, MCP server, and HTTP router modules | Keeps modules small and maintainable, moves browser HTML into `src/daemon/web/`, and lets each vertical slice compile and test cleanly. |
| **ADR-008** | Split SQLite WAL into dedicated writer + 2-6 read-only WAL reader pool with `spawn_blocking` offload | Single shared `Arc<Mutex<Connection>>` serialization | Concurrent FTS5 searches, analytics, and resource polling execute in parallel without blocking inbound writes or async Tokio workers. |
| **ADR-009** | Background staged auto-updater with mandatory SHA-256 verification and manual restart confirm | Unattended auto-restart or manual download-only checks | Active MCP/daemon sessions never drop mid-task while keeping verified upgrades ready in `store/.updates/` until explicit confirmation. |
| **ADR-010** | Enforce RAII `OutboundSendPermit` with kill-switch, 24h cap, 3-strike circuit breaker, and CSPRNG jitter | Naive per-minute counter without refunds or circuit breaking | Protects linked accounts from runaway agent loops, refunds quota on transient failures, and trips automatically on consecutive upstream errors. |
| **ADR-011** | Encrypt schema v2 `.wmv` vaults with pure-Rust `ring` (`PBKDF2-HMAC-SHA256` 600k + `AES-256-GCM`) | Unencrypted JSON backups or external OpenSSL CLI dependency | Zero new C dependencies, zero `Cargo.lock` bloat (reuses workspace `ring 0.17`), authenticated header AAD, and backward-compatible v1 merge. |
| **ADR-012** | Persist scheduled messages in SQLite WAL with startup `sending -> pending` crash recovery | In-memory Tokio timers lost on daemon restart | Survives daemon restarts and updates cleanly, surfaces live state via `whatsapp://outbox/scheduled`, and honors all outbound safety gates at send time. |
| **ADR-013** | Isolate pure text normalization and match-centered snippet helpers in `domain::text` (`domain <- storage <- mcp`) and enforce single-pass `O(N)` bounded parsers across `PromptGuard` and `doc_extract` | Duplicated normalization logic across storage/MCP layers or regex backtracking/quadratic scans on untrusted payloads | Keeps module dependency flow strictly acyclic (`domain <- storage <- mcp`), eliminates `ReDoS` and quadratic CPU stalls on adversarial attachments, and bounds memory/runtime across all 16 pure-Rust document extractors and two-layer prompt-injection scrubbers. |
| **ADR-014** | Enforce canonical MCP contract lockfiles and token budgets in CI via [`pactox`](https://github.com/jrsimog/pactox) | Ad-hoc manual schema inspection without lockfile diffing | Pins `mcp.lock.json` against live `stdio` output, enforces `.pactox.toml` (`max_total = 9500`, `100/100 Grade A`), catches multi-LLM `$ref`/schema incompatibilities and Unicode/ANSI tool poisoning offline, and uploads SARIF 2.1.0 to GitHub Code Scanning. |
