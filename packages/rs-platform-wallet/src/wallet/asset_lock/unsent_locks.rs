//! Registration locks that were never sent and may be too small to send.
//!
//! An amount that was enough when a lock was built can be too small for the keys a new identity
//! registers after a protocol upgrade, and an outpoint cannot be made larger once it exists. Only
//! the network says which protocol version it runs, so a load cannot tell yet whether such a lock
//! is sent. It does not apply the lock's spend, as it does for the others
//! ([`unsettled_spends`](super::unsettled_spends)): change that may never exist would have to be
//! taken back, from the store too. It only locks the lock's coins, in memory.
//!
//! The catch-up then asks the network. It sends the lock, and the wallet sees its spend as that of
//! any transaction it sends, or it gives the coins back, and this process sends the lock no more.

use std::collections::{BTreeMap, BTreeSet};

use dashcore::{Network, OutPoint, Txid};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::version::PlatformVersion;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

use super::sync::recovery::needs_a_proof;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::unsettled_spends::{held_inputs, inputs};
use crate::wallet::identity::network::new_identity_funding_minimum;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::WalletResult;

/// What the wallet does with the coins of a lock that was never sent and may be too small.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnsentLock {
    /// They are kept for the lock. Names the ones locked for it: none when the lock lost an input,
    /// as it can no longer confirm then.
    Held(Vec<OutPoint>),
    /// They are the wallet's to spend, so the lock must not be sent any more.
    GivenBack,
}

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

/// The registration locks among `locks` that were never sent, as far as the wallet knows, and hold
/// less than the latest protocol version asks for. No version this build knows asks for more.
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
        .filter(|lock| !was_sent(wallet_info, locks, &lock.transaction.txid()))
        .map(|lock| lock.out_point)
        .collect()
}

/// Whether the wallet has a trace of the lock transaction `txid` having been sent: a record of it,
/// its change, or something that spends its change, which the wallet does only once the network has
/// it. A send gives the wallet the transaction as soon as it is out, so only an app that ended
/// between the two leaves no trace.
pub(crate) fn was_sent(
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
        || funding
            .iter()
            .any(|account| account.utxos.keys().any(|coin| coin.txid == *txid))
        || spenders.any(|transaction| inputs(transaction).any(|coin| coin.txid == *txid))
}

/// Keeps the coins of `locks`, the ones [`small_unsent_locks`] found, out of coin selection. Not
/// stored: the next load decides anew. Runs once the other locks took their coins.
pub(crate) fn hold_coins_of<'a>(
    wallet_info: &mut ManagedWalletInfo,
    locks: impl IntoIterator<Item = &'a TrackedAssetLock>,
) -> BTreeMap<OutPoint, UnsentLock> {
    let mut held = BTreeMap::new();
    for lock in locks {
        let has_all = held_inputs(wallet_info, &lock.transaction) == lock.transaction.input.len();
        let coins = inputs(&lock.transaction)
            .filter(|coin| has_all && wallet_info.lock_outpoint(*coin))
            .collect();
        held.insert(lock.out_point, UnsentLock::Held(coins));
    }
    held
}

/// Makes the coins held for the lock at `out_point` spendable. From here on the lock must not be
/// sent ([`UnsentLock::GivenBack`]).
pub(crate) fn give_back_coins_of(info: &mut PlatformWalletInfo, out_point: &OutPoint) {
    let Some(unsent) = info.unsent_locks.get_mut(out_point) else {
        return;
    };
    if let UnsentLock::Held(coins) = std::mem::replace(unsent, UnsentLock::GivenBack) {
        for coin in &coins {
            info.core_wallet.unlock_outpoint(coin);
        }
        info.publish_core_balance();
    }
}
