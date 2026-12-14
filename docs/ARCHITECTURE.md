# Architecture and Design Decisions

This document explains the internal structure, concurrency model, storage engine, networking lifecycle, and Architecture Decision Records (ADRs) behind `whatsapp-mcp-rs v0.4.0`.

## 1. Hexagonal Architecture and Dependency Direction

`whatsapp-mcp-rs` separates protocol transport, local persistence, security enforcement, and MCP presentation through explicit hexagonal boundaries (Ports and Adapters). Business rules and validation never import protocol or HTTP types directly.

```mermaid
flowchart LR
    McpStdio["mcp::server (stdio JSON-RPC)"] --> Security["domain::security + domain::telemetry"]
    DaemonHttp["daemon::http_api (Axum + /mcp)"] --> Security
    McpStdio --> GatewayPort["ports::WhatsAppGateway (async trait)"]
    DaemonHttp --> GatewayPort
    McpStdio --> Store["storage::sqlite (SqliteMessageStore)"]
    DaemonHttp --> Store
    GatewayPort --> NativeAdapter["adapters::whatsapp_native (whatsapp-rust 0.8)"]
    GatewayPort --> HttpAdapter["adapters::http_gateway (reqwest 30s timeout)"]
    NativeAdapter --> Store
    NativeAdapter --> SessionDb["session.db (Signal state + lid_pn_mapping)"]
    Security --> Domain["domain::{jid, media, models, pairing, protocol, qr}"]
    GatewayPort --> Domain
```

### Module Responsibilities

| Module | Role | External Dependencies Isolated |
| :--- | :--- | :--- |
| `src/domain/` | Pure domain types, JID normalization, media MIME/magic-byte detection, QR SVG and half-block encoding, `SecurityPolicy`, `PendingSendStore`, `AuditLogger`, `collect_process_stats`, `PairingHub` | Zero WhatsApp socket or SQLite dependencies |
| `src/ports/gateway.rs` | `WhatsAppGateway` trait defining 14 asynchronous transport operations | Decouples callers from network implementation and allows deterministic mock testing |
| `src/adapters/whatsapp_native.rs` | Live WhatsApp Web client lifecycle, automatic `sw.js` version discovery, `Event::HistorySync` ingestion, `media_reupload` recovery, `chatstate`, polls, supervisor loop | Isolates all `whatsapp-rust` and protobuf (`waproto`) types |
| `src/adapters/http_gateway.rs` | HTTP client implementation of `WhatsAppGateway` for `mcp`, `health`, `stats`, and `doctor` subcommands | Isolates `reqwest` serialization, Bearer header injection, and 30-second timeouts |
| `src/storage/sqlite.rs` | Embedded WAL + FTS5 persistence, schema migrations, reaction joins, bidirectional LID resolution, `tool_usage` latency/token aggregation | Isolates `rusqlite` SQL statements and `session.db` read-only synchronization |
| `src/mcp/server.rs` | `rmcp 3.12` `ServerHandler`, dynamic router pruning (`--read-only`, `--toolsets`, `--confirm-send`), MCP `ToolAnnotations`, inbound text scrubbing | Exposes identical tool semantics over both `stdio` and `/mcp` |
| `src/daemon/http_api.rs` | `axum 0.8` control plane, `/api/*` REST routes, `/mcp` Streamable HTTP transport, `/qr` and `/qr/ws` single-socket pairing | Enforces Bearer auth, `Host` / `Origin` checks, and `no-store` framing headers |

## 2. Supervision Lifecycle and Concurrency Model

The daemon runs two cooperative Tokio task trees sharing thread-safe state: the `axum` HTTP server and the supervised WhatsApp Web protocol loop inside `NativeWhatsAppAdapter::run_supervisor`.

```mermaid
stateDiagram-v2
    [*] --> Starting
    Starting --> AwaitingQr: PairingQrCode event
    Starting --> AwaitingPairCode: PairingCode event
    Starting --> Connected: Existing session Connected event
    AwaitingQr --> Connected: PairSuccess or Connected
    AwaitingPairCode --> Connected: PairSuccess or Connected
    Connected --> Reconnecting: Disconnected or transient ConnectFailure
    Reconnecting --> Connected: Exponential BackoffPolicy retry succeeds
    Connected --> ClientOutdated: ClientOutdated event
    Connected --> LoggedOut: LoggedOut event
    Connected --> TemporaryBan: TemporaryBan event
    ClientOutdated --> [*]: Terminal stop with remediation hint
    LoggedOut --> [*]: Terminal stop (re-pair required)
    TemporaryBan --> [*]: Terminal stop with expiry info
```

