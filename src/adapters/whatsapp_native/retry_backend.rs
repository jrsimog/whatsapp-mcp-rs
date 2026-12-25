//! Transparent `whatsapp-rust` storage backend decorator wrapping outbound self-chat
//! retry payloads in `DeviceSentMessage` so `whatsapp-rust 0.9.0` pairwise retransmissions
//! to primary iOS and Android devices never stall on `Waiting for this message`.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::prelude::{Jid, SqliteStore};
use whatsapp_rust::wacore::appstate::hash::HashState;
use whatsapp_rust::wacore::appstate::processor::AppStateMutationMAC;
use whatsapp_rust::wacore::messages::wrap_device_sent;
use whatsapp_rust::wacore::runtime::BoxFuture;
use whatsapp_rust::wacore::stats::StorageResourceReport;
use whatsapp_rust::wacore::store::Device as CoreDevice;
use whatsapp_rust::wacore::store::error::Result as StoreResult;
use whatsapp_rust::wacore::store::traits::{
    AppStateCommit, AppStateSyncKey, AppSyncStore, DeviceAccountTypeUpdate, DeviceListRecord,
    DeviceStore, DirectoryWrite, KyberPreKeyRow, KyberSetPlan, LidPnMappingEntry, MsgSecretEntry,
    MsgSecretStore, PackedPreKeys, PendingInboundKey, PendingInboundLease, PendingInboundMutation,
    PendingInboundPayload, PendingInboundRecord, PendingInboundRevision, PendingInboundRow,
    ProtocolStore, SignalStore, StoredMessageSecret, TcTokenEntry, WasaApplyResult,
    WasaHydratedRoot, WasaRootUpdate,
};
use whatsapp_rust::wacore::types::labels::{ChatLabelsView, LabelCommit};
use whatsapp_rust::waproto::codec::{message_decode, message_to_vec};
use whatsapp_rust::waproto::whatsapp::ADVEncryptionType;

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
impl SignalStore for SelfChatRetryBackend {
    async fn put_identity(&self, address: &str, key: [u8; 32]) -> StoreResult<()> {
        SignalStore::put_identity(&self.inner, address, key).await
    }

    async fn put_identities_batch(&self, identities: &[(Arc<str>, [u8; 32])]) -> StoreResult<()> {
        SignalStore::put_identities_batch(&self.inner, identities).await
    }

    async fn load_identity(&self, address: &str) -> StoreResult<Option<[u8; 32]>> {
        SignalStore::load_identity(&self.inner, address).await
    }

    async fn load_identities_batch(
        &self,
        addresses: &[Arc<str>],
    ) -> StoreResult<Option<Vec<(Arc<str>, [u8; 32])>>> {
        SignalStore::load_identities_batch(&self.inner, addresses).await
    }

    async fn delete_identity(&self, address: &str) -> StoreResult<()> {
        SignalStore::delete_identity(&self.inner, address).await
    }

    async fn delete_identities_batch(&self, addresses: &[Arc<str>]) -> StoreResult<()> {
        SignalStore::delete_identities_batch(&self.inner, addresses).await
    }

    async fn get_session(&self, address: &str) -> StoreResult<Option<Bytes>> {
        SignalStore::get_session(&self.inner, address).await
    }

    async fn put_session(&self, address: &str, session: &[u8]) -> StoreResult<()> {
        SignalStore::put_session(&self.inner, address, session).await
    }

    async fn put_sessions_batch(&self, sessions: &[(Arc<str>, Bytes)]) -> StoreResult<()> {
        SignalStore::put_sessions_batch(&self.inner, sessions).await
    }

    fn supports_atomic_kyber_retirement(&self) -> bool {
        SignalStore::supports_atomic_kyber_retirement(&self.inner)
    }

    async fn put_sessions_and_retire_kyber_prekeys(
        &self,
        sessions: &[(Arc<str>, Bytes)],
        consumed: &[u32],
    ) -> StoreResult<()> {
        SignalStore::put_sessions_and_retire_kyber_prekeys(&self.inner, sessions, consumed).await
    }

    async fn get_sessions_batch(
        &self,
        addresses: &[Arc<str>],
    ) -> StoreResult<Vec<(Arc<str>, Bytes)>> {
        SignalStore::get_sessions_batch(&self.inner, addresses).await
    }

