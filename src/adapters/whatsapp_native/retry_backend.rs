//! Transparent `whatsapp-rust` storage backend decorator wrapping outbound self-chat
//! retry payloads in `DeviceSentMessage` so `whatsapp-rust 0.9.0` pairwise retransmissions
//! to primary iOS and Android devices never stall on `Waiting for this message`.

mod app_sync_store;
mod protocol_store;
mod signal_store;

use std::sync::RwLock;

use async_trait::async_trait;
use whatsapp_rust::prelude::{Jid, SqliteStore};
use whatsapp_rust::wacore::messages::wrap_device_sent;
use whatsapp_rust::wacore::stats::StorageResourceReport;
use whatsapp_rust::wacore::store::Device as CoreDevice;
use whatsapp_rust::wacore::store::error::Result as StoreResult;
use whatsapp_rust::wacore::store::traits::{
    DeviceStore, LidPnMappingEntry, MsgSecretEntry, MsgSecretStore, ProtocolStore,
    StoredMessageSecret, WasaApplyResult, WasaHydratedRoot, WasaRootUpdate,
};
use whatsapp_rust::waproto::codec::{message_decode, message_to_vec};

/// Tracks the paired own PN and LID base user identifiers for self-chat detection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct OwnAccountUsers {
    pn_user: Option<String>,
    lid_user: Option<String>,
}

impl OwnAccountUsers {
    fn update_from_device(&mut self, device: &CoreDevice) {
        if let Some(ref pn) = device.pn {
            let base = pn.user_base().trim();
            if !base.is_empty() {
                self.pn_user = Some(base.to_string());
            }
        }
        if let Some(ref lid) = device.lid {
            let base = lid.user_base().trim();
            if !base.is_empty() {
                self.lid_user = Some(base.to_string());
            }
        }
    }

    fn update_from_lid_mapping(&mut self, entry: &LidPnMappingEntry) {
        let pn = entry.phone_number.trim();
        let lid = entry.lid.trim();
        if pn.is_empty() || lid.is_empty() {
            return;
        }
        if self.pn_user.as_deref() == Some(pn) {
            self.lid_user = Some(lid.to_string());
        } else if self.lid_user.as_deref() == Some(lid) {
            self.pn_user = Some(pn.to_string());
        }
    }

    fn matches_self_chat(&self, jid: &Jid) -> bool {
        let base = jid.user_base();
        if jid.server.is_pn_family() {
            self.pn_user.as_deref() == Some(base)
        } else if jid.server.is_lid_family() {
            self.lid_user.as_deref() == Some(base)
        } else {
            false
        }
    }
}

/// Storage backend decorator around [`SqliteStore`] ensuring self-chat `sent_messages`
/// payloads carry the `DeviceSentMessage` envelope required by mobile clients on retry.
pub(super) struct SelfChatRetryBackend {
    inner: SqliteStore,
    own_users: RwLock<OwnAccountUsers>,
}

impl SelfChatRetryBackend {
    /// Initializes the decorator and seeds the paired account PN/LID from [`SqliteStore`].
    pub(super) async fn new(inner: SqliteStore) -> Self {
        let mut users = OwnAccountUsers::default();
        if let Ok(Some(device)) = DeviceStore::load(&inner).await {
            users.update_from_device(&device);
        }
        if (users.pn_user.is_some() ^ users.lid_user.is_some())
            && let Some(ref pn) = users.pn_user.clone()
            && let Ok(Some(mapping)) = ProtocolStore::get_pn_mapping(&inner, pn).await
        {
            users.update_from_lid_mapping(&mapping);
        }
        if (users.pn_user.is_some() ^ users.lid_user.is_some())
            && let Some(ref lid) = users.lid_user.clone()
            && let Ok(Some(mapping)) = ProtocolStore::get_lid_mapping(&inner, lid).await
        {
            users.update_from_lid_mapping(&mapping);
        }
        Self {
            inner,
            own_users: RwLock::new(users),
        }
    }

    fn sync_device_identity(&self, device: &CoreDevice) {
        let mut guard = match self.own_users.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.update_from_device(device);
    }

    fn sync_lid_mapping(&self, entry: &LidPnMappingEntry) {
        let mut guard = match self.own_users.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.update_from_lid_mapping(entry);
    }

    fn resolve_self_destination(&self, chat_jid: &str) -> Option<String> {
        let parsed: Jid = chat_jid.trim().parse().ok()?;
        let is_self = {
            let guard = match self.own_users.read() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.matches_self_chat(&parsed)
        };
        is_self.then(|| parsed.to_non_ad_string())
    }