### Bounded Supervision and Graceful Shutdown

1. **Transient vs. Terminal Classification:** `ConnectionStatus::should_reconnect` continues bounded exponential backoff retries on `Disconnected`, `Reconnecting`, and transient `ConnectFailure`, while immediately halting the loop on `ClientOutdated`, `LoggedOut`, and `TemporaryBan` so automated retries never trigger account rate limits.
2. **Shutdown Synchronization:** `run_daemon` creates a single `tokio::sync::watch::channel(false)` shared between the OS signal handler (`SIGINT` and `SIGTERM`), `axum::serve(...).with_graceful_shutdown(...)`, and `supervisor_adapter.run_supervisor(shutdown_rx)`. Once HTTP drains, the supervisor invokes `client.shutdown().await` and deletes `store/.api_url`.
3. **Exclusive Browser Pairing Lease:** `PairingHub` pairs a random UUID v4 one-time URL token with an atomic WebSocket slot (`SocketLease`). If a second tab attempts to open `/qr/ws?token=...`, the server rejects the upgrade before HTTP 101 with `409 Conflict`. Dropping the `SocketLease` guard releases the slot automatically on disconnect, and `mark_connected` permanently retires the token (`410 Gone`). Using `watch::Sender::send_replace` guarantees the latest QR or connected payload is available even if a QR arrives before the browser connects.

## 3. Storage Engine, FTS5 Indexing, and Cross-DB Identity Resolution

### SQLite Tuning and Atomic Index Triggers

`SqliteMessageStore::open` configures every `messages.db` connection with:
- `PRAGMA journal_mode = WAL;` for concurrent non-blocking readers alongside writes
- `PRAGMA synchronous = NORMAL;` balancing durability with batched history-sync throughput
- `PRAGMA foreign_keys = ON;`
- `PRAGMA busy_timeout = 5000;`
- `PRAGMA cache_size = -16000;` allocating a 16 MB page cache

Full-text search is backed by an external-content FTS5 virtual table:

```sql
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    content,
    content='messages',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);
```

Three triggers (`messages_ai`, `messages_ad`, `messages_au`) synchronize inserts, deletes, and updates atomically inside the same SQLite transaction. When a message is revoked via `mark_message_deleted`, clearing `messages.content = ''` invokes `messages_au`, removing the prior tokens from `messages_fts` immediately so revoked content cannot resurface in search results.

### Read-Only Cross-Database LID Synchronization

Multi-device WhatsApp sessions store numeric Linked Identifiers (`@lid`) alongside phone JIDs (`@s.whatsapp.net`), often storing contact address-book names under one domain while chat history references the other. `whatsapp-rust` maintains authoritative mappings inside `session.db` (`lid_pn_mapping`), while message history resides in `messages.db`.

To avoid write contention against the protocol engine's own `session.db` pool:
1. `SqliteMessageStore::sync_lid_mappings_from_session_db` opens `session.db` strictly with `OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX` and `busy_timeout(2000 ms)`.
2. Synchronization executes on session startup, `Event::Connected`, `Event::HistorySync`, and on `mcp` startup if `lid_mappings == 0`.
3. Read queries (`BASE_MESSAGE_SELECT` and `CHAT_DISPLAY_NAME_EXPR`) resolve display names across both forward (`c.jid = lid_mappings.lid`) and reverse (`c.jid = lid_mappings.pn_jid`) directions without `DISTINCT` row multiplication, leveraging primary keys on `contacts(jid)` and index `idx_lid_pn`.
4. `read_own_pn_from_session_db` reads the primary phone JID from `session.db`'s `device` table and strips any multi-device suffix (`:23`) so `get_health` always reports `connected_jid` even after daemon restarts when `PairSuccess` does not re-fire.

### Observed Query Execution Plans (`EXPLAIN QUERY PLAN`)

