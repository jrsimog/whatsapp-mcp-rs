# Security Model and Threat Analysis

Connecting an AI assistant to a personal messaging channel creates a high-leverage trust boundary: untrusted external peers send arbitrary text and media into the context window of an agent capable of reading local history and invoking outbound or filesystem-backed tools. `whatsapp-mcp-rs` enforces defense-in-depth controls across transport, dual-scope tokens, anti-ban pacing, cross-chat quote isolation, process locking, filesystem sandboxing, SQLite, encrypted vaults, webhooks, staged updates, and MCP schema boundaries, backed by compile-time `unsafe_code = "forbid"`, `unwrap_used = "deny"`, and `dbg_macro = "deny"` lints.

## 1. Trust Boundaries

```mermaid
flowchart LR
    External["Untrusted External WhatsApp Peers"] -->|"Messages, contacts, PDFs, audio, video, calls"| Protocol["Protocol Ingestion (whatsapp_native + SessionFileLock)"]
    Protocol --> Store["Private Store (0700 dir, 0600 SQLite WAL + Retention TTL)"]
    Store -->|"Layer 1+2 Scrubbing & Nonce Fencing"| Policy["SecurityPolicy + OutboundSafetyController"]
    Policy -->|"Annotated MCP Tools + Templates + Completions"| Agent["AI Host / LLM Context"]
    Agent -->|"Tool Call (read / draft / mutate)"| Policy
    Policy -->|"Dual-Scope Bearer + Quote Isolation + Kill-Switch + Jitter"| Gateway["Daemon Control Plane"]
    Policy -->|"Mutating Call Record"| Audit["audit.jsonl (0600 Append-Only)"]
    Store -->|"PBKDF2 600k + AES-256-GCM"| Vault["Portable Vault (.wmv v2)"]
    Gateway -->|"SSRF + DNS-Pinned HMAC-SHA256"| Webhook["Outbound Webhook Endpoint"]
    Updater["StagedUpdater (SHA-256 + Manual Restart)"] -.->|"Verified Upgrade"| Gateway
```

## 2. Threat Matrix (`T1` to `T14`)

