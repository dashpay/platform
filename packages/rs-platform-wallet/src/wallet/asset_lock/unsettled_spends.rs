//! The coins an unfinished asset lock holds across a restart.
//!
//! In a running app a sent lock takes its inputs out of the wallet's coins and adds its change. A
//! host does not store that spend until the transaction is in a block, and never saw it for a lock
//! that was only built, so a loaded wallet would offer the inputs to the next payment, which kills
//! the lock, and count them beside its change. The lock's own row keeps the whole transaction, so
//! the load applies the spend again from there.

use std::collections::{BTreeMap, BTreeSet};

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::account::AccountType;
use key_wallet::managed_account::managed_account_type::ManagedAccountType;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::transaction_context::TransactionContext;
use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::Utxo;

use super::funding_account::funding_family;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// The spend of an asset lock transaction the load applied.
#[derive(Debug)]
pub(crate) struct ReplayedSpend {
    /// The wallet's own records of the transaction.
    pub(crate) records: Vec<TransactionRecord>,
    /// The coins it took, as they were.
    coins: Vec<Utxo>,
}

/// What [`replay_unsettled_lock_spends`] did, counted in lock transactions.
#[derive(Debug, Default)]
pub(crate) struct LockSpendReplay {
    /// Applied: the inputs are spent and the change is held.
    pub(crate) replayed: BTreeMap<Txid, ReplayedSpend>,
    /// In a block or InstantSend-locked by the wallet's own record: nothing to apply.
    pub(crate) settled: usize,
    /// None of the inputs is a coin of the wallet any more. A lock the network took keeps its claim
    /// on them.
    pub(crate) inputs_gone: usize,
    /// Another transaction has some of the inputs. The lock is not applied, so the others stay
    /// spendable.
    pub(crate) contested: usize,
}

/// Applies the spend of every lock transaction in `locks` that Core has not settled and whose
/// inputs are all still coins of the wallet.
///
/// The state of the transaction decides, not the row's status: a `Built` row does not prove that
/// nothing was sent, and a `Consumed` one can still wait for its block. A lock that lost an input
/// is left alone, because its transaction can no longer confirm and applying it would hold its
/// other inputs for good.
///
/// A lock the network took ([`accepted_by_network`]) did not lose its missing inputs: the store has them
/// as spent by it. An input it still has came back at this load, with the transaction that made
/// the coin (an unconfirmed send, or another lock applied here). Such a lock is applied with the
/// inputs it has.
///
/// A lock the network took that has no input left gets its claims on them back: the block of such a
/// coin can still arrive and must not credit it. Any other lock gets none, because it can still
/// lose to another transaction, and nothing would release its claims then.
///
/// This is bookkeeping only. Sending the transaction again stays with
/// [`catch_up_asset_lock`](super::manager::AssetLockManager::catch_up_asset_lock), which refuses
/// some locks. A lock whose transaction never confirms therefore keeps its inputs for as long as
/// its row exists, as it does in a running app, unless the catch-up gives them back
/// ([`undo_replayed_spend`]).
pub(crate) async fn replay_unsettled_lock_spends(
    wallet: &mut Wallet,
    wallet_info: &mut ManagedWalletInfo,
    locks: &BTreeMap<OutPoint, TrackedAssetLock>,
) -> LockSpendReplay {
    let mut outcome = LockSpendReplay::default();
    // One transaction can fund several rows, and only some of them may have the network's answer.
    let mut transactions: BTreeMap<Txid, &TrackedAssetLock> = BTreeMap::new();
    for lock in locks.values() {
        let kept = transactions.entry(lock.transaction.txid()).or_insert(lock);
        if order(lock) < order(kept) {
            *kept = lock;
        }
    }
    let accepted = accepted_by_network(&transactions);
    let (settled, mut waiting): (Vec<_>, Vec<_>) = transactions
        .into_iter()
        .partition(|(txid, _)| wallet_info.transaction_is_settled(txid));
    outcome.settled = settled.len();
    for (txid, lock) in &settled {
        let missing = missing_inputs(wallet_info, txid, &lock.transaction);
        wallet_info.restore_spent_outpoints(&missing);
    }
    waiting.sort_by_key(|(txid, lock)| (!accepted.contains(txid), order(lock)));

    let credit_accounts = credit_accounts(wallet_info);
    while let Some(next) = next_to_apply(wallet_info, &waiting, &accepted) {
        let (txid, lock) = waiting.remove(next);
        let missing = missing_inputs(wallet_info, &txid, &lock.transaction);
        let coins = held_coins(wallet_info, &lock.transaction);
        forget_restored_record(wallet_info, &txid);
        let result = wallet_info
            .check_core_transaction(
                &lock.transaction,
                TransactionContext::Mempool,
                wallet,
                true,
                true,
            )
            .await;
        if result.is_relevant {
            let own = result
                .new_records
                .iter()
                .filter(|record| !record.account_type.is_contact_owned());
            let records = own.cloned().collect();
            outcome
                .replayed
                .insert(txid, ReplayedSpend { records, coins });
        }
        wallet_info.restore_spent_outpoints(&missing);
    }
    put_back(wallet_info, credit_accounts);

    for (txid, lock) in waiting {
        if held_inputs(wallet_info, &lock.transaction) == 0 {
            outcome.inputs_gone += 1;
            if accepted.contains(&txid) {
                let missing = missing_inputs(wallet_info, &txid, &lock.transaction);
                wallet_info.restore_spent_outpoints(&missing);
            }
        } else {
            outcome.contested += 1;
        }
    }
    outcome
}