    async fn delete_session(&self, address: &str) -> StoreResult<()> {
        SignalStore::delete_session(&self.inner, address).await
    }

    async fn delete_sessions_batch(&self, addresses: &[Arc<str>]) -> StoreResult<()> {
        SignalStore::delete_sessions_batch(&self.inner, addresses).await
    }

    async fn has_session(&self, address: &str) -> StoreResult<bool> {
        SignalStore::has_session(&self.inner, address).await
    }

    async fn has_signal_state_for_user(&self, user: &str) -> StoreResult<bool> {
        SignalStore::has_signal_state_for_user(&self.inner, user).await
    }

    async fn get_signal_addresses_for_user(&self, user: &str) -> StoreResult<Vec<Arc<str>>> {
        SignalStore::get_signal_addresses_for_user(&self.inner, user).await
    }

    async fn store_prekey(&self, id: u32, record: &[u8], uploaded: bool) -> StoreResult<()> {
        SignalStore::store_prekey(&self.inner, id, record, uploaded).await
    }

    async fn store_prekeys_batch(&self, keys: &[(u32, Bytes)], uploaded: bool) -> StoreResult<()> {
        SignalStore::store_prekeys_batch(&self.inner, keys, uploaded).await
    }

    async fn store_packed_prekeys(&self, keys: PackedPreKeys, uploaded: bool) -> StoreResult<()> {
        SignalStore::store_packed_prekeys(&self.inner, keys, uploaded).await
    }

    async fn load_prekey(&self, id: u32) -> StoreResult<Option<Bytes>> {
        SignalStore::load_prekey(&self.inner, id).await
    }

    async fn load_prekeys_batch(&self, ids: &[u32]) -> StoreResult<Vec<(u32, Bytes)>> {
        SignalStore::load_prekeys_batch(&self.inner, ids).await
    }

    async fn mark_prekeys_uploaded(&self, ids: &[u32]) -> StoreResult<()> {
        SignalStore::mark_prekeys_uploaded(&self.inner, ids).await
    }

    async fn remove_prekey(&self, id: u32) -> StoreResult<()> {
        SignalStore::remove_prekey(&self.inner, id).await
    }

    async fn remove_prekeys_batch(&self, ids: &[u32]) -> StoreResult<()> {
        SignalStore::remove_prekeys_batch(&self.inner, ids).await
    }

    async fn get_max_prekey_id(&self) -> StoreResult<u32> {
        SignalStore::get_max_prekey_id(&self.inner).await
    }

    async fn store_signed_prekey(&self, id: u32, record: &[u8]) -> StoreResult<()> {
        SignalStore::store_signed_prekey(&self.inner, id, record).await
    }

    async fn load_signed_prekey(&self, id: u32) -> StoreResult<Option<Vec<u8>>> {
        SignalStore::load_signed_prekey(&self.inner, id).await
    }

    async fn load_all_signed_prekeys(&self) -> StoreResult<Vec<(u32, Vec<u8>)>> {
        SignalStore::load_all_signed_prekeys(&self.inner).await
    }

    async fn remove_signed_prekey(&self, id: u32) -> StoreResult<()> {
        SignalStore::remove_signed_prekey(&self.inner, id).await
    }

    async fn put_sender_key(&self, address: &str, record: &[u8]) -> StoreResult<()> {
        SignalStore::put_sender_key(&self.inner, address, record).await
    }

    async fn put_sender_keys_batch(&self, sender_keys: &[(Arc<str>, Bytes)]) -> StoreResult<()> {
        SignalStore::put_sender_keys_batch(&self.inner, sender_keys).await
    }

    async fn get_sender_key(&self, address: &str) -> StoreResult<Option<Vec<u8>>> {
        SignalStore::get_sender_key(&self.inner, address).await
    }

    async fn delete_sender_key(&self, address: &str) -> StoreResult<()> {
        SignalStore::delete_sender_key(&self.inner, address).await
    }

    async fn delete_sender_keys_batch(&self, addresses: &[Arc<str>]) -> StoreResult<()> {
        SignalStore::delete_sender_keys_batch(&self.inner, addresses).await
    }

    fn supports_kyber_prekeys(&self) -> bool {
        SignalStore::supports_kyber_prekeys(&self.inner)
    }

