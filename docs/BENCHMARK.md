# Performance, Memory, and Telemetry Study (`v0.3.0`)

Reproducible engineering benchmark of `whatsapp-mcp-rs v0.3.0` measured against a live multi-year personal WhatsApp database under production-like local daemon operation.

## 1. Test Environment and Build Configuration

| Component | Specification |
| :--- | :--- |
| Operating System | Linux `7.0.0-44-generic x86_64` |
| Processor | Intel Core Ultra 7 255U (14 logical CPUs) |
| Toolchain | `rustc 1.96.0 (ac68faa20 2026-05-25)` |
| Cargo Release Profile | `opt-level = 3` (default), `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"` |
| Service Supervision | `systemd --user` (`whatsapp-bridge.service`) |

## 2. Corpus Profile

All read benchmarks ran against an active encrypted/synced local SQLite store (`messages.db` + `session.db`):

| Entity / Dimension | Observed Count |
| :--- | ---: |
| Total indexed messages | **55,789** |
| Text messages | 45,183 |
| Stickers | 4,188 |
| Audio / voice messages | 3,092 |
| Images | 2,790 |
| Videos | 421 |
| Documents | 106 |
| Indexed chats | **313** (`134` direct PN, `128` direct LID, `50` groups, `1` status broadcast) |
| Indexed contacts | **2,280** |
| Synchronized LID mappings | **2,629** (read from `session.db.lid_pn_mapping`) |

## 3. Measurement Methodology

1. **Linux Kernel Memory Accounting (`/proc/<pid>/smaps_rollup` and `systemd` cgroup):**
   - **`Private_Dirty`:** Unshared anonymous heap and stack memory owned exclusively by the process. This represents the true incremental RAM cost per running process.
   - **`PSS` (Proportional Set Size):** Private memory plus a proportional share of shared clean file pages (binary text and SQLite mmap pages).
   - **`RSS` (Resident Set Size):** Total resident pages mapped into the process, including read-only executable and SQLite file caches shared with the OS page cache.
   - **`systemd MemoryCurrent` / `MemoryPeak`:** Kernel cgroup memory accounting for `whatsapp-bridge.service`.
2. **End-to-End JSON-RPC Wall-Clock Latency:** Measured from stdin JSON-RPC request write to complete stdout line read on `whatsapp-mcp-rs mcp --store-dir ...` (auto-discovering `store/.api_url` with zero explicit URL argument).
3. **Internal Telemetry (`tool_usage`):** Simultaneously recorded in SQLite by `WhatsAppMcpServer` (`latency_ms`, `response_bytes`, `est_tokens = bytes / 4`, `success`) and surfaced via `whatsapp-mcp-rs stats`.

## 4. Measured Resource Consumption

| Artifact / Process Metric | v0.2.0 Baseline | v0.3.0 Release | Notes |
| :--- | ---: | ---: | :--- |
| Compiled release binary size | 46 MB | **25 MB** | 45.7% reduction via thin LTO + symbol stripping |
| Daemon `Private_Dirty` RAM | 5.18 MB | **6.12 to 6.38 MB** | Includes embedded `/mcp` HTTP transport, telemetry, and `AuditLogger` |
| Daemon `PSS` / `RSS` | 28.6 MB / 31.2 MB | **23.0 MB / 25.6 MB** | `Pss_File` mmap reduced from 23.4 MB to 16.9 MB |
| Daemon `systemd` cgroup `MemoryCurrent` | 6.16 MB | **8.93 MB** | `MemoryPeak`: 9.20 MB (`Swap`: **0 KB**) |
| Daemon CPU time after bench | 79.5 ms | **120 ms** (`0.0%` idle) | 17 to 19 Tokio threads |
| MCP `stdio` client `Private_Dirty` | 18.88 MB | **6.91 MB** | 63.4% reduction per `stdio` client session |
| MCP `stdio` client `PSS` / `RSS` | 25.0 MB / 32.1 MB | **13.2 MB / 19.8 MB** | Swap: **0 KB** |
| Local store disk footprint | 38 MB total | **37.6 MB total** | `messages.db` 23.55 MB, WAL 7.50 MB, `session.db` 6.53 MB |

## 5. MCP Initialization and Context Token Footprint

| Metric | v0.2.0 Baseline | v0.3.0 Release |
| :--- | ---: | ---: |
| Cold MCP `initialize` latency | 8.03 ms | **5.70 ms** |
| `tools/list` round-trip latency | 0.87 ms | **1.18 ms** |
| Active default tools exposed | 20 | **22** (22/22 include `ToolAnnotations`) |
| Tool schema context footprint (`--toolsets all`) | 11,756 B (~2,939 tokens) | **15,804 B** (~3,951 tokens) |
| Lean read-only surface (`--toolsets core`) | Not available | **11 tools** |
| Streamable HTTP `POST /mcp` auth check | Not available | `401` without Bearer, `200` on valid `initialize` |