- **Chat timeline lookup** (`WHERE chat_jid = ? ORDER BY timestamp DESC LIMIT 20`):
  `SEARCH messages USING INDEX idx_messages_chat_ts (chat_jid=?)`
- **FTS5 full-text lookup** (`JOIN messages_fts ... WHERE messages_fts MATCH ? ORDER BY m.timestamp DESC LIMIT 20`):
  `SCAN f VIRTUAL TABLE INDEX 0:M1` -> `SEARCH m USING INTEGER PRIMARY KEY (rowid=?)` -> `USE TEMP B-TREE FOR ORDER BY`

Because `messages_fts` ranks by BM25 match rowids rather than message timestamps, SQLite performs a temporary B-tree sort over matched rowids to deliver chronological ordering. On a 55,789-message store, this remains within 15 to 39 ms for typical queries while keeping zero-maintenance trigger consistency.

## 4. Zero-Collision Networking and Client Autodiscovery

Developer machines frequently run APIs on default ports such as `8080` or `8085`. `whatsapp-mcp-rs` resolves port contention deterministically:

1. **Non-Colliding Default:** `--api-bind` defaults to `127.0.0.1:18785`.
2. **Ephemeral Fallback:** `bind_with_fallback` attempts `TcpListener::bind(&requested)`. Unless `--strict-port` (`WA_MCP_STRICT_PORT=true`) is set, an `ErrorKind::AddrInUse` error falls back to `TcpListener::bind("<host>:0")`, letting the kernel assign a free ephemeral port before any protocol events or browser QR URLs are constructed.
3. **Atomic Discovery File:** The bound URL is persisted with `0600` permissions in `<store_dir>/.api_url` via `write_active_api_url` and cleaned up during shutdown via `remove_active_api_url`.
4. **Resolution Precedence:** Client commands (`mcp`, `health`, `stats`, `doctor`) resolve the daemon endpoint via `resolve_api_url`: explicit `--api-url` / `WA_MCP_API_URL`, then `<store_dir>/.api_url`, then `http://127.0.0.1:18785`.

## 5. Architecture Decision Records (ADRs)

| ID | Decision | Alternatives Considered | Rationale and Trade-Offs |
| :--- | :--- | :--- | :--- |
| **ADR-001** | Isolate WhatsApp protocol calls behind `WhatsAppGateway` trait | Call `whatsapp_rust::Client` directly inside HTTP and MCP handlers | Enables fast deterministic unit tests using mock gateways (`http_api_tests`, `mcp_server_tests`) and confines breaking upstream protocol updates to `src/adapters/whatsapp_native.rs`. |
| **ADR-002** | Embedded SQLite WAL + trigger-driven `FTS5` external-content index | External search service or sequential `LIKE '%...%'` table scans | Zero external daemons, 15 to 39 ms accent-insensitive queries over 55k+ messages, and automatic index cleanup on message deletion. Trade-off: `ORDER BY timestamp DESC` on FTS matches uses a transient B-tree sort. |
| **ADR-003** | Synchronize `lid_pn_mapping` via read-only `OpenFlags` from `session.db` | Replicate all internal signal events or open `session.db` read-write from `SqliteMessageStore` | Avoids lock contention with the protocol engine while recovering thousands of existing `@lid` mappings after initial pairing or upgrades. |
| **ADR-004** | Serve both `stdio` MCP (`mcp` subcommand) and Streamable HTTP `/mcp` inside daemon | Support only per-client `stdio` processes or only HTTP | `stdio` supports isolated per-client policies (`--read-only`, `--toolsets`, `--confirm-send`) with process isolation, while `/mcp` lets multiple clients share a single 6.1 MB daemon process with Bearer and Origin enforcement. |
| **ADR-005** | Default to port `18785` with `AddrInUse` fallback to port `0` + `.api_url` discovery | Fixed port `8085` failing startup when occupied | Prevents startup failures on developer workstations while preserving strict failure behavior via `--strict-port` when deterministic firewall rules are required. |
| **ADR-006** | Enforce `--read-only` and `--toolsets` by calling `ToolRouter::remove_route` at startup | Keep all tools listed and reject calls only at runtime | Removes unused schemas from `tools/list`, lowering model context token overhead (`core` drops from 43 default tools or 63 full tools to 16) and preventing the model from attempting disallowed mutations. |
