//! Outpoints a wallet keeps out of coin selection, and their persistence.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::account_checker::TransactionCheckResult;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::changeset::{CoreChangeSet, PlatformWalletChangeSet, PlatformWalletPersistence};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::{PlatformWallet, PlatformWalletInfo, WalletId};

pub(crate) fn registration_collateral(tx: &Transaction) -> Option<OutPoint> {
    let Some(TransactionPayload::ProviderRegistrationPayloadType(registration)) =
        &tx.special_transaction_payload
    else {
        return None;
    };
    let named = registration.collateral_outpoint;
    if named.txid != Txid::all_zeros() {
        return Some(named);
    }
    ((named.vout as usize) < tx.output.len()).then(|| OutPoint::new(tx.txid(), named.vout))
}

/// The collaterals that the masternode registrations among `records` keep
/// out of coin selection.
pub fn registered_collaterals<'a>(
    records: impl IntoIterator<Item = &'a TransactionRecord>,
) -> BTreeSet<OutPoint> {
    records
        .into_iter()
        .filter_map(|record| {
            let collateral = registration_collateral(&record.transaction)?;
            let creates_it = collateral.txid == record.txid;
            (creates_it || record.is_confirmed()).then_some(collateral)
        })
        .collect()
}

pub(crate) fn named_collateral(pro_tx_hash: &[u8; 32], (txid, vout): ([u8; 32], u32)) -> OutPoint {
    let txid = if txid == [0u8; 32] {
        *pro_tx_hash
    } else {
        txid
    };
    OutPoint::new(Txid::from_byte_array(txid), vout)
}

pub(crate) async fn track_masternode_collaterals(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    tracked: &BTreeSet<OutPoint>,
) -> BTreeMap<WalletId, Vec<OutPoint>> {
    let mut wm = wallet_manager.write().await;
    let wallet_ids: Vec<_> = wm.list_wallets().into_iter().copied().collect();
    let mut added = BTreeMap::new();
    for wallet_id in wallet_ids {
        if let Some(info) = wm.get_wallet_info_mut(&wallet_id) {
            let locked = info.track_collaterals(tracked);
            if !locked.is_empty() {
                added.insert(wallet_id, locked);
            }
        }
    }
    added
}

pub(crate) fn untrack_masternode_collateral_blocking(
    wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    collateral: &OutPoint,
) {
    let mut wm = wallet_manager.blocking_write();
    let wallet_ids: Vec<_> = wm.list_wallets().into_iter().copied().collect();
    for wallet_id in wallet_ids {
        if let Some(info) = wm.get_wallet_info_mut(&wallet_id) {
            info.tracked_collaterals.remove(collateral);
        }
    }
}

pub(crate) fn persist_outpoint_locks(
    persister: &dyn PlatformWalletPersistence,
    locks: BTreeMap<WalletId, Vec<OutPoint>>,
) {
    for (wallet_id, locked) in locks {
        if locked.is_empty() {
            continue;
        }
        let changeset = PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                outpoint_locks: locked
                    .into_iter()
                    .map(|outpoint| (outpoint, true))
                    .collect(),
                ..CoreChangeSet::default()
            }),
            ..PlatformWalletChangeSet::default()
        };
        if let Err(error) = persister.store(wallet_id, changeset) {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                %error,
                "failed to store masternode collateral locks; they are made again on the next load"
            );
        }
    }
}

impl PlatformWalletInfo {
    pub(crate) fn lock_known_masternode_collaterals(
        &mut self,
        tracked: &BTreeSet<OutPoint>,
    ) -> Vec<OutPoint> {
        let mut added = self.lock_registered_collaterals();
        added.extend(self.track_collaterals(tracked));
        added
    }

    pub(crate) fn lock_registered_collaterals(&mut self) -> Vec<OutPoint> {
        let collaterals = registered_collaterals(
            self.core_wallet
                .accounts
                .all_accounts()
                .iter()
                .flat_map(|account| account.transactions().values()),
        );
        self.lock_and_publish(collaterals)
    }

    pub(crate) fn track_collaterals(&mut self, collaterals: &BTreeSet<OutPoint>) -> Vec<OutPoint> {
        let mut held = Vec::new();
        for outpoint in collaterals {
            if self.tracked_collaterals.insert(*outpoint) && self.holds_coin(outpoint) {
                held.push(*outpoint);
            }
        }
        self.lock_and_publish(held)
    }

