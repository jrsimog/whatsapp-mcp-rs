# Security Model and Threat Analysis

Connecting an AI assistant to a personal messaging channel creates a high-leverage trust boundary: untrusted external peers send arbitrary text and media into the context window of an agent capable of reading local history and invoking outbound or filesystem-backed tools. `whatsapp-mcp-rs` enforces defense-in-depth controls across transport, process locking, filesystem, SQLite, webhooks, staged updates, and MCP schema boundaries, backed by compile-time `unsafe_code = "forbid"`, `unwrap_used = "deny"`, and `dbg_macro = "deny"` lints.

## 1. Trust Boundaries

```mermaid
flowchart LR
    External["Untrusted External WhatsApp Peers"] -->|"Messages, contacts, PDFs, audio, video"| Protocol["Protocol Ingestion (whatsapp_native + SessionFileLock)"]
    Protocol --> Store["Private Store (0700 dir, 0600 SQLite WAL)"]
    Store -->|"Layer 1+2 Scrubbing & Nonce Fencing"| Policy["SecurityPolicy + OutboundMutationGuard"]
    Policy -->|"Annotated MCP Tools + Security Instructions"| Agent["AI Host / LLM Context"]
    Agent -->|"Tool Call (read / draft / mutate)"| Policy
    Policy -->|"Allowlists + Rate Limit + Host/Origin MW + Bearer"| Gateway["Daemon Control Plane"]
    Policy -->|"Mutating Call Record"| Audit["audit.jsonl (0600 Append-Only)"]
    Gateway -->|"SSRF + DNS-Pinned HMAC-SHA256"| Webhook["Outbound Webhook Endpoint"]
    Updater["StagedUpdater (SHA-256 + Manual Restart)"] -.->|"Verified Upgrade"| Gateway
```

## 2. Threat Matrix

