use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use rmcp::handler::server::wrapper::Parameters;
use tempfile::TempDir;

use whatsapp_mcp_rs::config::ToolsetsFilter;
use whatsapp_mcp_rs::domain::models::{
    ActionResult, DownloadResult, DraftConfirmation, GroupInfo, HealthResponse, SendResult,
    StoreStats,
};
use whatsapp_mcp_rs::domain::protocol::{ConnectionStatus, HealthSnapshot, VersionSource};
use whatsapp_mcp_rs::domain::security::SecurityPolicy;
use whatsapp_mcp_rs::domain::telemetry::{SystemResourceSnapshot, UsageSummary};
use whatsapp_mcp_rs::error::AppResult;
use whatsapp_mcp_rs::mcp::server::{
    ConfirmSendArgs, DeleteMessageArgs, EditMessageArgs, FetchHistoryArgs, ForwardMessageArgs,
    GetMessageContextArgs, ListChatsArgs, ListMessagesArgs, MarkReadArgs, ReactMessageArgs,
    SearchContactsArgs, SendFileArgs, SendMessageArgs, SendPollArgs, UsageStatsArgs,
    WhatsAppMcpServer,
};
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;
use whatsapp_mcp_rs::storage::sqlite::{SqliteMessageStore, UpsertContact, UpsertMessage};

struct TestGateway;

#[async_trait]
impl WhatsAppGateway for TestGateway {
    async fn health(&self) -> AppResult<HealthResponse> {
        Ok(HealthResponse {
            protocol: HealthSnapshot {
                status: ConnectionStatus::Connected,
                connected_jid: Some("15550001111@s.whatsapp.net".to_string()),
                version_source: VersionSource::AutoSwJs,
                app_version_fallback: false,
                reconnect_attempts: 0,
                started_at: Utc::now(),
                last_connected_at: Some(Utc::now()),
                last_event: Some("connected".to_string()),
                last_error: None,
                remediation_hint: None,
                uptime_seconds: 1,
            },
            store: StoreStats::default(),
        })
    }

    async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
        Ok(UsageSummary {
            window_hours,
            total_calls: 1,
            total_errors: 0,
            total_response_bytes: 128,
            total_est_tokens: 32,
            by_tool: vec![],
            resources: SystemResourceSnapshot::default(),
            store: StoreStats::default(),
        })
    }

    async fn send_text(
        &self,
        recipient: &str,
        _message: &str,
        reply_to_message_id: Option<&str>,
        _mentions: &[String],
        _typing_seconds: u8,
    ) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some(format!(
                "mock-msg-{}",
                reply_to_message_id.unwrap_or("plain")
            )),
            recipient: recipient.to_string(),
            message: "sent".to_string(),
        })
    }

    async fn send_file(
        &self,
        recipient: &str,
        media_path: &str,
        _caption: Option<&str>,
    ) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some("mock-file-1".to_string()),
            recipient: recipient.to_string(),
            message: format!("sent {media_path}"),
        })
    }

    async fn send_audio(&self, recipient: &str, _media_path: &str) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some("mock-audio-1".to_string()),
            recipient: recipient.to_string(),
            message: "audio sent".to_string(),
        })
    }

    async fn send_poll(
        &self,
        recipient: &str,
        _question: &str,
        _options: &[String],
        _selectable_count: u32,
    ) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some("mock-poll-1".to_string()),
            recipient: recipient.to_string(),
            message: "poll sent".to_string(),
        })
    }

    async fn download_media(
        &self,
        _message_id: &str,
        _chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult> {
        Ok(DownloadResult {
            success: true,
            message: "ok".to_string(),
            file_path: Some("/tmp/out.pdf".to_string()),
            mime_type: Some("application/pdf".to_string()),
            transcript: transcribe.then(|| "hola mundo".to_string()),
        })
    }

    async fn react_message(
        &self,
        _chat_jid: &str,
        _message_id: &str,
        emoji: &str,
        _sender_jid: Option<&str>,
        _from_me: bool,
    ) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: format!("reacted {emoji}"),
            id: Some("mock-react-1".to_string()),
        })
    }

    async fn edit_message(
        &self,
        _chat_jid: &str,
        _message_id: &str,
        _new_text: &str,
    ) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: "edited".to_string(),
            id: Some("mock-edit-1".to_string()),
        })
    }

    async fn delete_message(
        &self,
        _chat_jid: &str,
        _message_id: &str,
        _admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: "deleted".to_string(),
            id: Some("mock-del-1".to_string()),
        })
    }

    async fn forward_message(
        &self,
        _source_chat_jid: &str,
        _message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some("mock-fwd-1".to_string()),
            recipient: target_recipient.to_string(),
            message: "forwarded".to_string(),
        })
    }

    async fn mark_read(
        &self,
        _chat_jid: &str,
        message_ids: &[String],
        _sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: format!("read {}", message_ids.len()),
            id: None,
        })
    }

    async fn fetch_history(&self, _chat_jid: &str, count: u32) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: format!("fetched {count}"),
            id: Some("mock-hist-1".to_string()),
        })
    }

    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
        Ok(vec![GroupInfo {
            jid: "12036301@g.us".to_string(),
            subject: Some("Equipo".to_string()),
            participant_count: Some(4),
        }])
    }
}

