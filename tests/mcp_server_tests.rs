#![allow(clippy::unwrap_used)]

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
                connected_lid: None,
                version_source: VersionSource::AutoSwJs,
                wa_app_version: None,
                wa_version_fetched_at: None,
                pending_e2ee_retries: 0,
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
            update_status: None,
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

    async fn archive_chat(&self, _chat_jid: &str, archived: bool) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: format!("archived={archived}"),
            id: None,
        })
    }

    async fn lock_chat(&self, _chat_jid: &str, locked: bool) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: format!("locked={locked}"),
            id: None,
        })
    }

    async fn clear_chat(
        &self,
        _chat_jid: &str,
        _delete_starred: bool,
        _delete_media: bool,
    ) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: "cleared".to_string(),
            id: None,
        })
    }

    async fn delete_chat(&self, _chat_jid: &str, _delete_media: bool) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: "deleted_chat".to_string(),
            id: None,
        })
    }

    async fn post_status_text(
        &self,
        _text: &str,
        _background_argb: Option<u32>,
        _recipients: &[String],
    ) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some("mock-status-1".to_string()),
            recipient: "status@broadcast".to_string(),
            message: "status posted".to_string(),
        })
    }

    async fn revoke_status(
        &self,
        _message_id: &str,
        _recipients: &[String],
    ) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: "status revoked".to_string(),
            id: None,
        })
    }

    async fn get_group_invite_link(
        &self,
        _group_jid: &str,
        _reset: bool,
    ) -> AppResult<ActionResult> {
        Ok(ActionResult {
            success: true,
            message: "https://chat.whatsapp.com/mock".to_string(),
            id: None,
        })
    }

    async fn get_group_membership_requests(
        &self,
        _group_jid: &str,
    ) -> AppResult<Vec<whatsapp_mcp_rs::domain::models::GroupMembershipRequestInfo>> {
        Ok(Vec::new())
    }

    async fn send_location(
        &self,
        recipient: &str,
        latitude: f64,
        longitude: f64,
        _name: Option<&str>,
        _address: Option<&str>,
    ) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some("mock-loc-1".to_string()),
            recipient: recipient.to_string(),
            message: format!("location ({latitude:.4},{longitude:.4})"),
        })
    }

    async fn send_contact(
        &self,
        recipient: &str,
        display_name: &str,
        _phone_number: &str,
        _organization: Option<&str>,
    ) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some("mock-contact-1".to_string()),
            recipient: recipient.to_string(),
            message: format!("contact {display_name}"),
        })
    }
}

