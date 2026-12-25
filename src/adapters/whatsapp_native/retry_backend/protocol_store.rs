//! `ProtocolStore` decorator for [`SelfChatRetryBackend`] wrapping self-chat retry payloads.

use async_trait::async_trait;
use whatsapp_rust::wacore::store::error::Result as StoreResult;
use whatsapp_rust::wacore::store::traits::{
    DeviceAccountTypeUpdate, DeviceListRecord, LidPnMappingEntry, PendingInboundKey,
    PendingInboundLease, PendingInboundMutation, PendingInboundPayload, PendingInboundRecord,
    PendingInboundRevision, PendingInboundRow, ProtocolStore, TcTokenEntry,
};
use whatsapp_rust::waproto::whatsapp::ADVEncryptionType;

use super::SelfChatRetryBackend;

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
