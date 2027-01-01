//! Registration locks that may never be sent.
//!
//! An amount that was enough when a lock was built can be too small for the keys a new identity
//! registers after a protocol upgrade, and an outpoint cannot be made larger once it exists. Only
//! the network says which protocol version it runs, so a load cannot tell yet whether such a lock
//! is sent. It does not apply the lock's spend, as it does for the others
//! ([`unsettled_spends`](super::unsettled_spends)): change that may never exist would have to be
//! taken back, from the store too. It only keeps the lock's coins out of coin selection, in memory,
//! for as long as the lock is tracked ([`PlatformWalletInfo::untrack_lock`]).
//!
//! The catch-up asks the network, and sends the lock or leaves it
//! ([`BelowMinimum`](super::AssetLockStuckReason::BelowMinimum)). One it leaves is still the user's
//! to resume, with keys it covers, or to give up ([`give_up_unsent_lock`]). The wallet never gives
//! it up by itself: no record here proves that a transaction was not sent.
//!
//! [`give_up_unsent_lock`]: super::manager::AssetLockManager::give_up_unsent_lock

use std::collections::{BTreeMap, BTreeSet};

use dashcore::{Network, OutPoint, Transaction, Txid};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::version::PlatformVersion;
use key_wallet::transaction_checking::account_checker::TransactionCheckResult;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

use super::sync::recovery::needs_a_proof;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::unsettled_spends::{held_inputs, inputs};
use crate::wallet::identity::network::new_identity_funding_minimum;
use crate::wallet::outpoint_locks::registration_collateral;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::WalletResult;

/// The coins kept for a lock, each with whether it is to stay locked without the lock too: the
/// user locked it, or it is a masternode's collateral. None for a lock that lost an input, as it
/// can no longer confirm.
type KeptCoins = BTreeMap<OutPoint, bool>;

/// The registration locks a load found that may never be sent, by their outpoints, with the coins
/// kept for each.
pub(crate) type UnsentLocks = BTreeMap<OutPoint, KeptCoins>;

/// The duffs a lock must hold for the keys a new identity registers at protocol version
/// `network_version`, rounded up. The least a registration of this wallet asks for: a host can add
/// keys or a fee increase, and the resume it starts checks its own.
pub(crate) fn new_identity_minimum_duffs(
    network: Network,
    network_version: u32,
) -> WalletResult<u64> {
    let credits = new_identity_funding_minimum(network, false, network_version)?;
    Ok(credits.div_ceil(CREDITS_PER_DUFF))
}

/// The registration locks among `locks` that hold less than the latest protocol version asks for
/// and do not show that they were sent. No version this build knows asks for more.
pub(crate) fn small_unsent_locks(
    wallet_info: &ManagedWalletInfo,
    locks: &BTreeMap<OutPoint, TrackedAssetLock>,
) -> BTreeSet<OutPoint> {
    let mut built = locks
        .values()
        .filter(|lock| {
            lock.funding_type == AssetLockFundingType::IdentityRegistration
                && lock.status == AssetLockStatus::Built
                && needs_a_proof(lock)
        })
        .peekable();
    if built.peek().is_none() {
        return BTreeSet::new();
    }
    let latest = PlatformVersion::latest().protocol_version;
    let minimum_duffs = match new_identity_minimum_duffs(wallet_info.network, latest) {
        Ok(minimum_duffs) => minimum_duffs,
        Err(error) => {
            tracing::error!(%error, "load: could not work out what a new identity needs");
            return BTreeSet::new();
        }
    };
    built
        .filter(|lock| lock.amount < minimum_duffs)
        .filter(|lock| !shows_it_was_sent(wallet_info, locks, &lock.transaction.txid()))
        .map(|lock| lock.out_point)
        .collect()
}

