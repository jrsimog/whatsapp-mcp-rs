#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::time::Instant;

use chrono::{Duration, Utc};
use rusqlite::Connection;
use tempfile::TempDir;

use whatsapp_mcp_rs::domain::models::{ChatSortBy, MessageQuery};
use whatsapp_mcp_rs::storage::sqlite::{
    SqliteMessageStore, UpsertChat, UpsertContact, UpsertMessage,
};

fn sample_msg(
    id: &str,
    chat_jid: &str,
    sender: &str,
    content: &str,
    offset_secs: i64,
    is_from_me: bool,
) -> UpsertMessage {
    UpsertMessage {
        id: id.to_string(),
        chat_jid: chat_jid.to_string(),
        chat_name: None,
        sender: sender.to_string(),
        content: content.to_string(),
        timestamp: Utc::now() + Duration::seconds(offset_secs),
        is_from_me,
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
        sticker_audio: None,
    }
}

#[test]
fn fts5_search_handles_spanish_diacritics_and_joins_names() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("messages.db");
    let _first_open = SqliteMessageStore::open(&db_path).unwrap();
    let store = SqliteMessageStore::open(&db_path).unwrap();

    let alice_jid = "15550002222@s.whatsapp.net";
    store
        .upsert_contact(UpsertContact {
            jid: alice_jid,
            phone: "15550002222",
            push_name: Some("Alice"),
            full_name: Some("Alice Smith"),
        })
        .unwrap();
    store
        .upsert_chat(UpsertChat {
            jid: alice_jid,
            name: Some("Alice Smith"),
            last_message_time: None,
        })
        .unwrap();
    // Broadcast chat should be excluded unless include_broadcasts=true
    store
        .upsert_chat(UpsertChat {
            jid: "status@broadcast",
            name: Some("My Status"),
            last_message_time: Some(Utc::now() + Duration::seconds(100)),
        })
        .unwrap();

    store
        .upsert_messages_batch(&[
            sample_msg(
                "m1",
                alice_jid,
                alice_jid,
                "Hola, te mando la cédula",
                10,
                false,
            ),
            sample_msg(
                "m2",
                alice_jid,
                "me",
                "Aquí tienes la guía técnica en PDF",
                20,
                true,
            ),
            sample_msg(
                "m3",
                alice_jid,
                alice_jid,
                "Todo perfecto gracias",
                30,
                false,
            ),
        ])
        .unwrap();

    let guia_hits = store
        .list_messages(&MessageQuery {
            query: Some("guia".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(guia_hits.len(), 1);
    assert_eq!(guia_hits[0].id, "m2");
    assert_eq!(guia_hits[0].chat_name.as_deref(), Some("Alice Smith"));

    let cedula_hits = store
        .list_messages(&MessageQuery {
            query: Some("cedula".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cedula_hits.len(), 1);
    assert_eq!(cedula_hits[0].sender_name.as_deref(), Some("Alice Smith"));

    let ctx = store.get_message_context("m2", 5, 5).unwrap();
    assert_eq!(ctx.before.len(), 1);
    assert_eq!(ctx.before[0].id, "m1");
    assert_eq!(ctx.after.len(), 1);
    assert_eq!(ctx.after[0].id, "m3");

    let contacts = store.search_contacts("Alice").unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].phone_number, "15550002222");

    let direct = store
        .get_direct_chat_by_contact("15550002222")
        .unwrap()
        .unwrap();
    assert_eq!(direct.jid, alice_jid);
    assert_eq!(
        direct.last_message.as_deref(),
        Some("Todo perfecto gracias")
    );

    let last = store.get_last_interaction(alice_jid).unwrap().unwrap();
    assert_eq!(last.id, "m3");

    let chats_default = store
        .list_chats(None, 20, 0, true, ChatSortBy::LastActive, false)
        .unwrap();
    assert_eq!(chats_default.len(), 1);
    assert_eq!(chats_default[0].jid, alice_jid);

    let chats_with_broadcast = store
        .list_chats(None, 20, 0, true, ChatSortBy::LastActive, true)
        .unwrap();
    assert_eq!(chats_with_broadcast.len(), 2);
}

#[test]
fn resolves_lid_mappings_and_tracks_reactions_edits_deletes() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("lid.db")).unwrap();

    let pn_jid = "15550001111@s.whatsapp.net";
    let lid_jid = "123456789012345@lid";
    store.upsert_lid_mapping(lid_jid, pn_jid).unwrap();
    store
        .upsert_contact(UpsertContact {
            jid: pn_jid,
            phone: "15550001111",
            push_name: Some("Bob"),
            full_name: Some("Bob Rivera"),
        })
        .unwrap();

    store
        .upsert_message(&sample_msg(
            "lid-msg-1",
            lid_jid,
            lid_jid,
            "Borrador inicial",
            10,
            false,
        ))
        .unwrap();
    store
        .upsert_message(&sample_msg(
            "lid-msg-2",
            lid_jid,
            lid_jid,
            "Secreto temporal",
            20,
            false,
        ))
        .unwrap();

    store
        .upsert_reaction(lid_jid, "lid-msg-1", lid_jid, "👍", Utc::now())
        .unwrap();

    store
        .apply_message_edit(lid_jid, "lid-msg-1", "Texto corregido final")
        .unwrap();

    let hits = store
        .list_messages(&MessageQuery {
            query: Some("corregido".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].sender, pn_jid);
    assert_eq!(hits[0].sender_name.as_deref(), Some("Bob Rivera"));
    assert!(hits[0].is_edited);
    assert_eq!(hits[0].reactions.len(), 1);
    assert_eq!(hits[0].reactions[0].emoji, "👍");
    assert_eq!(hits[0].reactions[0].sender, pn_jid);

    store
        .upsert_reaction(lid_jid, "lid-msg-1", lid_jid, "", Utc::now())
        .unwrap();
    assert!(
        store
            .get_reactions(lid_jid, "lid-msg-1")
            .unwrap()
            .is_empty()
    );

    // Delete purges content & FTS5 index cleanly
    store.mark_message_deleted(lid_jid, "lid-msg-2").unwrap();
    let del = store
        .get_message_by_id_and_chat("lid-msg-2", lid_jid)
        .unwrap()
        .unwrap();
    assert!(del.is_deleted);
    assert!(del.content.is_empty());

    let purged_fts = store
        .list_messages(&MessageQuery {
            query: Some("Secreto".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(purged_fts.is_empty());

    let oldest = store.get_oldest_message_in_chat(pn_jid).unwrap().unwrap();
    assert_eq!(oldest.id, "lid-msg-1");
}

#[test]
fn syncs_lid_pn_mapping_from_session_db_and_resolves_reverse_names() {
    let dir = TempDir::new().unwrap();
    let session_db = dir.path().join("session.db");
    {
        let sconn = Connection::open(&session_db).unwrap();
        sconn
            .execute_batch(
                r#"
                CREATE TABLE device (id INTEGER PRIMARY KEY, lid TEXT NOT NULL, pn TEXT NOT NULL);
                INSERT INTO device (id, lid, pn) VALUES (1, '100000000000002:23@lid', '15550001111:23@s.whatsapp.net');
                CREATE TABLE lid_pn_mapping (
                    lid TEXT NOT NULL,
                    phone_number TEXT NOT NULL,
                    created_at BIGINT NOT NULL,
                    learning_source TEXT NOT NULL,
                    updated_at BIGINT NOT NULL,
                    device_id INTEGER NOT NULL
                );
                INSERT INTO lid_pn_mapping VALUES ('100000000000001', '15550002222', 100, 'usync', 100, 1);
                "#,
            )
            .unwrap();
    }

    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    let count = store
        .sync_lid_mappings_from_session_db(&session_db)
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(store.stats().unwrap().lid_mappings, 1);
    assert_eq!(
        SqliteMessageStore::read_own_pn_from_session_db(&session_db).as_deref(),
        Some("15550001111@s.whatsapp.net")
    );

    // Contact stored under @lid while chat row is under @s.whatsapp.net
    store
        .upsert_contact(UpsertContact {
            jid: "100000000000001@lid",
            phone: "100000000000001",
            push_name: Some("Alice Push"),
            full_name: Some("Alice Smith"),
        })
        .unwrap();
    store
        .upsert_chat(UpsertChat {
            jid: "15550002222@s.whatsapp.net",
            name: None,
            last_message_time: Some(Utc::now()),
        })
        .unwrap();

    let chats = store
        .list_chats(None, 10, 0, true, ChatSortBy::LastActive, false)
        .unwrap();
    assert_eq!(chats[0].name.as_deref(), Some("Alice Smith"));
}

#[test]
fn records_tool_usage_and_computes_percentiles() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();

    for (lat, bytes, ok) in [(2.0, 200, true), (4.0, 400, true), (20.0, 800, false)] {
        store
            .record_tool_usage("mcp-stdio", "list_messages", lat, bytes, ok)
            .unwrap();
    }

    let summary = store.usage_stats(24, &PathBuf::from(dir.path())).unwrap();
    assert_eq!(summary.total_calls, 3);
    assert_eq!(summary.total_errors, 1);
    assert_eq!(summary.total_response_bytes, 1400);
    assert_eq!(summary.by_tool.len(), 1);
    assert_eq!(summary.by_tool[0].tool, "list_messages");
    assert_eq!(summary.by_tool[0].p50_ms, 4.0);
    assert_eq!(summary.by_tool[0].p95_ms, 20.0);
}

#[test]
fn fts5_and_chat_queries_stay_sub_50ms_at_10k_messages() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("bench.db")).unwrap();

    let mut batch = Vec::with_capacity(10_000);
    for i in 0..10_000 {
        let chat_idx = i % 50;
        let chat_jid = format!("15551000{:04}@s.whatsapp.net", chat_idx);
        let content = if i == 9_876 {
            "Documento técnico de arquitectura distribuida".to_string()
        } else {
            format!("Mensaje rutinario de prueba numero {i} para benchmark de indice")
        };
        batch.push(sample_msg(
            &format!("msg-{i}"),
            &chat_jid,
            &chat_jid,
            &content,
            i as i64,
            i % 2 == 0,
        ));
    }

    store.upsert_messages_batch(&batch).unwrap();
    assert_eq!(store.stats().unwrap().messages, 10_000);

    let start_fts = Instant::now();
    let fts_results = store
        .list_messages(&MessageQuery {
            query: Some("arquitectura".to_string()),
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    let fts_elapsed = start_fts.elapsed();

    assert_eq!(fts_results.len(), 1);
    assert_eq!(fts_results[0].id, "msg-9876");
    assert!(
        fts_elapsed.as_millis() < 50,
        "FTS5 query on 10k messages took {:?} (expected < 50ms)",
        fts_elapsed
    );

    let start_chats = Instant::now();
    let chats = store
        .list_chats(None, 20, 0, true, ChatSortBy::LastActive, false)
        .unwrap();
    let chats_elapsed = start_chats.elapsed();

    assert_eq!(chats.len(), 20);
    assert!(
        chats_elapsed.as_millis() < 50,
        "list_chats on 10k messages took {:?} (expected < 50ms)",
        chats_elapsed
    );
}

#[test]
fn allow_chats_pushdown_preserves_pagination_and_lid_equivalence() {
    use std::collections::HashSet;

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("scoped.db")).unwrap();

    let allowed_pn = "15550002222@s.whatsapp.net";
    let allowed_lid = "100000000000001@lid";
    store.upsert_lid_mapping(allowed_lid, allowed_pn).unwrap();

    // Oldest chat (#25) is stored under @lid
    store
        .upsert_message(&sample_msg(
            "m-oldest-lid",
            allowed_lid,
            allowed_lid,
            "Mensaje permitido en LID",
            1,
            false,
        ))
        .unwrap();

    // 24 newer chats from disallowed contacts
    for i in 1..=24 {
        let jid = format!("15550003{:03}@s.whatsapp.net", i);
        store
            .upsert_message(&sample_msg(
                &format!("m-other-{i}"),
                &jid,
                &jid,
                "Ruido externo",
                100 + i,
                false,
            ))
            .unwrap();
    }

    let allowed_set = HashSet::from([allowed_pn.to_string()]);

    let scoped_chats = store
        .list_chats_scoped(
            None,
            5,
            0,
            true,
            ChatSortBy::LastActive,
            false,
            Some(&allowed_set),
        )
        .unwrap();
    assert_eq!(scoped_chats.len(), 1);
    assert_eq!(scoped_chats[0].jid, allowed_lid);

    let scoped_msgs = store
        .list_messages(&MessageQuery {
            allowed_chats: Some(allowed_set),
            limit: 5,
            page: 0,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(scoped_msgs.len(), 1);
    assert_eq!(scoped_msgs[0].id, "m-oldest-lid");
}

#[test]
fn bidirectional_lid_equivalence_purges_deleted_fts_and_resolves_edits_and_lookups() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("bidir_lid.db")).unwrap();

    let pn_jid = "15550002222@s.whatsapp.net";
    let lid_jid = "100000000000001@lid";
    store.upsert_lid_mapping(lid_jid, pn_jid).unwrap();

    // Stored under @lid, mutated using @s.whatsapp.net
    store
        .upsert_message(&sample_msg(
            "m-lid-1",
            lid_jid,
            lid_jid,
            "Clave confidencial inicial",
            10,
            true,
        ))
        .unwrap();

    store
        .upsert_reaction(pn_jid, "m-lid-1", pn_jid, "✅", Utc::now())
        .unwrap();
    assert_eq!(store.get_reactions(pn_jid, "m-lid-1").unwrap().len(), 1);

    store
        .apply_message_edit(pn_jid, "m-lid-1", "Clave confidencial actualizada")
        .unwrap();
    let edited = store
        .get_message_by_id_and_chat("m-lid-1", pn_jid)
        .unwrap()
        .unwrap();
    assert!(edited.is_edited);
    assert_eq!(edited.content, "Clave confidencial actualizada");
    assert_eq!(edited.reactions.len(), 1);

    store
        .upsert_reaction(pn_jid, "m-lid-1", lid_jid, "", Utc::now())
        .unwrap();
    assert!(store.get_reactions(lid_jid, "m-lid-1").unwrap().is_empty());

    // Revoking via @s.whatsapp.net purges the @lid row and its FTS5 tokens
    store.mark_message_deleted(pn_jid, "m-lid-1").unwrap();
    let deleted = store
        .get_message_by_id_and_chat("m-lid-1", lid_jid)
        .unwrap()
        .unwrap();
    assert!(deleted.is_deleted);
    assert!(deleted.content.is_empty());
    let fts_after = store
        .list_messages(&MessageQuery {
            query: Some("confidencial".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(fts_after.is_empty());

    // Stored under @s.whatsapp.net, queried using @lid
    store
        .upsert_message(&sample_msg(
            "m-pn-2",
            pn_jid,
            pn_jid,
            "Mensaje almacenado en PN",
            50,
            false,
        ))
        .unwrap();
    assert_eq!(
        store
            .get_message_by_id_and_chat("m-pn-2", lid_jid)
            .unwrap()
            .unwrap()
            .id,
        "m-pn-2"
    );
    assert_eq!(
        store.get_last_interaction(lid_jid).unwrap().unwrap().id,
        "m-pn-2"
    );
}

#[test]
fn chat_state_unread_archived_pinned_starred_and_locked_invisibility() {
    use whatsapp_mcp_rs::domain::models::ChatListQuery;

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("state.db")).unwrap();

    let alice_pn = "15551110001@s.whatsapp.net";
    let bob_pn = "15551110002@s.whatsapp.net";
    let secret_pn = "15551110003@s.whatsapp.net";
    let secret_lid = "9990000000001@lid";
    store.upsert_lid_mapping(secret_lid, secret_pn).unwrap();

    // Live inbound messages increment unread_count once per unique message ID
    let m1 = sample_msg("a1", alice_pn, alice_pn, "Hola Alice 1", 10, false);
    let m2 = sample_msg("a2", alice_pn, alice_pn, "Hola Alice 2", 20, false);
    store.upsert_live_message(&m1).unwrap();
    store.upsert_live_message(&m1).unwrap(); // duplicate must not double-count
    store.upsert_live_message(&m2).unwrap();

    let alice = store.get_chat(alice_pn, true).unwrap().unwrap();
    assert_eq!(alice.unread_count, 2);
    assert!(!alice.marked_as_unread);

    // Self reply clears unread_count
    let m3 = sample_msg("a3", alice_pn, alice_pn, "Respuesta mía", 30, true);
    store.upsert_live_message(&m3).unwrap();
    let alice_after = store.get_chat(alice_pn, true).unwrap().unwrap();
    assert_eq!(alice_after.unread_count, 0);

    // Bob has unread + archived + pinned + starred message
    let b1 = sample_msg("b1", bob_pn, bob_pn, "Mensaje importante Bob", 15, false);
    store.upsert_live_message(&b1).unwrap();
    store.set_chat_archived(bob_pn, true).unwrap();
    store.set_chat_pinned(bob_pn, true).unwrap();
    store.set_message_starred(bob_pn, "b1", true).unwrap();

    let unread_chats = store
        .list_chats_query(&ChatListQuery {
            unread_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(unread_chats.len(), 1);
    assert_eq!(unread_chats[0].jid, bob_pn);
    assert!(unread_chats[0].is_archived);
    assert!(unread_chats[0].is_pinned);

    let non_archived = store
        .list_chats_query(&ChatListQuery {
            include_archived: false,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(non_archived.len(), 1);
    assert_eq!(non_archived[0].jid, alice_pn);

    let starred = store
        .list_messages(&MessageQuery {
            starred_only: true,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(starred.len(), 1);
    assert_eq!(starred[0].id, "b1");
    assert!(starred[0].is_starred);

    // Locked chat stored under @lid must be 100% invisible across ALL sibling read paths
    let s1 = sample_msg(
        "s1",
        secret_lid,
        secret_lid,
        "Secreto ultraconfidencial",
        50,
        false,
    );
    store.upsert_live_message(&s1).unwrap();
    store
        .upsert_contact(whatsapp_mcp_rs::storage::sqlite::UpsertContact {
            jid: secret_pn,
            phone: "15551110003",
            push_name: Some("Contacto Oculto"),
            full_name: Some("Contacto Oculto"),
        })
        .unwrap();
    store.set_chat_locked(secret_pn, true).unwrap();
    assert!(store.is_chat_locked(secret_lid).unwrap());
    assert!(store.is_chat_locked(secret_pn).unwrap());

    // 1) list_chats excludes locked chat
    let visible_chats = store.list_chats_query(&ChatListQuery::default()).unwrap();
    assert!(
        visible_chats
            .iter()
            .all(|c| c.jid != secret_lid && c.jid != secret_pn)
    );
    // 2) get_chat returns None for both LID and PN
    assert!(store.get_chat(secret_lid, true).unwrap().is_none());
    assert!(store.get_chat(secret_pn, true).unwrap().is_none());
    // 3) get_direct_chat_by_contact returns None
    assert!(
        store
            .get_direct_chat_by_contact("15551110003")
            .unwrap()
            .is_none()
    );
    // 4) get_contact_chats returns empty
    assert!(
        store
            .get_contact_chats(secret_pn, 20, 0)
            .unwrap()
            .is_empty()
    );
    // 5) list_messages & FTS5 search return empty
    let leaked_msgs = store
        .list_messages(&MessageQuery {
            query: Some("ultraconfidencial".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(leaked_msgs.is_empty());
    // 6) get_last_interaction returns None
    assert!(store.get_last_interaction(secret_pn).unwrap().is_none());
    // 7) get_message_context returns NotFound
    assert!(store.get_message_context("s1", 2, 2).is_err());
    // 8) search_contacts hides locked contact
    assert!(store.search_contacts("Oculto").unwrap().is_empty());

    // When unlocked (include_locked / locked_only), locked chat and message are visible
    let locked_chats = store
        .list_chats_query(&ChatListQuery {
            include_locked: true,
            locked_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(locked_chats.len(), 1);
    assert!(locked_chats[0].is_locked);
    assert_eq!(locked_chats[0].unread_count, 1);

    let unlocked_msgs = store
        .list_messages(&MessageQuery {
            query: Some("ultraconfidencial".to_string()),
            include_locked: true,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(unlocked_msgs.len(), 1);
    assert_eq!(unlocked_msgs[0].id, "s1");
}

#[test]
fn persists_calls_statuses_polls_and_events_with_lock_filtering() {
    use whatsapp_mcp_rs::domain::models::CallRecord;
    use whatsapp_mcp_rs::storage::sqlite::{StoredEvent, StoredPoll, StoredPollVote};

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("extended.db")).unwrap();

    let visible_jid = "15552220001@s.whatsapp.net";
    let locked_jid = "15552220002@s.whatsapp.net";
    store.set_chat_locked(locked_jid, true).unwrap();

    // Calls: missed + incoming, locked caller hidden unless unlocked
    store
        .upsert_call(&CallRecord {
            call_id: "c1".to_string(),
            caller_jid: visible_jid.to_string(),
            caller_name: Some("Ana".to_string()),
            group_jid: None,
            is_video: false,
            is_group: false,
            status: "missed".to_string(),
            timestamp: Utc::now(),
        })
        .unwrap();
    store
        .upsert_call(&CallRecord {
            call_id: "c2".to_string(),
            caller_jid: locked_jid.to_string(),
            caller_name: Some("Secreto".to_string()),
            group_jid: None,
            is_video: true,
            is_group: false,
            status: "missed".to_string(),
            timestamp: Utc::now(),
        })
        .unwrap();

    let calls_locked = store.list_calls(10, 0, true, false).unwrap();
    assert_eq!(calls_locked.len(), 1);
    assert_eq!(calls_locked[0].call_id, "c1");
    let calls_unlocked = store.list_calls(10, 0, true, true).unwrap();
    assert_eq!(calls_unlocked.len(), 2);

    // Statuses filtered from status@broadcast with locked-sender invisibility
    store
        .upsert_message(&sample_msg(
            "st1",
            "status@broadcast",
            visible_jid,
            "Buen domingo!",
            100,
            false,
        ))
        .unwrap();
    store
        .upsert_message(&sample_msg(
            "st2",
            "status@broadcast",
            locked_jid,
            "Estado oculto",
            101,
            false,
        ))
        .unwrap();
    let statuses_locked = store.list_statuses(None, None, 10, 0, false).unwrap();
    assert_eq!(statuses_locked.len(), 1);
    assert_eq!(statuses_locked[0].id, "st1");
    let statuses_unlocked = store.list_statuses(None, None, 10, 0, true).unwrap();
    assert_eq!(statuses_unlocked.len(), 2);

    // Polls, poll votes, and events round-trip
    store
        .upsert_poll(&StoredPoll {
            message_id: "poll-1".to_string(),
            chat_jid: visible_jid.to_string(),
            creator_jid: visible_jid.to_string(),
            question: "Pizza o sushi?".to_string(),
            options: vec!["Pizza".to_string(), "Sushi".to_string()],
            message_secret: vec![7u8; 32],
            selectable_count: 1,
            timestamp: Utc::now(),
        })
        .unwrap();
    store
        .upsert_poll_vote(&StoredPollVote {
            poll_message_id: "poll-1".to_string(),
            chat_jid: visible_jid.to_string(),
            voter_jid: visible_jid.to_string(),
            enc_payload: vec![1, 2, 3],
            enc_iv: vec![4, 5, 6],
            timestamp: Utc::now(),
        })
        .unwrap();
    let poll = store.get_poll(visible_jid, "poll-1").unwrap().unwrap();
    assert_eq!(poll.options.len(), 2);
    assert_eq!(
        store.list_poll_votes(visible_jid, "poll-1").unwrap().len(),
        1
    );

    store
        .upsert_event(&StoredEvent {
            message_id: "ev-1".to_string(),
            chat_jid: visible_jid.to_string(),
            creator_jid: visible_jid.to_string(),
            name: "Asado".to_string(),
            message_secret: vec![9u8; 32],
            timestamp: Utc::now(),
        })
        .unwrap();
    let ev = store.get_event(visible_jid, "ev-1").unwrap().unwrap();
    assert_eq!(ev.name, "Asado");
}

#[test]
fn live_outbound_message_clears_unread_across_lid_and_pn_aliases() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("alias_unread.db")).unwrap();

    let lid = "10000000000999@lid";
    let pn = "15559990001@s.whatsapp.net";
    store.upsert_lid_mapping(lid, pn).unwrap();

    // Seed both chat rows so alias sync is exercised across LID and PN rows
    store
        .upsert_live_message(&sample_msg("in-1", lid, lid, "Hola desde LID", 10, false))
        .unwrap();
    store
        .upsert_live_message(&sample_msg("in-2", pn, pn, "Segundo mensaje", 11, false))
        .unwrap();

    let before_lid = store.get_chat(lid, false).unwrap().unwrap();
    assert_eq!(before_lid.unread_count, 2);

    // Outbound self message on PN clears unread across BOTH PN and LID rows
    store
        .upsert_live_message(&sample_msg("out-1", pn, "me", "Respondido", 12, true))
        .unwrap();

    let after_lid = store.get_chat(lid, false).unwrap().unwrap();
    let after_pn = store.get_chat(pn, false).unwrap().unwrap();
    assert_eq!(after_lid.unread_count, 0);
    assert!(!after_lid.marked_as_unread);
    assert_eq!(after_pn.unread_count, 0);
    assert!(!after_pn.marked_as_unread);
}

#[test]
fn resolve_canonical_chat_jid_prefers_mapped_lid_and_avoids_duplicate_chats() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("canonical_jid.db")).unwrap();

    let lid = "132199647035457@lid";
    let pn = "56944423580@s.whatsapp.net";
    store.upsert_lid_mapping(lid, pn).unwrap();

    // Even before any chat row exists, mapped PN resolves to its LID
    assert_eq!(
        store.resolve_canonical_chat_jid("56944423580").unwrap(),
        lid
    );
    assert_eq!(store.resolve_canonical_chat_jid(pn).unwrap(), lid);
    assert_eq!(store.resolve_canonical_chat_jid(lid).unwrap(), lid);

    // When both PN and LID chat rows exist, LID is still preferred
    store
        .upsert_message(&sample_msg("m1", lid, lid, "Desde LID", 10, true))
        .unwrap();
    store
        .upsert_message(&sample_msg("m2", pn, pn, "Desde PN", 20, true))
        .unwrap();
    assert_eq!(store.resolve_canonical_chat_jid(pn).unwrap(), lid);

    // Unmapped phone numbers keep @s.whatsapp.net and groups stay unchanged
    assert_eq!(
        store.resolve_canonical_chat_jid("56911112222").unwrap(),
        "56911112222@s.whatsapp.net"
    );
    assert_eq!(
        store
            .resolve_canonical_chat_jid("120363000000000@g.us")
            .unwrap(),
        "120363000000000@g.us"
    );
}

#[test]
fn read_own_lid_from_session_db_strips_device_suffix() {
    let dir = TempDir::new().unwrap();
    let sess_path = dir.path().join("session.db");
    let conn = rusqlite::Connection::open(&sess_path).unwrap();
    conn.execute(
        "CREATE TABLE device (id INTEGER PRIMARY KEY, lid TEXT, pn TEXT)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO device (id, lid, pn) VALUES (1, '132199647035457:30@lid', '56944423580:30@s.whatsapp.net')",
        [],
    )
    .unwrap();

    assert_eq!(
        SqliteMessageStore::read_own_lid_from_session_db(&sess_path).as_deref(),
        Some("132199647035457@lid")
    );
    assert_eq!(
        SqliteMessageStore::read_own_pn_from_session_db(&sess_path).as_deref(),
        Some("56944423580@s.whatsapp.net")
    );
}

#[test]
fn persists_migrates_and_clears_sticker_audio_metadata() {
    use whatsapp_mcp_rs::domain::models::StickerAudioMeta;

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy_messages.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE chats (
                jid TEXT PRIMARY KEY,
                name TEXT,
                is_group INTEGER NOT NULL DEFAULT 0,
                last_message_time INTEGER,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE messages (
                id TEXT NOT NULL,
                chat_jid TEXT NOT NULL,
                sender TEXT NOT NULL,
                content TEXT NOT NULL DEFAULT '',
                timestamp INTEGER NOT NULL,
                is_from_me INTEGER NOT NULL DEFAULT 0,
                media_type TEXT,
                filename TEXT,
                mime_type TEXT,
                direct_path TEXT,
                media_url TEXT,
                media_key BLOB,
                file_sha256 BLOB,
                file_enc_sha256 BLOB,
                file_length INTEGER,
                PRIMARY KEY (id, chat_jid)
            );",
        )
        .unwrap();
    }

    let store = SqliteMessageStore::open(&db_path).unwrap();
    let chat = "56944423580@s.whatsapp.net";
    let mut msg = sample_msg("stk-aud-1", chat, chat, "[Audio Sticker]", 0, false);
    msg.media_type = Some("sticker".to_string());
    msg.mime_type = Some("image/webp".to_string());
    msg.direct_path = Some("/v/stk".to_string());
    msg.media_url = Some("https://mmg.whatsapp.net/stk".to_string());
    msg.media_key = Some(vec![1u8; 32]);
    msg.file_sha256 = Some(vec![2u8; 32]);
    msg.file_enc_sha256 = Some(vec![3u8; 32]);
    msg.file_length = Some(4096);
    msg.sticker_audio = Some(Box::new(StickerAudioMeta {
        url: Some("https://mmg.whatsapp.net/aud".to_string()),
        direct_path: Some("/v/aud".to_string()),
        media_key: Some(vec![4u8; 32]),
        file_sha256: Some(vec![5u8; 32]),
        file_enc_sha256: Some(vec![6u8; 32]),
        file_length: Some(2048),
        mime_type: Some("audio/ogg; codecs=opus".to_string()),
        media_key_timestamp: Some(1_700_000_000),
        seconds: Some(2),
    }));
    store.upsert_message(&msg).unwrap();

    let fetched = store
        .get_message_by_id_and_chat("stk-aud-1", chat)
        .unwrap()
        .expect("stored audio sticker");
    assert!(fetched.has_sticker_audio);
    assert_eq!(
        fetched
            .sticker_audio
            .as_ref()
            .and_then(|a| a.direct_path.as_deref()),
        Some("/v/aud")
    );
    let json_out = serde_json::to_value(&fetched).unwrap();
    assert_eq!(json_out["has_sticker_audio"], serde_json::json!(true));
    assert!(json_out.get("sticker_audio").is_none());

    store.mark_message_deleted(chat, "stk-aud-1").unwrap();
    let deleted = store
        .get_message_by_id_and_chat("stk-aud-1", chat)
        .unwrap()
        .expect("deleted row");
    assert!(deleted.is_deleted);
    assert!(!deleted.has_sticker_audio);
    assert!(deleted.sticker_audio.is_none());
}

#[test]
fn migrates_legacy_fts5_to_index_filenames_and_supports_bm25_or_prefix_name_and_media_filters() {
    use whatsapp_mcp_rs::domain::models::MessageSortBy;

    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("legacy_fts.db");

    {
        let _ = SqliteMessageStore::open(&db_path).unwrap();
        let raw_conn = rusqlite::Connection::open(&db_path).unwrap();
        raw_conn
            .execute_batch(
                r#"
                DROP TRIGGER IF EXISTS messages_ai;
                DROP TRIGGER IF EXISTS messages_ad;
                DROP TRIGGER IF EXISTS messages_au;
                DROP TABLE IF EXISTS messages_fts;
                CREATE VIRTUAL TABLE messages_fts USING fts5(
                    content,
                    content='messages',
                    content_rowid='rowid',
                    tokenize='unicode61 remove_diacritics 2'
                );
                INSERT INTO chats (jid, name, is_group, last_message_time, updated_at)
                VALUES ('56911112222@s.whatsapp.net', 'Carolina Rojas', 0, 1700000100, 1700000100);
                INSERT INTO messages (id, chat_jid, sender, content, timestamp, is_from_me, media_type, filename, mime_type)
                VALUES ('legacy-doc-1', '56911112222@s.whatsapp.net', '56911112222@s.whatsapp.net', '[Document]', 1700000100, 0, 'document', 'Contrato_Arriendo_2026.pdf', 'application/pdf');
                INSERT INTO messages_fts (rowid, content) VALUES (1, '[Document]');
                "#,
            )
            .unwrap();
    }

    let store = SqliteMessageStore::open(&db_path).unwrap();
    store
        .upsert_contact(UpsertContact {
            jid: "56911112222@s.whatsapp.net",
            phone: "56911112222",
            push_name: Some("Caro"),
            full_name: Some("Carolina Rojas"),
        })
        .unwrap();

    let by_filename_prefix = store
        .list_messages(&MessageQuery {
            query: Some("arriend".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_filename_prefix.len(), 1);
    assert_eq!(by_filename_prefix[0].id, "legacy-doc-1");

    let newer_weak = sample_msg(
        "m-weak",
        "56911112222@s.whatsapp.net",
        "56911112222@s.whatsapp.net",
        "Texto largo con una mención aislada de presupuesto al pasar en una charla.",
        600,
        true,
    );
    store.upsert_message(&newer_weak).unwrap();

    let mut older_strong = sample_msg(
        "m-strong",
        "56911112222@s.whatsapp.net",
        "56911112222@s.whatsapp.net",
        "Presupuesto oficial aprobado: presupuesto Q1 y presupuesto Q2.",
        60,
        false,
    );
    older_strong.media_type = Some("document".to_string());
    older_strong.filename = Some("Presupuesto_2026.xlsx".to_string());
    older_strong.mime_type =
        Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string());
    store.upsert_message(&older_strong).unwrap();

    let recent_order = store
        .list_messages(&MessageQuery {
            query: Some("presupuest".to_string()),
            sort_by: MessageSortBy::Recent,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(recent_order[0].id, "m-weak");

    let bm25_order = store
        .list_messages(&MessageQuery {
            query: Some("presupuest".to_string()),
            sort_by: MessageSortBy::Relevance,
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(bm25_order[0].id, "m-strong");

    let or_and_exclude = store
        .list_messages(&MessageQuery {
            query: Some("arriendo OR presupuesto -charla".to_string()),
            chat_jid: Some("carolina rojas".to_string()),
            from_me: Some(false),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(or_and_exclude.len(), 2);

    let pdf_only = store
        .list_messages(&MessageQuery {
            media_type: Some("pdf".to_string()),
            sender_phone_number: Some("Carolina".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(pdf_only.len(), 1);
    assert_eq!(pdf_only[0].id, "legacy-doc-1");

    store
        .set_chat_locked("56911112222@s.whatsapp.net", true)
        .unwrap();
    let locked_by_name = store
        .list_messages(&MessageQuery {
            chat_jid: Some("Carolina Rojas".to_string()),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(locked_by_name.is_empty());
}

/// Regression tests for FTS5 negation, leading exclusion, compound exclusion, and OR NOT precedence.
#[test]
fn fts5_search_handles_negation_and_or_not_precedence() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("fts_neg.db")).unwrap();
    let chat = "56922223333@s.whatsapp.net";

    store
        .upsert_message(&sample_msg("n1", chat, chat, "spam factura", 10, false))
        .unwrap();
    store
        .upsert_message(&sample_msg("n2", chat, chat, "solo factura", 20, false))
        .unwrap();
    store
        .upsert_message(&sample_msg(
            "n3",
            chat,
            chat,
            "factura contrato_viejo",
            30,
            false,
        ))
        .unwrap();
    store
        .upsert_message(&sample_msg("n4", chat, chat, "factura nueva", 40, false))
        .unwrap();
    store
        .upsert_message(&sample_msg(
            "n5",
            chat,
            chat,
            "arriendo y charla",
            50,
            false,
        ))
        .unwrap();
    store
        .upsert_message(&sample_msg("n6", chat, chat, "arriendo limpio", 60, false))
        .unwrap();
    store
        .upsert_message(&sample_msg(
            "n7",
            chat,
            chat,
            "presupuesto limpio",
            70,
            false,
        ))
        .unwrap();

    let leading_exclude = store
        .list_messages(&MessageQuery {
            query: Some("-spam factura".to_string()),
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    let leading_ids: Vec<&str> = leading_exclude.iter().map(|m| m.id.as_str()).collect();
    assert!(
        leading_ids.contains(&"n2"),
        "expected 'solo factura' in leading exclude results: {leading_ids:?}"
    );
    assert!(
        !leading_ids.contains(&"n1"),
        "expected 'spam factura' excluded in leading exclude results: {leading_ids:?}"
    );

    let purely_negative = store
        .list_messages(&MessageQuery {
            query: Some("-spam".to_string()),
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    assert!(
        !purely_negative.iter().any(|m| m.id == "n1"),
        "purely negative query must not return message containing 'spam'"
    );

    let compound_exclude = store
        .list_messages(&MessageQuery {
            query: Some("-contrato_viejo factura".to_string()),
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    let compound_ids: Vec<&str> = compound_exclude.iter().map(|m| m.id.as_str()).collect();
    assert!(
        !compound_ids.contains(&"n3"),
        "compound exclusion must exclude 'factura contrato_viejo': {compound_ids:?}"
    );
    assert!(
        compound_ids.contains(&"n4"),
        "compound exclusion must keep 'factura nueva' without requiring 'viejo': {compound_ids:?}"
    );

    let precedence = store
        .list_messages(&MessageQuery {
            query: Some("arriendo OR presupuesto -charla".to_string()),
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    let prec_ids: Vec<&str> = precedence.iter().map(|m| m.id.as_str()).collect();
    assert!(
        !prec_ids.contains(&"n5"),
        "OR NOT precedence must exclude 'arriendo y charla': {prec_ids:?}"
    );
    assert!(
        prec_ids.contains(&"n6"),
        "OR NOT precedence must include 'arriendo limpio': {prec_ids:?}"
    );
    assert!(
        prec_ids.contains(&"n7"),
        "OR NOT precedence must include 'presupuesto limpio': {prec_ids:?}"
    );
}

/// Regression test ensuring FTS5 supports leading negated exact phrases combined with positive terms.
#[test]
fn fts5_handles_negated_exact_phrase_with_leading_minus() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("fts_neg_phrase.db")).unwrap();
    let chat = "56933334444@s.whatsapp.net";

    store
        .upsert_message(&sample_msg(
            "p1",
            chat,
            chat,
            "borrador secreto factura",
            10,
            false,
        ))
        .unwrap();
    store
        .upsert_message(&sample_msg(
            "p2",
            chat,
            chat,
            "entrega final factura",
            20,
            false,
        ))
        .unwrap();

    let rows = store
        .list_messages(&MessageQuery {
            query: Some("-\"borrador secreto\" factura".to_string()),
            limit: 20,
            ..Default::default()
        })
        .unwrap();
    let ids: Vec<&str> = rows.iter().map(|m| m.id.as_str()).collect();
    assert!(
        ids.contains(&"p2"),
        "expected 'entrega final factura' to be returned: {ids:?}"
    );
    assert!(
        !ids.contains(&"p1"),
        "expected 'borrador secreto factura' to be excluded: {ids:?}"
    );
}

/// Regression test ensuring cancelled scheduled outbox rows are never overwritten by worker transitions.
#[test]
fn outbox_mark_sent_and_retry_never_overwrite_cancelled_row() {
    use whatsapp_mcp_rs::storage::sqlite::EnqueueScheduledMessage;

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("outbox_cancel.db")).unwrap();

    let row = store
        .enqueue_scheduled_message(EnqueueScheduledMessage {
            recipient: "56944445555@s.whatsapp.net",
            recipient_name: Some("Peer"),
            message: "scheduled payload",
            reply_to_message_id: None,
            mentions: &[],
            send_at: Utc::now() + Duration::minutes(5),
        })
        .unwrap();

    let cancelled = store.cancel_scheduled_message(&row.id).unwrap();
    assert_eq!(cancelled.status, "cancelled");

    store
        .mark_scheduled_sent(&row.id, Some("WA-SENT-999"))
        .unwrap();
    let after_sent = store.get_scheduled_message(&row.id).unwrap().unwrap();
    assert_eq!(
        after_sent.status, "cancelled",
        "mark_scheduled_sent must not overwrite cancelled row"
    );
    assert!(
        after_sent.sent_message_id.is_none(),
        "mark_scheduled_sent must not populate sent_message_id on cancelled row"
    );

    store
        .mark_scheduled_retry_or_failed(&row.id, "network timeout", 3, 10)
        .unwrap();
    let after_retry = store.get_scheduled_message(&row.id).unwrap().unwrap();
    assert_eq!(
        after_retry.status, "cancelled",
        "mark_scheduled_retry_or_failed must not overwrite cancelled row"
    );
    assert!(
        after_retry.sent_message_id.is_none(),
        "mark_scheduled_retry_or_failed must not populate sent_message_id on cancelled row"
    );
}

/// Regression test ensuring relevance ordering with include_locked=false is invariant to locked-chat corpus frequency.
#[test]
fn restricted_relevance_search_order_is_invariant_to_locked_chat_messages() {
    use whatsapp_mcp_rs::domain::models::MessageSortBy;

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("fts_idf_oracle.db")).unwrap();
    let visible_jid = "56955556666@s.whatsapp.net";
    let locked_jid = "56955557777@s.whatsapp.net";

    store
        .upsert_message(&sample_msg(
            "m_alpha",
            visible_jid,
            visible_jid,
            "alpha",
            100,
            false,
        ))
        .unwrap();
    store
        .upsert_message(&sample_msg(
            "m_beta",
            visible_jid,
            visible_jid,
            "beta",
            200,
            false,
        ))
        .unwrap();

    let before_ids: Vec<String> = store
        .list_messages(&MessageQuery {
            query: Some("alpha OR beta".to_string()),
            sort_by: MessageSortBy::Relevance,
            include_locked: false,
            limit: 10,
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(before_ids.len(), 2);

    store.set_chat_locked(locked_jid, true).unwrap();
    for i in 0..20 {
        store
            .upsert_message(&sample_msg(
                &format!("m_locked_{i}"),
                locked_jid,
                locked_jid,
                "beta",
                300 + i,
                false,
            ))
            .unwrap();
    }

    let after_ids: Vec<String> = store
        .list_messages(&MessageQuery {
            query: Some("alpha OR beta".to_string()),
            sort_by: MessageSortBy::Relevance,
            include_locked: false,
            limit: 10,
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .map(|m| m.id)
        .collect();
    assert_eq!(
        after_ids, before_ids,
        "locked-chat messages must not shift relevance ordering for visible search results"
    );
}
