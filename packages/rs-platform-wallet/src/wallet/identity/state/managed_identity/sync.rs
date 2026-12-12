//! Synchronization, balance watermarks, and block time management for [`ManagedIdentity`].

use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::prelude::TimestampMillis;

use super::ManagedIdentity;
use crate::changeset::{IdentityKeysChangeSet, PersistenceError, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::persister::{NotDurable, WalletPersister};
use crate::BlockTime;

impl ManagedIdentity {
    /// Replay a persisted balance and watermark pair, clearing any superseded pending snapshot.
    pub(crate) fn restore_persisted_balance(
        &mut self,
        balance: u64,
        block_time: Option<BlockTime>,
    ) {
        self.identity.set_balance(balance);
        self.last_updated_balance_block_time = block_time;
        self.pending_balance_snapshot = None;
    }

    /// Return the balance and watermark that scalar snapshots should carry (preferring pending
    /// balance if at least as new as the committed watermark).
    pub(crate) fn balance_snapshot_for_persistence(&self) -> (u64, Option<BlockTime>) {
        if let Some((balance, block_time)) = self.pending_balance_snapshot {
            if self
                .last_updated_balance_block_time
                .is_none_or(|current| block_time.height >= current.height)
            {
                return (balance, Some(block_time));
            }
        }
        (
            self.identity.balance(),
            self.last_updated_balance_block_time,
        )
    }

    fn balance_snapshot_is_newer(&self, block_time: BlockTime) -> bool {
        let (_, previous) = self.balance_snapshot_for_persistence();
        if let Some(previous) = previous {
            if block_time.height < previous.height {
                tracing::warn!(
                    identity = %self.id(),
                    response_height = block_time.height,
                    retained_height = previous.height,
                    "Ignoring an older verified balance snapshot"
                );
                return false;
            }
            if block_time.height == previous.height {
                tracing::debug!(
                    identity = %self.id(),
                    height = block_time.height,
                    "Ignoring a duplicate-height verified balance snapshot"
                );
                return false;
            }
        }
        true
    }

    /// Retry persisting a pending balance snapshot durably before publishing query results.
    pub(crate) fn retry_pending_balance(
        &mut self,
        persister: &WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        if self.pending_balance_snapshot.is_none() {
            return Ok(());
        }
        let (balance, block_time) = self.balance_snapshot_for_persistence();
        let store_is_the_commit = persister.store_commits_inline();
        persister
            .store_durably(self.snapshot_changeset().into())
            .map_err(|not_durable| match not_durable {
                NotDurable::Store(_) => persister.classify_not_durable(not_durable),
                NotDurable::Flush(_) if store_is_the_commit => {
                    persister.classify_not_durable(not_durable)
                }
                NotDurable::Flush(_) | NotDurable::Lost | NotDurable::OtherFlushUnsettled => {
                    PlatformWalletError::Persistence(not_durable.to_string())
                }
            })?;
        self.identity.set_balance(balance);
        self.last_updated_balance_block_time = block_time;
        self.pending_balance_snapshot = None;
        Ok(())
    }

    /// Update in-memory balance and queue it for persistence if `block_time` is strictly newer.
    pub(crate) fn take_fetched_balance(&mut self, balance: u64, block_time: BlockTime) {
        if self.balance_snapshot_is_newer(block_time) {
            self.identity.set_balance(balance);
            self.last_updated_balance_block_time = Some(block_time);
            self.pending_balance_snapshot = Some((balance, block_time));
        }
    }

    /// Store `keys_cs` together with the identity's scalar snapshot (clearing pending balance when
    /// the backend commits inline).
    pub(crate) fn store_keys_and_balance(
        &mut self,
        keys_cs: IdentityKeysChangeSet,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let (balance, block_time) = self.balance_snapshot_for_persistence();
        persister.store(PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: Some(keys_cs),
            ..Default::default()
        })?;
        if self.pending_balance_snapshot.is_some() && persister.store_commits_inline() {
            self.identity.set_balance(balance);
            self.last_updated_balance_block_time = block_time;
            self.pending_balance_snapshot = None;
        }
        Ok(())
    }

    pub(crate) fn persist_refreshed_balance(
        &mut self,
        balance: u64,
        block_time: BlockTime,
        persister: &WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        self.retry_pending_balance(persister)?;
        if self.balance_snapshot_is_newer(block_time) {
            self.pending_balance_snapshot = Some((balance, block_time));
            self.retry_pending_balance(persister)?;
        }
        Ok(())
    }

    /// Publish a verified post-broadcast balance immediately and attempt durable persistence,
    /// retaining the pending obligation if storage fails.
    pub(crate) fn persist_confirmed_balance(
        &mut self,
        balance: u64,
        block_time: BlockTime,
        persister: &WalletPersister,
    ) -> u64 {
        self.take_fetched_balance(balance, block_time);
        if self.pending_balance_snapshot == Some((balance, block_time)) {
            self.identity.set_balance(balance);
            self.last_updated_balance_block_time = Some(block_time);
        }
        if let Err(error) = self.retry_pending_balance(persister) {
            tracing::error!(
                identity = %self.id(),
                %error,
                "Failed to persist confirmed identity balance; snapshot retained for retry"
            );
        }
        self.identity.balance()
    }

    pub fn update_balance_block_time(
        &mut self,
        block_time: BlockTime,
        persister: &WalletPersister,
    ) {
        self.last_updated_balance_block_time = Some(block_time);
        self.persist_snapshot(persister);
    }

    pub fn update_keys_sync_block_time(
        &mut self,
        block_time: BlockTime,
        persister: &WalletPersister,
    ) {
        self.last_synced_keys_block_time = Some(block_time);
        self.persist_snapshot(persister);
    }

    pub fn needs_balance_update(
        &self,
        current_timestamp: TimestampMillis,
        max_age_millis: TimestampMillis,
    ) -> bool {
        self.last_updated_balance_block_time
            .is_none_or(|bt| bt.is_older_than(current_timestamp, max_age_millis))
    }

    pub fn needs_keys_sync(
        &self,
        current_timestamp: TimestampMillis,
        max_age_millis: TimestampMillis,
    ) -> bool {
        self.last_synced_keys_block_time
            .is_none_or(|bt| bt.is_older_than(current_timestamp, max_age_millis))
    }
}