#[test]
fn exposes_all_registered_tools_and_annotations_and_respects_filters() {
    let tools = WhatsAppMcpServer::list_registered_tools();
    let names: BTreeSet<String> = tools.iter().map(|t| t.name.to_string()).collect();

    let expected = [
        "discover_tools",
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
        "unlock_locked_chats",
        "lock_locked_chats",
        "list_calls",
        "list_statuses",
        "get_poll_results",
        "fetch_history",
        "send_message",
        "send_location",
        "send_contact",
        "send_file",
        "send_audio_message",
        "send_poll",
        "vote_poll",
        "create_event",
        "respond_event",
        "post_status",
        "revoke_status",
        "confirm_send",
        "download_media",
        "react_message",
        "edit_message",
        "delete_message",
        "forward_message",
        "mark_read",
        "archive_chat",
        "pin_chat",
        "mute_chat",
        "lock_chat",
        "star_message",
        "mark_chat_as_read",
        "delete_message_for_me",
        "clear_chat",
        "delete_chat",
        "get_group_info",
        "create_group",
        "update_group_subject",
        "update_group_description",
        "manage_group_participants",
        "get_group_invite_link",
        "get_group_membership_requests",
        "leave_group",
        "save_contact",
        "remove_contact",
        "list_blocked_contacts",
        "set_contact_blocked",
        "get_profile_picture",
        "update_profile",
        "list_newsletters",
        "manage_newsletter",
        "get_business_catalog",
        "get_business_collections",
        "get_business_order",
        "check_numbers",
        "relink_session",
        "check_update",
        "apply_update",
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

    // Default confirm_send=false hides confirm_send AND keeps opt-in groups/contacts/business disabled (47 active tools)
    let default_srv = WhatsAppMcpServer::new(store.clone(), Arc::new(TestGateway));
    assert_eq!(default_srv.active_tools().len(), 47);
    assert!(
        !default_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "get_group_info" || t.name == "get_business_catalog")
    );

    // Lean preset exposes 14 ultra-compact essential tools including discover_tools
    let lean_srv = WhatsAppMcpServer::new_with_options(
        store.clone(),
        Arc::new(TestGateway),
        SecurityPolicy::default(),
        ToolsetsFilter::parse("lean").unwrap(),
        None,
        "mcp-stdio".to_string(),
        dir.path().to_path_buf(),
    );
    assert_eq!(lean_srv.active_tools().len(), 14);
    assert!(
        lean_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "discover_tools")
    );

    // Opt-in toolsets activate cleanly when explicitly requested
    let all_srv = WhatsAppMcpServer::new_with_options(
        store.clone(),
        Arc::new(TestGateway),
        SecurityPolicy::default(),
        ToolsetsFilter::parse("default,groups,contacts,business").unwrap(),
        None,
        "mcp-stdio".to_string(),
        dir.path().to_path_buf(),
    );
    assert_eq!(all_srv.active_tools().len(), 67);
    assert!(
        all_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "get_group_info")
    );
    assert!(
        all_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "get_business_catalog")
    );

    // core-only toolset exposes 17 read/lock/discovery tools
    let core_srv = WhatsAppMcpServer::new_with_options(
        store.clone(),
        Arc::new(TestGateway),
        SecurityPolicy::default(),
        ToolsetsFilter::parse("core").unwrap(),
        None,
        "mcp-stdio".to_string(),
        dir.path().to_path_buf(),
    );
    assert_eq!(core_srv.active_tools().len(), 17);

    // read_only=true removes all mutating tools cleanly while keeping read & local lock controls
    let ro_srv = WhatsAppMcpServer::new_with_policy(
        store,
        Arc::new(TestGateway),
        SecurityPolicy::new(true, None).unwrap(),
    );
    assert!(
        !ro_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "send_message"
                || t.name == "archive_chat"
                || t.name == "post_status")
    );
    assert!(
        ro_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "list_messages")
    );
    assert!(ro_srv.active_tools().iter().any(|t| t.name == "list_calls"));
    assert!(
        ro_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "unlock_locked_chats")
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
            query: Some("documentacion".to_string()),
            limit: Some(10),
            page: Some(0),
            ..Default::default()
        }))
        .await
        .unwrap();
    let msgs_text = msgs.content[0].as_text().unwrap().text.clone();
    assert!(msgs_text.contains("m100"));
    assert!(!msgs_text.contains("\"before\""));
    assert!(!msgs_text.contains('\u{202E}'));

    let chats = server
        .list_chats(Parameters(ListChatsArgs {
            limit: Some(10),
            page: Some(0),
            include_last_message: Some(true),
            sort_by: Some("last_active".to_string()),
            ..Default::default()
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
                reply_to_message_id: None,
            }))
            .await
            .is_err()
    );

    let sent = server
        .send_file(Parameters(SendFileArgs {
            recipient: "15550002222".to_string(),
            media_path: sample_pdf.to_string_lossy().to_string(),
            caption: Some("Prueba".to_string()),
            reply_to_message_id: None,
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
            limit: Some(5),
            page: Some(0),
            include_last_message: Some(true),
            sort_by: Some("last_active".to_string()),
            ..Default::default()
        }))
        .await
        .unwrap();
    let chats_text = chats.content[0].as_text().unwrap().text.clone();
    assert!(chats_text.contains(allowed_lid));
    assert!(!chats_text.contains("15550004001"));

    let msgs = server
        .list_messages(Parameters(ListMessagesArgs {
            limit: Some(5),
            page: Some(0),
            ..Default::default()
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

#[tokio::test]
async fn locked_chat_mutations_confirm_send_and_call_status_allowlists_are_enforced() {
    use whatsapp_mcp_rs::domain::models::CallRecord;
    use whatsapp_mcp_rs::mcp::server::{
        ArchiveChatArgs, ClearChatArgs, ConfirmSendArgs, DeleteChatArgs, GroupInviteLinkArgs,
        GroupJidArgs, ListCallsArgs, ListStatusesArgs, LockChatArgs, PostStatusArgs,
        RevokeStatusArgs,
    };

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("guards.db")).unwrap();

    let allowed_jid = "15557770001@s.whatsapp.net";
    let blocked_jid = "15557770002@s.whatsapp.net";
    let locked_jid = "15557770003@s.whatsapp.net";
    let locked_group = "120363099@g.us";

    store.set_chat_locked(locked_jid, true).unwrap();
    store.set_chat_locked(locked_group, true).unwrap();

    // Seed calls and statuses for allowed + disallowed senders
    store
        .upsert_call(&CallRecord {
            call_id: "call-allow".to_string(),
            caller_jid: allowed_jid.to_string(),
            caller_name: Some("Permitido".to_string()),
            group_jid: None,
            is_video: false,
            is_group: false,
            status: "missed".to_string(),
            timestamp: Utc::now(),
        })
        .unwrap();
    store
        .upsert_call(&CallRecord {
            call_id: "call-deny".to_string(),
            caller_jid: blocked_jid.to_string(),
            caller_name: Some("Bloqueado".to_string()),
            group_jid: None,
            is_video: false,
            is_group: false,
            status: "missed".to_string(),
            timestamp: Utc::now(),
        })
        .unwrap();
    for (id, sender, body) in [
        ("st-allow", allowed_jid, "Estado permitido"),
        ("st-deny", blocked_jid, "Estado bloqueado"),
    ] {
        store
            .upsert_message(&UpsertMessage {
                id: id.to_string(),
                chat_jid: "status@broadcast".to_string(),
                chat_name: None,
                sender: sender.to_string(),
                content: body.to_string(),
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
    }

    // 1) Locked-chat bypass & confirm_send checks (permissive allowlist, confirm_send = true)
    let confirm_policy = SecurityPolicy::default().with_confirm_send(true);
    let srv_confirm =
        WhatsAppMcpServer::new_with_policy(store.clone(), Arc::new(TestGateway), confirm_policy);

    // Unlocking a restricted chat via lock_chat(locked: false) MUST fail while hub is locked
    assert!(
        srv_confirm
            .lock_chat(Parameters(LockChatArgs {
                chat_jid: locked_jid.to_string(),
                locked: false,
            }))
            .await
            .is_err()
    );
    // Sibling chat/group operations targeting locked chats MUST fail while locked
    assert!(
        srv_confirm
            .archive_chat(Parameters(ArchiveChatArgs {
                chat_jid: locked_jid.to_string(),
                archived: true,
            }))
            .await
            .is_err()
    );
    assert!(
        srv_confirm
            .get_group_invite_link(Parameters(GroupInviteLinkArgs {
                group_jid: locked_group.to_string(),
                reset: Some(false),
            }))
            .await
            .is_err()
    );
    assert!(
        srv_confirm
            .get_group_membership_requests(Parameters(GroupJidArgs {
                group_jid: locked_group.to_string(),
            }))
            .await
            .is_err()
    );

    // clear_chat and delete_chat stage drafts under --confirm-send and execute via confirm_send
    let staged_clear = srv_confirm
        .clear_chat(Parameters(ClearChatArgs {
            chat_jid: allowed_jid.to_string(),
            delete_starred: Some(false),
            delete_media: Some(true),
        }))
        .await
        .unwrap();
    let clear_val: serde_json::Value =
        serde_json::from_str(&staged_clear.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(clear_val["status"], "confirmation_required");
    assert_eq!(clear_val["action"], "clear_chat");
    let clear_confirmed = srv_confirm
        .confirm_send(Parameters(ConfirmSendArgs {
            confirm_token: clear_val["confirm_token"].as_str().unwrap().to_string(),
        }))
        .await
        .unwrap();
    assert!(
        clear_confirmed.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("cleared")
    );

    let staged_del = srv_confirm
        .delete_chat(Parameters(DeleteChatArgs {
            chat_jid: allowed_jid.to_string(),
            delete_media: Some(false),
        }))
        .await
        .unwrap();
    let del_val: serde_json::Value =
        serde_json::from_str(&staged_del.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(del_val["status"], "confirmation_required");
    assert_eq!(del_val["action"], "delete_chat");
    let del_confirmed = srv_confirm
        .confirm_send(Parameters(ConfirmSendArgs {
            confirm_token: del_val["confirm_token"].as_str().unwrap().to_string(),
        }))
        .await
        .unwrap();
    assert!(
        del_confirmed.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("deleted_chat")
    );

    // 2) --allow-chats and --allow-recipients enforced on list_calls, list_statuses, post_status, revoke_status
    let allow_policy = SecurityPolicy::new(false, Some(allowed_jid))
        .unwrap()
        .with_allowed_chats(Some(allowed_jid))
        .unwrap();
    let srv_allow = WhatsAppMcpServer::new_with_policy(store, Arc::new(TestGateway), allow_policy);

    let calls_res = srv_allow
        .list_calls(Parameters(ListCallsArgs {
            limit: Some(10),
            page: Some(0),
            missed_only: Some(false),
        }))
        .await
        .unwrap();
    let calls_txt = &calls_res.content[0].as_text().unwrap().text;
    assert!(calls_txt.contains("call-allow"));
    assert!(!calls_txt.contains("call-deny"));

    let statuses_res = srv_allow
        .list_statuses(Parameters(ListStatusesArgs {
            sender: None,
            after: None,
            limit: Some(10),
            page: Some(0),
        }))
        .await
        .unwrap();
    let statuses_txt = &statuses_res.content[0].as_text().unwrap().text;
    assert!(statuses_txt.contains("st-allow"));
    assert!(!statuses_txt.contains("st-deny"));

    // Broadcast status with empty recipients rejected when allowlists are active
    assert!(
        srv_allow
            .post_status(Parameters(PostStatusArgs {
                text: Some("Hola a todos".to_string()),
                media_path: None,
                caption: None,
                background_argb: None,
                recipients: None,
            }))
            .await
            .is_err()
    );
    // Disallowed recipient rejected
    assert!(
        srv_allow
            .post_status(Parameters(PostStatusArgs {
                text: Some("Hola".to_string()),
                media_path: None,
                caption: None,
                background_argb: None,
                recipients: Some(vec![blocked_jid.to_string()]),
            }))
            .await
            .is_err()
    );
    // Allowed explicit recipient succeeds
    assert!(
        srv_allow
            .post_status(Parameters(PostStatusArgs {
                text: Some("Hola permitido".to_string()),
                media_path: None,
                caption: None,
                background_argb: None,
                recipients: Some(vec![allowed_jid.to_string()]),
            }))
            .await
            .is_ok()
    );
    // Revoke status enforces the same recipient allowlist
    assert!(
        srv_allow
            .revoke_status(Parameters(RevokeStatusArgs {
                message_id: "mock-status-1".to_string(),
                recipients: None,
            }))
            .await
            .is_err()
    );
    assert!(
        srv_allow
            .revoke_status(Parameters(RevokeStatusArgs {
                message_id: "mock-status-1".to_string(),
                recipients: Some(vec![allowed_jid.to_string()]),
            }))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn send_location_send_contact_inline_image_rate_limit_and_capabilities_work() {
    use rmcp::ServerHandler;
    use whatsapp_mcp_rs::mcp::server::{
        ConfirmSendArgs, DownloadMediaArgs, SendContactArgs, SendLocationArgs,
    };

    struct ImageGateway {
        img_path: String,
    }

    #[async_trait]
    impl WhatsAppGateway for ImageGateway {
        async fn health(&self) -> AppResult<HealthResponse> {
            TestGateway.health().await
        }
        async fn usage_stats(&self, w: u64) -> AppResult<UsageSummary> {
            TestGateway.usage_stats(w).await
        }
        async fn send_text(
            &self,
            r: &str,
            m: &str,
            q: Option<&str>,
            mn: &[String],
            t: u8,
        ) -> AppResult<SendResult> {
            TestGateway.send_text(r, m, q, mn, t).await
        }
        async fn send_file(&self, r: &str, p: &str, c: Option<&str>) -> AppResult<SendResult> {
            TestGateway.send_file(r, p, c).await
        }
        async fn send_audio(&self, r: &str, p: &str) -> AppResult<SendResult> {
            TestGateway.send_audio(r, p).await
        }
        async fn send_poll(&self, r: &str, q: &str, o: &[String], c: u32) -> AppResult<SendResult> {
            TestGateway.send_poll(r, q, o, c).await
        }
        async fn send_location(
            &self,
            r: &str,
            lat: f64,
            lon: f64,
            n: Option<&str>,
            a: Option<&str>,
        ) -> AppResult<SendResult> {
            TestGateway.send_location(r, lat, lon, n, a).await
        }
        async fn send_contact(
            &self,
            r: &str,
            n: &str,
            p: &str,
            o: Option<&str>,
        ) -> AppResult<SendResult> {
            TestGateway.send_contact(r, n, p, o).await
        }
        async fn download_media(
            &self,
            _message_id: &str,
            _chat_jid: &str,
            _transcribe: bool,
        ) -> AppResult<DownloadResult> {
            Ok(DownloadResult {
                success: true,
                message: "ok".to_string(),
                file_path: Some(self.img_path.clone()),
                mime_type: Some("image/png".to_string()),
                transcript: None,
            })
        }
        async fn react_message(
            &self,
            c: &str,
            m: &str,
            e: &str,
            s: Option<&str>,
            f: bool,
        ) -> AppResult<ActionResult> {
            TestGateway.react_message(c, m, e, s, f).await
        }
        async fn edit_message(&self, c: &str, m: &str, t: &str) -> AppResult<ActionResult> {
            TestGateway.edit_message(c, m, t).await
        }
        async fn delete_message(
            &self,
            c: &str,
            m: &str,
            a: Option<&str>,
        ) -> AppResult<ActionResult> {
            TestGateway.delete_message(c, m, a).await
        }
        async fn forward_message(&self, s: &str, m: &str, t: &str) -> AppResult<SendResult> {
            TestGateway.forward_message(s, m, t).await
        }
        async fn mark_read(
            &self,
            c: &str,
            ids: &[String],
            s: Option<&str>,
        ) -> AppResult<ActionResult> {
            TestGateway.mark_read(c, ids, s).await
        }
        async fn fetch_history(&self, c: &str, n: u32) -> AppResult<ActionResult> {
            TestGateway.fetch_history(c, n).await
        }
        async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
            TestGateway.list_groups().await
        }
    }

    let dir = TempDir::new().unwrap();
    let img_file = dir.path().join("sample.png");
    std::fs::write(&img_file, b"\x89PNG\r\n\x1a\nfake-png-bytes").unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("v04.db")).unwrap();

    // 1) Capabilities advertise tools, resources, and prompts
    let srv_default = WhatsAppMcpServer::new_with_policy(
        store.clone(),
        Arc::new(ImageGateway {
            img_path: img_file.to_string_lossy().to_string(),
        }),
        SecurityPolicy::default().with_max_sends_per_minute(Some(2)),
    );
    let info = srv_default.get_info();
    assert!(info.capabilities.tools.is_some());
    assert!(info.capabilities.resources.is_some());
    assert!(info.capabilities.prompts.is_some());

    // 2) download_media(inline_image: true) returns both JSON text and ContentBlock::Image
    let dl = srv_default
        .download_media(Parameters(DownloadMediaArgs {
            message_id: "m-img".to_string(),
            chat_jid: "15550002222@s.whatsapp.net".to_string(),
            transcribe: Some(false),
            inline_image: Some(true),
            extract_text: None,
            inline_audio: None,
            max_pages: None,
            max_frames: None,
        }))
        .await
        .unwrap();
    assert_eq!(dl.content.len(), 2);
    assert!(dl.content[0].as_text().is_some());
    assert!(dl.content[1].as_image().is_some());

    // 3) Rate limiter allows 2 outbound sends and blocks the 3rd
    assert!(
        srv_default
            .send_location(Parameters(SendLocationArgs {
                recipient: "15550002222".to_string(),
                latitude: 40.785091,
                longitude: -73.968285,
                name: Some("Central Park".to_string()),
                address: None,
            }))
            .await
            .is_ok()
    );
    assert!(
        srv_default
            .send_contact(Parameters(SendContactArgs {
                recipient: "15550002222".to_string(),
                display_name: "Alice".to_string(),
                phone_number: "+15550009999".to_string(),
                organization: Some("Acme Corp".to_string()),
            }))
            .await
            .is_ok()
    );
    let rate_err = srv_default
        .send_message(Parameters(SendMessageArgs {
            recipient: "15550002222".to_string(),
            message: "Third send exceeds 2/min".to_string(),
            reply_to_message_id: None,
            mentions: None,
            typing_seconds: None,
        }))
        .await
        .unwrap_err();
    assert!(rate_err.message.contains("rate limit"));

    // 4) send_location and send_contact stage under --confirm-send and execute via confirm_send
    let srv_confirm = WhatsAppMcpServer::new_with_policy(
        store,
        Arc::new(TestGateway),
        SecurityPolicy::default().with_confirm_send(true),
    );
    let loc_draft = srv_confirm
        .send_location(Parameters(SendLocationArgs {
            recipient: "15550002222".to_string(),
            latitude: 40.4168,
            longitude: -3.7038,
            name: Some("Madrid".to_string()),
            address: Some("Sol".to_string()),
        }))
        .await
        .unwrap();
    let loc_val: serde_json::Value =
        serde_json::from_str(&loc_draft.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(loc_val["action"], "send_location");
    let loc_ok = srv_confirm
        .confirm_send(Parameters(ConfirmSendArgs {
            confirm_token: loc_val["confirm_token"].as_str().unwrap().to_string(),
        }))
        .await
        .unwrap();
    assert!(
        loc_ok.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("mock-loc-1")
    );

    let ct_draft = srv_confirm
        .send_contact(Parameters(SendContactArgs {
            recipient: "15550002222".to_string(),
            display_name: "Carlos".to_string(),
            phone_number: "+34600111222".to_string(),
            organization: None,
        }))
        .await
        .unwrap();
    let ct_val: serde_json::Value =
        serde_json::from_str(&ct_draft.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(ct_val["action"], "send_contact");
    let ct_ok = srv_confirm
        .confirm_send(Parameters(ConfirmSendArgs {
            confirm_token: ct_val["confirm_token"].as_str().unwrap().to_string(),
        }))
        .await
        .unwrap();
    assert!(
        ct_ok.content[0]
            .as_text()
            .unwrap()
            .text
            .contains("mock-contact-1")
    );

    // 5) unlock_locked_chats is zero-oracle: it delegates neutrally to the gateway without
    // revealing whether any locked chats exist in SQLite
    let unlock_res = srv_default
        .unlock_locked_chats(Parameters(
            whatsapp_mcp_rs::mcp::server::UnlockLockedChatsArgs {
                ttl_seconds: Some(360),
                wait_seconds: Some(0),
                open_browser: Some(true),
            },
        ))
        .await;
    let unlock_err = unlock_res.unwrap_err();
    assert!(!unlock_err.message.contains("No tienes chats ocultos"));
    assert!(!unlock_err.message.contains("no secret code"));
}

#[tokio::test]
async fn download_media_does_not_double_wrap_benign_transcript() {
    struct AudioTranscriptGateway {
        audio_path: String,
    }

    #[async_trait]
    impl WhatsAppGateway for AudioTranscriptGateway {
        async fn health(&self) -> AppResult<HealthResponse> {
            TestGateway.health().await
        }
        async fn usage_stats(&self, w: u64) -> AppResult<UsageSummary> {
            TestGateway.usage_stats(w).await
        }
        async fn send_text(
            &self,
            r: &str,
            m: &str,
            q: Option<&str>,
            mn: &[String],
            t: u8,
        ) -> AppResult<SendResult> {
            TestGateway.send_text(r, m, q, mn, t).await
        }
        async fn send_file(&self, r: &str, p: &str, c: Option<&str>) -> AppResult<SendResult> {
            TestGateway.send_file(r, p, c).await
        }
        async fn send_audio(&self, r: &str, p: &str) -> AppResult<SendResult> {
            TestGateway.send_audio(r, p).await
        }
        async fn send_poll(&self, r: &str, q: &str, o: &[String], c: u32) -> AppResult<SendResult> {
            TestGateway.send_poll(r, q, o, c).await
        }
        async fn send_location(
            &self,
            r: &str,
            lat: f64,
            lon: f64,
            n: Option<&str>,
            a: Option<&str>,
        ) -> AppResult<SendResult> {
            TestGateway.send_location(r, lat, lon, n, a).await
        }
        async fn send_contact(
            &self,
            r: &str,
            n: &str,
            p: &str,
            o: Option<&str>,
        ) -> AppResult<SendResult> {
            TestGateway.send_contact(r, n, p, o).await
        }
        async fn download_media(
            &self,
            _message_id: &str,
            _chat_jid: &str,
            _transcribe: bool,
        ) -> AppResult<DownloadResult> {
            Ok(DownloadResult {
                success: true,
                message: "ok".to_string(),
                file_path: Some(self.audio_path.clone()),
                mime_type: Some("audio/ogg".to_string()),
                transcript: Some("Hola, nos vemos mañana a las 10".to_string()),
            })
        }
        async fn react_message(
            &self,
            c: &str,
            m: &str,
            e: &str,
            s: Option<&str>,
            f: bool,
        ) -> AppResult<ActionResult> {
            TestGateway.react_message(c, m, e, s, f).await
        }
        async fn edit_message(&self, c: &str, m: &str, t: &str) -> AppResult<ActionResult> {
            TestGateway.edit_message(c, m, t).await
        }
        async fn delete_message(
            &self,
            c: &str,
            m: &str,
            a: Option<&str>,
        ) -> AppResult<ActionResult> {
            TestGateway.delete_message(c, m, a).await
        }
        async fn forward_message(&self, s: &str, m: &str, t: &str) -> AppResult<SendResult> {
            TestGateway.forward_message(s, m, t).await
        }
        async fn mark_read(
            &self,
            c: &str,
            ids: &[String],
            s: Option<&str>,
        ) -> AppResult<ActionResult> {
            TestGateway.mark_read(c, ids, s).await
        }
        async fn fetch_history(&self, c: &str, n: u32) -> AppResult<ActionResult> {
            TestGateway.fetch_history(c, n).await
        }
        async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
            TestGateway.list_groups().await
        }
    }

    let dir = TempDir::new().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    let ogg_path = media_dir.join("voice.ogg");
    std::fs::write(&ogg_path, b"OggS\x00\x02dummy-opus-payload").unwrap();

    let store = SqliteMessageStore::open(&dir.path().join("audio.db")).unwrap();
    let srv = WhatsAppMcpServer::new_with_options(
        store,
        Arc::new(AudioTranscriptGateway {
            audio_path: ogg_path.to_string_lossy().to_string(),
        }),
        SecurityPolicy::default(),
        ToolsetsFilter::default_enabled(),
        None,
        "mcp-stdio".to_string(),
        dir.path().to_path_buf(),
    );

    let out = srv
        .download_media(Parameters(
            whatsapp_mcp_rs::mcp::server::DownloadMediaArgs {
                message_id: "m-voice-1".to_string(),
                chat_jid: "15550002222@s.whatsapp.net".to_string(),
                transcribe: Some(true),
                inline_image: Some(false),
                extract_text: Some(true),
                inline_audio: Some(true),
                max_pages: None,
                max_frames: None,
            },
        ))
        .await
        .unwrap();

    let json_text = &out.content[0].as_text().unwrap().text;
    let parsed: serde_json::Value = serde_json::from_str(json_text).unwrap();
    let inspection = &parsed["inspection"];
    assert_eq!(inspection["security"]["risk_level"].as_str(), Some("low"));
    assert!(
        inspection["security"].get("injection_signals").is_none(),
        "benign voice note must not emit injection signals: {inspection}"
    );
    assert_eq!(parsed["security"]["risk_level"].as_str(), Some("low"));
    let extracted = inspection["extracted_text"].as_str().unwrap();
    assert_eq!(
        extracted.matches("<<<UNTRUSTED_WHATSAPP_DATA").count(),
        1,
        "must not double-wrap transcript: {extracted}"
    );
}

#[tokio::test]
async fn mcp_surfaces_staged_update_notice_once_per_version_and_reannounces_newer_version() {
    use rmcp::ServerHandler;
    use whatsapp_mcp_rs::domain::updater::StagedUpdateManifest;

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path();
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();

    let stage_release = |ver: &str| {
        let updates_dir = store_dir.join(".updates");
        let ver_dir = updates_dir.join(format!("v{ver}"));
        std::fs::create_dir_all(&ver_dir).unwrap();
        let staged_bin = ver_dir.join("whatsapp-mcp-rs");
        std::fs::write(&staged_bin, format!("binary-{ver}").as_bytes()).unwrap();
        let manifest = StagedUpdateManifest {
            current_version: "0.4.0".to_string(),
            staged_version: ver.to_string(),
            staged_binary_path: staged_bin.to_string_lossy().to_string(),
            binary_sha256: "deadbeef".to_string(),
            archive_sha256: "cafebabe".to_string(),
            release_url: format!("https://example.invalid/releases/tag/v{ver}"),
            downloaded_at: Utc::now(),
        };
        std::fs::write(
            updates_dir.join("staged.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
    };

    let srv = WhatsAppMcpServer::new_with_options(
        store.clone(),
        Arc::new(TestGateway),
        SecurityPolicy::default(),
        ToolsetsFilter::default_enabled(),
        None,
        "mcp-stdio".to_string(),
        store_dir.to_path_buf(),
    );

    let list_args = || ListChatsArgs {
        limit: Some(10),
        include_last_message: Some(false),
        ..Default::default()
    };

    let initial = srv.list_chats(Parameters(list_args())).await.unwrap();
    assert_eq!(initial.content.len(), 1);

    stage_release("99.1.0");
    let info = srv.get_info();
    let instructions = info.instructions.unwrap();
    assert!(instructions.contains("v99.1.0"), "{instructions}");
    assert!(
        instructions.contains("apply_update(confirm_restart: true)"),
        "{instructions}"
    );

    let first_with_stage = srv.list_chats(Parameters(list_args())).await.unwrap();
    assert_eq!(first_with_stage.content.len(), 2);
    let first_json: serde_json::Value =
        serde_json::from_str(&first_with_stage.content[0].as_text().unwrap().text).unwrap();
    assert!(first_json.is_array());
    let first_notice = &first_with_stage.content[1].as_text().unwrap().text;
    assert!(first_notice.contains("[whatsapp-mcp-rs update ready]"));
    assert!(first_notice.contains("v99.1.0"));
    assert!(first_notice.contains("apply_update(confirm_restart: true)"));

    let second_same_ver = srv.list_chats(Parameters(list_args())).await.unwrap();
    assert_eq!(second_same_ver.content.len(), 1);

    stage_release("99.2.0");
    let superseded = srv.list_chats(Parameters(list_args())).await.unwrap();
    assert_eq!(superseded.content.len(), 2);
    let second_notice = &superseded.content[1].as_text().unwrap().text;
    assert!(second_notice.contains("v99.2.0"));

    stage_release("99.3.0");
    let health = srv.get_health().await.unwrap();
    assert_eq!(health.content.len(), 1);

    let lean_srv = WhatsAppMcpServer::new_with_options(
        store,
        Arc::new(TestGateway),
        SecurityPolicy::new(true, None).unwrap(),
        ToolsetsFilter::parse("lean").unwrap(),
        None,
        "mcp-stdio".to_string(),
        store_dir.to_path_buf(),
    );
    let lean_out = lean_srv.list_chats(Parameters(list_args())).await.unwrap();
    assert_eq!(lean_out.content.len(), 2);
    let lean_notice = &lean_out.content[1].as_text().unwrap().text;
    assert!(lean_notice.contains("v99.3.0"));
    assert!(!lean_notice.contains("confirm_restart: true"));
    assert!(lean_notice.contains("non-read-only admin mode"));

    std::fs::remove_file(store_dir.join(".updates").join("staged.json")).unwrap();
    let after_clear = srv.list_chats(Parameters(list_args())).await.unwrap();
    assert_eq!(after_clear.content.len(), 1);
}