/// Whether the wallet shows that the lock transaction `txid` was sent: a record of it, final
/// change, or something that spends its change, which the wallet does only once that is final.
///
/// Change that is not final shows nothing: an earlier version stored it for locks it had only
/// built.
pub(crate) fn shows_it_was_sent(
    wallet_info: &ManagedWalletInfo,
    locks: &BTreeMap<OutPoint, TrackedAssetLock>,
    txid: &Txid,
) -> bool {
    let history = wallet_info.transaction_history();
    let mut spenders = history
        .iter()
        .map(|record| &record.transaction)
        .chain(locks.values().map(|lock| &lock.transaction));
    let accounts = wallet_info.accounts.all_accounts();
    let funding = wallet_info.accounts.all_funding_accounts();
    accounts.iter().any(|account| account.has_transaction(txid))
        || funding.iter().any(|account| {
            account.utxos.values().any(|coin| {
                coin.outpoint.txid == *txid && (coin.is_confirmed || coin.is_instantlocked)
            })
        })
        || spenders.any(|transaction| inputs(transaction).any(|coin| coin.txid == *txid))
}

/// Keeps the coins of `locks`, the ones [`small_unsent_locks`] found, out of coin selection. Not
/// stored: the next load decides anew. Runs once the other locks took their coins.
pub(crate) fn keep_coins_of<'a>(
    wallet_info: &mut ManagedWalletInfo,
    locks: impl IntoIterator<Item = &'a TrackedAssetLock>,
) -> UnsentLocks {
    let mut kept = UnsentLocks::new();
    for lock in locks {
        let has_all = held_inputs(wallet_info, &lock.transaction) == lock.transaction.input.len();
        let coins = inputs(&lock.transaction)
            .filter(|_| has_all)
            .map(|coin| {
                let kept_before = kept.values().find_map(|coins| coins.get(&coin).copied());
                let was_locked = !wallet_info.lock_outpoint(coin);
                (coin, kept_before.unwrap_or(was_locked))
            })
            .collect();
        kept.insert(lock.out_point, coins);
    }
    kept
}

impl PlatformWalletInfo {
    /// Lock or unlock `coin` for a reason of its own, and return whether that changed anything. A
    /// coin kept for an asset lock that may still be sent stays out of coin selection either way.
    pub(crate) fn set_coin_lock(&mut self, coin: OutPoint, locked: bool) -> bool {
        let mut before = None;
        for coins in self.unsent_locks.values_mut() {
            if let Some(stays_locked) = coins.get_mut(&coin) {
                before = Some(std::mem::replace(stays_locked, locked));
            }
        }
        match before {
            Some(before) => before != locked,
            None if locked => self.core_wallet.lock_outpoint(coin),
            None => self.core_wallet.unlock_outpoint(&coin),
        }
    }

    /// Whether `coin` is locked only because it is kept for an asset lock.
    pub(crate) fn is_only_kept(&self, coin: &OutPoint) -> bool {
        let mut kept = self.unsent_locks.values();
        kept.any(|coins| coins.get(coin) == Some(&false))
    }

    /// Keep the collateral a masternode registration in a block names locked without the asset lock
    /// it is kept for too. key-wallet finds such a coin locked already, so it reports nothing.
    pub(crate) fn lock_named_collateral(
        &mut self,
        registration: &Transaction,
        result: &mut TransactionCheckResult,
    ) {
        let named = registration_collateral(registration).filter(|coin| self.is_only_kept(coin));
        if let Some(collateral) = named {
            self.set_coin_lock(collateral, true);
            result.locked_outpoints.push(collateral);
        }
    }

    /// Stop tracking the asset lock at `out_point`. The coins kept for it are spendable again.
    pub(crate) fn untrack_lock(&mut self, out_point: &OutPoint) -> Option<TrackedAssetLock> {
        let coins = self.unsent_locks.remove(out_point).unwrap_or_default();
        for coin in coins.keys().filter(|coin| !coins[coin]) {
            let mut others = self.unsent_locks.values();
            if !others.any(|others| others.contains_key(coin)) {
                self.core_wallet.unlock_outpoint(coin);
            }
        }
        if !coins.is_empty() {
            self.publish_core_balance();
        }
        self.tracked_asset_locks.remove(out_point)
    }
}
