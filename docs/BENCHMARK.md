# Performance, Memory, and Telemetry Study

Empirical baseline (`v0.3.0` / `v0.4.0` live 55,789-message corpus on Linux `x86_64`) paired with the automated Criterion microbenchmark, stress-test, packaging-verifier, and 78-case bilingual tool-selection evaluation suite in `v0.5.1`.

## 1. Test Environment and Build Configuration (Empirical Baseline)

| Component | Specification |
| :--- | :--- |
| Operating System | Linux `x86_64` |
| Processor | 14-thread `x86_64` laptop CPU |
| Toolchain | `rustc 1.96.0` |
| Cargo Release Profile | `opt-level = 3` (default), `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"` |
| Service Supervision | `systemd --user` (`whatsapp-mcp-rs.service`) |

## 2. Empirical Corpus Profile (`v0.3.0` / `v0.4.0` Baseline)

All live read benchmarks ran against an active multi-year SQLite store (`messages.db` + `session.db`):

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
   - **`systemd MemoryCurrent` / `MemoryPeak`:** Kernel cgroup memory accounting for `whatsapp-mcp-rs.service`.
2. **End-to-End JSON-RPC Wall-Clock Latency:** Measured from stdin JSON-RPC request write to complete stdout line read on `whatsapp-mcp-rs mcp --store-dir ...` (auto-discovering `store/.api_url` with zero explicit URL argument).
3. **Internal Telemetry (`tool_usage`):** Simultaneously recorded in SQLite by `WhatsAppMcpServer` (`latency_ms`, `response_bytes`, `est_tokens = bytes / 4`, `success`) and surfaced via `whatsapp-mcp-rs stats`.

## 4. Measured Resource Consumption (`v0.3.0` / `v0.4.0` Baseline)

| Artifact / Process Metric | v0.2.0 Baseline | v0.3.0 / v0.4.0 Release | Notes |
| :--- | ---: | ---: | :--- |
| Compiled release binary size | 46 MB | **25 to 28 MB** | ~40-45% reduction via thin LTO + symbol stripping |
| Daemon `Private_Dirty` RAM | 5.18 MB | **6.12 to 6.38 MB** | Includes embedded `/mcp` HTTP transport, telemetry, and `AuditLogger` |
| Daemon `PSS` / `RSS` | 28.6 MB / 31.2 MB | **23.0 MB / 25.6 MB** | `Pss_File` mmap reduced from 23.4 MB to 16.9 MB |
| Daemon `systemd` cgroup `MemoryCurrent` | 6.16 MB | **8.93 MB** | `MemoryPeak`: 9.20 MB (`Swap`: **0 KB**) |
| Daemon CPU time after bench | 79.5 ms | **120 ms** (`0.0%` idle) | 17 to 19 Tokio threads |
| MCP `stdio` client `Private_Dirty` | 18.88 MB | **6.91 MB** | 63.4% reduction per `stdio` client session |
| MCP `stdio` client `PSS` / `RSS` | 25.0 MB / 32.1 MB | **13.2 MB / 19.8 MB** | Swap: **0 KB** |
| Local store disk footprint | 38 MB total | **37.6 MB total** | `messages.db` 23.55 MB, WAL 7.50 MB, `session.db` 6.53 MB |

## 5. Per-Tool Query Latency and Payload Footprint (`v0.3.0` Baseline)

Measured live over 55,789 messages (`stdio` client round-trip, `include_context=false` default, compact JSON):

| Tool & Query | v0.2.0 Latency / Size | v0.3.0 Latency | v0.3.0 Size | Est. Tokens |
| :--- | :--- | ---: | ---: | ---: |
| `get_chat` (by JID) | 1.01 ms / 204 B | **1.25 ms** | **224 B** | ~56 |
| `get_last_interaction` (by JID) | 0.58 ms / 806 B | **1.31 ms** | **341 B** | ~85 |
| `get_health` | 1.70 ms / 522 B | **2.66 ms** | **438 B** | ~109 |
| Cold MCP `initialize` / `tools/list` (default 52 tools) | N/A | **5.70 ms / 1.18 ms** | compact | ~9,448 (turn 1) |
| `list_messages` (by `chat_jid`, limit 20) | 39.43 ms / 940 B | **2.63 ms** | **4,694 B** | ~1,173 |
| `get_message_context` (`before=5, after=5`) | N/A | **3.54 ms** | **1,981 B** | ~495 |
| `list_chats` (`limit=50, sort_by=last_active`) | 3.09 ms / 13.2 KB | **4.29 ms** | **10,828 B** | ~2,707 |
| `list_messages` (global recent 20) | 20.56 ms / 26.7 KB | **4.55 ms** | **5,329 B** | ~1,332 |
| `get_usage_stats` (`window_hours=24`) | N/A | **4.75 ms** | **958 B** | ~239 |
| `search_contacts` (`query="Alex"`) | 3.58 ms / 2.2 KB | **8.88 ms** | **1,762 B** | ~440 |
| `list_messages` FTS5 (`query="invoice", limit=20`) | 16.87 ms / 40.9 KB | **15.39 ms** | **7,168 B** | ~1,792 |
| `list_messages` FTS5 (`query="meeting", limit=20`) | 17.64 ms / 42.1 KB | **25.49 ms** | **10,860 B** | ~2,715 |
| `list_messages` FTS5 (`query="project", limit=20`) | 31.59 ms / 41.6 KB | **38.34 ms** | **11,168 B** | ~2,792 |

