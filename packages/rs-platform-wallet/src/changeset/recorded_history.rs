//! Stored transaction history a persister hands back at load.
//!
//! The replay that consumes it lives in
//! [`history_replay`](crate::manager::history_replay); this module only
//! carries the persister-agnostic input shape.

use std::collections::{BTreeMap, BTreeSet};

use super::ClientWalletStartState;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{Network, OutPoint, Transaction, TxOut, Txid};
use dpp::prelude::AssetLockProof;
use key_wallet::managed_account::transaction_record::{
    InputDetail, TransactionDirection, TransactionRecord,
};
use key_wallet::transaction_checking::TransactionContext;

/// Network evidence prefetched before a backend opens its authoritative snapshot.
#[derive(Debug, Clone, Default)]
pub struct ReplayEvidence {
    /// Only the SPV runtime can construct these proofs; stored contexts cannot.
    pub instant_locks: BTreeMap<Txid, CheckedInstantLock>,
    /// Transactions whose stored InstantLock was checked by a running SPV client
    /// and failed verification; replay drops their lock and restores them as pending.
    pub unverifiable_instant_locks: BTreeSet<Txid>,
}

/// An InstantLock the running SPV client checked against its masternode
/// quorums: structure first, then the BLS signature of the lock's cycle.
///
/// Built only by the SPV runtime, so a lock read back from storage cannot pose
/// as one. It is bound to the network of the client that checked it; the
/// transaction it locks is matched by [`matches_transaction`](Self::matches_transaction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedInstantLock {
    instant_lock: InstantLock,
    network: Network,
}

impl CheckedInstantLock {
    /// Wrap a lock the SPV client of `network` has just verified.
    pub(crate) fn new(instant_lock: InstantLock, network: Network) -> Self {
        Self {
            instant_lock,
            network,
        }
    }

    /// The network whose quorums signed the lock.
    pub fn network(&self) -> Network {
        self.network
    }

    /// The txid the lock names.
    pub fn txid(&self) -> Txid {
        self.instant_lock.txid
    }

    /// The verified lock.
    pub fn instant_lock(&self) -> &InstantLock {
        &self.instant_lock
    }

    /// Whether the lock finalizes `transaction` on `network`: the same txid,
    /// and the transaction's lock inputs in the order the lock lists them.
    pub fn matches_transaction(&self, network: Network, transaction: &Transaction) -> bool {
        self.network == network
            && self.instant_lock.txid == transaction.txid()
            && self.instant_lock.inputs == InstantLock::lock_inputs(transaction)
    }
}

/// Every stored transaction of one wallet, replayed at load to rebuild spend guards.
///
/// Persisted UTXO rows say which outputs are unspent, but not which outpoints
/// the wallet has seen spent. Without that in-memory state a redelivered
/// funding transaction (rescan, gap-limit rediscovery) re-credits an output
/// that a confirmed spend already consumed. Replaying the stored history
/// through the wallet checker rebuilds it; the persisted UTXO set stays
/// authoritative for which outputs are credited.
///
/// Empty means "no history supplied": load keeps the projection as restored.
///
/// The load keeps the funding of a tracked asset lock at `ChainLocked`,
/// `Consumed` or `RecoveredFromChain` out of the replay when nothing here
/// places it in a block or locks it: its row here, and any unconfirmed record
/// already attached to the restored wallet, which it puts back afterwards.
#[derive(Debug, Clone, Default)]
pub struct RecordedHistory {
    /// Persisted InstantSend observations; the owner decides whether their proof is required.
    pub required_instant_locks: BTreeSet<Txid>,
    /// Stored coin material, including spent rows; ownership is checked by the wallet.
    pub owned_prevouts: BTreeMap<OutPoint, TxOut>,
    /// Stored transactions, in any order; the replay orders them.
    pub transactions: Vec<StoredTransaction>,
    /// Persisted InstantSend locks keyed by the txid they lock. A lock that
    /// arrived after its transaction was stored never rewrote the stored
    /// context, so the replay upgrades a matching mempool record itself.
    pub instant_locks: BTreeMap<Txid, InstantLock>,
}

impl RecordedHistory {
    /// Whether the persister supplied no history at all.
    pub fn is_empty(&self) -> bool {
        self.transactions.is_empty()
    }
}

