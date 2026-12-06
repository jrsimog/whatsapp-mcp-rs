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