### Key Optimization Outcomes

1. **73% to 80% Token Reduction per Search:** Setting `include_context = false` by default, omitting `null` fields and internal CDN pointers (`direct_path`, `media_url`), and serializing compact JSON reduced typical 20-message `list_messages` payloads from **~41.5 KB (~10,400 tokens)** to **5.3 to 11.2 KB (~1,330 to 2,790 tokens)**.
2. **Identity Completeness:** Bidirectional LID synchronization resolved **2,629 `@lid` mappings** automatically (up from `0` in `v0.2.0`) and filtered `status@broadcast` noise cleanly from `list_chats`.

## 6. Automated Microbenchmark, Concurrency, and Eval Suite (`v0.5.1`)

### Criterion Hot-Path Benchmarks (`benches/core_benchmarks.rs`)

Configured via `criterion = "0.5"` (`harness = false`) and executed in CI by `.github/workflows/bench.yml`:

| Benchmark ID | Path Tested | Purpose |
| :--- | :--- | :--- |
| `security/scrub_untrusted_benign` | `scrub_untrusted_text` | Verifies `strip_ansi_sequences` `Cow<'_, str>` zero-allocation fast path on clean ASCII/UTF-8 messages |
| `security/protect_untrusted_hostile` | `protect_untrusted_content` | Measures Unicode bidi/tag stripping, heuristic detection, and nonce envelope wrapping |
| `security/outbound_fingerprint_sha256` | `OutboundMutationGuard::fingerprint` | Measures SHA-256 deduplication key generation for outbound actions |
| `sqlite/fts5_search_2k_msgs` | `SqliteMessageStore::list_messages` | Benchmarks FTS5 query throughput against a 2,000-message WAL store |
| `sqlite/resolve_lid_equivalents` | `SqliteMessageStore::resolve_jid_equivalents` | Benchmarks bidirectional PN/LID equivalent lookup speed |

### Split WAL Reader Pool & Stress Suite (`tests/stress_tests.rs`)

To keep read concurrency unblocked during bursts, `SqliteMessageStore` runs a dedicated writer alongside **2 to 6** `SQLITE_OPEN_READ_ONLY` WAL reader connections (`PRAGMA query_only = ON`, `PRAGMA temp_store = MEMORY`, idle-first `try_lock`) plus `read_async`/`write_async` blocking offload.

The stress tests in `tests/stress_tests.rs` verify:
- Concurrent PN/LID upserts alongside parallel FTS5 queries.
- 20,000-message FTS5 query latency and locked-chat isolation.
- Contended `OutboundRateLimiter`, `OutboundSafetyController` budgets, in-flight locking, and `OutboundMutationGuard` deduplication.
- `SessionFileLock` mutual exclusion and release.
- Concurrent HTTP `/api/health` reads and `/api/send` in-flight dedup.
- `session.db` health diagnostics (`wa_app_version`, stuck `pending_e2ee_retries`).
- Two-layer prompt-injection defense (`U+E0000` Unicode tags, `strip_ansi_sequences` `Cow<'_, str>` zero-allocation fast path on clean ASCII/UTF-8 text, and nonce envelopes), PDF extraction/rendering isolation, video/voice inspection guards, and `/api/auth/relink` + `/api/contacts/check-numbers` endpoints.

### Token Budget Profiles & Bilingual Tool-Selection Evals (`evals/tool_selection_eval.json`)