/// One stored transaction as its persister keeps it.
#[derive(Debug, Clone)]
pub struct StoredTransaction {
    /// The txid the store keys this row under. Kept apart from
    /// `transaction` because the two are not proof of each other: a lock is
    /// only trusted when both agree with it.
    pub txid: Txid,
    /// The consensus transaction body.
    pub transaction: Transaction,
    /// The stored confirmation context.
    pub context: TransactionContext,
    /// The wallet-level net amount the store holds, when it keeps one.
    pub stored_net_amount: Option<i64>,
    /// The wallet-level direction the store holds, when it keeps one.
    pub stored_direction: Option<TransactionDirection>,
    /// The wallet-owned inputs the store recorded for this transaction.
    ///
    /// Load excludes spent outputs, so a spend whose funding survives only as
    /// a height row replays with no owned input; these let the replay stage
    /// that input and rebuild its spent mark. Empty when the store keeps no
    /// per-input ownership: the replay then only keeps the coin of a
    /// chain-locked or InstantSend-locked spend from being credited again,
    /// without attributing the spend.
    ///
    /// A store that drops the coin of an unconfirmed spend from the load
    /// projection must record that spend's owned inputs here: the replay
    /// guards an unconfirmed spend only through a coin it can spend.
    pub owned_inputs: Vec<InputDetail>,
}

impl From<TransactionRecord> for StoredTransaction {
    fn from(record: TransactionRecord) -> Self {
        Self {
            txid: record.txid,
            stored_net_amount: Some(record.net_amount),
            stored_direction: Some(record.direction),
            owned_inputs: record.input_details,
            transaction: record.transaction,
            context: record.context,
        }
    }
}

/// Advisory proof candidates from every persisted source of wallet finality.
/// These bytes grant no authority until the SPV verifier and fresh snapshot agree.
pub fn replay_lock_candidates(state: &ClientWalletStartState) -> Vec<InstantLock> {
    let mut locks: Vec<_> = state
        .recorded_history
        .instant_locks
        .values()
        .cloned()
        .collect();
    locks.extend(
        state
            .recorded_history
            .transactions
            .iter()
            .filter_map(|record| match &record.context {
                TransactionContext::InstantSend(lock) => Some(lock.clone()),
                _ => None,
            }),
    );
    locks.extend(
        state
            .unused_asset_locks
            .values()
            .flat_map(BTreeMap::values)
            .filter_map(|tracked| match &tracked.proof {
                Some(AssetLockProof::Instant(proof)) => Some(proof.instant_lock().clone()),
                _ => None,
            }),
    );
    locks
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::{ScriptBuf, TxIn};

    fn spend(inputs: &[u8]) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: inputs
                .iter()
                .map(|byte| TxIn {
                    previous_output: OutPoint::new(Txid::from_byte_array([*byte; 32]), 0),
                    ..Default::default()
                })
                .collect(),
            output: vec![TxOut {
                value: 1_000,
                script_pubkey: ScriptBuf::new(),
            }],
            special_transaction_payload: None,
        }
    }

    fn lock_for(transaction: &Transaction) -> InstantLock {
        InstantLock {
            txid: transaction.txid(),
            inputs: InstantLock::lock_inputs(transaction),
            ..Default::default()
        }
    }

    #[test]
    fn should_match_the_transaction_it_locks_on_its_network() {
        let transaction = spend(&[1, 2]);
        let checked = CheckedInstantLock::new(lock_for(&transaction), Network::Testnet);

        assert!(checked.matches_transaction(Network::Testnet, &transaction));
        assert_eq!(checked.txid(), transaction.txid());
        assert_eq!(checked.network(), Network::Testnet);
    }

    #[test]
    fn should_not_match_on_another_network() {
        let transaction = spend(&[1, 2]);
        let checked = CheckedInstantLock::new(lock_for(&transaction), Network::Testnet);

        assert!(!checked.matches_transaction(Network::Mainnet, &transaction));
    }

    #[test]
    fn should_not_match_another_transaction() {
        let locked = spend(&[1, 2]);
        let checked = CheckedInstantLock::new(lock_for(&locked), Network::Testnet);

        assert!(!checked.matches_transaction(Network::Testnet, &spend(&[3])));
    }

    #[test]
    fn should_not_match_when_the_lock_inputs_differ_from_the_transaction() {
        let transaction = spend(&[1, 2]);
        let mut reordered = lock_for(&transaction);
        reordered.inputs.reverse();
        let mut missing = lock_for(&transaction);
        missing.inputs.pop();

        for lock in [reordered, missing] {
            let checked = CheckedInstantLock::new(lock, Network::Testnet);
            assert!(!checked.matches_transaction(Network::Testnet, &transaction));
        }
    }
}
