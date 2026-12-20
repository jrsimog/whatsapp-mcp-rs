# Changelog

All notable changes to `whatsapp-mcp-rs` are documented in this file.

## [Unreleased]

### Added
- **Modular vertical-slice architecture**: decomposed all four legacy monoliths into cohesive submodules (`src/storage/sqlite/`, `src/adapters/whatsapp_native/`, `src/mcp/server/`, `src/daemon/http_api/`, `src/daemon/extended_api/`, and external HTML templates under `src/daemon/web/` loaded via `include_str!`), composed via `ToolRouter::merge` and poison-safe locks.
- **Background staged auto-updater (`src/domain/updater.rs`)**: checks GitHub Releases asynchronously every 6 hours (opt-out via `WA_NO_UPDATE_CHECK=1`), caps downloads at 128 MiB, verifies SHA-256 digests in constant time before archive extraction, guards filenames/versions against traversal (`sanitize_asset_filename`, `sanitize_version_segment`), supersedes unapplied staged releases directly to the latest version while preserving previously verified staged binaries on newer download/checksum failure, blocks downgrades against higher staged versions, cleans obsolete `.updates/v*` directories, surfaces `restart_pending: true` in `get_health`, `doctor`, MCP `ServerHandler::get_info` `instructions`, and once per staged version on active MCP tool calls (adapting wording under `--read-only` or `--toolsets lean`), and triggers an atomic swap + graceful shutdown only upon explicit user confirmation via `apply_update(confirm_restart: true)` (`check_update`, `apply_update`, `POST /api/update/check`, `POST /api/update/apply`).
- **Next-gen MCP discovery, `--toolsets lean`, and live subscriptions**: added the bilingual (EN/ES) `discover_tools` meta-tool, the ultra-compact 14-tool `--toolsets lean` (`compact`) profile, the 56-case evaluation suite (`evals/tool_selection_eval.json`, `tests/tool_selection_eval_tests.rs` enforcing 1:1 catalog parity plus >= 85% Top-1 and >= 96% Top-3 precision), and MCP `2026-07-28` live `resources/subscribe` (`accepted_subscription_filter` + `listen` pushing `notifications/resources/updated` for `whatsapp://health`, `whatsapp://chats/recent`, and `whatsapp://chats/unread`).
- **Edge security and prompt-injection defense (`T8`-`T11`)**: added two-layer random-nonce fencing (`--untrusted-fence compat|strict|off`), Unicode tag-block (`U+E0000..=U+E007F`) stripping, fail-closed non-loopback binds (`--allow-remote` / `WA_ALLOW_REMOTE` requiring Bearer token `>= 16` chars), global `enforce_host_origin_mw` (`--allowed-hosts` / `MCP_ALLOWED_HOSTS` returning `403` on untrusted `Host`/`Origin`), `SessionFileLock` (`store/.session.lock`, `0600`), and `OutboundMutationGuard` (`--dedup-window-secs` / `WA_DEDUP_WINDOW_SECS`, default `30` s).
- **Multimodal media inspection (`src/domain/media_inspector.rs`)**: expanded `download_media` with `extract_text`, `inline_audio`, `max_pages`, and `max_frames` for local PDF text extraction (`pdftotext`), PDF page PNG rendering (`pdftoppm`), video keyframes and metadata (`ffmpeg` / `ffprobe`), and inline audio (`<= 5 MB`), all protected by sandboxed `store/media/` checks and two-layer nonce isolation.
- **Signed SSRF-guarded outbound webhooks (`src/domain/webhooks.rs`)**: added `WebhookDispatcher` (`--webhook-url`, `--webhook-secret`, `--webhook-events`, `--webhook-include-content`) with a 256-slot bounded async queue, 3 exponential retries, `X-WA-Signature-256` HMAC-SHA256 signing, zero redirects, SSRF host/IP blocking, and runtime DNS-pinned socket delivery (`reqwest::ClientBuilder::resolve`).
- **Portable integrity-verified vault CLI (`src/domain/vault.rs`)**: added `whatsapp-mcp-rs vault export` and `vault merge` (`--passphrase` / `WA_VAULT_PASSPHRASE`) producing atomic `0600` `.wmv` bundles with mandatory SHA-256 verification and optional HMAC-SHA256 authentication.
- **Operational and protocol tools**: added `relink_session` (`POST /api/auth/relink`), expired `/qr` **Relink Session** button (`POST /qr/relink` with single-use `expired_relink_token`), `check_numbers` (`POST /api/contacts/check-numbers`), `send_file(reply_to_message_id)`, stealth `unavailable` presence (`--online-presence` opt-in), `PqSignalPolicy::FollowServer`, atomic auto-unarchive on live inbound messages, and [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).
- **Elite CI, contract audits, benchmarks, stress suite, and supply chain**: added cross-platform CI (`ubuntu-latest`, `macos-15`, `windows-latest`), `cargo-nextest` (`.config/nextest.toml`), `cargo-deny` (`supply-chain.yml`, `deny.toml`), `pactox` MCP contract audit (`mcp-contract.yml`, `.pactox.toml`, `mcp.lock.json`), binary-size & coverage tracking (`binary-size.yml`, `coverage.yml`), Criterion benchmarks (`benches/core_benchmarks.rs`, `.github/workflows/bench.yml`), CodeQL `security-extended` (`codeql.yml`), multi-arch GHCR Docker with `ffmpeg` and `poppler-utils` (`docker.yml`), SLSA build provenance (`actions/attest-build-provenance`), Dependabot, `whatsapp-rust-watch.yml`, `.coderabbit.yaml`, `.github/PULL_REQUEST_TEMPLATE.md`, `tests/cli_e2e_tests.rs`, `tests/stress_tests.rs` (10 stress tests), and compile-time `unsafe_code = "forbid"`, `unwrap_used = "deny"`, and `dbg_macro = "deny"` lints.

