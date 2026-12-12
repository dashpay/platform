//! Outpoints a wallet keeps out of coin selection, and their persistence.
//!
//! The lock set lives on `key_wallet`'s `ManagedWalletInfo` (see
//! [`ManagedWalletInfo::locked_outpoints`]): a masternode registration
//! (ProRegTx) the wallet processes locks its collateral, because spending the
//! collateral would end the registration, and coin selection, the asset-lock
//! builder and special-transaction funding all skip a locked coin. A
//! collateral the ProRegTx names is locked once the ProRegTx is in a block; a
//! collateral it creates, as its own output, from any sighting. This module
//! carries that set to the persister and exposes explicit lock and unlock.
//!
//! Locks reach the persister through [`CoreChangeSet::outpoint_locks`] on
//! three paths:
//!
//! - A transaction check. The `BlockProcessed` or `TransactionDetected` event
//!   of the check names the outpoints it locked, and the wallet-event adapter
//!   stores them in that event's changeset, so a lock is stored with the
//!   block or transaction that made it.
//! - [`PlatformWallet::lock_outpoint`] and [`PlatformWallet::unlock_outpoint`],
//!   which store the change themselves.
//! - The pass over the masternodes a wallet already knows (below), run on
//!   each wallet before it is published, whose caller stores what it locked
//!   with [`persist_outpoint_locks`].
//!
//! An event still waiting in the adapter's channel when an outpoint is
//! unlocked by hand is stored after the unlock, so the store keeps that
//! outpoint locked and the next load locks it again.
//!
//! On load each backend hands every stored lock back through
//! [`ManagedWalletInfo::lock_outpoint`].
//!
//! # Masternodes the wallet already knows
//!
//! A ProRegTx locks its collateral only when a transaction check sees it (in a
//! block, for a collateral it names). Two kinds of registration escape that:
//!
//! - One restored into the transaction history without a check: the mobile
//!   restore stages provider transactions directly, and a wallet from before
//!   locks were kept has no stored locks. On load,
//!   [`PlatformWalletInfo::lock_registered_collaterals`] locks the collateral
//!   of every registration in the wallet's history.
//! - One the wallet never processed, such as a registration funded and signed
//!   elsewhere for a collateral this wallet holds. Key-wallet locks such a
//!   collateral only when it is handed the registration's block while holding
//!   the coin, and a compact-filter client is not handed that block. The
//!   registration is known only when the user tracks the masternode and a
//!   refresh has fetched it.
//!
//! For the second kind each wallet keeps the collaterals of the tracked
//! masternodes ([`PlatformWalletInfo::tracked_collaterals`]) and locks one
//! only when it holds the coin: when the collateral becomes tracked (on load,
//! when the wallet is registered, when a refresh learns the registration),
//! and when a transaction check brings the coin in. A wallet that never holds
//! the coin never lists it. A collateral already tracked is not locked again
//! by a later refresh, so an unlock by hand lasts until the next load. When
//! the masternode stops being tracked its collateral stops being watched; a
//! lock already made stays.
//!
//! [`ManagedWalletInfo::locked_outpoints`]: key_wallet::wallet::ManagedWalletInfo::locked_outpoints
//! [`ManagedWalletInfo::lock_outpoint`]: key_wallet::wallet::ManagedWalletInfo::lock_outpoint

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

/// The collateral `tx` registers when it is a ProRegTx: the outpoint its
/// payload names, or, when that names a null txid, the ProRegTx's own output
/// at that index. `None` for any other transaction, and for an own-output
/// index past the outputs (such a registration names no coin).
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
///
/// The same rule as a transaction check: a collateral a registration names
/// counts only when its record is in a block, since an unconfirmed ProRegTx
/// is not a registration yet; a collateral it creates, as its own output,
/// from any record.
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

/// The collateral of a registration known by its proTxHash and the outpoint
/// its payload names, both as wire-order bytes, the way the tracked registry
/// keeps them. A null txid names the ProRegTx's own output, and the ProRegTx's
/// txid is the proTxHash.
pub(crate) fn named_collateral(pro_tx_hash: &[u8; 32], (txid, vout): ([u8; 32], u32)) -> OutPoint {
    let txid = if txid == [0u8; 32] {
        *pro_tx_hash
    } else {
        txid
    };
    OutPoint::new(Txid::from_byte_array(txid), vout)
}

