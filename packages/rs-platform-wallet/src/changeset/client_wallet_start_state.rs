//! Per-wallet portion of [`ClientStartState`](crate::changeset::ClientStartState).

use std::collections::{BTreeMap, HashSet, VecDeque};

use crate::changeset::dashpay_backfill::DashPayBackfillRecord;
use crate::changeset::identity_manager_start_state::IdentityManagerStartState;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::account::AccountType;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;

/// Per-wallet slice of the startup snapshot.
///
/// Used as the value type in [`ClientStartState::wallets`](crate::changeset::ClientStartState::wallets).
#[derive(Debug)]
pub struct ClientWalletStartState {
    /// The key-wallet [`Wallet`] to rehydrate on startup. Carries the HD key material and account
    /// configuration the rest of the per-wallet state hangs off of.
    pub wallet: Wallet,
    /// Managed wallet info holding non-key-material state (balances,
    /// account metadata, UTXO set, etc.) for this wallet.
    pub wallet_info: ManagedWalletInfo,
    /// Lean snapshot of this wallet's
    /// [`IdentityManager`](crate::wallet::identity::IdentityManager): owned + watched identities,
    /// primary selection, and the gap-limit scan watermark.
    pub identity_manager: IdentityManagerStartState,
    /// Asset locks that have not yet been consumed by an identity
    /// registration / top-up, keyed by account index → outpoint.
    ///
    /// The load applies the spend of each lock transaction Core has not settled, from
    /// [`TrackedAssetLock::transaction`], so a persister restores the inputs as it stored them. For
    /// a registration lock that may never be sent it only keeps these coins aside. A lock
    /// transaction does not belong in [`Self::unconfirmed_outgoing_txs`], which the load also sends
    /// again: [`leave_out_transactions_that_cannot_confirm`] takes it off that list.
    ///
    /// [`leave_out_transactions_that_cannot_confirm`]: crate::wallet::core::stored_send::leave_out_transactions_that_cannot_confirm
    pub unused_asset_locks: BTreeMap<u32, BTreeMap<OutPoint, TrackedAssetLock>>,
    /// Outgoing transactions the host still has as unconfirmed, in `first_seen` order (a parent
    /// send precedes a child that spends its change: [`order_unconfirmed_outgoing`]).
    ///
    /// These are decoded here but deliberately NOT applied here: the spend has to travel through
    /// the normal `check_core_transaction(.., Mempool, ..)` path so `update_utxos` runs — dropping
    /// the input from `utxos` and recording it in `spent_outpoints`. That call is async and needs
    /// the `Wallet` and the `ManagedWalletInfo` together, so the replay happens at the async
    /// boundary in [`load_from_persistor`](crate::manager::load), not while this snapshot is being
    /// built.
    ///
    /// # Why the replay exists
    ///
    /// The spend effect of an unconfirmed outgoing transaction is never persisted: `isSpent`
    /// deliberately stays `false` on the input row until the spending transaction reaches a block,
    /// because a mempool-only sighting is reversible by eviction. A running app is still correct —
    /// the effect lives in memory. Across a restart it used to be recovered only by re-observing
    /// the transaction on the network, which is impossible for one that never got there: the input
    /// came back as spendable and the balance re-counted it, permanently. Replaying the record at
    /// load restores exactly the state the live process held.
    pub unconfirmed_outgoing_txs: Vec<Transaction>,
    /// Durable record of the DashPay coreHeight backfill, as the host last stored it — which
    /// receival contacts the historical rescan already covers, from which height each. Empty (the
    /// default) when the host never stored one, or does not persist the slot at all; the first
    /// rescan sweep then behaves exactly as before and writes one. See [`DashPayBackfillRecord`].
    pub dashpay_backfill: DashPayBackfillRecord,
    /// Funding accounts whose restored pool could not reach a persisted row:
    /// no key at or below the index may fund an asset lock.
    ///
    /// A persister that restores pools with
    /// [`restore_account_address_pools`](crate::manager::restore_account_address_pools) must
    /// forward the returned stats' `funding_issuance_floors` here; an empty map drops that guard.
    /// Leave it empty only when the restore reported no floors or no address rows were restored.
    pub funding_issuance_floors: BTreeMap<AccountType, u32>,
}

/// Put `sends`, given in the order the store first had them, into the order of
/// [`ClientWalletStartState::unconfirmed_outgoing_txs`].
///
/// A store's own order is not enough: one that keeps times in whole seconds cannot order two sends
/// a moment apart. So any send that spends another one of `sends` moves behind it. Replayed first,
/// the child would have no input to spend and be discarded as irrelevant, and its replay silently
/// lost.
pub fn order_unconfirmed_outgoing(sends: Vec<Transaction>) -> Vec<Transaction> {
    let in_batch: HashSet<Txid> = sends.iter().map(Transaction::txid).collect();
    let mut emitted: HashSet<Txid> = HashSet::new();
    let mut ordered = Vec::with_capacity(sends.len());
    let mut queue = VecDeque::from(sends);
    // Bounded: a full lap with nothing emitted means the remainder depends on itself, which valid
    // transactions cannot do. Emit in the given order rather than spin.
    let mut passed_over = 0usize;
    while let Some(send) = queue.pop_front() {
        let waits_on_batch_peer = send.input.iter().any(|input| {
            let parent = input.previous_output.txid;
            in_batch.contains(&parent) && !emitted.contains(&parent)
        });
        if waits_on_batch_peer && passed_over <= queue.len() {
            queue.push_back(send);
            passed_over += 1;
            continue;
        }
        emitted.insert(send.txid());
        ordered.push(send);
        passed_over = 0;
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::{ScriptBuf, TxIn, TxOut};

    fn spending(parent: Txid, value: u64) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(parent, 0),
                ..Default::default()
            }],
            output: vec![TxOut {
                value,
                script_pubkey: ScriptBuf::new(),
            }],
            special_transaction_payload: None,
        }
    }

    fn root(value: u64) -> Transaction {
        spending(Txid::from_byte_array([1; 32]), value)
    }

    #[test]
    fn should_order_a_reversed_chain_parents_first() {
        let a = root(90_000);
        let b = spending(a.txid(), 80_000);
        let c = spending(b.txid(), 70_000);
        assert_eq!(
            order_unconfirmed_outgoing(vec![c.clone(), b.clone(), a.clone()]),
            [a, b, c]
        );
    }

    #[test]
    fn should_keep_the_given_order_of_independent_sends() {
        let sends = vec![root(20_000), root(10_000), root(30_000)];
        assert_eq!(order_unconfirmed_outgoing(sends.clone()), sends);
    }
}