#[test]
fn exposes_all_23_registered_tools_and_annotations_and_respects_filters() {
    let tools = WhatsAppMcpServer::list_registered_tools();
    let names: BTreeSet<String> = tools.iter().map(|t| t.name.to_string()).collect();

    let expected = [
        "get_health",
        "get_usage_stats",
        "search_contacts",
        "list_messages",
        "list_chats",
        "get_chat",
        "get_direct_chat_by_contact",
        "get_contact_chats",
        "get_last_interaction",
        "get_message_context",
        "list_groups",
        "fetch_history",
        "send_message",
        "send_file",
        "send_audio_message",
        "send_poll",
        "confirm_send",
        "download_media",
        "react_message",
        "edit_message",
        "delete_message",
        "forward_message",
        "mark_read",
    ];

    assert_eq!(names.len(), expected.len());
    for tool_name in expected {
        assert!(names.contains(tool_name), "missing tool: {tool_name}");
    }

    let get_health = tools.iter().find(|t| t.name == "get_health").unwrap();
    assert_eq!(
        get_health
            .annotations
            .as_ref()
            .and_then(|a| a.read_only_hint),
        Some(true)
    );
    let del_msg = tools.iter().find(|t| t.name == "delete_message").unwrap();
    assert_eq!(
        del_msg
            .annotations
            .as_ref()
            .and_then(|a| a.destructive_hint),
        Some(true)
    );

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("filter.db")).unwrap();

    // Default confirm_send=false hides confirm_send (22 active tools)
    let default_srv = WhatsAppMcpServer::new(store.clone(), Arc::new(TestGateway));
    assert_eq!(default_srv.active_tools().len(), 22);

    // core-only toolset exposes 11 read tools
    let core_srv = WhatsAppMcpServer::new_with_options(
        store.clone(),
        Arc::new(TestGateway),
        SecurityPolicy::default(),
        ToolsetsFilter::parse("core").unwrap(),
        None,
        "mcp-stdio".to_string(),
        dir.path().to_path_buf(),
    );
    assert_eq!(core_srv.active_tools().len(), 11);

    // read_only=true removes all mutating tools cleanly
    let ro_srv = WhatsAppMcpServer::new_with_policy(
        store,
        Arc::new(TestGateway),
        SecurityPolicy::new(true, None).unwrap(),
    );
    assert!(
        !ro_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "send_message")
    );
    assert!(
        ro_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "list_messages")
    );
}