| ID | Threat | Attack Vector | Implemented Control | Verification |
| :--- | :--- | :--- | :--- | :--- |
| **T1** | Indirect prompt injection via incoming messages or attachments | A remote peer sends hidden Unicode bidi/tag-block characters (`U+202E`, `U+E0000..=U+E007F`) or embedded instructions in text, PDFs, audio transcripts, or captions telling the AI assistant to exfiltrate data or invoke mutating tools | Layer 1 (`scrub_untrusted_text`) strips bidi/zero-width/tag-block overrides and unsafe control chars while preserving accents and emojis, and detects heuristic signals (`invisible_unicode_stripped`, `instruction_override`, `role_hijack`, `delimiter_spoofing`, `tool_invocation_attempt`); Layer 2 (`protect_untrusted_content` / `fence_untrusted_text` via `--untrusted-fence compat|strict|off`) isolates content inside per-call 16-hex random-nonce envelopes (`<<<UNTRUSTED_WHATSAPP_DATA ...>>>`); `download_media` preserves `raw_transcript_for_inspect` to avoid false-positive double-wrapping; `ServerHandler::get_info` labels all payloads as untrusted third-party data | `scrubs_bidi_and_preserves_spanish_accents`, `untrusted_fence_modes_handle_benign_and_hostile_inputs`, `stress_double_layer_prompt_injection_defense_unicode_tags_and_nonce_isolation`, `download_media_does_not_double_wrap_benign_transcript` |
| **T2** | Arbitrary local file exfiltration | Prompt injection tricks `send_file`, `send_audio_message`, or local media inspection into reading `session.db`, `.api_token`, `.env`, SSH keys, or symlink targets | `SecurityPolicy::check_send_file_allowed` resolves symlinks via `std::fs::canonicalize`, verifies regular-file type, enforces `--send-dirs` containment when configured, and unconditionally blocks `store_dir`, `.api_token`, `.api_url`, `.env*`, `id_rsa`, `id_ed25519`, `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.kube`, `~/.config/gcloud`, `~/.config/whatsapp-mcp-rs`, and `/etc/{shadow,gshadow,passwd}`; `validate_media_path_within` restricts `media_inspector` strictly to `store/media/` | `blocks_store_dir_sensitive_files_and_enforces_send_dirs`, `mcp_tool_invocations_read_sqlite_and_run_all_actions` |
| **T3** | Unauthorized local/remote API access, browser CSRF, or DNS rebinding | Another process, rogue browser tab, `Origin: null`, or DNS-rebinding page hits `/api/*`, `/mcp`, `/qr`, or `/qr/relink`, or a daemon accidentally binds `0.0.0.0` unprotected | Default bind is `127.0.0.1`; `validate_bind_security` fails closed on non-loopback binds without explicit `--allow-remote` and Bearer token `>= 16` chars; global `enforce_host_origin_mw` (`AllowedHostsPolicy` via `--allowed-hosts` / `MCP_ALLOWED_HOSTS`) rejects untrusted `Host`/`Origin` headers and `Origin: null` with `403 Forbidden`; `/api/*` and `/mcp` enforce `Authorization: Bearer <uuid>`; `/mcp` also enables `rmcp` `enforce_origin_validation()`; `/qr` uses a one-time token, `no-store`, `X-Frame-Options: DENY`, and exclusive `SocketLease`; `POST /api/auth/relink` and `POST /qr/relink` enforce `--read-only`, and `/qr/relink` uses single-use `expired_relink_token` | `bind_security_fails_closed_outside_loopback`, `allowed_hosts_blocks_dns_rebinding_and_foreign_origins`, `host_origin_middleware_blocks_dns_rebinding_and_allows_whitelisted_hosts`, `bearer_auth_and_streamable_http_mcp_endpoint_work`, `qr_page_and_ws_enforce_single_token_and_single_socket`, `qr_relink_requires_valid_pairing_token_and_respects_read_only`, `creates_and_reuses_private_api_token` |
| **T4** | Residual plaintext after message revocation | A sender revokes sensitive content via delete-for-everyone, but old content stays searchable in `messages_fts` | `mark_message_deleted` clears `content = ''`, sets `is_deleted = 1`, and nulls media columns (`media_type`, `filename`, `mime_type`, `direct_path`, `media_url`, `media_key`, `file_sha256`, `file_enc_sha256`, `file_length`); trigger `messages_au` purges `messages_fts` atomically | `resolves_lid_mappings_and_tracks_reactions_edits_deletes` |
| **T5** | Unaudited outbound actions | Silent writes or deletes occur without local forensic traceability | `AuditLogger` appends structured JSONL records to `<store_dir>/audit.jsonl` (`0600`) on every mutating MCP and HTTP call, never logging secrets or tokens, with automatic 30-day pruning above 5 MB | `audit_logger_writes_private_jsonl_and_collects_stats` |
| **T6** | Over-privileged agent blast radius | Assistant accesses unrelated chats or exposes destructive admin tools when only minimal daily messaging or read access is needed | `--toolsets` offers `lean` (14 tools + `discover_tools`), `core` (17 tools), `default` (47 tools), or `all` (67/68), keeping `groups`, `contacts`, and `business` opt-in; `--allow-chats` filters reads and blocks unauthorized JIDs; `--allow-recipients` restricts write targets; `--read-only` strips mutating routes; every tool publishes official MCP `ToolAnnotations` | `exposes_all_registered_tools_and_annotations_and_respects_filters`, `enforces_read_only_and_allowlist_policy` |
| **T7** | Restricted/locked chat leakage, existence oracle, or secret-code exposure to the LLM | AI reads hidden Chat Lock conversations in normal searches, probes whether hidden chats or a secret code exist, or prompts the user to type their secret code in the LLM chat or save it in the browser password manager | Every SQLite read path (`list_chats`, `get_chat`, `get_direct_chat_by_contact`, `get_contact_chats`, `list_messages`, `get_last_interaction`, `get_message_context`, `search_contacts`, `list_calls`, `list_statuses`, `list_groups`, `download_media`, `fetch_history`, and MCP Resources) hides `is_locked = 1` chats (including LID/PN aliases) until unlocked; `/unlock` applies zero-oracle plausible deniability (constant-time dummy PBKDF2-HMAC-SHA512 and 5-attempt / 60s lockout even when unconfigured), avoids `<form>` and `type="password"`, and enforces TTL expiry (`180..=900` s) | `chat_state_unread_archived_pinned_starred_and_locked_invisibility`, `browser_and_cli_locked_chat_unlock_enforces_token_and_pbkdf2_secret`, `hub_enforces_lockout_and_unlock_lock_lifecycle`, `extended_api_enforces_auth_read_only_locked_chat_and_clean_unlock_error` |
| **T8** | Runaway loops, duplicate sends, or concurrent Signal ratchet corruption | An agent double-triggers a send, floods recipients, or launches a second daemon opening `session.db` concurrently | `OutboundRateLimiter` enforces `--max-sends-per-minute` (default `30`); `OutboundMutationGuard` hashes `(action, normalized_target, payload)` with SHA-256 to block concurrent `request_in_flight` mutations and recent duplicates within `--dedup-window-secs` (default `30s`); `SessionFileLock` acquires an exclusive OS lock on `<store_dir>/.session.lock` (`0600`) | `stress_security_policy_rate_limit_in_flight_and_dedup_under_contention`, `stress_session_file_lock_mutual_exclusion_and_release` |
| **T9** | Webhook SSRF, DNS-rebinding TOCTOU, or forged deliveries | A webhook target points at localhost, RFC1918 LAN, cloud metadata (`169.254.169.254`), plain HTTP, rebinds DNS between check and send, or receives spoofed events | `validate_webhook_url` requires `https://`, blocks embedded credentials, `.localhost`/`.local`/`.internal`/`metadata.google.internal`, and non-public IPv4/IPv6 ranges (including CGNAT and IPv4-mapped IPv6); `WebhookDispatcher` re-resolves DNS before delivery, validates every returned IP, pins `reqwest::ClientBuilder::resolve(host, validated_addr)`, disables HTTP redirects, signs payloads with `X-WA-Signature-256` HMAC-SHA256 (`"{timestamp}." || body`), and omits message bodies unless `--webhook-include-content` is enabled | `ssrf_guard_blocks_private_loopback_metadata_and_plain_http`, `hmac_signature_signs_verifies_and_rejects_tampering`, `dispatcher_delivers_signed_webhook_to_local_mock_server` |
| **T10** | Release update tampering, path traversal, or unattended restarts | Tampered GitHub release assets, archive path-traversal names, unsafe memory/unwrap bugs, or unexpected daemon restarts mid-conversation | `StagedUpdater` enforces a 128 MiB cap, verifies constant-time SHA-256 digests against `SHA256SUMS.txt` in memory prior to staging/extraction, validates asset/version strings with `sanitize_asset_filename` and `sanitize_version_segment`, blocks version downgrades against higher already-staged releases, preserves the prior verified staged binary if a newer download/checksum fails, cleans obsolete `.updates/v*` directories, and never restarts until `apply_update(confirm_restart: true)` is explicitly invoked; CI enforces SLSA build provenance (`actions/attest-build-provenance`), CodeQL `security-extended`, `cargo-deny` (`supply-chain.yml`), `pactox` MCP contract audit (`mcp-contract.yml`), and Cargo `unsafe_code = "forbid"` / `unwrap_used = "deny"` | `background_stage_verifies_sha256_waits_for_explicit_restart_and_swaps_atomically`, `corrupted_sha256_is_rejected_without_staging`, `sanitize_asset_filename_rejects_traversal_and_separators`, `newer_release_supersedes_unapplied_staged_update_and_cleans_old_dir`, `failed_newer_release_preserves_previously_staged_update`, `older_release_does_not_downgrade_already_staged_update` |
| **T11** | Portable backup tampering or permission leakage | Backup bundles (`vault export`/`merge`) are modified in transit or created world-readable on disk | `export_vault` writes via `.wmv.tmp` atomic rename with `0600` permissions, mandatory SHA-256 digest, and optional HMAC-SHA256 passphrase tag; `merge_vault` verifies both digests in constant time before opening an atomic SQLite transaction | `export_and_idempotent_merge_preserve_all_records_and_enforce_hmac` |