    fn maybe_wrap_self_payload(&self, chat_jid: &str, payload: &[u8]) -> Option<Vec<u8>> {
        let destination = self.resolve_self_destination(chat_jid)?;
        wrap_self_chat_sent_payload(&destination, payload)
    }
}

/// Wraps a raw serialized `wa::Message` in `DeviceSentMessage` when `payload` is a standard
/// unprefixed protobuf message that is not already wrapped.
pub(super) fn wrap_self_chat_sent_payload(
    destination_jid: &str,
    payload: &[u8],
) -> Option<Vec<u8>> {
    if payload.is_empty() || payload[0] == 0 {
        return None;
    }
    let decoded = message_decode(payload).ok()?;
    if decoded.device_sent_message.is_set() {
        return None;
    }
    let wrapped = wrap_device_sent(decoded, destination_jid.to_string());
    Some(message_to_vec(&wrapped))
}

#[async_trait]
impl MsgSecretStore for SelfChatRetryBackend {
    async fn put_msg_secrets(&self, entries: Vec<MsgSecretEntry>) -> StoreResult<usize> {
        MsgSecretStore::put_msg_secrets(&self.inner, entries).await
    }

    async fn get_stored_msg_secret(
        &self,
        chat: &str,
        sender: &str,
        msg_id: &str,
    ) -> StoreResult<Option<StoredMessageSecret>> {
        MsgSecretStore::get_stored_msg_secret(&self.inner, chat, sender, msg_id).await
    }

    async fn delete_expired_msg_secrets(&self, cutoff_timestamp: i64) -> StoreResult<u32> {
        MsgSecretStore::delete_expired_msg_secrets(&self.inner, cutoff_timestamp).await
    }

    fn supports_wasa_active_root(&self) -> bool {
        MsgSecretStore::supports_wasa_active_root(&self.inner)
    }

    async fn get_wasa_active_root_with_secret(
        &self,
        bot_jid: &str,
    ) -> StoreResult<Option<WasaHydratedRoot>> {
        MsgSecretStore::get_wasa_active_root_with_secret(&self.inner, bot_jid).await
    }

    async fn apply_wasa_root_update(
        &self,
        bot_jid: &str,
        update: &WasaRootUpdate,
        now: i64,
    ) -> StoreResult<WasaApplyResult> {
        MsgSecretStore::apply_wasa_root_update(&self.inner, bot_jid, update, now).await
    }
}

#[async_trait]
impl DeviceStore for SelfChatRetryBackend {
    async fn save(&self, device: &CoreDevice) -> StoreResult<()> {
        self.sync_device_identity(device);
        DeviceStore::save(&self.inner, device).await
    }

    async fn load(&self) -> StoreResult<Option<CoreDevice>> {
        let loaded = DeviceStore::load(&self.inner).await?;
        if let Some(ref device) = loaded {
            self.sync_device_identity(device);
        }
        Ok(loaded)
    }

    async fn exists(&self) -> StoreResult<bool> {
        DeviceStore::exists(&self.inner).await
    }

    async fn create(&self) -> StoreResult<i32> {
        DeviceStore::create(&self.inner).await
    }

    async fn snapshot_db(&self, name: &str, extra_content: Option<&[u8]>) -> StoreResult<()> {
        DeviceStore::snapshot_db(&self.inner, name, extra_content).await
    }

    async fn resource_report(&self) -> StorageResourceReport {
        DeviceStore::resource_report(&self.inner).await
    }

