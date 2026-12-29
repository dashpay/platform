//! The coins an unfinished asset lock holds across a restart.
//!
//! In a running app a sent lock takes its inputs out of the wallet's coins and adds its change. A
//! host does not store that spend until the transaction is in a block, and never saw it for a lock
//! that was only built, so a loaded wallet would offer the inputs to the next payment, which kills
//! the lock, and count them beside its change. The lock's own row keeps the whole transaction, so
//! the load applies the spend again from there.

use std::collections::BTreeMap;

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::account::AccountType;
use key_wallet::managed_account::managed_account_type::ManagedAccountType;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::transaction_context::TransactionContext;
use key_wallet::transaction_checking::wallet_checker::WalletTransactionChecker;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;

use super::funding_account::funding_family;
use super::tracked::{AssetLockStatus, TrackedAssetLock};

/// What [`replay_unsettled_lock_spends`] did, counted in lock transactions.
#[derive(Debug, Default)]
pub(crate) struct LockSpendReplay {
    /// Applied: the inputs are spent and the change is held. The wallet's own records of each one.
    pub(crate) replayed: BTreeMap<Txid, Vec<TransactionRecord>>,
    /// In a block or InstantSend-locked by the wallet's own record: nothing to apply.
    pub(crate) settled: usize,
    /// None of the inputs is a coin of the wallet any more.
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
/// A lock the network took ([`network_took`]) did not lose its missing inputs: the store has them
/// as spent by it. An input it still has came back at this load, with the transaction that made
/// the coin (an unconfirmed send, or another lock applied here). Such a lock is applied with the
/// inputs it has.
///
/// This is bookkeeping only. Sending the transaction again stays with
/// [`catch_up_asset_lock`](super::manager::AssetLockManager::catch_up_asset_lock), which refuses
/// some locks. A lock whose transaction never confirms therefore keeps its inputs for as long as
/// its row exists, as it does in a running app.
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
        if !network_took(kept) {
            *kept = lock;
        }
    }
    let (settled, mut waiting): (Vec<_>, Vec<_>) = transactions
        .into_iter()
        .partition(|(txid, _)| wallet_info.transaction_is_settled(txid));
    outcome.settled = settled.len();
    // Of two locks built on one coin, the one the network took goes first.
    waiting.sort_by_key(|(_, lock)| !network_took(lock));

    let credit_accounts = credit_accounts(wallet_info);
    // A lock built on the change of another one has its input only once that one is applied, so
    // one with only some of its inputs waits until no lock has all of them.
    let mut some_inputs_do = false;
    loop {
        let before = waiting.len();
        let mut blocked = Vec::new();
        for (txid, lock) in waiting {
            let transaction = &lock.transaction;
            let held = held_inputs(wallet_info, transaction);
            let applies = held == transaction.input.len() || (some_inputs_do && network_took(lock));
            if held == 0 || !applies {
                blocked.push((txid, lock));
                continue;
            }
            forget_restored_record(wallet_info, &txid);
            let result = wallet_info
                .check_core_transaction(
                    transaction,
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
                outcome.replayed.insert(txid, own.cloned().collect());
            }
        }
        waiting = blocked;
        let stuck = waiting.len() == before;
        if stuck && some_inputs_do {
            break;
        }
        some_inputs_do = stuck;
    }
    put_back(wallet_info, credit_accounts);

    for (_, lock) in waiting {
        if held_inputs(wallet_info, &lock.transaction) == 0 {
            outcome.inputs_gone += 1;
        } else {
            outcome.contested += 1;
        }
    }
    outcome
}

/// Whether the network has the lock's transaction for good. The status says it, not the proof: a
/// used lock keeps none.
fn network_took(lock: &TrackedAssetLock) -> bool {
    !matches!(
        lock.status,
        AssetLockStatus::Built | AssetLockStatus::Broadcast
    )
}

/// How many inputs of `transaction` are coins the wallet can still spend. The check is on `utxos`
/// itself: `ManagedWalletInfo::holds_coin` also counts a coin kept aside as spent.
fn held_inputs(wallet_info: &ManagedWalletInfo, transaction: &Transaction) -> usize {
    let accounts = wallet_info.accounts.all_funding_accounts();
    transaction
        .input
        .iter()
        .filter(|input| {
            accounts
                .iter()
                .any(|account| account.utxos.contains_key(&input.previous_output))
        })
        .count()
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