/// Start tracking the collaterals in `tracked` in every wallet
/// `wallet_manager` holds (see [`PlatformWalletInfo::track_collaterals`]).
/// Returns the locks it added, by wallet, for the caller to store with
/// [`persist_outpoint_locks`].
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

/// Stop watching `collateral` in every wallet `wallet_manager` holds: its
/// masternode is no longer tracked, so a coin that arrives at it later is an
/// ordinary coin. A lock already made stays until it is unlocked by hand.
///
/// Blocking: call it from a thread that is not running async tasks.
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

/// Store `locks`, the outpoints locked in each wallet outside a transaction
/// check, so they survive a restart.
///
/// A store that fails is logged and nothing else: the wallet holds the lock
/// in memory either way, and the next load makes it again from the same
/// registration.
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
    /// Lock the collateral of the masternode registrations in this wallet's
    /// transaction history and start tracking the collaterals in `tracked`.
    /// Returns the locks it added, for the caller to store.
    pub(crate) fn lock_known_masternode_collaterals(
        &mut self,
        tracked: &BTreeSet<OutPoint>,
    ) -> Vec<OutPoint> {
        let mut added = self.lock_registered_collaterals();
        added.extend(self.track_collaterals(tracked));
        added
    }

    /// Lock the collateral of the masternode registrations in this wallet's
    /// transaction history (see [`registered_collaterals`] for which).
    /// Returns the locks it added.
    ///
    /// The check that confirms an unconfirmed registration locks the
    /// collateral it names.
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

    /// Start tracking `collaterals`, the collateral of tracked masternodes
    /// (see [`Self::tracked_collaterals`]), and lock the newly tracked ones
    /// this wallet holds. Returns the locks it added.
    ///
    /// A collateral the wallet does not hold is only remembered:
    /// [`Self::lock_arrived_tracked_collaterals`] locks it when its coin
    /// arrives. One that was already tracked is left as it is, so a refresh
    /// does not lock again what the user unlocked.
    pub(crate) fn track_collaterals(&mut self, collaterals: &BTreeSet<OutPoint>) -> Vec<OutPoint> {
        let mut held = Vec::new();
        for outpoint in collaterals {
            if self.tracked_collaterals.insert(*outpoint) && self.holds_coin(outpoint) {
                held.push(*outpoint);
            }
        }
        self.lock_and_publish(held)
    }

    /// Lock each tracked masternode's collateral that `tx` creates and this
    /// wallet now holds, and report it in `result` like a lock the check
    /// made: the wallet event of the check then names it, and the
    /// wallet-event adapter stores it.
    ///
    /// Call it once the accounts recorded `tx`. Checking the transaction
    /// again locks the collateral again after an unlock, as checking a
    /// registration again does.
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

    /// Whether a funds account of this wallet holds `outpoint` as an unspent
    /// coin.
    fn holds_coin(&self, outpoint: &OutPoint) -> bool {
        self.core_wallet
            .accounts
            .all_funding_accounts()
            .iter()
            .any(|account| account.utxos.contains_key(outpoint))
    }

    /// Lock `outpoints`, mirror the balance to the UI when any lock was
    /// added, and return the ones that were not locked before.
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

    /// Mirror the core balance into the lock-free snapshot the UI reads.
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
        let wm = self.wallet_manager().read().await;
        // A wallet removed and created again under the same id is another
        // wallet: this handle neither reads nor changes its locks.
        let info = wm
            .get_wallet_info(&self.wallet_id())
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation()))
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
        let mut wm = self.wallet_manager().write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id())
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation()))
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
        // Durable only once no other flush of the wallet's records can have
        // dropped the lock (`WalletPersister::store_durably`).
        persister
            .store_durably(changeset)
            .map_err(|not_durable| persister.classify_not_durable(not_durable))?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests;