    async fn store_kyber_prekeys(&self, keys: &[KyberPreKeyRow]) -> StoreResult<()> {
        SignalStore::store_kyber_prekeys(&self.inner, keys).await
    }

    async fn load_kyber_prekey(&self, id: u32) -> StoreResult<Option<KyberPreKeyRow>> {
        SignalStore::load_kyber_prekey(&self.inner, id).await
    }

    async fn mark_kyber_prekeys_uploaded(&self, ids: &[u32]) -> StoreResult<()> {
        SignalStore::mark_kyber_prekeys_uploaded(&self.inner, ids).await
    }

    async fn remove_kyber_prekeys(&self, ids: &[u32]) -> StoreResult<()> {
        SignalStore::remove_kyber_prekeys(&self.inner, ids).await
    }

    async fn load_latest_kyber_last_resort(
        &self,
        uploaded: bool,
    ) -> StoreResult<Option<KyberPreKeyRow>> {
        SignalStore::load_latest_kyber_last_resort(&self.inner, uploaded).await
    }

    async fn reserve_kyber_prekey_ids(&self, count: u32) -> StoreResult<u32> {
        SignalStore::reserve_kyber_prekey_ids(&self.inner, count).await
    }

    async fn load_kyber_set_plan(&self) -> StoreResult<Option<KyberSetPlan>> {
        SignalStore::load_kyber_set_plan(&self.inner).await
    }

    async fn set_kyber_set_plan(&self, plan: Option<KyberSetPlan>) -> StoreResult<()> {
        SignalStore::set_kyber_set_plan(&self.inner, plan).await
    }

    async fn load_pq_migrated(&self) -> StoreResult<bool> {
        SignalStore::load_pq_migrated(&self.inner).await
    }

    async fn set_pq_migrated(&self, migrated: bool) -> StoreResult<()> {
        SignalStore::set_pq_migrated(&self.inner, migrated).await
    }
}

#[async_trait]
impl AppSyncStore for SelfChatRetryBackend {
    async fn read_business_directory(&self) -> StoreResult<Option<Vec<u8>>> {
        AppSyncStore::read_business_directory(&self.inner).await
    }

    async fn replace_business_directory_if_match(
        &self,
        expected: &[u8],
        replacement: &[u8],
    ) -> StoreResult<bool> {
        AppSyncStore::replace_business_directory_if_match(&self.inner, expected, replacement).await
    }

    async fn commit_app_state_with_directory(
        &self,
        name: &str,
        state: HashState,
        commit: AppStateCommit<'_>,
        label_commit: Option<LabelCommit<'_>>,
        directory: Option<Vec<u8>>,
    ) -> StoreResult<()> {
        AppSyncStore::commit_app_state_with_directory(
            &self.inner,
            name,
            state,
            commit,
            label_commit,
            directory,
        )
        .await
    }

    async fn commit_app_state_with_directory_and_lease(
        &self,
        name: &str,
        state: HashState,
        commit: AppStateCommit<'_>,
        label_commit: Option<LabelCommit<'_>>,
        directory: Option<DirectoryWrite>,
    ) -> StoreResult<()> {
        AppSyncStore::commit_app_state_with_directory_and_lease(
            &self.inner,
            name,
            state,
            commit,
            label_commit,
            directory,
        )
        .await
    }

    async fn get_sync_key(&self, key_id: &[u8]) -> StoreResult<Option<AppStateSyncKey>> {
        AppSyncStore::get_sync_key(&self.inner, key_id).await
    }

    async fn set_sync_key(&self, key_id: &[u8], key: AppStateSyncKey) -> StoreResult<()> {
        AppSyncStore::set_sync_key(&self.inner, key_id, key).await
    }

    async fn get_version(&self, name: &str) -> StoreResult<Option<HashState>> {
        AppSyncStore::get_version(&self.inner, name).await
    }

    async fn delete_version(&self, name: &str) -> StoreResult<()> {
        AppSyncStore::delete_version(&self.inner, name).await
    }

    async fn set_version(&self, name: &str, state: HashState) -> StoreResult<()> {
        AppSyncStore::set_version(&self.inner, name, state).await
    }

    async fn put_mutation_macs(
        &self,
        name: &str,
        version: u64,
        mutations: &[AppStateMutationMAC],
    ) -> StoreResult<()> {
        AppSyncStore::put_mutation_macs(&self.inner, name, version, mutations).await
    }