/// Undoes the spend of the lock transaction `txid` that the load applied, for a lock the wallet
/// does not send: its inputs are coins of the wallet again, and its change, which will not exist,
/// is gone. Returns the coins given back.
///
/// Gives back nothing when the load did not apply the lock, when the network has settled it since,
/// and when something spends its change: only a transaction that was sent has a spender.
pub(crate) fn undo_replayed_spend(
    wallet: &Wallet,
    info: &mut PlatformWalletInfo,
    txid: &Txid,
) -> Vec<Utxo> {
    let history = info.core_wallet.transaction_history();
    let recorded = history.iter().map(|record| &record.transaction);
    let locks = info.tracked_asset_locks.values();
    let change_is_spent = recorded
        .chain(locks.map(|lock| &lock.transaction))
        .any(|transaction| inputs(transaction).any(|coin| coin.txid == *txid));
    if change_is_spent || info.core_wallet.transaction_is_settled(txid) {
        return Vec::new();
    }
    let Some(ReplayedSpend { coins, .. }) = info.replayed_lock_spends.remove(txid) else {
        return Vec::new();
    };
    info.core_wallet.abandon_transaction(*txid);
    // The balance follows whatever was given back.
    let restored = info
        .core_wallet
        .restore_utxos(wallet, coins.iter().cloned());
    info.core_wallet.update_balance();
    info.publish_core_balance();
    match restored {
        Ok(unmatched) if unmatched.is_empty() => {}
        Ok(unmatched) => tracing::error!(
            %txid,
            coins = unmatched.len(),
            "no account of the wallet holds some coins of an asset lock it does not send"
        ),
        Err(error) => tracing::error!(
            %txid,
            %error,
            "the coins of an asset lock the wallet does not send come back at the next load only"
        ),
    }
    coins
        .into_iter()
        .filter(|coin| is_held(&info.core_wallet, &coin.outpoint))
        .collect()
}

/// The first lock of `waiting` that can be applied. Asked again after each one, because a lock built
/// on the change of another has that input only once the other is applied.
///
/// A lock with only some of its inputs waits until no lock has all of them. One that needs a coin of
/// a lock the network took is never applied: it can no longer confirm, also while the other one
/// still waits.
fn next_to_apply(
    wallet_info: &ManagedWalletInfo,
    waiting: &[(Txid, &TrackedAssetLock)],
    accepted: &BTreeSet<Txid>,
) -> Option<usize> {
    let taken: BTreeSet<OutPoint> = waiting
        .iter()
        .filter(|(txid, _)| accepted.contains(txid))
        .flat_map(|(_, lock)| inputs(&lock.transaction))
        .collect();
    let mut with_some_inputs = None;
    for (index, (txid, lock)) in waiting.iter().enumerate() {
        let held = held_inputs(wallet_info, &lock.transaction);
        let lost =
            !accepted.contains(txid) && inputs(&lock.transaction).any(|coin| taken.contains(&coin));
        if held == 0 || lost {
            continue;
        }
        if held == lock.transaction.input.len() {
            return Some(index);
        }
        if with_some_inputs.is_none() && accepted.contains(txid) {
            with_some_inputs = Some(index);
        }
    }
    with_some_inputs
}

/// The locks the network has for good: their own row says it ([`network_took`]), or the row of a
/// lock that spends their change does. The row of such a parent can be out of date. Visits each
/// lock once.
fn accepted_by_network(locks: &BTreeMap<Txid, &TrackedAssetLock>) -> BTreeSet<Txid> {
    let mut accepted = BTreeSet::new();
    let mut next: Vec<Txid> = locks
        .iter()
        .filter(|(_, lock)| network_took(lock))
        .map(|(txid, _)| *txid)
        .collect();
    while let Some(txid) = next.pop() {
        if let Some(lock) = locks.get(&txid) {
            if accepted.insert(txid) {
                next.extend(inputs(&lock.transaction).map(|coin| coin.txid));
            }
        }
    }
    accepted
}