    async fn maintenance(&self) -> StoreResult<()> {
        DeviceStore::maintenance(&self.inner).await
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;
    use whatsapp_rust::prelude::MessageBuilderExt;
    use whatsapp_rust::protobuf::MessageField;
    use whatsapp_rust::wacore::send::{media_type_from_message, stanza_type_from_message};
    use whatsapp_rust::waproto::whatsapp as wa;

    use super::*;

    #[tokio::test]
    async fn wraps_self_chat_pn_and_lid_retries_in_dsm_and_leaves_peers_unwrapped() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("session.db");
        let raw = SqliteStore::open(db_path.to_str().unwrap()).await.unwrap();
        DeviceStore::create(&raw).await.unwrap();

        ProtocolStore::store_sent_message(
            &raw,
            "132199647035457@lid",
            "PRE_EXISTING_SELF",
            &message_to_vec(&wa::Message::text("previo sin envolver")),
        )
        .await
        .unwrap();

        let backend = SelfChatRetryBackend::new(raw).await;
        {
            let mut guard = backend.own_users.write().unwrap();
            guard.pn_user = Some("56944423580".to_string());
            guard.lid_user = Some("132199647035457".to_string());
        }

        let pre_existing =
            ProtocolStore::get_sent_message(&backend, "132199647035457@lid", "PRE_EXISTING_SELF")
                .await
                .unwrap()
                .unwrap();
        let pre_decoded = message_decode(&pre_existing).unwrap();
        let pre_dsm = pre_decoded.device_sent_message.as_option().unwrap();
        assert_eq!(
            pre_dsm.destination_jid.as_deref(),
            Some("132199647035457@lid")
        );
        assert_eq!(
            pre_dsm
                .message
                .as_option()
                .and_then(|m| m.conversation.as_deref()),
            Some("previo sin envolver")
        );

        let mut msg_with_mci = wa::Message::default();
        let mut img = wa::message::ImageMessage::default();
        img.mimetype = Some("image/jpeg".to_string());
        img.caption = Some("nota propia".to_string());
        msg_with_mci.image_message = MessageField::some(img);
        let mut mci = wa::MessageContextInfo::default();
        mci.message_secret = Some(vec![7u8; 32]);
        msg_with_mci.message_context_info = MessageField::some(mci);

        ProtocolStore::store_sent_message(
            &backend,
            "56944423580@s.whatsapp.net",
            "SELF_IMG_1",
            &message_to_vec(&msg_with_mci),
        )
        .await
        .unwrap();

        let self_bytes =
            ProtocolStore::get_sent_message(&backend, "56944423580@s.whatsapp.net", "SELF_IMG_1")
                .await
                .unwrap()
                .unwrap();
        let self_decoded = message_decode(&self_bytes).unwrap();
        assert_eq!(
            self_decoded
                .message_context_info
                .as_option()
                .and_then(|c| c.message_secret.as_deref()),
            Some(&[7u8; 32][..])
        );
        let dsm = self_decoded.device_sent_message.as_option().unwrap();
        assert_eq!(
            dsm.destination_jid.as_deref(),
            Some("56944423580@s.whatsapp.net")
        );
        assert!(
            dsm.message
                .as_option()
                .is_some_and(|inner| inner.message_context_info.is_unset())
        );
        assert_eq!(stanza_type_from_message(&self_decoded), "media");
        assert_eq!(media_type_from_message(&self_decoded), Some("image"));
        assert!(wrap_self_chat_sent_payload("56944423580@s.whatsapp.net", &self_bytes).is_none());

        let mut prefixed = vec![0u8, 1u8, 0, 0, 0, 0, 0, 0, 0, 42];
        prefixed.extend_from_slice(&message_to_vec(&wa::Message::text("scheduled")));
        assert!(wrap_self_chat_sent_payload("132199647035457@lid", &prefixed).is_none());

        let peer_raw = message_to_vec(&wa::Message::text("hola externo"));
        ProtocolStore::store_sent_message(
            &backend,
            "15550002222@s.whatsapp.net",
            "PEER_1",
            &peer_raw,
        )
        .await
        .unwrap();
        let peer_stored =
            ProtocolStore::take_sent_message(&backend, "15550002222@s.whatsapp.net", "PEER_1")
                .await
                .unwrap()
                .unwrap();
        let peer_decoded = message_decode(&peer_stored).unwrap();
        assert!(peer_decoded.device_sent_message.is_unset());
        assert_eq!(peer_decoded.conversation.as_deref(), Some("hola externo"));

        ProtocolStore::store_sent_message(
            &backend,
            "132199647035457@g.us",
            "GROUP_COLLISION",
            &peer_raw,
        )
        .await
        .unwrap();
        let group_stored =
            ProtocolStore::take_sent_message(&backend, "132199647035457@g.us", "GROUP_COLLISION")
                .await
                .unwrap()
                .unwrap();
        assert!(
            message_decode(&group_stored)
                .unwrap()
                .device_sent_message
                .is_unset()
        );

        ProtocolStore::put_lid_mapping(
            &backend,
            &LidPnMappingEntry {
                lid: "999888777666555".to_string(),
                phone_number: "56944423580".to_string(),
                created_at: 1,
                updated_at: 2,
                learning_source: "usync".to_string(),
            },
        )
        .await
        .unwrap();

        ProtocolStore::store_sent_message(
            &backend,
            "999888777666555@lid",
            "ROTATED_SELF_1",
            &message_to_vec(&wa::Message::text("lid rotado")),
        )
        .await
        .unwrap();
        let rotated =
            ProtocolStore::take_sent_message(&backend, "999888777666555@lid", "ROTATED_SELF_1")
                .await
                .unwrap()
                .unwrap();
        let rotated_decoded = message_decode(&rotated).unwrap();
        assert_eq!(
            rotated_decoded
                .device_sent_message
                .as_option()
                .and_then(|d| d.destination_jid.as_deref()),
            Some("999888777666555@lid")
        );
    }
}