    async fn get_mutation_mac(&self, name: &str, index_mac: &[u8]) -> StoreResult<Option<Vec<u8>>> {
        AppSyncStore::get_mutation_mac(&self.inner, name, index_mac).await
    }

    async fn get_mutation_macs(
        &self,
        name: &str,
        index_macs: &[[u8; 32]],
    ) -> StoreResult<HashMap<[u8; 32], Vec<u8>>> {
        AppSyncStore::get_mutation_macs(&self.inner, name, index_macs).await
    }

    async fn delete_mutation_macs(&self, name: &str, index_macs: &[Vec<u8>]) -> StoreResult<()> {
        AppSyncStore::delete_mutation_macs(&self.inner, name, index_macs).await
    }

    async fn commit_patch(
        &self,
        name: &str,
        state: HashState,
        removed_index_macs: &[Vec<u8>],
        added: &[AppStateMutationMAC],
    ) -> StoreResult<()> {
        AppSyncStore::commit_patch(&self.inner, name, state, removed_index_macs, added).await
    }

    async fn clear_mutation_macs(&self, name: &str) -> StoreResult<()> {
        AppSyncStore::clear_mutation_macs(&self.inner, name).await
    }

    async fn get_latest_sync_key_id(&self) -> StoreResult<Option<Vec<u8>>> {
        AppSyncStore::get_latest_sync_key_id(&self.inner).await
    }

    async fn commit_patch_with_labels(
        &self,
        name: &str,
        state: HashState,
        removed_index_macs: &[Vec<u8>],
        added: &[AppStateMutationMAC],
        label_commit: Option<LabelCommit<'_>>,
    ) -> StoreResult<()> {
        AppSyncStore::commit_patch_with_labels(
            &self.inner,
            name,
            state,
            removed_index_macs,
            added,
            label_commit,
        )
        .await
    }

    async fn commit_snapshot_with_labels(
        &self,
        name: &str,
        state: HashState,
        mutation_macs: &[AppStateMutationMAC],
        label_commit: Option<LabelCommit<'_>>,
    ) -> StoreResult<()> {
        AppSyncStore::commit_snapshot_with_labels(
            &self.inner,
            name,
            state,
            mutation_macs,
            label_commit,
        )
        .await
    }

    fn commit_snapshot_batch<'a>(
        &'a self,
        name: &'a str,
        state: HashState,
        mutation_macs: &'a mut Vec<AppStateMutationMAC>,
        label_commit: Option<LabelCommit<'a>>,
    ) -> BoxFuture<'a, StoreResult<()>> {
        AppSyncStore::commit_snapshot_batch(&self.inner, name, state, mutation_macs, label_commit)
    }

    async fn set_version_with_labels(
        &self,
        name: &str,
        state: HashState,
        label_commit: Option<LabelCommit<'_>>,
    ) -> StoreResult<()> {
        AppSyncStore::set_version_with_labels(&self.inner, name, state, label_commit).await
    }

    async fn read_chat_labels(&self) -> StoreResult<ChatLabelsView> {
        AppSyncStore::read_chat_labels(&self.inner).await
    }

    async fn read_all_chat_labels(&self) -> StoreResult<ChatLabelsView> {
        AppSyncStore::read_all_chat_labels(&self.inner).await
    }
}

#[async_trait]
impl ProtocolStore for SelfChatRetryBackend {
    async fn get_sender_key_devices(&self, group_jid: &str) -> StoreResult<Vec<(String, bool)>> {
        ProtocolStore::get_sender_key_devices(&self.inner, group_jid).await
    }

    async fn set_sender_key_status(
        &self,
        group_jid: &str,
        entries: &[(&str, bool)],
    ) -> StoreResult<()> {
        ProtocolStore::set_sender_key_status(&self.inner, group_jid, entries).await
    }

    async fn clear_sender_key_devices(&self, group_jid: &str) -> StoreResult<()> {
        ProtocolStore::clear_sender_key_devices(&self.inner, group_jid).await
    }

    async fn delete_sender_key_device_rows(&self, device_jids: &[&str]) -> StoreResult<()> {
        ProtocolStore::delete_sender_key_device_rows(&self.inner, device_jids).await
    }

