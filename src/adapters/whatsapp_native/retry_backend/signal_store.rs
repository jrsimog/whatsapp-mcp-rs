//! `SignalStore` forwarding implementation for [`SelfChatRetryBackend`].

use std::sync::Arc;

use async_trait::async_trait;
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::wacore::store::error::Result as StoreResult;
use whatsapp_rust::wacore::store::traits::{
    KyberPreKeyRow, KyberSetPlan, PackedPreKeys, SignalStore,
};

use super::SelfChatRetryBackend;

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
