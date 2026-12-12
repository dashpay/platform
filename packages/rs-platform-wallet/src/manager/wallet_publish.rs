//! Shared wallet insertion, initialization, and publication primitives used by
//! [`super::load`] and [`super::wallet_lifecycle`].

use std::collections::BTreeMap;
use std::sync::Arc;

use key_wallet::wallet::Wallet;

use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    DashPayBackfillRecord, DurableCursor, PlatformAddressSyncStartState, PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::manager::{retain_coverage_for_held_accounts, PlatformWalletManager};
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_addresses::P2pqkhAddressBook;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::PlatformWallet;

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Settle the host's DashPay backfill record, insert `(wallet, platform_info)`
    /// into `wallet_manager`, seed `durable_cursors`, inherit any retired rewind
    /// barrier, and record an owed cursor rewind if `own_cursor < host_cursor`.
    ///
    /// Caller must hold the `durable_cursors` lock and have checked existence first.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn insert_wallet_with_backfill_and_cursor(
        &self,
        durable_cursors: &mut BTreeMap<WalletId, DurableCursor>,
        expected_wallet_id: WalletId,
        wallet: Wallet,
        mut platform_info: PlatformWalletInfo,
        mut backfill: DashPayBackfillRecord,
        own_cursor: u32,
        snapshot_cursor: Option<u32>,
        map_insert_error: impl FnOnce(key_wallet_manager::WalletError) -> PlatformWalletError,
    ) -> Result<WalletId, PlatformWalletError> {
        let dropped = retain_coverage_for_held_accounts(&mut backfill, &platform_info.core_wallet);
        let settled_backfill = self.settle_published_backfill(
            durable_cursors,
            expected_wallet_id,
            backfill,
            dropped,
            own_cursor,
            snapshot_cursor.unwrap_or(own_cursor),
        )?;
        platform_info.dashpay_backfill = settled_backfill;

        let mut wm = self.wallet_manager.write().await;
        let wallet_id = wm
            .insert_wallet(wallet, platform_info)
            .map_err(map_insert_error)?;

        let host_cursor = durable_cursors
            .get(&wallet_id)
            .map(|entry| entry.height)
            .or(snapshot_cursor)
            .unwrap_or(own_cursor);
        durable_cursors
            .entry(wallet_id)
            .or_insert(DurableCursor::at(host_cursor));
        self.inherit_rewind_barrier(&mut wm, &wallet_id);
        if own_cursor < host_cursor {
            if let Some(info) = wm.get_wallet_info_mut(&wallet_id) {
                let epoch = info.rewind_barrier.epoch();
                info.dashpay_backfill.owe_cursor(own_cursor, epoch);
            }
        }
        Ok(wallet_id)
    }

    /// Roll back an unpublished `wallet_manager` insert (forgetting any TXO
    /// reconcile schedule and removing from the inner manager).
    pub(super) async fn rollback_wallet_manager_insert(&self, wallet_id: &WalletId) {
        self.forget_txo_reconcile(wallet_id);
        let mut wm = self.wallet_manager.write().await;
        if let Err(remove_err) = self.remove_from_wallet_manager(&mut wm, wallet_id) {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %remove_err,
                "rollback: remove_wallet failed while unwinding wallet setup"
            );
        }
    }

    /// Build a [`PlatformWallet`] handle, optionally seed `p2pqkh_addresses`,
    /// and initialize its platform-address provider (from persisted state or
    /// fresh scan). Rolls back the `wallet_manager` insert on restore failure.
    pub(super) async fn build_and_init_platform_wallet(
        &self,
        wallet_id: WalletId,
        generation: Arc<WalletGeneration>,
        broadcaster: Arc<SpvBroadcaster>,
        p2pqkh_addresses: Option<&P2pqkhAddressBook>,
        persisted_platform_addresses: Option<PlatformAddressSyncStartState>,
    ) -> Result<PlatformWallet, PlatformWalletError> {
        let persister_dyn: Arc<dyn PlatformWalletPersistence> = Arc::clone(&self.persister) as _;
        let platform_wallet = PlatformWallet::new(
            Arc::clone(&self.sdk),
            wallet_id,
            Arc::clone(&self.wallet_manager),
            generation,
            Arc::clone(&self.lock_notify),
            persister_dyn,
            broadcaster,
            Arc::clone(&self.sync_fault),
            Arc::clone(&self.durable_cursors),
        );

        if let Some(book) = p2pqkh_addresses {
            platform_wallet.platform().hold_p2pqkh_addresses(book);
        }

        if let Some(persisted) = persisted_platform_addresses {
            if let Err(e) = platform_wallet
                .platform()
                .initialize_from_persisted(persisted)
                .await
            {
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "failed to restore persisted platform-address state"
                );
                self.rollback_wallet_manager_insert(&wallet_id).await;
                return Err(PlatformWalletError::from_restore_failure(e));
            }
        } else {
            platform_wallet.platform().initialize().await;
        }

        Ok(platform_wallet)
    }

    /// Publish `platform_wallet` into `self.wallets` and re-seed its lock-free
    /// balance atomic from `wallet_manager` (closing the window where SPV
    /// updated the inner balance between `insert_wallet` and publication).
    pub(super) async fn publish_wallet_and_seed_balance(
        &self,
        wallet_id: WalletId,
        platform_wallet: &Arc<PlatformWallet>,
    ) {
        self.wallets.rcu(|wallets| {
            let mut next = BTreeMap::clone(wallets);
            next.insert(wallet_id, Arc::clone(platform_wallet));
            next
        });
        let wm = self.wallet_manager.read().await;
        if let Some(info) = wm.get_wallet_info(&wallet_id) {
            let b = &info.core_wallet.balance;
            platform_wallet
                .balance()
                .set(b.confirmed(), b.unconfirmed(), b.immature(), b.locked());
        }
    }
}