    async fn clear_all_sender_key_devices(&self) -> StoreResult<()> {
        ProtocolStore::clear_all_sender_key_devices(&self.inner).await
    }

    async fn get_lid_mapping(&self, lid: &str) -> StoreResult<Option<LidPnMappingEntry>> {
        ProtocolStore::get_lid_mapping(&self.inner, lid).await
    }

    async fn get_pn_mapping(&self, phone: &str) -> StoreResult<Option<LidPnMappingEntry>> {
        ProtocolStore::get_pn_mapping(&self.inner, phone).await
    }

    async fn put_lid_mapping(&self, entry: &LidPnMappingEntry) -> StoreResult<()> {
        ProtocolStore::put_lid_mapping(&self.inner, entry).await?;
        self.sync_lid_mapping(entry);
        Ok(())
    }

    async fn put_lid_mappings(&self, entries: &[LidPnMappingEntry]) -> StoreResult<()> {
        ProtocolStore::put_lid_mappings(&self.inner, entries).await?;
        for entry in entries {
            self.sync_lid_mapping(entry);
        }
        Ok(())
    }

    async fn get_all_lid_mappings(&self) -> StoreResult<Vec<LidPnMappingEntry>> {
        ProtocolStore::get_all_lid_mappings(&self.inner).await
    }

    async fn save_base_key(
        &self,
        address: &str,
        message_id: &str,
        base_key: &[u8],
    ) -> StoreResult<()> {
        ProtocolStore::save_base_key(&self.inner, address, message_id, base_key).await
    }

    async fn has_same_base_key(
        &self,
        address: &str,
        message_id: &str,
        current_base_key: &[u8],
    ) -> StoreResult<bool> {
        ProtocolStore::has_same_base_key(&self.inner, address, message_id, current_base_key).await
    }

    async fn delete_base_key(&self, address: &str, message_id: &str) -> StoreResult<()> {
        ProtocolStore::delete_base_key(&self.inner, address, message_id).await
    }

    async fn delete_expired_base_keys(&self, cutoff_timestamp: i64) -> StoreResult<u32> {
        ProtocolStore::delete_expired_base_keys(&self.inner, cutoff_timestamp).await
    }

    async fn update_device_list(&self, record: DeviceListRecord) -> StoreResult<()> {
        ProtocolStore::update_device_list(&self.inner, record).await
    }

    async fn update_device_lists(&self, records: Vec<DeviceListRecord>) -> StoreResult<()> {
        ProtocolStore::update_device_lists(&self.inner, records).await
    }

    async fn get_devices(&self, user: &str) -> StoreResult<Option<DeviceListRecord>> {
        ProtocolStore::get_devices(&self.inner, user).await
    }

    async fn get_devices_batch(&self, users: &[&str]) -> StoreResult<Vec<DeviceListRecord>> {
        ProtocolStore::get_devices_batch(&self.inner, users).await
    }

    fn supports_device_account_types(&self) -> bool {
        ProtocolStore::supports_device_account_types(&self.inner)
    }

    fn supports_signal_address_enumeration(&self) -> bool {
        ProtocolStore::supports_signal_address_enumeration(&self.inner)
    }

    async fn get_device_account_type(&self, user: &str) -> StoreResult<Option<ADVEncryptionType>> {
        ProtocolStore::get_device_account_type(&self.inner, user).await
    }

    async fn get_device_account_types(
        &self,
        users: &[&str],
    ) -> StoreResult<Vec<Option<ADVEncryptionType>>> {
        ProtocolStore::get_device_account_types(&self.inner, users).await
    }

    async fn update_device_list_with_account_type(
        &self,
        record: DeviceListRecord,
        update: DeviceAccountTypeUpdate,
    ) -> StoreResult<()> {
        ProtocolStore::update_device_list_with_account_type(&self.inner, record, update).await
    }

    async fn update_device_lists_with_account_types(
        &self,
        records: Vec<DeviceListRecord>,
        updates: Vec<DeviceAccountTypeUpdate>,
    ) -> StoreResult<()> {
        ProtocolStore::update_device_lists_with_account_types(&self.inner, records, updates).await
    }

    async fn delete_devices(&self, user: &str) -> StoreResult<()> {
        ProtocolStore::delete_devices(&self.inner, user).await
    }