## 3. Two-Step Confirmation Flow (`--confirm-send`)

When `--confirm-send` (`WA_CONFIRM_SEND=true`) is enabled, outbound and destructive MCP tools (`send_message`, `send_file`, `send_audio_message`, `send_poll`, `send_location`, `send_contact`, `forward_message`, `delete_message`, `clear_chat`, `delete_chat`) stage actions in `PendingSendStore` instead of executing immediately:

```mermaid
sequenceDiagram
    participant Client as MCP Client / Host
    participant Server as WhatsAppMcpServer
    participant Store as PendingSendStore
    participant Audit as AuditLogger
    participant Gateway as WhatsAppGateway

    Client->>Server: send_message(recipient, message)
    Server->>Server: Validate write policy and file sandbox
    Server->>Store: stage(action, recipient, preview)
    Store-->>Server: DraftConfirmation (token, TTL 300s, max 64 entries)
    Server->>Audit: log(outcome = "staged")
    Server-->>Client: status = "confirmation_required", confirm_token
    Client->>Server: confirm_send(confirm_token)
    Server->>Store: take(confirm_token) [single-use atomic pop]
    Server->>Server: Re-validate write policy and check_send_file_allowed
    Server->>Gateway: Execute real dispatch
    Gateway-->>Server: SendResult / ActionResult
    Server->>Audit: log(outcome = "ok")
    Server-->>Client: Final execution result
```

