//! `AppSyncStore` forwarding implementation for [`SelfChatRetryBackend`].

use std::collections::HashMap;

use async_trait::async_trait;
use whatsapp_rust::wacore::appstate::hash::HashState;
use whatsapp_rust::wacore::appstate::processor::AppStateMutationMAC;
use whatsapp_rust::wacore::runtime::BoxFuture;
use whatsapp_rust::wacore::store::error::Result as StoreResult;
use whatsapp_rust::wacore::store::traits::{
    AppStateCommit, AppStateSyncKey, AppSyncStore, DirectoryWrite,
};
use whatsapp_rust::wacore::types::labels::{ChatLabelsView, LabelCommit};

use super::SelfChatRetryBackend;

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