    pub(crate) fn lock_arrived_tracked_collaterals(
        &mut self,
        tx: &Transaction,
        result: &mut TransactionCheckResult,
    ) {
        if self.tracked_collaterals.is_empty() {
            return;
        }
        let txid = tx.txid();
        let arrived: Vec<OutPoint> = self
            .tracked_collaterals
            .iter()
            .filter(|outpoint| outpoint.txid == txid && self.holds_coin(outpoint))
            .copied()
            .collect();
        for outpoint in arrived {
            if self.core_wallet.lock_outpoint(outpoint) {
                result.locked_outpoints.push(outpoint);
            }
        }
    }

    fn holds_coin(&self, outpoint: &OutPoint) -> bool {
        self.core_wallet
            .accounts
            .all_funding_accounts()
            .iter()
            .any(|account| account.utxos.contains_key(outpoint))
    }

    fn lock_and_publish(&mut self, outpoints: impl IntoIterator<Item = OutPoint>) -> Vec<OutPoint> {
        let added: Vec<OutPoint> = outpoints
            .into_iter()
            .filter(|outpoint| self.core_wallet.lock_outpoint(*outpoint))
            .collect();
        if !added.is_empty() {
            self.publish_core_balance();
        }
        added
    }

    fn publish_core_balance(&self) {
        let balance = &self.core_wallet.balance;
        self.generation.set(
            balance.confirmed(),
            balance.unconfirmed(),
            balance.immature(),
            balance.locked(),
        );
    }
}

impl PlatformWallet {
    /// The outpoints this wallet keeps out of coin selection, in outpoint
    /// order: the collateral of the masternode registrations the wallet has
    /// processed (see the module docs for when), and every outpoint locked
    /// with [`Self::lock_outpoint`].
    ///
    /// An entry does not need a coin behind it: a collateral whose ProRegTx
    /// arrived first, or an outpoint locked before its coin, is listed and
    /// the coin arrives locked.
    pub async fn locked_outpoints(&self) -> Result<Vec<OutPoint>, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&self.wallet_id())
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;
        Ok(info
            .core_wallet
            .locked_outpoints()
            .iter()
            .copied()
            .collect())
    }

    /// Lock `outpoint`, so no send, asset lock or special-transaction fee
    /// spends it until [`Self::unlock_outpoint`].
    ///
    /// The wallet does not need to hold the coin yet. When it does, the
    /// coin's value moves from the spendable balance to the locked one.
    /// Returns `true` when the outpoint was not locked before.
    ///
    /// The lock is persisted before this returns. The state is stored even
    /// when nothing changed, so calling again repeats a store that failed.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::WalletNotFound`] when the wallet is no longer
    /// registered (a wallet created again under the same id is another
    /// wallet), or the store's error when persisting fails. After that
    /// error the wallet still holds the lock in memory, and whether it
    /// survives a restart is not known: a write still buffered may reach
    /// the disk later. Calling again stores the lock again.
    pub async fn lock_outpoint(&self, outpoint: OutPoint) -> Result<bool, PlatformWalletError> {
        self.set_outpoint_lock(outpoint, true).await
    }

    /// Unlock `outpoint`, so coin selection may spend it again.
    ///
    /// Unlocking a masternode collateral lets a send spend it, and spending
    /// it ends the masternode registration. The wallet never unlocks one on
    /// its own. The unlock of a collateral lasts for the session: the next
    /// load locks the collateral of every masternode the wallet knows again,
    /// as Dash Core does at start, and so does processing the registration
    /// again (a rescan). Any other outpoint stays unlocked.
    /// Returns `true` when the outpoint was locked.
    ///
    /// Persisted before this returns, like [`Self::lock_outpoint`].
    ///
    /// # Errors
    ///
    /// As [`Self::lock_outpoint`]. After the store's error the outpoint is
    /// unlocked in memory, and it may come back locked after a restart.
    pub async fn unlock_outpoint(&self, outpoint: OutPoint) -> Result<bool, PlatformWalletError> {
        self.set_outpoint_lock(outpoint, false).await
    }

    async fn set_outpoint_lock(
        &self,
        outpoint: OutPoint,
        locked: bool,
    ) -> Result<bool, PlatformWalletError> {
        // The write lock is held through the store, so no transaction check
        // changes this outpoint's lock between the change and its
        // persistence.
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id())
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;
        let changed = if locked {
            info.core_wallet.lock_outpoint(outpoint)
        } else {
            info.core_wallet.unlock_outpoint(&outpoint)
        };
        if changed {
            info.publish_core_balance();
        }

        let persister = self.persister();
        let changeset = PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                outpoint_locks: BTreeMap::from([(outpoint, locked)]),
                ..CoreChangeSet::default()
            }),
            ..PlatformWalletChangeSet::default()
        };
        persister
            .store_durably(changeset)
            .map_err(|not_durable| persister.classify_not_durable(not_durable))?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests;