## 6. Per-Tool Query Latency and Payload Footprint

Measured live over 55,789 messages (`stdio` client round-trip, `include_context=false` default, compact JSON):

| Tool & Query | v0.2.0 Latency / Size | v0.3.0 Latency | v0.3.0 Size | Est. Tokens |
| :--- | :--- | ---: | ---: | ---: |
| `get_chat` (by JID) | 1.01 ms / 204 B | **1.25 ms** | **224 B** | ~56 |
| `get_last_interaction` (by JID) | 0.58 ms / 806 B | **1.31 ms** | **341 B** | ~85 |
| `get_health` | 1.70 ms / 522 B | **2.66 ms** | **438 B** | ~109 |
| `list_messages` (by `chat_jid`, limit 20) | 39.43 ms / 940 B | **2.63 ms** | **4,694 B** | ~1,173 |
| `get_message_context` (`before=5, after=5`) | N/A | **3.54 ms** | **1,981 B** | ~495 |
| `list_chats` (`limit=50, sort_by=last_active`) | 3.09 ms / 13.2 KB | **4.29 ms** | **10,828 B** | ~2,707 |
| `list_messages` (global recent 20) | 20.56 ms / 26.7 KB | **4.55 ms** | **5,329 B** | ~1,332 |
| `get_usage_stats` (`window_hours=24`) | N/A | **4.75 ms** | **958 B** | ~239 |
| `search_contacts` (`query="Nat"`) | 3.58 ms / 2.2 KB | **8.88 ms** | **1,762 B** | ~440 |
| `list_messages` FTS5 (`query="receta", limit=20`) | 16.87 ms / 40.9 KB | **15.39 ms** | **7,168 B** | ~1,792 |
| `list_messages` FTS5 (`query="tramite", limit=20`) | 17.64 ms / 42.1 KB | **25.49 ms** | **10,860 B** | ~2,715 |
| `list_messages` FTS5 (`query="consulado", limit=20`) | 31.59 ms / 41.6 KB | **38.34 ms** | **11,168 B** | ~2,792 |

### Key Optimization Outcomes

1. **73% to 80% Token Reduction per Search:** Setting `include_context = false` by default, omitting `null` fields and internal CDN pointers (`direct_path`, `media_url`), and serializing compact JSON reduced typical 20-message `list_messages` payloads from **~41.5 KB (~10,400 tokens)** to **5.3 to 11.2 KB (~1,330 to 2,790 tokens)**.
2. **Identity Completeness:** Bidirectional LID synchronization resolved **2,629 `@lid` mappings** automatically (up from `0` in `v0.2.0`) and filtered `status@broadcast` noise cleanly from `list_chats`.

## 7. Reproducibility and Ongoing Telemetry

Any developer can reproduce synthetic 10,000-message query latency assertions and live system accounting locally:

```bash
# 1. Automated synthetic 10k-message FTS5 & list_chats latency guard (< 50 ms)
cargo test --test storage_tests

# 2. Live Linux resource + store + security diagnostic check
whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store

# 3. Live consumption and per-tool latency/token table
whatsapp-mcp-rs stats --store-dir ~/.config/whatsapp-mcp-rs/store --window-hours 24
```

Sample JSON summary and Linux `/proc/<pid>/smaps_rollup` inspection:

```bash
whatsapp-mcp-rs stats --store-dir ~/.config/whatsapp-mcp-rs/store --json
cat /proc/$(systemctl --user show whatsapp-bridge.service -p MainPID --value)/smaps_rollup
```

## 8. Known Engineering Trade-Offs and Limits

- **FTS5 Chronological Sorting:** Ordering full-text matches by `m.timestamp DESC` requires SQLite to build a transient B-tree over matched rowids (`USE TEMP B-TREE FOR ORDER BY`). Extremely common terms matching tens of thousands of rows will scale linearly with match cardinality; narrowing queries with `chat_jid`, `after`, or multi-word terms avoids large sorts.
- **OS-Specific Telemetry Granularity:** `/proc/self/*` `Private_Dirty`, `PSS`, `Threads`, and CPU tick collection is native to Linux (`#[cfg(target_os = "linux")]`). Non-Linux targets report disk metrics and `tool_usage` timings with `None` for kernel memory fields.
- **External Media Binaries:** Core messaging, PDF/document handling, and encrypted CDN downloads have zero runtime dependencies; audio transcoding of non-Opus formats invokes external `ffmpeg`, and voice-note transcription invokes external `whisper` CLI only when explicitly requested.