/// Which of two locks built on one coin goes first: the one the network took, then one that was
/// sent. A `Built` lock may have been sent too, but nothing says so.
fn order(lock: &TrackedAssetLock) -> (bool, bool) {
    (!network_took(lock), lock.status == AssetLockStatus::Built)
}

/// Whether the network has the lock's transaction for good. The status says it, not the proof: a
/// used lock keeps none.
fn network_took(lock: &TrackedAssetLock) -> bool {
    match lock.status {
        AssetLockStatus::Built | AssetLockStatus::Broadcast => false,
        AssetLockStatus::InstantSendLocked
        | AssetLockStatus::ChainLocked
        | AssetLockStatus::Consumed
        | AssetLockStatus::RecoveredFromChain
        | AssetLockStatus::DrainCompleted
        | AssetLockStatus::Refunded => true,
    }
}

/// How many inputs of `transaction` are coins the wallet can still spend.
fn held_inputs(wallet_info: &ManagedWalletInfo, transaction: &Transaction) -> usize {
    inputs(transaction)
        .filter(|coin| is_held(wallet_info, coin))
        .count()
}

/// The inputs of `transaction` the wallet can still spend, as its coins.
fn held_coins(wallet_info: &ManagedWalletInfo, transaction: &Transaction) -> Vec<Utxo> {
    let accounts = wallet_info.accounts.all_funding_accounts();
    inputs(transaction)
        .filter_map(|coin| {
            accounts
                .iter()
                .find_map(|account| account.utxos.get(&coin).cloned())
        })
        .collect()
}

/// The inputs of the lock `txid` that are no coin of the wallet, as claims of that lock. The lock
/// spent them for good, but one can still come back, with the lock whose change it is, and must not
/// be credited then.
fn missing_inputs(
    wallet_info: &ManagedWalletInfo,
    txid: &Txid,
    transaction: &Transaction,
) -> Vec<(OutPoint, Option<Txid>)> {
    inputs(transaction)
        .filter(|coin| !is_held(wallet_info, coin))
        .map(|coin| (coin, Some(*txid)))
        .collect()
}

/// Whether the wallet can still spend `coin`. The check is on `utxos` itself:
/// `ManagedWalletInfo::holds_coin` also counts a coin kept aside as spent.
fn is_held(wallet_info: &ManagedWalletInfo, coin: &OutPoint) -> bool {
    wallet_info
        .accounts
        .all_funding_accounts()
        .iter()
        .any(|account| account.utxos.contains_key(coin))
}

fn inputs(transaction: &Transaction) -> impl Iterator<Item = OutPoint> + '_ {
    transaction.input.iter().map(|input| input.previous_output)
}

/// Drops the record a host put back without its spend. A real one would have taken the inputs, and
/// key-wallet ignores a mempool sighting of a transaction it has a record of.
fn forget_restored_record(wallet_info: &mut ManagedWalletInfo, txid: &Txid) {
    for mut account in wallet_info.accounts.all_accounts_mut() {
        account.transactions_mut().remove(txid);
    }
}

/// The accounts whose addresses the credit outputs of asset locks pay, as they are now.
///
/// Recording a lock moves the address window of its credit account. At load only a lock that
/// reached the network may do that (see
/// [`extend_funding_pools_past_paid`](crate::wallet::address_pool_restore::extend_funding_pools_past_paid)),
/// so the replay puts these back.
fn credit_accounts(wallet_info: &ManagedWalletInfo) -> BTreeMap<AccountType, ManagedAccountType> {
    wallet_info
        .accounts
        .all_accounts()
        .into_iter()
        .map(|account| account.managed_account_type())
        .map(|managed| (managed.to_account_type(), managed.clone()))
        .filter(|(account_type, _)| funding_family(account_type).is_some())
        .collect()
}

fn put_back(
    wallet_info: &mut ManagedWalletInfo,
    mut credit_accounts: BTreeMap<AccountType, ManagedAccountType>,
) {
    for mut account in wallet_info.accounts.all_accounts_mut() {
        let account_type = account.managed_account_type().to_account_type();
        if let Some(managed) = credit_accounts.remove(&account_type) {
            *account.managed_account_type_mut() = managed;
        }
    }
}