### Changed
- Upgraded `whatsapp-rust` from `0.8` to `0.9` (`rust-version = "1.95"`).
- Split SQLite WAL storage into a dedicated writer plus a concurrent 2-6 `SQLITE_OPEN_READ_ONLY` WAL reader pool (`PRAGMA query_only = ON`, `PRAGMA temp_store = MEMORY`) with `read_async`/`write_async` Tokio blocking offload.
- Expanded registered MCP tools from 63 to **68** (`47` `default`, `17` `core`, `14` `lean`, `67` `all` without `--confirm-send` / `68` with `--confirm-send`).

### Fixed
- `forward_message` now preserves and forwards `"sticker"` media as `StickerMessage` instead of falling back to `DocumentMessage`.
- `download_media` no longer double-wraps benign voice-note transcripts inside nonce isolation tags (eliminating false-positive `delimiter_spoofing` warnings).
- `vault merge` populates `NOT NULL` column `lid_mappings.phone` from `pn_jid` and preserves non-null `chats.last_message_time` using a `CASE` guard.
- Expired `/qr` browser windows preserve a single-use `expired_relink_token` so clicking **Relink Session** (`POST /qr/relink`) triggers a fresh pairing session without returning `403`.

## [0.4.0] - 2026-12-13

### Added
- **Multi-browser support**: automatic detection and selection across Chrome, Chromium, Brave, Edge, Firefox, Safari, and OS system opener via `whatsapp-mcp-rs browsers`, `--browser` (`WA_BROWSER`), and `--browser-bin` (`WA_BROWSER_BIN`), shared by QR pairing and locked-chat unlocking.
- **Real chat state tracking**: SQLite migration and live sync for `unread_count`, `marked_as_unread`, `is_archived`, `is_pinned`, `mute_until`, `is_locked`, and message `is_starred` across `HistorySync`, own read receipts (`ReadSelf`/`PlayedSelf`), `MarkChatAsReadUpdate`, `ArchiveUpdate`, `PinUpdate`, `MuteUpdate`, `LockChatUpdate`, `StarUpdate`, `ClearChatUpdate`, `DeleteChatUpdate`, and `DeleteMessageForMeUpdate`.
- **Chat list and message filters**: `unread_only`, `include_archived`, `archived_only`, and `locked_only` in `list_chats`, plus `starred_only` in `list_messages`.
- **Restricted/locked chats with zero-oracle plausible deniability (T7)**: locked chats and their LID/PN aliases remain 100% invisible across all MCP read paths until temporarily unlocked out-of-band via the universal local browser locker (`/unlock` with one-time token, `no-store`, `DENY`, automatic `es`/`en` i18n, password-manager-proof input without `<form>` or `type="password"`, secret-code visibility toggle, default 6 min visibility, quick badges `6 / 7 / 8 / 9 min`, custom `3-15 min` progress slider, constant-time dummy PBKDF2 when unconfigured, and live 60s lockout countdown after 5 failed attempts) or hidden-echo CLI (`whatsapp-mcp-rs set-lock-code`, `unlock`, `lock`), exposed to AI hosts via `unlock_locked_chats` and `lock_locked_chats`.
- **Chat and message organization tools**: `archive_chat`, `pin_chat`, `mute_chat`, `lock_chat`, `star_message`, `mark_chat_as_read`, `delete_message_for_me`, `clear_chat`, and `delete_chat`.
- **Call history and Status/Story tools**: local persistence of `IncomingCall`, `MissedCall`, and `CallEndedElsewhere` exposed via `list_calls`, plus `list_statuses`, `post_status`, and `revoke_status`.
- **Interactive polls and events**: `vote_poll`, `get_poll_results` (HKDF/AES-GCM vote decryption and tally), `create_event`, and `respond_event`.
- **Rich messaging, FTS5 extraction, and vision support**: added `send_location` and `send_contact` (vCard 3.0) with `--confirm-send` support, FTS5 indexing for incoming contact cards, locations, live locations, and calendar events, automatic MIME-derived file extensions in `download_media`, and `inline_image: true` returning native MCP `ContentBlock::Image` payloads (up to 5 MB) for multimodal AI hosts.
- **MCP Resources and Prompts**: enabled full `resources` (`whatsapp://health`, `whatsapp://chats/recent`, `whatsapp://chats/unread`) and `prompts` (`unread_digest`, `chat_summary`, `draft_reply`) capabilities honoring `--allow-chats`, Unicode scrubbing, and locked-chat invisibility.
- **Anti-ban outbound rate limiting**: configurable sliding-window cap via `--max-sends-per-minute` / `WA_MAX_SENDS_PER_MINUTE` (default 30/min, `0` disables).
- **Opt-in advanced toolsets**: `--toolsets` now defaults to `default` (`core,messaging,media,admin`), with opt-in `groups` (8 tools), `contacts` (8 tools), and `business` (3 tools) or `all` (63 tools total).
- **Prebuilt releases and packaging**: `.github/workflows/release.yml` builds and publishes compressed binaries and SHA-256 checksums for Linux (`x86_64`, `aarch64`), macOS (Apple Silicon, Intel), Windows (`x86_64-pc-windows-msvc`), and Ubuntu/Debian `.deb` packages (`amd64`, `arm64`, with `systemd --user` unit via `packaging/deb/build-deb.sh`), alongside `install.sh` and a non-root `Dockerfile`.

### Changed
- `README.md`, `docs/SECURITY.md` (`T7`), `docs/ARCHITECTURE.md` (`ADR-006`), and `docs/REFERENCE.md` updated to reflect `v0.4.0`.

## [0.3.0] - 2026-12-06

### Added
- Native Rust WhatsApp multi-device daemon and MCP server (`stdio` and Streamable HTTP `/mcp`) built on `whatsapp-rust 0.8` and `rmcp 3.12`.
- Embedded SQLite WAL + FTS5 full-text search with Spanish diacritic folding and read-only `@lid <-> @s.whatsapp.net` synchronization.
- Defense-in-depth security controls (`T1` through `T6`), Bearer auth, loopback bind with ephemeral fallback, `--read-only`, `--allow-chats`, `--send-dirs`, `--confirm-send`, `audit.jsonl`, `stats`, and `doctor`.