| ID | Threat | Attack Vector | Implemented Control | Verification |
| :--- | :--- | :--- | :--- | :--- |
| **T1** | Indirect prompt injection via incoming messages, attachment filenames, or document/media payloads | A remote peer sends hidden Unicode bidi/tag/variation-supplement/format characters (`U+202E`, `U+206A..=U+206F`, `U+00AD`, `U+3164`, `U+E0000..=U+E007F`, `U+E0100..=U+E01EF`), fullwidth ASCII homoglyphs (`U+FF01..=U+FF5E`), WhatsApp/Markdown emphasis splitters (`*`, `_`, `~`, `` ` ``), ANSI CSI/OSC sequences, Cyrillic homoglyphs, CamelCase-padded Base64 overrides, hidden HTML/Markdown comments, `display:none` CSS, CommonMark `<https://...>`, `//host/...`, or `[id]: https://...` remote image tracking beacons, invisible PDF `3 Tr` text, vanished Word runs, remote `.docx` templates, `veryHidden` Excel sheets, DDE/`WEBSERVICE` formulas, `.pptx` speaker notes, `.epub` scripts, or OLE2 VBA macros | Layer 1 (`prompt_guard::scrub_untrusted_text`) strips complete ANSI escapes and invisible Unicode smuggling chars, folds whitespace/WhatsApp emphasis/diacritics/fullwidth/Cyrillic homoglyphs, inspects valid UTF-8 Base64 payloads with CamelCase-resistant budgeting, surfaces hidden comments, linearly (`O(N)`) defangs inline, angle-bracket, protocol-relative, and reference-style remote image beacons (including in `Compat` mode), sanitizes `MessageRecord.filename`, evaluates full-message risk prior to `max_content_chars` snippet slicing, and runs anti-zip-bomb pure-Rust structural auditors across `.pdf`, `.md`, `.txt`/`.json`/`.yaml`/`.toml`, `.docx`/`.odt`/`.rtf`/`.doc`, `.xlsx`/`.ods`/`.csv`/`.tsv`/`.xls`, `.pptx`/`.odp`, `.epub`, and `.pub`; Layer 2 (`protect_untrusted_content` / `fence_untrusted_snippet` via `--untrusted-fence compat\|strict\|off`) isolates high-risk or strict-mode content inside per-call 16-hex random-nonce envelopes (`<<<UNTRUSTED_WHATSAPP_DATA ...>>>`) | `strips_complete_ansi_sequences_soft_hyphens_hangul_fillers_and_variation_supplements`, `detects_split_whitespace_homoglyph_and_base64_encoded_overrides`, `detects_modern_llm_delimiters_hidden_comments_hidden_css_and_defangs_exfiltration`, `prompt_guard_defangs_beacons_and_detects_obfuscated_injections`, `doc_extract_and_prompt_guard_run_in_linear_time_on_adversarial_repeats`, `list_messages_fences_hostile_filenames_and_preserves_full_message_risk_on_snippets`, `stress_all_office_ebook_publisher_and_pdf_hidden_extraction_defenses_end_to_end` |
| **T2** | Arbitrary local file exfiltration or oversized upload DoS | Prompt injection tricks `send_file`, `send_audio_message`, or `send_sticker` (`media_path` / `audio_path`) into reading `session.db`, `messages.db`, `audit.jsonl`, `.wmv` vaults, `.api_token`, `.ro_api_token`, `.env`, SSH/TLS keys, package credentials, symlink targets, or multi-gigabyte files | `SecurityPolicy::check_send_file_allowed` resolves symlinks via `std::fs::canonicalize`, verifies regular-file type, enforces `--max-media-mb` (default `64` MiB; `1` MiB for `.webp` stickers and companion sticker audio clips), enforces `--send-dirs` containment when configured, and unconditionally blocks `store_dir`, `.api_token`, `.ro_api_token`, `.api_url`, `session.db*`, `messages.db*`, `audit.jsonl`, `.env*`, `.wmv`/`.pem`/`.key`/`.p12`/`.pfx`, `id_rsa`, `id_ed25519`, `id_ecdsa`, `id_ed25519_sk`, `.npmrc`, `.pypirc`, `.netrc`, `.git-credentials`, `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.kube`, `~/.docker`, `~/.config/gcloud`, `~/.config/whatsapp-mcp-rs`, and `/etc/{shadow,gshadow,passwd}`; `validate_media_path_within` restricts `media_inspector` strictly to `store/media/` | `blocks_store_dir_sensitive_files_and_enforces_send_dirs`, `enforces_max_media_bytes_cap`, `mcp_audio_sticker_enforces_send_dirs_confirm_send_and_inline_multimodal_download`, `http_send_sticker_accepts_audio_path_and_blocks_sensitive_audio_files` |
| **T3** | Unauthorized local/remote API access, privilege escalation, browser CSRF, or DNS rebinding | Another process, rogue browser tab, `Origin: null`, DNS-rebinding page, or read-only observer hits mutating `/api/*` or `/mcp` endpoints, or daemon binds `0.0.0.0` unprotected | Default bind is `127.0.0.1`; `validate_bind_security` / `validate_bind_security_full` fails closed on non-loopback binds without explicit `--allow-remote`, a primary `--api-token` `>= 16` chars, and (when configured) a non-empty, distinct `--read-only-api-token` `>= 16` chars; global `enforce_host_origin_mw` (`AllowedHostsPolicy`) rejects untrusted `Host`/`Origin` headers and `Origin: null` with `403 Forbidden`; `authenticate_bearer_scope` verifies `--api-token` (`BearerScope::Full`) and `--read-only-api-token` (`BearerScope::ReadOnly`) via fixed-width SHA-256 constant-time comparison without length oracle, rejecting mutating `/api/*` calls with `403` and routing read-only `/mcp` sessions to a write-stripped MCP service; `/qr` and `/qr/relink` enforce one-time tokens | `bind_security_fails_closed_outside_loopback`, `allowed_hosts_blocks_dns_rebinding_and_foreign_origins`, `dual_scope_bearer_auth_distinguishes_full_and_read_only_tokens`, `read_only_api_token_allows_reads_and_blocks_mutations_and_mcp_write_tools` |
| **T4** | Residual plaintext on disk after message revocation or aged downloads | A sender revokes sensitive content via delete-for-everyone or downloaded media accumulates indefinitely under `store/media/` | `mark_message_deleted` clears `content = ''`, sets `is_deleted = 1`, and nulls media columns; trigger `messages_au` purges `messages_fts` atomically; `prune_expired_media_files` (`--media-retention-days`) deletes expired media files without following symlinks | `resolves_lid_mappings_and_tracks_reactions_edits_deletes`, `prune_expired_media_files_removes_old_files_and_keeps_fresh_ones` |
| **T5** | Unaudited outbound actions | Silent writes, scheduled messages, kill-switch toggles, or deletes occur without local forensic traceability | `AuditLogger` appends structured JSONL records to `<store_dir>/audit.jsonl` (`0600`) on every mutating MCP and HTTP call, never logging secrets or tokens, with automatic 30-day pruning above 5 MB | `audit_logger_writes_private_jsonl_and_collects_stats` |
| **T6** | Over-privileged agent blast radius | Assistant accesses unrelated chats or exposes destructive/governance tools when only minimal daily messaging or read access is needed | `--toolsets` offers `lean` (14 tools + `discover_tools`), `core` (19 tools), `default` (52 tools), or opt-in `groups` (14), `contacts` (11), `business` (6), and `automation` (4); `--allow-chats` filters reads, completions, templates, and writes; `--allow-recipients` restricts write targets; `--read-only` strips mutating routes; every tool publishes official MCP `ToolAnnotations` | `exposes_all_registered_tools_and_annotations_and_respects_filters`, `enforces_read_only_and_allowlist_policy` |
| **T7** | Restricted/locked chat leakage, existence oracle, or secret-code exposure to the LLM | AI reads hidden Chat Lock conversations in searches, analytics, exports, or argument completions, probes whether hidden chats exist, probes presence for a locked chat, reuses a leaked `/unlock` link indefinitely, or asks the user for their secret code | Every SQLite read path (`list_chats`, `get_chat`, `list_unanswered_chats`, `get_chat_analytics`, `export_chat`, `list_messages`, `search_contacts`, `list_calls`, `list_statuses`, `list_groups`, `download_media`, `fetch_history`, MCP Resources/Templates, and `completion/complete`) hides `is_locked = 1` chats and their LID/PN aliases until unlocked; `check_presence` and `POST /api/presence` validate `wait_seconds` and reject `@g.us`/`@newsletter`/`@broadcast` before checking locks, enforce `--allow-chats` with PN/LID expansion, and return identical `unknown` payloads (honoring `stealth_presence`) for locked chats (direct and LID) without touching the gateway probe; `/unlock` enforces a 15-minute (`900s`) browser token TTL, applies zero-oracle constant-time dummy PBKDF2-HMAC-SHA512 (32-byte CSPRNG salt, `dk_len = 64`), and permanently burns any pending browser token on 5-attempt / 60s lockout | `chat_state_unread_archived_pinned_starred_and_locked_invisibility`, `browser_and_cli_locked_chat_unlock_enforces_token_and_pbkdf2_secret`, `hub_enforces_lockout_and_unlock_lock_lifecycle`, `unlock_endpoint_burns_pending_browser_token_on_lockout`, `http_presence_is_strictly_zero_oracle_for_locked_chats_direct_and_lid`, `mcp_check_presence_is_strictly_zero_oracle_direct_and_lid` |
| **T8** | Account ban from runaway loops, burst spam, repeated upstream errors, or concurrent Signal ratchet corruption | An agent floods recipients, retries endlessly against failing protocol sockets, double-triggers a send, or opens `session.db` from two processes | `OutboundSafetyController` + RAII `OutboundSendPermit` enforce runtime `--kill-switch` (`set_outbound_kill_switch`), sliding `--max-sends-per-minute` (default `30`), rolling 24h `--max-sends-per-day` (with slot refund on failed/uncommitted sends), a 3-strike 60s gateway failure circuit breaker, and CSPRNG human jitter (`--send-jitter-ms`); `OutboundMutationGuard` blocks concurrent in-flight and duplicate payloads within `--dedup-window-secs`; `SessionFileLock` locks `<store_dir>/.session.lock` (`0600`) | `outbound_safety_enforces_kill_switch_daily_cap_refund_and_circuit_breaker`, `stress_security_policy_rate_limit_in_flight_and_dedup_under_contention`, `stress_session_file_lock_mutual_exclusion_and_release` |
| **T9** | Webhook SSRF, DNS-rebinding TOCTOU, forged deliveries, or replay attacks | A webhook target points at localhost/RFC1918/metadata, rebinds DNS between check and send, or replays old signed payloads | `validate_webhook_url` requires `https://` and public IPs; `WebhookDispatcher` re-resolves DNS, pins `reqwest::ClientBuilder::resolve`, disables redirects, signs `"${timestamp}." \|\| body` with `X-WA-Signature-256`, omits message content by default, and provides constant-time timestamp-bounded `verify_webhook_signature_with_tolerance` | `ssrf_guard_blocks_private_loopback_metadata_and_plain_http`, `hmac_signature_signs_verifies_and_rejects_tampering`, `webhook_replay_tolerance_rejects_stale_and_future_timestamps` |
| **T10** | Release update tampering, path traversal, or unattended restarts | Tampered GitHub release assets, archive path-traversal names, or unexpected restarts mid-conversation | `StagedUpdater` enforces a 128 MiB cap, verifies constant-time SHA-256 digests against `SHA256SUMS.txt` in memory before extraction, blocks downgrades against higher staged versions, preserves prior verified binaries on failure, and never restarts until `apply_update(confirm_restart: true)` (same SHA-256 + HTTPS host allowlist enforced in `packaging/npm` and `packaging/pypi`) | `background_stage_verifies_sha256_waits_for_explicit_restart_and_swaps_atomically`, `corrupted_sha256_is_rejected_without_staging`, `older_release_does_not_downgrade_already_staged_update` |
| **T11** | Portable backup plaintext exposure or tampering at rest | Backup bundles (`vault export`) stored on cloud drives or removable media expose conversation history in plaintext or are tampered with | `vault export --encrypt` produces schema `v2` `.wmv` files encrypted at rest with `PBKDF2-HMAC-SHA256` (600,000 iterations, 16-byte CSPRNG salt) + `AES-256-GCM` (12-byte nonce + authenticated metadata AAD) and atomic `0600` permissions; `vault merge` verifies AEAD/HMAC tags before opening a SQLite transaction | `encrypted_v2_vault_roundtrips_and_rejects_wrong_passphrase_or_tamper`, `export_and_idempotent_merge_preserve_all_records_and_enforce_hmac` |
| **T12** | Cross-chat reply-quote context leakage | Confused or injected agent passes a `reply_to_message_id` belonging to Chat A while sending a message/file/audio/sticker/scheduled message to Chat B | `validate_reply_quote_isolation` resolves PN/LID equivalents for the target recipient against all stored `chat_jid` rows containing `reply_to_message_id`, rejecting cross-chat quotes before any network call or outbox enqueue | `reply_quote_isolation_allows_same_or_lid_equivalent_and_blocks_cross_chat`, `v5_mcp_intelligence_outbox_completion_templates_and_cross_chat_quote_guard` |
| **T13** | Recipient confusion on two-step confirmation (`--confirm-send`) | LLM displays raw JID digits in a staged confirmation prompt, obscuring who will actually receive the message or file | `stage_with_name` resolves `recipient_name` from local contacts/chats (`resolve_display_name`) and embeds both `recipient` and `recipient_name` inside `DraftConfirmation`, while re-validating write policy and file sandboxing on `confirm_send` | `mcp_tool_invocations_read_sqlite_and_run_all_actions` |
| **T14** | Unsolicited incoming VoIP call interruption or ring probing | Unknown callers trigger repeated incoming voice/video calls against the linked companion session | Optional `--auto-reject-calls` (`WA_AUTO_REJECT_CALLS=true`) and manual `reject_call` terminate incoming calls over pure-Rust VoIP signaling (`voip-control`) without media/WebRTC attack surface, logging call records and optional `"call"` webhooks | `v5_http_routes_cover_kill_switch_stickers_voip_labels_communities_and_channels` |

### 2.1 Continuous MCP Contract & Schema Governance (`pactox`)

Every pull request and push to `main` executes `.github/workflows/mcp-contract.yml` using [`pactox`](https://github.com/jrsimog/pactox) against a freshly compiled `--release` `stdio` server instance:
- **Canonical Lockfile (`mcp.lock.json`):** Detects breaking tool removals, newly required parameters, nested JSON Schema incompatibilities, and silent annotation regressions before merge.
- **Multi-LLM Schema & Token Gate (`.pactox.toml`):** Enforces `max_total = 9500`, `max_delta = 500`, `warn_per_tool = 500`, and `fail_on = "high"` across Claude, Gemini, OpenAI, Cursor, and VS Code schema rules (**Score: `100/100 Grade A`**, `~9,447` tokens/turn).
- **Tool-Poisoning & SARIF Code Scanning:** Scans every tool description, title, and parameter schema for invisible Unicode tag/BiDi smuggling and raw ANSI escape sequences, uploading `pactox.sarif` directly to GitHub Code Scanning.

## 3. Two-Step Confirmation Flow (`--confirm-send`)

When `--confirm-send` (`WA_CONFIRM_SEND=true`) is enabled, outbound and destructive MCP tools (`send_message`, `send_file`, `send_audio_message`, `send_sticker`, `send_poll`, `send_location`, `send_contact`, `schedule_message`, `forward_message`, `delete_message`, `clear_chat`, `delete_chat`) stage actions in `PendingSendStore` with resolved `recipient_name` metadata instead of executing immediately:

```mermaid
sequenceDiagram
    participant Client as MCP Client / Host
    participant Server as WhatsAppMcpServer
    participant Store as PendingSendStore
    participant Audit as AuditLogger
    participant Gateway as WhatsAppGateway

    Client->>Server: send_message(recipient, message, reply_to_message_id)
    Server->>Server: Validate write policy, quote isolation, and file sandbox
    Server->>Store: stage_with_name(action, recipient, recipient_name, preview)
    Store-->>Server: DraftConfirmation (token, recipient_name, TTL 300s, max 64)
    Server->>Audit: log(outcome = "staged")
    Server-->>Client: status = "confirmation_required", confirm_token, recipient_name
    Client->>Server: confirm_send(confirm_token)
    Server->>Store: take(confirm_token) [single-use atomic pop]
    Server->>Server: Re-validate write policy, kill-switch, budget, and sandbox
    Server->>Gateway: Execute real dispatch (with optional human jitter)
    Gateway-->>Server: SendResult / ActionResult
    Server->>Audit: log(outcome = "ok")
    Server-->>Client: Final execution result
```

Staged drafts expire after **300 seconds**, cap at **64 concurrent pending entries** (evicting the oldest entry if full), and are consumed atomically on the first `confirm_send` call.

## 4. Audit Log Specification

Mutating invocations append one JSON object per line to `<store_dir>/audit.jsonl` (`0600` file mode on Unix):

```json
{"ts":"2026-12-24T04:15:00.123456Z","actor":"mcp-stdio","tool":"send_message","target":"15550002222@s.whatsapp.net","outcome":"staged","latency_ms":0.42}
```

| Field | Type | Values and Invariants |
| :--- | :--- | :--- |
| `ts` | RFC 3339 UTC timestamp | Recorded when tool completes or is staged |
| `actor` | String | `mcp-stdio`, `mcp-http`, or `http-api` |
| `tool` | String | Invoked tool or HTTP action name |
| `target` | Optional String | Recipient or chat JID when applicable; omitted if `None` |
| `outcome` | String | `ok`, `staged`, or `error` |
| `latency_ms` | Float | Rounded to two decimal places |
| `detail` | Optional String | Safe operational message on failure; bearer tokens, passphrases, and poll secrets are never written |

On daemon startup, `AuditLogger::prune_old_entries(30, false)` trims entries older than 30 days whenever `audit.jsonl` exceeds 5 MB via atomic `.jsonl.tmp` replacement preserving `0600` permissions.

## 5. Recommended Security Profiles

### Profile A: Strict Read-Only Analyst (Zero Outbound Risk)

Removes all write tools from `tools/list` and blocks `/api/*` writes at both daemon and MCP levels (or connect over HTTP using `--read-only-api-token`):

```bash
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --read-only --toolsets core
```

### Profile B: Anti-Ban Scoped Assistant (Allowlisted Chats, Daily Budget, Human Jitter, Draft Confirm)

Restricts reading and writing to explicit JIDs, caps daily volume and media sizes, injects natural CSPRNG pacing, and requires single-use draft confirmation (pass `--media-retention-days 14` or `WA_MEDIA_RETENTION_DAYS=14` to the companion `whatsapp-mcp-rs daemon` process to auto-purge aged downloads):

```bash
whatsapp-mcp-rs mcp \
  --store-dir ~/.config/whatsapp-mcp-rs/store \
  --allow-chats 15550002222@s.whatsapp.net,12036301000000@g.us \
  --send-dirs ~/Documents/share \
  --max-sends-per-minute 15 \
  --max-sends-per-day 150 \
  --send-jitter-ms 900 \
  --max-media-mb 25 \
  --confirm-send
```

### Profile C: Zero-Trust Lean Profile (Minimal Token Surface + Always-On Nonce Fencing)

Exposes only the 14 daily tools in `--toolsets lean` (with `discover_tools` for inspecting optional tools), wraps every inbound message/name/preview/resource in a per-call random-nonce fence (`--untrusted-fence strict`), and requires two-step draft confirmation:

```bash
whatsapp-mcp-rs mcp \
  --store-dir ~/.config/whatsapp-mcp-rs/store \
  --toolsets lean \
  --untrusted-fence strict \
  --confirm-send
```

### Profile D: Dual-Token Shared HTTP Daemon (Full Admin Token + Read-Only Observer Token)

Exposes full `/mcp` capabilities to your primary workflow token while issuing a separate `--read-only-api-token` for dashboards or secondary analysis agents:

```bash
whatsapp-mcp-rs daemon \
  --store-dir ~/.config/whatsapp-mcp-rs/store \
  --api-token "replace-with-primary-full-token" \
  --read-only-api-token "replace-with-observer-readonly-token" \
  --auto-reject-calls
```

---

## Subprocess Transparency

No MCP tool accepts arbitrary shell commands, and `whatsapp-mcp-rs` never invokes `sh -c` or `cmd /c` with user-controlled input. All local process invocations are strictly hardcoded, fixed-argument helpers:

| Component | Binary Invoked | Purpose & Safeguards |
| :--- | :--- | :--- |
| `packaging/npm` / `packaging/pypi` wrappers | `whatsapp-mcp-rs` (SHA-256 verified native binary) | Launches the compiled Rust binary directly via `spawnSync` / `subprocess` without a shell (`shell: false`). |
| `domain::media_inspector` (optional) | `ffmpeg`, `ffprobe`, `whisper`, `pdftotext`, `pdftoppm` | Local-only media transcoding, keyframe extraction, transcription, and PDF rendering when installed; pure-Rust extractors handle all other 16 document formats in-process. |
| `domain::browser` / `adapters::whatsapp_native` | Configured local browser, `notify-send` | Opens the loopback `/qr` or `/unlock` page and optional desktop notifications with fixed arguments. |
| `cli::admin_cmd` | `stty` | Disables terminal echo only while reading the local chat-lock passphrase interactively. |
| `domain::updater` | `tar`, `unzip`, `powershell` (Windows) | Unpacks release archives only after verifying the SHA-256 digest against `SHA256SUMS.txt` and never executes until explicit `apply_update(confirm_restart: true)`. |