| Profile (`--toolsets`) | Active Tools | Design Goal |
| :--- | :---: | :--- |
| **`lean`** (`compact`) | **14** | Lowest prompt schema footprint while keeping `discover_tools` enabled to look up any disabled tool on demand |
| **`core`** | **19** | Strictly read-only search, fuzzy contacts, unanswered triage, chat analytics, diagnostics, calls, statuses, poll tallies, and locked-chat session control |
| **`default`** (`core,messaging,media,admin`) | **52** (`53` with `--confirm-send`) | Full daily WhatsApp control within the `< 9,500` token contract budget without `groups`, `contacts`, `business`, or `automation` schemas |
| **`all`** | **87** (`88` with `--confirm-send`) | All 8 toolsets active |

`tests/tool_selection_eval_tests.rs` and [`pactox`](https://github.com/jrsimog/pactox) (`.github/workflows/mcp-contract.yml`) validate three contract invariants on every CI run:
1. Exact **1:1 catalog parity** between `TOOL_CATALOG` in `src/mcp/server/discovery.rs` and all **88** registered tools in `WhatsAppMcpServer::list_registered_tools()`.
2. Bilingual English/Spanish ranking quality across **78 labeled queries** (`evals/tool_selection_eval.json`), asserting **>= 85% Top-1 accuracy** and **>= 96% Top-3 recall**.
3. Deterministic live `stdio` contract audit via `pactox` against [`mcp.lock.json`](../mcp.lock.json) and [`.pactox.toml`](../.pactox.toml), sustaining **Score `100/100 (Grade A)`** at **`~9,447` tokens/turn** (under the `max_total = 9500` gate) with `0` schema compatibility or tool-poisoning findings.

## 7. Reproducibility and Ongoing Telemetry

Run the full verification, packaging, stress, eval, and benchmark suites locally:

```bash
# 1. Full Rust test suite (or `cargo nextest run --profile ci --locked`)
cargo test --locked

# 2. Packaging wrapper test suites (npm & PyPI SHA-256 installer tests)
(cd packaging/npm && npm test)
(cd packaging/pypi && python3 -m unittest discover -s tests -p "test_*.py")

# 3. Deterministic MCP contract, multi-LLM schema, and token budget audit (pactox)
cargo build --release --locked
npx -y pactox check --stdio "./target/release/whatsapp-mcp-rs mcp" --config .pactox.toml

# 4. Criterion hot-path microbenchmarks
cargo bench --bench core_benchmarks

# 5. Live Linux resource + store + security diagnostic check
whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store

# 6. Live consumption and per-tool latency/token table
whatsapp-mcp-rs stats --store-dir ~/.config/whatsapp-mcp-rs/store --window-hours 24
```

Sample JSON summary and Linux `/proc/<pid>/smaps_rollup` inspection:

```bash
whatsapp-mcp-rs stats --store-dir ~/.config/whatsapp-mcp-rs/store --json
cat /proc/$(systemctl --user show whatsapp-mcp-rs.service -p MainPID --value)/smaps_rollup
```

## 8. Known Engineering Trade-Offs and Limits

- **FTS5 Chronological Sorting:** Ordering full-text matches by `m.timestamp DESC` requires SQLite to build a transient B-tree over matched rowids (`USE TEMP B-TREE FOR ORDER BY`). Narrowing queries with `chat_jid`, `after`, or specific multi-word terms avoids large sorts.
- **OS-Specific Telemetry Granularity:** `/proc/self/*` `Private_Dirty`, `PSS`, `Threads`, and CPU tick collection is native to Linux (`#[cfg(target_os = "linux")]`). Non-Linux targets report disk metrics and `tool_usage` timings with `None` for kernel memory fields.
- **External Media Binaries:** Core messaging, stickers, view-once wrappers, scheduled outbox delivery, VoIP call rejection, encrypted vaults, CDN downloads, pure-Rust rich document extraction (`.md`, `.docx`/`.odt`/`.rtf`/`.doc`, `.xlsx`/`.ods`/`.csv`/`.tsv`/`.xls`, `.pptx`/`.odp`, `.epub`, `.pub`, `.txt`/`.json`/`.yaml`/`.toml`), and PDF structural metadata/stream fallback have zero runtime binary dependencies; full PDF layout text extraction and page rendering optionally invoke `pdftotext` and `pdftoppm` (`poppler-utils`), audio transcoding and video keyframe/metadata extraction invoke `ffmpeg` and `ffprobe`, and voice-note transcription invokes local `whisper` only when requested. Both `ffmpeg` and `poppler-utils` are bundled in the official Docker image.