#[tokio::test]
async fn mcp_tool_invocations_read_sqlite_and_run_all_actions() {
    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();

    let docs_dir = dir.path().join("docs");
    std::fs::create_dir_all(&docs_dir).unwrap();
    let sample_pdf = docs_dir.join("Guide.pdf");
    std::fs::write(&sample_pdf, b"%PDF-1.4\n").unwrap();

    let chat_jid = "15550002222@s.whatsapp.net";
    store
        .upsert_contact(UpsertContact {
            jid: chat_jid,
            phone: "15550002222",
            push_name: Some("Alice"),
            full_name: Some("Alice Smith"),
        })
        .unwrap();
    store
        .upsert_message(&UpsertMessage {
            id: "m100".to_string(),
            chat_jid: chat_jid.to_string(),
            chat_name: Some("Alice Smith".to_string()),
            sender: chat_jid.to_string(),
            content: "Enviando\u{202E} documentación técnica".to_string(),
            timestamp: Utc::now(),
            is_from_me: false,
            media_type: Some("document".to_string()),
            filename: Some("Guide.pdf".to_string()),
            mime_type: Some("application/pdf".to_string()),
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
        })
        .unwrap();

    let policy = SecurityPolicy::new(false, None)
        .unwrap()
        .with_store_dir(Some(&store_dir));
    let server = WhatsAppMcpServer::new_with_options(
        store.clone(),
        Arc::new(TestGateway),
        policy,
        ToolsetsFilter::all(),
        None,
        "mcp-stdio".to_string(),
        store_dir.clone(),
    );

    assert!(!server.get_health().await.unwrap().content.is_empty());
    assert!(
        !server
            .get_usage_stats(Parameters(UsageStatsArgs {
                window_hours: Some(24),
            }))
            .await
            .unwrap()
            .content
            .is_empty()
    );

    let contacts = server
        .search_contacts(Parameters(SearchContactsArgs {
            query: "Alice".to_string(),
        }))
        .await
        .unwrap();
    assert!(format!("{:?}", contacts.content).contains("15550002222"));

    // Default include_context=false omits before/after keys AND scrubs \u{202E}
    let msgs = server
        .list_messages(Parameters(ListMessagesArgs {
            after: None,
            before: None,
            sender_phone_number: None,
            chat_jid: None,
            query: Some("documentacion".to_string()),
            limit: Some(10),
            page: Some(0),
            include_context: None,
            context_before: None,
            context_after: None,
        }))
        .await
        .unwrap();
    let msgs_text = msgs.content[0].as_text().unwrap().text.clone();
    assert!(msgs_text.contains("m100"));
    assert!(!msgs_text.contains("\"before\""));
    assert!(!msgs_text.contains('\u{202E}'));

    let chats = server
        .list_chats(Parameters(ListChatsArgs {
            query: None,
            limit: Some(10),
            page: Some(0),
            include_last_message: Some(true),
            sort_by: Some("last_active".to_string()),
            include_broadcasts: None,
        }))
        .await
        .unwrap();
    assert!(format!("{:?}", chats.content).contains("Alice Smith"));

    let ctx = server
        .get_message_context(Parameters(GetMessageContextArgs {
            message_id: "m100".to_string(),
            before: Some(2),
            after: Some(2),
        }))
        .await
        .unwrap();
    assert!(format!("{:?}", ctx.content).contains("Guide.pdf"));

    // Sending file from store_dir is blocked!
    let token_path = store_dir.join("messages.db");
    assert!(
        server
            .send_file(Parameters(SendFileArgs {
                recipient: "15550002222".to_string(),
                media_path: token_path.to_string_lossy().to_string(),
                caption: None,
            }))
            .await
            .is_err()
    );

    let sent = server
        .send_file(Parameters(SendFileArgs {
            recipient: "15550002222".to_string(),
            media_path: sample_pdf.to_string_lossy().to_string(),
            caption: Some("Prueba".to_string()),
        }))
        .await
        .unwrap();
    assert!(format!("{:?}", sent.content).contains("mock-file-1"));

    let poll = server
        .send_poll(Parameters(SendPollArgs {
            recipient: "15550002222".to_string(),
            question: "Hora?".to_string(),
            options: vec!["10:00".to_string(), "15:00".to_string()],
            selectable_count: Some(1),
        }))
        .await
        .unwrap();
    assert!(format!("{:?}", poll.content).contains("mock-poll-1"));

    let reply = server
        .send_message(Parameters(SendMessageArgs {
            recipient: "15550002222".to_string(),
            message: "Respondido".to_string(),
            reply_to_message_id: Some("m100".to_string()),
            mentions: Some(vec!["15550002222".to_string()]),
            typing_seconds: Some(1),
        }))
        .await
        .unwrap();
    assert!(format!("{:?}", reply.content).contains("mock-msg-m100"));

    assert!(
        format!(
            "{:?}",
            server
                .react_message(Parameters(ReactMessageArgs {
                    chat_jid: chat_jid.to_string(),
                    message_id: "m100".to_string(),
                    emoji: "🙏".to_string(),
                    sender_jid: None,
                    from_me: Some(false),
                }))
                .await
                .unwrap()
                .content
        )
        .contains("mock-react-1")
    );

    assert!(
        format!(
            "{:?}",
            server
                .edit_message(Parameters(EditMessageArgs {
                    chat_jid: chat_jid.to_string(),
                    message_id: "m100".to_string(),
                    new_text: "Corregido".to_string(),
                }))
                .await
                .unwrap()
                .content
        )
        .contains("mock-edit-1")
    );

    assert!(
        format!(
            "{:?}",
            server
                .delete_message(Parameters(DeleteMessageArgs {
                    chat_jid: chat_jid.to_string(),
                    message_id: "m100".to_string(),
                    admin_sender_jid: None,
                }))
                .await
                .unwrap()
                .content
        )
        .contains("mock-del-1")
    );

    assert!(
        format!(
            "{:?}",
            server
                .forward_message(Parameters(ForwardMessageArgs {
                    source_chat_jid: chat_jid.to_string(),
                    message_id: "m100".to_string(),
                    target_recipient: "15550001111".to_string(),
                }))
                .await
                .unwrap()
                .content
        )
        .contains("mock-fwd-1")
    );

    assert!(
        format!(
            "{:?}",
            server
                .mark_read(Parameters(MarkReadArgs {
                    chat_jid: chat_jid.to_string(),
                    message_ids: vec!["m100".to_string()],
                    sender_jid: None,
                }))
                .await
                .unwrap()
                .content
        )
        .contains("read 1")
    );

    assert!(
        format!(
            "{:?}",
            server
                .fetch_history(Parameters(FetchHistoryArgs {
                    chat_jid: chat_jid.to_string(),
                    count: Some(25),
                }))
                .await
                .unwrap()
                .content
        )
        .contains("mock-hist-1")
    );

    assert!(format!("{:?}", server.list_groups().await.unwrap().content).contains("Equipo"));

    // Two-step confirm_send workflow
    let confirm_policy = SecurityPolicy::new(false, None)
        .unwrap()
        .with_confirm_send(true);
    let confirm_srv = WhatsAppMcpServer::new_with_options(
        store.clone(),
        Arc::new(TestGateway),
        confirm_policy,
        ToolsetsFilter::all(),
        None,
        "mcp-stdio".to_string(),
        Path::new(&store_dir).to_path_buf(),
    );
    let staged = confirm_srv
        .send_message(Parameters(SendMessageArgs {
            recipient: "15550002222".to_string(),
            message: "Hola con confirm".to_string(),
            reply_to_message_id: None,
            mentions: None,
            typing_seconds: None,
        }))
        .await
        .unwrap();
    let draft: DraftConfirmation =
        serde_json::from_str(&staged.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(draft.status, "confirmation_required");

    let confirmed = confirm_srv
        .confirm_send(Parameters(ConfirmSendArgs {
            confirm_token: draft.confirm_token.clone(),
        }))
        .await
        .unwrap();
    assert!(
        confirmed.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("mock-msg-plain")
    );
    // Token is single-use
    assert!(
        confirm_srv
            .confirm_send(Parameters(ConfirmSendArgs {
                confirm_token: draft.confirm_token,
            }))
            .await
            .is_err()
    );

    // Usage telemetry was persisted automatically
    let recorded = store.usage_stats(24, &store_dir).unwrap();
    assert!(recorded.total_calls >= 5);

    // Read-only policy blocks writes while allowing reads
    let ro_server = WhatsAppMcpServer::new_with_policy(
        store,
        Arc::new(TestGateway),
        SecurityPolicy::new(true, None).unwrap(),
    );
    assert!(ro_server.get_health().await.is_ok());
    assert!(
        ro_server
            .send_message(Parameters(SendMessageArgs {
                recipient: "15550002222".to_string(),
                message: "Bloqueado".to_string(),
                reply_to_message_id: None,
                mentions: None,
                typing_seconds: None,
            }))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn allow_chats_with_lid_mapping_paginates_and_validates_reads_and_writes() {
    use chrono::Duration;

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();

    let allowed_pn = "15550002222@s.whatsapp.net";
    let allowed_lid = "100000000000001@lid";
    store.upsert_lid_mapping(allowed_lid, allowed_pn).unwrap();

    // Oldest allowed message stored under @lid
    store
        .upsert_message(&UpsertMessage {
            id: "m-lid-allowed".to_string(),
            chat_jid: allowed_lid.to_string(),
            chat_name: Some("Alice LID".to_string()),
            sender: allowed_lid.to_string(),
            content: "Proyecto aprobado".to_string(),
            timestamp: Utc::now() - Duration::seconds(500),
            is_from_me: false,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
        })
        .unwrap();

    // 24 newer disallowed chats that would fill page 0 if filtering happened after SQL LIMIT
    for i in 1..=24 {
        let jid = format!("15550004{:03}@s.whatsapp.net", i);
        store
            .upsert_message(&UpsertMessage {
                id: format!("m-blocked-{i}"),
                chat_jid: jid.clone(),
                chat_name: Some(format!("Contact {i}")),
                sender: jid,
                content: "Mensaje no autorizado".to_string(),
                timestamp: Utc::now() - Duration::seconds(i),
                is_from_me: false,
                media_type: None,
                filename: None,
                mime_type: None,
                quoted_message_id: None,
                is_edited: false,
                is_deleted: false,
                is_forwarded: false,
                direct_path: None,
                media_url: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
            })
            .unwrap();
    }

    let policy = SecurityPolicy::new(false, Some("15550002222"))
        .unwrap()
        .with_allowed_chats(Some("15550002222"))
        .unwrap()
        .with_store_dir(Some(&store_dir));

    let server = WhatsAppMcpServer::new_with_options(
        store,
        Arc::new(TestGateway),
        policy,
        ToolsetsFilter::all(),
        None,
        "mcp-stdio".to_string(),
        store_dir,
    );

    let chats = server
        .list_chats(Parameters(ListChatsArgs {
            query: None,
            limit: Some(5),
            page: Some(0),
            include_last_message: Some(true),
            sort_by: Some("last_active".to_string()),
            include_broadcasts: None,
        }))
        .await
        .unwrap();
    let chats_text = chats.content[0].as_text().unwrap().text.clone();
    assert!(chats_text.contains(allowed_lid));
    assert!(!chats_text.contains("15550004001"));

    let msgs = server
        .list_messages(Parameters(ListMessagesArgs {
            after: None,
            before: None,
            sender_phone_number: None,
            chat_jid: None,
            query: None,
            limit: Some(5),
            page: Some(0),
            include_context: None,
            context_before: None,
            context_after: None,
        }))
        .await
        .unwrap();
    let msgs_text = msgs.content[0].as_text().unwrap().text.clone();
    assert!(msgs_text.contains("m-lid-allowed"));
    assert!(!msgs_text.contains("m-blocked-1"));

    // Writing to mapped @lid succeeds; writing to unmapped @lid is rejected
    assert!(
        server
            .send_message(Parameters(SendMessageArgs {
                recipient: allowed_lid.to_string(),
                message: "Permitido por equivalencia LID".to_string(),
                reply_to_message_id: None,
                mentions: None,
                typing_seconds: None,
            }))
            .await
            .is_ok()
    );
    assert!(
        server
            .send_message(Parameters(SendMessageArgs {
                recipient: "100000000000999@lid".to_string(),
                message: "Denegado".to_string(),
                reply_to_message_id: None,
                mentions: None,
                typing_seconds: None,
            }))
            .await
            .is_err()
    );

    // Context lookup on disallowed message is rejected; on allowed @lid message succeeds
    assert!(
        server
            .get_message_context(Parameters(GetMessageContextArgs {
                message_id: "m-blocked-1".to_string(),
                before: Some(1),
                after: Some(1),
            }))
            .await
            .is_err()
    );
    assert!(
        server
            .get_message_context(Parameters(GetMessageContextArgs {
                message_id: "m-lid-allowed".to_string(),
                before: Some(1),
                after: Some(1),
            }))
            .await
            .is_ok()
    );

    // Duplicate message_id in both a blocked chat and an allowed chat resolves the allowed chat
    let dup_store = SqliteMessageStore::open(&dir.path().join("dup.db")).unwrap();
    dup_store
        .upsert_lid_mapping(allowed_lid, allowed_pn)
        .unwrap();
    dup_store
        .upsert_message(&UpsertMessage {
            id: "dup-1".to_string(),
            chat_jid: "15550009999@s.whatsapp.net".to_string(),
            chat_name: Some("Blocked".to_string()),
            sender: "15550009999@s.whatsapp.net".to_string(),
            content: "No permitido".to_string(),
            timestamp: Utc::now(),
            is_from_me: false,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
        })
        .unwrap();
    dup_store
        .upsert_message(&UpsertMessage {
            id: "dup-1".to_string(),
            chat_jid: allowed_lid.to_string(),
            chat_name: Some("Allowed".to_string()),
            sender: allowed_lid.to_string(),
            content: "Contexto permitido".to_string(),
            timestamp: Utc::now(),
            is_from_me: false,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
        })
        .unwrap();

    let short_policy = SecurityPolicy::new(false, None)
        .unwrap()
        .with_allowed_chats(Some("15550002222, 1555000"))
        .unwrap();
    let dup_srv =
        WhatsAppMcpServer::new_with_policy(dup_store, Arc::new(TestGateway), short_policy);
    let dup_ctx = dup_srv
        .get_message_context(Parameters(GetMessageContextArgs {
            message_id: "dup-1".to_string(),
            before: Some(1),
            after: Some(1),
        }))
        .await
        .unwrap();
    assert!(
        dup_ctx.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("Contexto permitido")
    );

    // Substring LIKE match ('1555000' inside '15550009999@s.whatsapp.net') is rejected
    use whatsapp_mcp_rs::mcp::server::GetDirectChatByContactArgs;
    assert!(
        dup_srv
            .get_direct_chat_by_contact(Parameters(GetDirectChatByContactArgs {
                sender_phone_number: "1555000".to_string(),
            }))
            .await
            .is_err()
    );
}