    async fn get_group_metadata(&self, group_jid: &str) -> StoreResult<Option<Vec<u8>>> {
        ProtocolStore::get_group_metadata(&self.inner, group_jid).await
    }

    async fn put_group_metadata(&self, group_jid: &str, blob: &[u8]) -> StoreResult<()> {
        ProtocolStore::put_group_metadata(&self.inner, group_jid, blob).await
    }

    async fn delete_group_metadata(&self, group_jid: &str) -> StoreResult<()> {
        ProtocolStore::delete_group_metadata(&self.inner, group_jid).await
    }

    async fn put_group_retirement_intent(
        &self,
        group_jid: &str,
        token: &[u8; 16],
    ) -> StoreResult<()> {
        ProtocolStore::put_group_retirement_intent(&self.inner, group_jid, token).await
    }

    async fn group_retirement_intent(&self, group_jid: &str) -> StoreResult<Option<[u8; 16]>> {
        ProtocolStore::group_retirement_intent(&self.inner, group_jid).await
    }

    async fn clear_group_retirement_intent(
        &self,
        group_jid: &str,
        token: &[u8; 16],
    ) -> StoreResult<bool> {
        ProtocolStore::clear_group_retirement_intent(&self.inner, group_jid, token).await
    }

    async fn get_tc_token(&self, jid: &str) -> StoreResult<Option<TcTokenEntry>> {
        ProtocolStore::get_tc_token(&self.inner, jid).await
    }

    async fn get_tc_tokens(&self, jids: &[String]) -> StoreResult<Vec<Option<TcTokenEntry>>> {
        ProtocolStore::get_tc_tokens(&self.inner, jids).await
    }

    async fn put_tc_token(&self, jid: &str, entry: &TcTokenEntry) -> StoreResult<()> {
        ProtocolStore::put_tc_token(&self.inner, jid, entry).await
    }

    async fn delete_tc_token(&self, jid: &str) -> StoreResult<()> {
        ProtocolStore::delete_tc_token(&self.inner, jid).await
    }

    async fn get_all_tc_token_jids(&self) -> StoreResult<Vec<String>> {
        ProtocolStore::get_all_tc_token_jids(&self.inner).await
    }

    async fn delete_expired_tc_tokens(
        &self,
        token_cutoff: i64,
        sender_cutoff: i64,
    ) -> StoreResult<u32> {
        ProtocolStore::delete_expired_tc_tokens(&self.inner, token_cutoff, sender_cutoff).await
    }

    async fn touch_tc_token_sender_timestamp(
        &self,
        jid: &str,
        sender_timestamp: i64,
    ) -> StoreResult<()> {
        ProtocolStore::touch_tc_token_sender_timestamp(&self.inner, jid, sender_timestamp).await
    }

    async fn store_received_tc_token(
        &self,
        jid: &str,
        token: &[u8],
        token_timestamp: i64,
    ) -> StoreResult<()> {
        ProtocolStore::store_received_tc_token(&self.inner, jid, token, token_timestamp).await
    }