Staged drafts expire after **300 seconds**, cap at **64 concurrent pending entries** (evicting the oldest entry if full), and are consumed atomically on the first `confirm_send` call.

## 4. Audit Log Specification

Mutating invocations append one JSON object per line to `<store_dir>/audit.jsonl` (`0600` file mode on Unix):

```json
{"ts":"2026-12-06T04:15:00.123456Z","actor":"mcp-stdio","tool":"send_message","target":"15550002222@s.whatsapp.net","outcome":"staged","latency_ms":0.42}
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

Removes all write tools from `tools/list` and blocks `/api/send*` writes at both daemon and MCP levels:

```bash
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --read-only --toolsets core
```

### Profile B: Scoped Assistant (Allowlisted Chats, Sandboxed Uploads, Draft Confirmation)

Restricts reading and writing to explicit JIDs, limits file uploads to a shared folder, and requires single-use draft confirmation:

```bash
whatsapp-mcp-rs mcp \
  --store-dir ~/.config/whatsapp-mcp-rs/store \
  --allow-chats 15550002222@s.whatsapp.net,12036301000000@g.us \
  --send-dirs ~/Documents/share \
  --confirm-send
```

### Profile C: Interactive Local Session (Default Balanced Hardening)

Uses default loopback binding (`127.0.0.1:18785` + `.api_url` autodiscovery), `0700`/`0600` permissions, Bearer auth on `/api/*` and `/mcp`, `Host`/`Origin` allowlist checks, unconditional credential/store upload blocking, compat nonce fencing, duplicate-send protection, and full audit logging:

```bash
whatsapp-mcp-rs daemon --store-dir ~/.config/whatsapp-mcp-rs/store
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store
```

### Profile D: Zero-Trust Lean Profile (Minimal Token Surface + Always-On Nonce Fencing)

Exposes only the 14 daily tools in `--toolsets lean` (with `discover_tools` for inspecting optional tools), wraps every inbound message/name/preview/resource in a per-call random-nonce fence (`--untrusted-fence strict`), and requires two-step draft confirmation:

```bash
whatsapp-mcp-rs mcp \
  --store-dir ~/.config/whatsapp-mcp-rs/store \
  --toolsets lean \
  --untrusted-fence strict \
  --confirm-send
```

### Profile E: Reverse-Proxy / Remote Hardened Daemon

Binds non-loopback explicitly using fail-closed controls (`--allow-remote` + strong token `>= 16` chars + explicit `--allowed-hosts` whitelist against DNS rebinding):

```bash
whatsapp-mcp-rs daemon \
  --store-dir ~/.config/whatsapp-mcp-rs/store \
  --api-bind 0.0.0.0:18785 \
  --allow-remote \
  --allowed-hosts wa.internal.local,10.0.0.5 \
  --api-token "replace-with-strong-random-token"
```