    async fn store_sent_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        payload: &[u8],
    ) -> StoreResult<()> {
        if let Some(wrapped) = self.maybe_wrap_self_payload(chat_jid, payload) {
            ProtocolStore::store_sent_message(&self.inner, chat_jid, message_id, &wrapped).await
        } else {
            ProtocolStore::store_sent_message(&self.inner, chat_jid, message_id, payload).await
        }
    }

    async fn store_scheduled_sent_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        payload: &[u8],
        scheduled_at: i64,
    ) -> StoreResult<()> {
        ProtocolStore::store_scheduled_sent_message(
            &self.inner,
            chat_jid,
            message_id,
            payload,
            scheduled_at,
        )
        .await
    }

    async fn get_sent_message(
        &self,
        chat_jid: &str,
        message_id: &str,
    ) -> StoreResult<Option<Vec<u8>>> {
        let raw = ProtocolStore::get_sent_message(&self.inner, chat_jid, message_id).await?;
        Ok(raw.map(|bytes| {
            self.maybe_wrap_self_payload(chat_jid, &bytes)
                .unwrap_or(bytes)
        }))
    }

    async fn take_sent_message(
        &self,
        chat_jid: &str,
        message_id: &str,
    ) -> StoreResult<Option<Vec<u8>>> {
        let raw = ProtocolStore::take_sent_message(&self.inner, chat_jid, message_id).await?;
        Ok(raw.map(|bytes| {
            self.maybe_wrap_self_payload(chat_jid, &bytes)
                .unwrap_or(bytes)
        }))
    }

    async fn delete_expired_sent_messages(&self, cutoff_timestamp: i64) -> StoreResult<u32> {
        ProtocolStore::delete_expired_sent_messages(&self.inner, cutoff_timestamp).await
    }

    async fn store_pending_inbound(
        &self,
        chat: &str,
        sender: &str,
        id: &str,
        message: &[u8],
    ) -> StoreResult<()> {
        ProtocolStore::store_pending_inbound(&self.inner, chat, sender, id, message).await
    }

    async fn get_pending_inbound(
        &self,
        chat: &str,
        sender: &str,
        id: &str,
    ) -> StoreResult<Option<Vec<u8>>> {
        ProtocolStore::get_pending_inbound(&self.inner, chat, sender, id).await
    }

    async fn delete_pending_inbound(&self, chat: &str, sender: &str, id: &str) -> StoreResult<()> {
        ProtocolStore::delete_pending_inbound(&self.inner, chat, sender, id).await
    }

    async fn delete_expired_pending_inbound(&self, cutoff_timestamp: i64) -> StoreResult<u32> {
        ProtocolStore::delete_expired_pending_inbound(&self.inner, cutoff_timestamp).await
    }

    async fn read_pending_inbound_bounded(
        &self,
        key: PendingInboundKey<'_>,
        max_bytes: usize,
        lease: PendingInboundLease,
    ) -> StoreResult<Option<PendingInboundRecord>> {
        ProtocolStore::read_pending_inbound_bounded(&self.inner, key, max_bytes, lease).await
    }

    async fn read_pending_inbound_group_bounded(
        &self,
        key: PendingInboundKey<'_>,
        max_bytes: usize,
        lease: PendingInboundLease,
    ) -> StoreResult<Option<(String, PendingInboundRecord)>> {
        ProtocolStore::read_pending_inbound_group_bounded(&self.inner, key, max_bytes, lease).await
    }

    async fn replace_pending_inbound_if(
        &self,
        key: PendingInboundKey<'_>,
        expected: PendingInboundRevision,
        replacement: PendingInboundPayload,
        max_bytes: usize,
    ) -> StoreResult<PendingInboundMutation> {
        ProtocolStore::replace_pending_inbound_if(
            &self.inner,
            key,
            expected,
            replacement,
            max_bytes,
        )
        .await
    }

    fn supports_pending_insert_batch(&self) -> bool {
        ProtocolStore::supports_pending_insert_batch(&self.inner)
    }

    async fn insert_pending_batch_if_missing(
        &self,
        rows: &[(PendingInboundKey<'_>, &PendingInboundPayload)],
        max_bytes: usize,
    ) -> StoreResult<PendingInboundMutation> {
        ProtocolStore::insert_pending_batch_if_missing(&self.inner, rows, max_bytes).await
    }

    async fn delete_pending_inbound_if(
        &self,
        key: PendingInboundKey<'_>,
        expected: PendingInboundRevision,
        max_bytes: usize,
        lease: PendingInboundLease,
    ) -> StoreResult<PendingInboundMutation> {
        ProtocolStore::delete_pending_inbound_if(&self.inner, key, expected, max_bytes, lease).await
    }

    async fn delete_pending_inbound_batch_if(
        &self,
        rows: &[(PendingInboundKey<'_>, PendingInboundRevision)],
        max_bytes: usize,
        lease: PendingInboundLease,
    ) -> StoreResult<Option<PendingInboundMutation>> {
        ProtocolStore::delete_pending_inbound_batch_if(&self.inner, rows, max_bytes, lease).await
    }

    async fn store_pending_inbound_batch(&self, rows: &[PendingInboundRow<'_>]) -> StoreResult<()> {
        ProtocolStore::store_pending_inbound_batch(&self.inner, rows).await
    }

    async fn delete_pending_inbound_batch(
        &self,
        keys: &[PendingInboundKey<'_>],
    ) -> StoreResult<()> {
        ProtocolStore::delete_pending_inbound_batch(&self.inner, keys).await
    }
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
