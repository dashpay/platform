//! Load-time replay of stored transaction history.
//!
//! A persister hands back its stored records as a [`RecordedHistory`];
//! [`replay_recorded_history`] runs them through the wallet checker so the
//! in-memory spend state (`spent_outpoints`, `observed_spent_outpoints`,
//! InstantSend upgrades) matches what a live process held. Without it a
//! redelivered funding transaction re-credits an output a confirmed spend
//! already consumed.
//!
//! Backends apply typed repair effects in their atomic load scope and return
//! the replay outcome with the snapshot; raw legacy loads cannot claim a repair.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::task::{Context, Poll, Waker};

use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::transaction::TransactionPayload;
use dashcore::{Address, OutPoint, Transaction, TxOut, Txid};
use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
use key_wallet::account::AccountType;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{
    InputDetail, TransactionDirection, TransactionRecord,
};
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::transaction_checking::{
    TransactionContext, TransactionType, WalletTransactionChecker,
};
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use key_wallet::Utxo;

use super::history_authorization::plan_history_authorization;
pub use super::history_authorization::HistoryAuthorization;
pub use super::history_claims::{
    held_sweep_claimant, HistoryReplayEffects, HistoryReplayOperationEffects, ReplayClaimEffect,
    StoredReplayClaim,
};
use super::history_repair::restorable_claims;
pub use super::history_repair::{repair_wallet_history, HistoryRepairError, HistoryRepairStore};
use crate::changeset::changeset::SweepBatch;
use crate::changeset::recorded_history::ReplayEvidence;
use crate::changeset::{
    is_owned, ClientStartState, ClientWalletStartState, RecordedHistory, StoredTransaction,
};
use crate::wallet::asset_lock::sync::recovery::{
    add_tracked_instant_locks, detach_unconfirmed_records, final_lock_input_claims,
    reattach_records, recorded_input_conflicts, withhold_chain_final_fundings,
};
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::platform_wallet::ObservedInputConflict;
use crate::wallet::platform_wallet::WalletId;

/// Backend snapshot and the replay verdict committed with each wallet.
#[derive(Debug, Default)]
pub struct HistoryReplayLoad {
    /// Authoritative wallet snapshots after successful replay.
    pub state: ClientStartState,
    /// Replay outcomes keyed by wallet; missing means the backend supplied raw history.
    pub outcomes: BTreeMap<WalletId, HistoryReplay>,
}

/// What [`replay_recorded_history`] made of the stored history.
#[derive(Debug, Default)]
pub struct HistoryReplay {
    /// Confirmed competing spends observed before replay can evict their records.
    pub recorded_conflicts: BTreeMap<OutPoint, ObservedInputConflict>,
    /// Impossible-claim rejections and surviving claims for atomic backend repair.
    pub authorization: HistoryAuthorization,
    /// How many records went through the wallet checker.
    pub replayed: usize,
    /// The canonical txids of the records that went through the wallet checker.
    pub replayed_txids: BTreeSet<Txid>,
    /// Stored transactions the replay removed or left out: the losers of a
    /// settled conflict with their descendants, and the records with unsafe
    /// amounts.
    pub retired: HashSet<Txid>,
    /// The retired records a stored conflict winner defeated, with their
    /// descendants. A record only left out for unsafe amounts is not among
    /// them: nothing has proven the coins it spends free.
    pub defeated: HashSet<Txid>,
    /// Conflict effects for the backend to apply in its load transaction.
    pub sweeps: Vec<SweepBatch>,
    /// Materialized inputs withheld for final asset locks, requiring a durable hold.
    pub withheld_asset_lock_inputs: BTreeMap<OutPoint, Txid>,
    /// Outpoints the replayed checks newly locked (masternode collateral), for
    /// the load to store with its other locks.
    pub locked_outpoints: Vec<OutPoint>,
    /// Recovery views cannot settle or resend even when proof is available.
    pub read_only: bool,
}

impl HistoryReplay {
    /// The unconfirmed sends of `sends` still worth dispatching again.
    ///
    /// A dispatch hands the transaction back to the wallet as a mempool
    /// sighting: a retired loser would be recorded again, and a record with
    /// unsafe amounts would reach the checker the replay kept it from.
    pub fn resendable(&self, sends: Vec<Transaction>) -> Vec<Transaction> {
        if self.read_only {
            return Vec::new();
        }
        sends
            .into_iter()
            .filter(|send| !self.retired.contains(&send.txid()))
            .collect()
    }
}

/// A blocking backend cannot commit a replay that suspended part-way through.
#[derive(Debug, thiserror::Error)]
pub enum HistoryReplayError {
    /// The snapshot requires finality evidence and no SPV verifier checked it yet.
    #[error("wallet history requires verified finality evidence; start SPV and retry load")]
    MissingFinalityEvidence { txids: BTreeSet<Txid> },
    /// A surviving mined record has operands no valid transaction can carry.
    #[error("stored mined transactions have unsafe accounting amounts: {txids:?}")]
    UnsafeMinedAmounts { txids: BTreeSet<Txid> },
    /// A legacy backend cannot persist the repair required by the common replay.
    #[error("wallet history requires an atomic persistence replay before it can be loaded")]
    AtomicPersistenceRequired,
    /// The wallet checker requested asynchronous work during local restoration.
    #[error("wallet history replay requires asynchronous work")]
    Suspended,
    /// Applying the planned effects did not reconcile this wallet's history.
    #[error("wallet history still conflicts after atomic replay")]
    UnsettledAfterReplay,
}

/// Prepare every active persisted source before the common replay settles history.
/// On success, `recorded_history` retains the prepared identities for storage effects.
pub async fn replay_wallet_history(
    state: &mut ClientWalletStartState,
    evidence: &ReplayEvidence,
) -> Result<HistoryReplay, HistoryReplayError> {
    let mut history = state.recorded_history.clone();
    let mut bodies: HashSet<_> = history
        .transactions
        .iter()
        .map(|row| row.transaction.txid())
        .collect();
    // Every active persisted body enters the same authorization/finality pipeline.
    // Terminal tracked proofs stay archival and do not create replay candidates.
    for transaction in state.unconfirmed_outgoing_txs.iter().chain(
        state
            .unused_asset_locks
            .values()
            .flat_map(BTreeMap::values)
            .filter(|lock| !lock.status.is_consumed())
            .map(|lock| &lock.transaction),
    ) {
        if bodies.insert(transaction.txid()) {
            history.transactions.push(StoredTransaction {
                txid: transaction.txid(),
                transaction: transaction.clone(),
                context: TransactionContext::Mempool,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            });
        }
    }
    for lock in state.unused_asset_locks.values().flat_map(BTreeMap::values) {
        if lock.status == AssetLockStatus::InstantSendLocked {
            history
                .required_instant_locks
                .insert(lock.transaction.txid());
        }
    }
    let history_txids: HashSet<_> = history
        .transactions
        .iter()
        .map(|stored| stored.txid)
        .collect();
    let recorded_conflicts = recorded_input_conflicts(
        state.unused_asset_locks.values().flat_map(BTreeMap::values),
        &history,
    );
    add_tracked_instant_locks(
        &mut history,
        &history_txids,
        state.unused_asset_locks.values().flat_map(BTreeMap::values),
    );
    let prepared_history = history.clone();
    let withheld = withhold_chain_final_fundings(
        &mut history,
        state.unused_asset_locks.values().flat_map(BTreeMap::values),
    );
    let has_lock_material = |txid: &Txid| {
        history.instant_locks.contains_key(txid)
            || evidence.instant_locks.contains_key(txid)
            || state
                .unused_asset_locks
                .values()
                .flat_map(BTreeMap::values)
                .any(|lock| lock.transaction.txid() == *txid && lock.proof.is_some())
    };
    // Status-only legacy observations have nothing the verifier can retry.
    // Keep the stored marker in prepared_history so every load recomputes recovery.
    let legacy: BTreeSet<_> = history
        .transactions
        .iter()
        .filter(|row| {
            history.required_instant_locks.contains(&row.txid)
                && matches!(row.context, TransactionContext::Mempool)
                && !has_lock_material(&row.txid)
        })
        .map(|row| row.txid)
        .collect();
    // A required marker with no lock material on a mined row is satisfied by the block:
    // drop the marker without downgrading or rewinding.
    let mined_without_lock: BTreeSet<_> = history
        .transactions
        .iter()
        .filter(|row| {
            history.required_instant_locks.contains(&row.txid)
                && matches!(
                    row.context,
                    TransactionContext::InBlock(_) | TransactionContext::InChainLockedBlock(_)
                )
                && !has_lock_material(&row.txid)
        })
        .map(|row| row.txid)
        .collect();
    // Stored locks that a running SPV client checked and rejected are dropped
    // and recovered through the same unconfirmed-spend path as legacy rows.
    let unverifiable_unmined: BTreeSet<_> = history
        .transactions
        .iter()
        .filter(|row| {
            evidence.unverifiable_instant_locks.contains(&row.txid)
                && !evidence.instant_locks.contains_key(&row.txid)
                && matches!(
                    row.context,
                    TransactionContext::Mempool | TransactionContext::InstantSend(_)
                )
        })
        .map(|row| row.txid)
        .collect();
    let downgraded: BTreeSet<_> = legacy.union(&unverifiable_unmined).copied().collect();
    history
        .required_instant_locks
        .retain(|txid| !downgraded.contains(txid) && !mined_without_lock.contains(txid));
    for account in state.wallet_info.accounts.all_funding_accounts_mut() {
        for coin in account
            .utxos
            .values_mut()
            .filter(|coin| downgraded.contains(&coin.outpoint.txid))
        {
            coin.is_instantlocked = false;
            coin.is_confirmed = false;
        }
    }
    let withheld_records = detach_unconfirmed_records(&mut state.wallet_info, &withheld);
    let mut outcome = replay_recorded_history_with_evidence(
        &mut state.wallet_info,
        &mut state.wallet,
        history,
        evidence,
    )
    .await?;
    reattach_records(&mut state.wallet_info, withheld_records);
    state.recorded_history = prepared_history;
    outcome.recorded_conflicts = recorded_conflicts;
    state.unconfirmed_outgoing_txs =
        outcome.resendable(std::mem::take(&mut state.unconfirmed_outgoing_txs));
    for lock in state
        .unused_asset_locks
        .values_mut()
        .flat_map(BTreeMap::values_mut)
    {
        if downgraded.contains(&lock.transaction.txid())
            && lock.status == AssetLockStatus::InstantSendLocked
        {
            lock.status = AssetLockStatus::Broadcast;
            if matches!(lock.proof, Some(AssetLockProof::Instant(_))) {
                lock.proof = None;
            }
        }
    }
    if !downgraded.is_empty() {
        // StoredTransaction has no first_seen; wallet birth is the supported safe floor.
        // This runs before registration, so no live filter batch can overtake the rewind.
        let floor = state.wallet_info.birth_height().saturating_sub(1);
        let cursor = state.wallet_info.synced_height().min(floor);
        state.wallet_info.update_synced_height(cursor);
        // The host ABI may omit both funding bodies and input ownership. Keep their
        // claims even when the checker cannot attribute the unconfirmed spend yet.
        let claims: Vec<_> = state
            .recorded_history
            .transactions
            .iter()
            .filter(|row| {
                downgraded.contains(&row.txid)
                    && !outcome.defeated.contains(&row.txid)
                    && !outcome.authorization.rejected.contains(&row.txid)
            })
            .flat_map(|row| {
                row.transaction.input.iter().map(|input| StoredReplayClaim {
                    outpoint: input.previous_output,
                    claimant: Some(row.txid),
                    mined_height: None,
                })
            })
            .collect();
        let claims = restorable_claims(state, &outcome, &claims);
        let inputs: BTreeSet<_> = claims.iter().map(|(input, _)| *input).collect();
        for account in state.wallet_info.accounts.all_funding_accounts_mut() {
            account.utxos.retain(|input, _| !inputs.contains(input));
        }
        state.wallet_info.restore_spent_outpoints(&claims);
        if !legacy.is_empty() {
            tracing::warn!(
                wallet_id = %hex::encode(state.wallet_info.wallet_id),
                transactions = legacy.len(),
                synced_height = cursor,
                "load: legacy InstantSend proof material absent; restored as unconfirmed and rewound filter scan to wallet birth"
            );
        }
        if !unverifiable_unmined.is_empty() {
            tracing::warn!(
                wallet_id = %hex::encode(state.wallet_info.wallet_id),
                transactions = unverifiable_unmined.len(),
                synced_height = cursor,
                "load: stored InstantLock failed SPV verification; restored as unconfirmed and rewound filter scan to wallet birth"
            );
        }
    }
    let final_claims = final_lock_input_claims(
        state
            .unused_asset_locks
            .values()
            .flat_map(BTreeMap::values)
            .filter(|lock| {
                let txid = lock.transaction.txid();
                !outcome.defeated.contains(&txid) && !outcome.authorization.rejected.contains(&txid)
            }),
    );
    let claimants: BTreeMap<_, _> = final_claims
        .iter()
        .filter_map(|(input, claimant)| claimant.map(|claimant| (*input, claimant)))
        .collect();
    // Claims prevent future credits, but spendability checks the materialized UTXO set.
    for account in state.wallet_info.accounts.all_funding_accounts_mut() {
        account.utxos.retain(|input, _| {
            if let Some(claimant) = claimants.get(input) {
                outcome.withheld_asset_lock_inputs.insert(*input, *claimant);
                false
            } else {
                true
            }
        });
    }
    state.wallet_info.restore_spent_outpoints(&final_claims);
    state.wallet_info.update_balance();
    Ok(outcome)
}

/// Run wallet preparation and replay in the backend's synchronous atomic scope.
pub fn replay_wallet_history_blocking(
    state: &mut ClientWalletStartState,
    evidence: &ReplayEvidence,
) -> Result<HistoryReplay, HistoryReplayError> {
    let original_wallet = state.wallet.clone();
    let original_info = state.wallet_info.clone();
    let original_history = state.recorded_history.clone();
    let original_sends = state.unconfirmed_outgoing_txs.clone();
    let result = {
        let mut replay = std::pin::pin!(replay_wallet_history(state, evidence));
        replay
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
    };
    let error = match result {
        Poll::Ready(Ok(outcome)) => return Ok(outcome),
        Poll::Ready(Err(error)) => error,
        Poll::Pending => HistoryReplayError::Suspended,
    };
    state.wallet = original_wallet;
    state.wallet_info = original_info;
    state.recorded_history = original_history;
    state.unconfirmed_outgoing_txs = original_sends;
    Err(error)
}

/// Run the common replay inside a synchronous backend's transaction.
pub fn replay_recorded_history_blocking(
    wallet_info: &mut ManagedWalletInfo,
    wallet: &mut Wallet,
    history: RecordedHistory,
    evidence: &ReplayEvidence,
) -> Result<HistoryReplay, HistoryReplayError> {
    let original_info = wallet_info.clone();
    let original_wallet = wallet.clone();
    let outcome = {
        let mut replay = std::pin::pin!(replay_recorded_history_with_evidence(
            wallet_info,
            wallet,
            history,
            evidence
        ));
        replay
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
    };
    match outcome {
        Poll::Ready(Ok(replay)) => Ok(replay),
        Poll::Ready(Err(error)) => {
            *wallet_info = original_info;
            *wallet = original_wallet;
            Err(error)
        }
        Poll::Pending => {
            *wallet_info = original_info;
            *wallet = original_wallet;
            Err(HistoryReplayError::Suspended)
        }
    }
}

/// Restore spend reservations and finality guards without re-crediting outputs excluded by persistence.
///
/// The persisted UTXO set already restored onto `wallet_info` stays
/// authoritative for credits: an output the replay credits but persistence
/// did not hold as unspent is dropped again, so the replay only ever removes.
/// A coin it keeps also keeps its stored lock, InstantSend status and
/// confirmation.
///
/// Unconfirmed (mempool / InstantSend) spends are replayed too: without them a
/// redelivered funding transaction would re-credit an output they reserve.
/// A persisted lock upgrades its mempool record to InstantSend, because a lock
/// that arrived after its transaction was stored never rewrote the record.
///
/// Raw restored records are replayed too: their presence alone does not
/// establish spend guards. Their labels, fees and proof-lookup records survive
/// replay unless a final conflicting transaction sweeps them.
///
/// A stored transaction that a settled one beats to an input is not replayed,
/// nor are its unconfirmed descendants, and their persisted outputs are dropped.
///
/// A record whose amounts would overflow the checker's signed arithmetic
/// ([`unsafe_replay_amounts`]) is left out when unmined. A surviving mined
/// record with such operands fails load as corrupt storage, after required
/// proofs and conflict precedence have been resolved. Restored coins stay reserved, and an
/// unconfirmed one stays on record, unchecked, so that a settled conflict
/// still sweeps it and releases them. A coin several such records spend is
/// held as [`reservation_claimant`] decides.
///
/// Returns how many records were replayed and which stored transactions were
/// retired instead.
pub async fn replay_recorded_history(
    wallet_info: &mut ManagedWalletInfo,
    wallet: &mut Wallet,
    history: RecordedHistory,
) -> Result<HistoryReplay, HistoryReplayError> {
    replay_recorded_history_with_evidence(wallet_info, wallet, history, &ReplayEvidence::default())
        .await
}

/// Replay only after binding prefetched proof to this snapshot's exact body and lock.
pub async fn replay_recorded_history_with_evidence(
    wallet_info: &mut ManagedWalletInfo,
    wallet: &mut Wallet,
    history: RecordedHistory,
    evidence: &ReplayEvidence,
) -> Result<HistoryReplay, HistoryReplayError> {
    let mut deferred = BTreeSet::new();
    let mut history = history;
    // A checkpoint proves its exact block, never every lower height.
    for stored in &mut history.transactions {
        if let TransactionContext::InBlock(block) = stored.context {
            if wallet_info
                .metadata
                .last_applied_chain_lock
                .as_ref()
                .is_some_and(|lock| {
                    block.height() == lock.block_height && block.block_hash() == lock.block_hash
                })
            {
                stored.context = TransactionContext::InChainLockedBlock(block);
            }
        }
    }
    // Stored locks that a running SPV client checked and rejected are dropped so
    // the transaction replays as pending (or keeps its block context if mined).
    let unverifiable: BTreeSet<_> = evidence
        .unverifiable_instant_locks
        .iter()
        .copied()
        .filter(|txid| !evidence.instant_locks.contains_key(txid))
        .collect();
    if !unverifiable.is_empty() {
        history
            .required_instant_locks
            .retain(|txid| !unverifiable.contains(txid));
        history
            .instant_locks
            .retain(|txid, _| !unverifiable.contains(txid));
        for stored in &mut history.transactions {
            if unverifiable.contains(&stored.txid)
                && matches!(stored.context, TransactionContext::InstantSend(_))
            {
                stored.context = TransactionContext::Mempool;
            }
        }
        let unmined_unverifiable: BTreeSet<_> = history
            .transactions
            .iter()
            .filter(|stored| {
                unverifiable.contains(&stored.txid)
                    && matches!(stored.context, TransactionContext::Mempool)
            })
            .map(|stored| stored.txid)
            .collect();
        for account in wallet_info.accounts.all_funding_accounts_mut() {
            for coin in account
                .utxos
                .values_mut()
                .filter(|coin| unverifiable.contains(&coin.outpoint.txid))
            {
                coin.is_instantlocked = false;
                if unmined_unverifiable.contains(&coin.outpoint.txid) {
                    coin.is_confirmed = false;
                }
            }
        }
    }
    // Preserve the planner's protection of observed IS descendants, including sidecars.
    // This is a local candidate context; verification below still gates every effect.
    for stored in &mut history.transactions {
        if matches!(stored.context, TransactionContext::Mempool) {
            if let Some(lock) = history
                .instant_locks
                .get(&stored.txid)
                .filter(|lock| lock_matches_record(lock, stored))
            {
                stored.context = TransactionContext::InstantSend(lock.clone());
            }
        }
    }
    // Preview only authoritative ChainLock winners with the same conflict planner.
    // Their own old IS metadata, and that of definite losers, cannot change the verdict.
    // No preview effect is applied before all remaining required proof is rebound.
    let operands: Vec<ReplayOperands<'_>> = history
        .transactions
        .iter()
        .map(|stored| {
            (
                stored.txid,
                &stored.transaction,
                stored.owned_inputs.as_slice(),
            )
        })
        .collect();
    let invalid_txids = invalid_bodies(&unsafe_replay_amounts(wallet_info, &operands));
    let marker_preview = (!history.required_instant_locks.is_empty()).then(|| {
        let mut records = history.transactions.clone();
        for stored in &mut records {
            if history.required_instant_locks.contains(&stored.txid)
                && matches!(stored.context, TransactionContext::Mempool)
            {
                // The scratch sweep reads only this observation's variant, not a signature.
                // Never return this placeholder to the replay or an evidence provider.
                stored.context = TransactionContext::InstantSend(InstantLock {
                    txid: stored.txid,
                    inputs: stored
                        .transaction
                        .input
                        .iter()
                        .map(|input| input.previous_output)
                        .collect(),
                    ..Default::default()
                });
            }
        }
        records
    });
    let chain_final_losers = plan_replay_sweeps_where(
        wallet_info,
        marker_preview.as_deref().unwrap_or(&history.transactions),
        &invalid_txids,
        |stored| matches!(stored.context, TransactionContext::InChainLockedBlock(_)),
    )
    .removed;
    for stored in &mut history.transactions {
        if matches!(stored.context, TransactionContext::InChainLockedBlock(_))
            || chain_final_losers.contains(&stored.txid)
        {
            history.required_instant_locks.remove(&stored.txid);
            history.instant_locks.remove(&stored.txid);
            if matches!(stored.context, TransactionContext::InstantSend(_)) {
                stored.context = TransactionContext::Mempool;
            }
        }
    }
    deferred.extend(history.required_instant_locks.iter().copied());
    for stored in &history.transactions {
        if history.required_instant_locks.contains(&stored.txid) {
            if let Some(proof) = evidence.instant_locks.get(&stored.txid).filter(|proof| {
                proof.network() == wallet_info.network()
                    && proof.txid() == stored.txid
                    && proof.matches_transaction(wallet_info.network(), &stored.transaction)
            }) {
                deferred.remove(&stored.txid);
                history
                    .instant_locks
                    .entry(stored.txid)
                    .or_insert_with(|| proof.instant_lock().clone());
            }
        }
    }
    for stored in &history.transactions {
        let locks =
            history
                .instant_locks
                .get(&stored.txid)
                .into_iter()
                .chain(match &stored.context {
                    TransactionContext::InstantSend(lock) => Some(lock),
                    _ => None,
                });
        for lock in locks {
            if !evidence
                .instant_locks
                .get(&stored.txid)
                .is_some_and(|proof| {
                    proof.network() == wallet_info.network()
                        && proof.txid() == stored.txid
                        && proof.instant_lock() == lock
                        && proof.matches_transaction(wallet_info.network(), &stored.transaction)
                })
            {
                deferred.insert(stored.txid);
            }
        }
    }
    if !deferred.is_empty() {
        tracing::warn!(
            wallet_id = %hex::encode(wallet_info.wallet_id),
            txids = ?deferred,
            "load: wallet history requires verified finality evidence; start SPV and retry load"
        );
        return Err(HistoryReplayError::MissingFinalityEvidence { txids: deferred });
    }
    let RecordedHistory {
        required_instant_locks: _,
        mut owned_prevouts,
        mut transactions,
        instant_locks,
    } = history;
    if transactions.is_empty() {
        return Ok(HistoryReplay::default());
    }
    let owns = |script: &dashcore::ScriptBuf| {
        dashcore::Address::from_script(script, wallet_info.network())
            .ok()
            .is_some_and(|address| {
                wallet_info
                    .accounts
                    .all_funding_accounts()
                    .into_iter()
                    .any(|account| {
                        !funds_account_type(account).is_contact_owned()
                            && account.contains_address(&address)
                    })
            })
    };
    owned_prevouts.retain(|_, output| owns(&output.script_pubkey));
    for account in wallet_info.accounts.all_funding_accounts() {
        if !funds_account_type(account).is_contact_owned() {
            for (outpoint, coin) in &account.utxos {
                owned_prevouts.insert(*outpoint, coin.txout.clone());
            }
        }
    }
    for stored in &mut transactions {
        stored
            .owned_inputs
            .retain(|detail| owns(&detail.address.script_pubkey()));
        for (vout, output) in stored.transaction.output.iter().enumerate() {
            if owns(&output.script_pubkey) {
                owned_prevouts.insert(
                    OutPoint::new(stored.transaction.txid(), vout as u32),
                    output.clone(),
                );
            }
        }
    }
    // Mined contexts retain the existing trusted local producer/store contract;
    // they are not independently reverified transaction-inclusion proofs here.
    // InstantSend observations require the SPV-checked evidence above. Every
    // other spend is replayed as an unconfirmed pending spend, unverified, as
    // one first seen in the mempool would be.
    let candidates = transactions
        .iter()
        .filter(|stored| {
            matches!(stored.context, TransactionContext::Mempool)
                && !instant_locks.contains_key(&stored.txid)
                && !chain_final_losers.contains(&stored.txid)
        })
        .map(|stored| stored.transaction.txid())
        .collect();
    let authorization = plan_history_authorization(&transactions, &candidates, &owned_prevouts);
    // A backend will rebuild released credits from its committed projection.
    // Until then, never replay the rejected body or restore its fallback record.
    for account in wallet_info.accounts.all_funding_accounts_mut() {
        account
            .utxos
            .retain(|outpoint, _| !authorization.rejected.contains(&outpoint.txid));
    }
    for mut account in wallet_info.accounts.all_accounts_mut() {
        account
            .transactions_mut()
            .retain(|_, record| !authorization.rejected.contains(&record.transaction.txid()));
    }
    transactions.retain(|stored| !authorization.rejected.contains(&stored.transaction.txid()));
    // Where the load projection parked each unspent outpoint; its keys are
    // the outputs persistence still considers unspent.
    let placed: HashMap<OutPoint, AccountType> = wallet_info
        .accounts
        .all_funding_accounts()
        .into_iter()
        .flat_map(|account| {
            let owner = funds_account_type(account);
            account.utxos.keys().map(move |outpoint| (*outpoint, owner))
        })
        .collect();
    // The same coins as persistence restored them; see `restore_persisted_coin_state`.
    let persisted: HashMap<OutPoint, Utxo> = wallet_info
        .accounts
        .all_funding_accounts()
        .into_iter()
        .flat_map(|account| account.utxos.clone())
        .collect();
    let replay_txids: HashSet<Txid> = transactions.iter().map(|stored| stored.txid).collect();
    let mut held: HashMap<AccountType, Vec<TransactionRecord>> = HashMap::new();
    // Detach raw records so the checker rebuilds reservations even for known mempool txids.
    for mut account in wallet_info.accounts.all_accounts_mut() {
        let owner = account.managed_account_type().to_account_type();
        account.transactions_mut().retain(|txid, record| {
            if replay_txids.contains(txid) {
                held.entry(owner).or_default().push(record.clone());
                false
            } else {
                true
            }
        });
    }
    // TODO(bound-load-history-replay): every stored record is replayed on each
    // load; bounding it to records above the last chain lock needs care so
    // finality and spend guards for older records are not lost.
    // TODO(expire-unconfirmed-spend-reservations): mempool records are replayed
    // on every load with no expiry, so a never-mined spend of a wallet outpoint,
    // forged or corrupt (no input signature is checked), keeps its reservation
    // across load and rescan. rust-dashcore has no automatic expiry of pending
    // spends either: the coins stay held until the spend is confirmed,
    // conflicted by a final transaction, or abandoned (`abandon_transaction`).
    // Sibling of TODO(release-repair-spends-after-reorg) in the SQLite `core_history`.
    let mut replay = replay_order(transactions);
    for stored in &mut replay {
        stored.context = match &stored.context {
            TransactionContext::Mempool => instant_locks
                .get(&stored.txid)
                .filter(|lock| lock_matches_record(lock, stored))
                .map(|lock| TransactionContext::InstantSend(lock.clone()))
                .unwrap_or(TransactionContext::Mempool),
            context => context.clone(),
        };
    }
    let operands: Vec<ReplayOperands<'_>> = replay
        .iter()
        .map(|stored| {
            (
                stored.txid,
                &stored.transaction,
                stored.owned_inputs.as_slice(),
            )
        })
        .collect();
    let unsafe_amounts = unsafe_replay_amounts(wallet_info, &operands);
    let contexts: HashMap<_, _> = replay
        .iter()
        .map(|stored| (stored.txid, stored.context.clone()))
        .collect();
    let unsafe_txids: HashSet<Txid> = unsafe_amounts.keys().copied().collect();
    // Losers leave the replay and the projection; `swept` also keeps their
    // held raw records from coming back as fallbacks.
    let plan = plan_replay_sweeps(wallet_info, &replay, &invalid_bodies(&unsafe_amounts));
    tracing::debug!(
        wallet_id = %hex::encode(wallet_info.wallet_id),
        sweeps = plan.sweeps,
        examined = plan.examined,
        removed = plan.removed.len(),
        "load: settled stored transaction conflicts before the history replay"
    );
    let mut swept = plan.removed;
    let mut sweeps = plan.effects;
    replay.retain(|stored| !swept.contains(&stored.txid));
    let corrupt_mined: BTreeSet<_> = replay
        .iter()
        .filter(|stored| {
            stored.context.block_info().is_some() && unsafe_txids.contains(&stored.txid)
        })
        .map(|stored| stored.txid)
        .collect();
    if !corrupt_mined.is_empty() {
        return Err(HistoryReplayError::UnsafeMinedAmounts {
            txids: corrupt_mined,
        });
    }
    // Verified IS evidence survives a mining-block reorg independently of the
    // record's block context. Records are detached here, so this cannot sweep
    // outside the common planner. Only surviving transactions retain the metadata.
    for stored in &replay {
        let lock = match &stored.context {
            TransactionContext::InstantSend(lock) => Some(lock),
            _ => instant_locks.get(&stored.txid),
        };
        if let Some(lock) = lock.filter(|lock| lock_matches_record(lock, stored)) {
            wallet_info.mark_instant_send_utxos(&stored.txid, lock);
        }
    }
    let (replay, set_aside): (Vec<_>, Vec<_>) = replay
        .into_iter()
        .partition(|stored| !unsafe_txids.contains(&stored.txid));
    if !set_aside.is_empty() {
        // Counts only: the txids of unconfirmed records are peer-supplied.
        tracing::warn!(
            wallet_id = %hex::encode(wallet_info.wallet_id),
            skipped = set_aside.len(),
            "stored transaction records with unsafe amounts left out of the shared load replay; the coins they spend stay reserved"
        );
    }
    // Reserve restored coins and recorded owned inputs absent from the
    // projection: unsafe stored amounts do not prove the transaction invalid.
    let reserved_coins: HashSet<OutPoint> = set_aside
        .iter()
        .flat_map(|stored| &stored.transaction.input)
        .map(|input| input.previous_output)
        .filter(|outpoint| placed.contains_key(outpoint))
        .chain(set_aside.iter().flat_map(|stored| {
            stored.owned_inputs.iter().filter_map(|detail| {
                stored
                    .transaction
                    .input
                    .get(detail.index as usize)
                    .map(|input| input.previous_output)
            })
        }))
        .collect();
    for account in wallet_info.accounts.all_funding_accounts_mut() {
        account
            .utxos
            .retain(|outpoint, _| !swept.contains(&outpoint.txid));
    }
    stage_recorded_spent_inputs(wallet_info, &replay, &placed);

    let mut locked_outpoints = Vec::new();
    for stored in &replay {
        let result = wallet_info
            .check_core_transaction(
                &stored.transaction,
                stored.context.clone(),
                wallet,
                true,
                false,
            )
            .await;
        locked_outpoints.extend(result.locked_outpoints);
        if !result.swept_transactions.is_empty() {
            swept.extend(result.swept_transactions.iter().copied());
            sweeps.push(replay_sweep(
                stored,
                result.swept_transactions,
                result.released_outpoints,
            ));
        }
        drop_fallback_copies(wallet_info, stored, &placed);
    }

    let spent: HashSet<_> = wallet_info
        .observed_spent_outpoints()
        .keys()
        .copied()
        .collect();
    // Replay credits an output to the account whose pool derives it. A
    // fallback copy `drop_fallback_copies` did not see credited by then is
    // dropped here, so each outpoint lives in exactly one account.
    let misplaced: HashSet<(OutPoint, AccountType)> = wallet_info
        .accounts
        .all_funding_accounts()
        .into_iter()
        .flat_map(|account| {
            let owner = funds_account_type(account);
            let placed = &placed;
            account.utxos.keys().filter_map(move |outpoint| {
                placed
                    .get(outpoint)
                    .filter(|parked| **parked != owner)
                    .map(|parked| (*outpoint, *parked))
            })
        })
        .collect();
    for account in wallet_info.accounts.all_funding_accounts_mut() {
        let owner = funds_account_type(account);
        account.utxos.retain(|outpoint, _| {
            placed.contains_key(outpoint)
                && !spent.contains(outpoint)
                && !reserved_coins.contains(outpoint)
                && !misplaced.contains(&(*outpoint, owner))
        });
        for (outpoint, coin) in &mut account.utxos {
            if let Some(persisted) = persisted.get(outpoint) {
                restore_persisted_coin_state(coin, persisted);
            }
        }
    }
    for mut account in wallet_info.accounts.all_accounts_mut() {
        let owner = account.managed_account_type().to_account_type();
        for mut original in held.remove(&owner).into_iter().flatten() {
            if swept.contains(&original.txid) {
                continue;
            }
            if let Some(context) = contexts.get(&original.txid) {
                original.context = context.clone();
            }
            if unsafe_amounts.contains_key(&original.txid) {
                sanitize_unsafe_record(&mut original);
            }
            // The checker keys legacy bodies canonically; keep one logical record.
            let canonical = original.transaction.txid();
            let replayed_key = if account.transactions().contains_key(&canonical) {
                canonical
            } else {
                original.txid
            };
            if let Some(replayed) = account.transactions_mut().get_mut(&replayed_key) {
                replayed.label = original.label;
                replayed.fee = original.fee.or(replayed.fee);
            } else {
                // Proof lookup can require a record with no currently attributable inputs or outputs.
                account.transactions_mut().insert(original.txid, original);
            }
        }
    }
    // An unconfirmed record left out stays on record, as stored, in every
    // account owning a recorded input or holding a coin it spends or pays:
    // a settled conflict must find it there to sweep it and release its coins.
    for stored in &set_aside {
        if stored.context.block_info().is_some() {
            continue;
        }
        let outputs = (0..stored.transaction.output.len() as u32)
            .map(|vout| OutPoint::new(stored.txid, vout));
        let owners: HashSet<AccountType> = stored
            .transaction
            .input
            .iter()
            .map(|input| input.previous_output)
            .chain(outputs)
            .filter_map(|outpoint| placed.get(&outpoint).copied())
            .collect();
        for account in wallet_info.accounts.all_funding_accounts_mut() {
            let owner = funds_account_type(account);
            let owns_recorded_input = stored.owned_inputs.iter().any(|detail| {
                stored
                    .transaction
                    .input
                    .get(detail.index as usize)
                    .is_some()
                    && account.contains_address(&detail.address)
            });
            let owns_output = stored.transaction.output.iter().any(|output| {
                Address::from_script(&output.script_pubkey, wallet.network)
                    .is_ok_and(|address| account.contains_address(&address))
            });
            if owners.contains(&owner) || owns_recorded_input || owns_output {
                account
                    .transactions_mut()
                    .entry(stored.txid)
                    .or_insert_with(|| raw_record(stored, owner));
            }
        }
    }
    // A settled spend's first sweep cannot reach competitors replayed later,
    // nor the raw records restored above. The upstream sweep preserves
    // ChainLock/InstantSend precedence; it runs only for a spend something
    // unconfirmed still contests, because each sweep scans every live record.
    let competitors = unconfirmed_spends(wallet_info);
    for stored in &replay {
        if !matches!(stored.context, TransactionContext::Mempool)
            && is_contested(stored, &competitors)
        {
            let sweep = wallet_info.sweep_conflicts(&stored.transaction, &stored.context);
            if !sweep.txids.is_empty() {
                swept.extend(sweep.txids.iter().copied());
                sweeps.push(replay_sweep(stored, sweep.txids, sweep.released_outpoints));
            }
        }
    }
    // A claim guards a coin only once it has left the UTXO set. Each reserved
    // coin is claimed for the records still on record that spend it.
    let mut spenders: BTreeMap<OutPoint, BTreeSet<Txid>> = BTreeMap::new();
    for stored in set_aside
        .iter()
        .filter(|stored| !swept.contains(&stored.txid))
    {
        for input in &stored.transaction.input {
            if reserved_coins.contains(&input.previous_output) {
                spenders
                    .entry(input.previous_output)
                    .or_default()
                    .insert(stored.txid);
            }
        }
    }
    let mut claims: Vec<(OutPoint, Option<Txid>)> = spenders
        .into_iter()
        .map(|(coin, spenders)| (coin, reservation_claimant(&spenders, &unsafe_amounts)))
        .collect();
    claims.extend(irreversible_spend_claims(&replay));
    wallet_info.restore_spent_outpoints(&claims);
    wallet_info.update_balance();
    let defeated = swept.clone();
    swept.extend(set_aside.iter().map(|stored| stored.txid));
    swept.extend(authorization.rejected.iter().copied());
    Ok(HistoryReplay {
        recorded_conflicts: BTreeMap::new(),
        authorization,
        replayed: replay.len(),
        replayed_txids: replay
            .iter()
            .map(|stored| stored.transaction.txid())
            .collect(),
        retired: swept,
        defeated,
        sweeps,
        withheld_asset_lock_inputs: BTreeMap::new(),
        locked_outpoints,
        read_only: false,
    })
}

fn sanitize_unsafe_record(record: &mut TransactionRecord) {
    fn fits(values: impl IntoIterator<Item = u64>) -> bool {
        values
            .into_iter()
            .try_fold(0_i64, |sum, value| {
                sum.checked_add(i64::try_from(value).ok()?)
            })
            .is_some()
    }
    if !fits(record.input_details.iter().map(|detail| detail.value)) {
        record.input_details.clear();
    }
    if !fits(
        record
            .output_details
            .iter()
            .filter(|detail| is_owned(detail.role))
            .map(|detail| detail.value),
    ) {
        record.output_details.clear();
    }
}

fn replay_sweep(
    stored: &StoredTransaction,
    txids: Vec<Txid>,
    released_outpoints: Vec<OutPoint>,
) -> SweepBatch {
    SweepBatch {
        txids,
        superseded_by: stored.txid,
        winner_mined_height: stored.context.block_info().map(|block| block.height()),
        released_outpoints,
    }
}

/// The claimant a reserved coin is held for, out of the records left out
/// that spend it.
///
/// The wallet holds one claimant per coin and releases the coin when that
/// one is swept or abandoned; two different claimants make a claim nothing
/// releases. A record unsafe by recorded outputs can never confirm, so among
/// such records the smallest txid stands for all. A record unsafe only by
/// stored amounts may still confirm, so the coin is held for it. Two of
/// those leave no claimant whose removal proves the coin free: the coin
/// stays claimed until the next load (`None`).
fn reservation_claimant(
    spenders: &BTreeSet<Txid>,
    unsafe_amounts: &HashMap<Txid, UnsafeAmounts>,
) -> Option<Txid> {
    let mut may_confirm = spenders
        .iter()
        .filter(|txid| unsafe_amounts.get(*txid) == Some(&UnsafeAmounts::Stored));
    match (may_confirm.next(), may_confirm.next()) {
        (Some(_), Some(_)) => None,
        (Some(only), None) => Some(*only),
        _ => spenders.first().copied(),
    }
}

/// One stored transaction as [`unsafe_replay_amounts`] reads it: its txid, its
/// body and the wallet-owned inputs its store recorded.
pub type ReplayOperands<'a> = (Txid, &'a Transaction, &'a [InputDetail]);

/// Which amounts make a stored transaction unsafe to replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsafeAmounts {
    /// Outputs of recorded transactions: its own, or the ones it spends.
    /// Their bodies commit to these amounts and consensus rejects them, so it
    /// can never confirm.
    Outputs,
    /// Only amounts stored beside the transaction: its recorded owned inputs,
    /// or the restored coins it spends. The transaction itself may be valid.
    Stored,
}

/// The stored transactions whose amounts the wallet checker cannot take.
///
/// The checker casts each unsigned operand to `i64` before a signed
/// subtraction, so an amount above `i64::MAX`, alone or summed, overflows it:
/// a panic where overflow is checked, a wrapped net amount where it is not. A
/// fitting net does not make an overflowing operand safe. Every source of an
/// operand is covered: the coins restored onto `wallet_info`, the outputs of
/// the other `records` (asset-lock credit outputs included) and the recorded
/// owned inputs. Each rejected transaction comes with the reason: an overflow
/// the recorded transaction bodies prove on their own is
/// [`UnsafeAmounts::Outputs`], one that depends on a stored value is
/// [`UnsafeAmounts::Stored`].
pub fn unsafe_replay_amounts(
    wallet_info: &ManagedWalletInfo,
    records: &[ReplayOperands<'_>],
) -> HashMap<Txid, UnsafeAmounts> {
    /// Whether every value and their running sum fit `i64`.
    fn fits(values: impl IntoIterator<Item = u64>) -> bool {
        let mut sum = 0_u64;
        values.into_iter().all(|value| {
            sum = sum.saturating_add(value);
            sum <= i64::MAX as u64
        })
    }

    let mut amounts: HashMap<OutPoint, u64> = HashMap::new();
    let mut remember = |outpoint: OutPoint, value: u64| {
        let known = amounts.entry(outpoint).or_insert(value);
        *known = (*known).max(value);
    };
    for account in wallet_info.accounts.all_funding_accounts() {
        for (outpoint, coin) in &account.utxos {
            remember(*outpoint, coin.txout.value);
        }
    }
    // What each recorded body pays, left-out records included: an outpoint
    // commits to its transaction, so these amounts hold whatever is stored.
    let mut committed: HashMap<OutPoint, u64> = HashMap::new();
    for (txid, transaction, _) in records {
        for (vout, output) in transaction.output.iter().enumerate() {
            committed.insert(OutPoint::new(*txid, vout as u32), output.value);
        }
    }
    let mut unsafe_amounts = HashMap::new();
    for (txid, transaction, owned_inputs) in records {
        let credit_outputs = match &transaction.special_transaction_payload {
            Some(TransactionPayload::AssetLockPayloadType(payload)) => {
                payload.credit_outputs.as_slice()
            }
            _ => &[],
        };
        let outputs = transaction.output.iter().chain(credit_outputs);
        let reason = if !fits(outputs.map(|output| output.value)) {
            Some(UnsafeAmounts::Outputs)
        } else if !fits(owned_inputs.iter().map(|detail| detail.value)) {
            Some(UnsafeAmounts::Stored)
        } else {
            None
        };
        if let Some(reason) = reason {
            // A record left out credits nothing, so its outputs are no child's input amount.
            unsafe_amounts.insert(*txid, reason);
            continue;
        }
        for (vout, output) in transaction.output.iter().enumerate() {
            remember(OutPoint::new(*txid, vout as u32), output.value);
        }
        for detail in *owned_inputs {
            if let Some(input) = transaction.input.get(detail.index as usize) {
                remember(input.previous_output, detail.value);
            }
        }
    }
    for (txid, transaction, _) in records {
        let inputs_fit = |known: &HashMap<OutPoint, u64>| {
            fits(
                transaction
                    .input
                    .iter()
                    .filter_map(|input| known.get(&input.previous_output).copied()),
            )
        };
        if inputs_fit(&amounts) {
            continue;
        }
        if inputs_fit(&committed) {
            unsafe_amounts.entry(*txid).or_insert(UnsafeAmounts::Stored);
        } else {
            unsafe_amounts.insert(*txid, UnsafeAmounts::Outputs);
        }
    }
    unsafe_amounts
}

/// The records [`unsafe_replay_amounts`] proves invalid by their bodies alone.
///
/// One unsafe only by stored amounts may still confirm, so it can win a conflict.
fn invalid_bodies(unsafe_amounts: &HashMap<Txid, UnsafeAmounts>) -> HashSet<Txid> {
    unsafe_amounts
        .iter()
        .filter(|(_, reason)| **reason == UnsafeAmounts::Outputs)
        .map(|(txid, _)| *txid)
        .collect()
}

/// What [`plan_replay_sweeps`] decided, and what deciding it cost.
#[derive(Debug, Default)]
struct SweepPlan {
    /// Every transaction a settled stored one beats to an input, with its
    /// unconfirmed descendants.
    removed: HashSet<Txid>,
    /// Conflict sweeps run.
    sweeps: usize,
    /// Records those sweeps had to look through, summed over the sweeps.
    examined: usize,
    effects: Vec<SweepBatch>,
}

/// Resolve the full history before a defeated lock can sweep another spender.
///
/// Planning ahead of the replay is what keeps the losers out: replayed after
/// its parent was swept, a descendant that pays the wallet would be recorded
/// again, and no later sweep reaches it without the parent.
///
/// The upstream sweep decides every conflict, so finality precedence stays
/// its own. It scans the account it runs in whole, so each settled record's
/// sweep is handed only what it could remove: the unconfirmed records still
/// spending one of its inputs, and their unconfirmed descendants. A locked
/// competitor a plain block cannot remove is handed again to each such block.
///
/// `invalid_txids`, records that can never confirm, lose conflicts but never
/// win one; they are planned on their inputs alone, like every other record.
fn plan_replay_sweeps(
    wallet_info: &ManagedWalletInfo,
    records: &[StoredTransaction],
    invalid_txids: &HashSet<Txid>,
) -> SweepPlan {
    plan_replay_sweeps_where(wallet_info, records, invalid_txids, |_| true)
}

fn plan_replay_sweeps_where(
    wallet_info: &ManagedWalletInfo,
    records: &[StoredTransaction],
    invalid_txids: &HashSet<Txid>,
    eligible_winner: impl Fn(&StoredTransaction) -> bool,
) -> SweepPlan {
    // The scratch wallet lends the sweep its rules and nothing to scan: its
    // unconfirmed records move to the pool, the rest and its coins are dropped.
    let mut scratch = wallet_info.clone();
    let mut pool: HashMap<Txid, TransactionRecord> = HashMap::new();
    for mut account in scratch.accounts.all_accounts_mut() {
        for (txid, record) in std::mem::take(account.transactions_mut()) {
            if !record.is_confirmed() {
                pool.entry(txid).or_insert(record);
            }
        }
    }
    for account in scratch.accounts.all_funding_accounts_mut() {
        account.utxos.clear();
    }
    // One account for every sweep lets it follow descendants across accounts.
    let Some(owner) = sweep_account(&mut scratch).map(|account| funds_account_type(account)) else {
        return SweepPlan::default();
    };
    for stored in records {
        if stored.context.block_info().is_none() {
            pool.insert(stored.txid, raw_record(stored, owner));
        }
    }
    // Who spends each outpoint, and who spends an output of each transaction.
    let mut spenders: HashMap<OutPoint, Vec<Txid>> = HashMap::new();
    let mut children: HashMap<Txid, Vec<Txid>> = HashMap::new();
    for (txid, record) in &pool {
        for input in &record.transaction.input {
            let spent = input.previous_output;
            spenders.entry(spent).or_default().push(*txid);
            children.entry(spent.txid).or_default().push(*txid);
        }
    }
    let mut winners: Vec<&StoredTransaction> = records
        .iter()
        .filter(|stored| !matches!(stored.context, TransactionContext::Mempool))
        .filter(|stored| eligible_winner(stored))
        .filter(|stored| !invalid_txids.contains(&stored.txid))
        .collect();
    winners.sort_by_key(|stored| {
        let priority = match stored.context {
            TransactionContext::InChainLockedBlock(_) => 0,
            TransactionContext::InstantSend(_) => 1,
            _ => 2,
        };
        (priority, stored.txid)
    });
    let mut plan = SweepPlan::default();
    for stored in winners {
        if plan.removed.contains(&stored.txid) {
            continue;
        }
        // A record leaves the pool when handed over, so one already removed
        // or already handed is skipped.
        let mut handed = BTreeMap::new();
        let mut queue: Vec<Txid> = stored
            .transaction
            .input
            .iter()
            .filter_map(|input| spenders.get(&input.previous_output))
            .flatten()
            .copied()
            .collect();
        while let Some(txid) = queue.pop() {
            if txid == stored.txid {
                continue;
            }
            if let Some(record) = pool.remove(&txid) {
                handed.insert(txid, record);
                queue.extend(children.get(&txid).into_iter().flatten());
            }
        }
        let Some(account) = sweep_account(&mut scratch).filter(|_| !handed.is_empty()) else {
            continue;
        };
        plan.sweeps += 1;
        plan.examined += handed.len();
        *account.transactions_mut() = handed;
        let sweep = scratch.sweep_conflicts(&stored.transaction, &stored.context);
        if !sweep.txids.is_empty() {
            plan.removed.extend(sweep.txids.iter().copied());
            plan.effects
                .push(replay_sweep(stored, sweep.txids, sweep.released_outpoints));
        }
        // Whatever the sweep left standing can still lose to a later winner.
        if let Some(account) = sweep_account(&mut scratch) {
            pool.extend(std::mem::take(account.transactions_mut()));
        }
    }
    let survivors = records
        .iter()
        .filter(|record| !plan.removed.contains(&record.txid));
    let mut claimed: HashSet<_> = survivors
        .flat_map(|record| {
            record
                .transaction
                .input
                .iter()
                .map(|input| input.previous_output)
        })
        .collect();
    let inputs: HashMap<_, _> = records
        .iter()
        .map(|record| (record.txid, &record.transaction.input))
        .collect();
    for sweep in plan.effects.iter_mut().rev() {
        sweep.released_outpoints.retain(|outpoint| {
            !plan.removed.contains(&outpoint.txid) && !claimed.contains(outpoint)
        });
        for txid in &sweep.txids {
            if let Some(inputs) = inputs.get(txid) {
                claimed.extend(inputs.iter().map(|input| input.previous_output));
            }
        }
    }
    plan
}

/// The funds account of a scratch wallet that planned sweeps run in.
fn sweep_account(scratch: &mut ManagedWalletInfo) -> Option<&mut ManagedCoreFundsAccount> {
    scratch
        .accounts
        .all_funding_accounts_mut()
        .into_iter()
        .next()
}

/// A history record holding only what the conflict sweep reads: the context
/// and the inputs. The amounts and details are filler.
fn raw_record(stored: &StoredTransaction, owner: AccountType) -> TransactionRecord {
    TransactionRecord::new(
        stored.transaction.clone(),
        owner,
        stored.context.clone(),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    )
}

/// The unconfirmed transactions of `wallet_info` spending each outpoint. One
/// recorded in several accounts is still one spender.
fn unconfirmed_spends(wallet_info: &ManagedWalletInfo) -> HashMap<OutPoint, Vec<Txid>> {
    let mut seen = HashSet::new();
    let mut spends: HashMap<OutPoint, Vec<Txid>> = HashMap::new();
    for record in wallet_info
        .accounts
        .all_accounts()
        .into_iter()
        .flat_map(|account| account.transactions().values())
        .filter(|record| !record.is_confirmed())
    {
        if !seen.insert(record.txid) {
            continue;
        }
        for input in &record.transaction.input {
            spends
                .entry(input.previous_output)
                .or_default()
                .push(record.txid);
        }
    }
    spends
}

/// Whether an unconfirmed transaction other than `stored` itself still spends
/// one of its inputs: only then can a conflict sweep for it remove anything.
fn is_contested(stored: &StoredTransaction, competitors: &HashMap<OutPoint, Vec<Txid>>) -> bool {
    stored.transaction.input.iter().any(|input| {
        competitors
            .get(&input.previous_output)
            .is_some_and(|spenders| spenders.iter().any(|txid| *txid != stored.txid))
    })
}

/// Drop the projection's fallback copy of every output of `stored` that its
/// replay just credited to the account deriving it.
///
/// Left until the end of the replay, the copy lets a later record spend the
/// coin in both accounts: the fallback account records a spend of a coin it
/// never owned, and the checker's wallet total counts the coin twice.
fn drop_fallback_copies(
    wallet_info: &mut ManagedWalletInfo,
    stored: &StoredTransaction,
    placed: &HashMap<OutPoint, AccountType>,
) {
    for vout in 0..stored.transaction.output.len() as u32 {
        let outpoint = OutPoint::new(stored.txid, vout);
        let Some(parked) = placed.get(&outpoint) else {
            continue;
        };
        let mut accounts = wallet_info.accounts.all_funding_accounts_mut();
        let credited_elsewhere = accounts.iter().any(|account| {
            funds_account_type(account) != *parked && account.utxos.contains_key(&outpoint)
        });
        if credited_elsewhere {
            for account in &mut accounts {
                if funds_account_type(account) == *parked {
                    account.utxos.remove(&outpoint);
                }
            }
        }
    }
}

/// Spend claims for the inputs of every irreversible record in `replay` whose
/// funding the replay did not see.
///
/// Such a spend marks no coin spent: the coin is not in the projection and,
/// unless the store recorded the owned inputs, cannot be staged. Only the
/// observed spend guards it, and finality prunes that, so a funding delivered
/// later would credit the coin again. A claim outlives the pruning.
///
/// Nothing retires a claim when a fork drops its claimant, so only a spend no
/// fork can drop is claimed: one in a chain-locked block or under an
/// InstantSend lock. A spend in a block above the restored chain lock keeps
/// the observed spend alone, which a fork drops with it; the next load claims
/// it once its block is chain-locked. A plain mempool spend can still be
/// evicted and is not claimed. Inputs that are not the wallet's are claimed as
/// well; such a claim guards nothing.
fn irreversible_spend_claims(replay: &[StoredTransaction]) -> Vec<(OutPoint, Option<Txid>)> {
    let replayed: HashSet<Txid> = replay.iter().map(|stored| stored.txid).collect();
    replay
        .iter()
        .filter(|stored| {
            matches!(
                stored.context,
                TransactionContext::InChainLockedBlock(_) | TransactionContext::InstantSend(_)
            )
        })
        .flat_map(|stored| {
            stored
                .transaction
                .input
                .iter()
                .map(|input| (input.previous_output, Some(stored.txid)))
        })
        .filter(|(outpoint, _)| !replayed.contains(&outpoint.txid))
        .collect()
}

/// Give a coin the replay kept the state persistence stored on it.
///
/// The replay rebuilds a coin from its stored funding record, and the record
/// can know less than the coin: it keeps saying mempool after a height-only
/// confirmation, and a coin credited to another account than the one it was
/// parked in starts without its flags. The spend lock, the InstantSend status
/// and the trusted mark are restored as stored.
///
/// A stored confirmation is restored, with its height, only for a coin the
/// replay left unconfirmed. Where the replay confirmed the coin, the record's
/// block stands: the record names the block, the coin holds a bare height.
/// Nothing is raised beyond what was stored.
fn restore_persisted_coin_state(coin: &mut Utxo, persisted: &Utxo) {
    coin.is_locked |= persisted.is_locked;
    coin.is_instantlocked |= persisted.is_instantlocked;
    coin.is_trusted |= persisted.is_trusted;
    if persisted.is_confirmed && !coin.is_confirmed {
        coin.is_confirmed = true;
        coin.height = persisted.height;
    }
}

/// Park every owned input a record spends whose funding no replayed record credits.
///
/// Persistence excludes spent outputs from the load projection, so without
/// this a spender of a height-only funding row replays with no owned input:
/// it marks no coin spent, its sent amount is missing, and it gets no record
/// at all when it pays nothing to the wallet. The stored
/// [`StoredTransaction::owned_inputs`] are the evidence. Without them only
/// [`irreversible_spend_claims`] keeps a redelivered funding from re-crediting
/// the coin. Staged coins are never in `placed`, so the retention pass drops
/// whatever replay leaves behind.
fn stage_recorded_spent_inputs(
    wallet_info: &mut ManagedWalletInfo,
    records: &[StoredTransaction],
    placed: &HashMap<OutPoint, AccountType>,
) {
    let replayed: HashSet<Txid> = records.iter().map(|record| record.txid).collect();
    let mut accounts = wallet_info.accounts.all_funding_accounts_mut();
    for record in records {
        for detail in &record.owned_inputs {
            let Some(input) = record.transaction.input.get(detail.index as usize) else {
                continue;
            };
            let outpoint = input.previous_output;
            if placed.contains_key(&outpoint) || replayed.contains(&outpoint.txid) {
                continue;
            }
            let Some(account) = accounts
                .iter_mut()
                .find(|account| account.contains_address(&detail.address))
            else {
                continue;
            };
            account.utxos.entry(outpoint).or_insert_with(|| {
                let txout = TxOut {
                    value: detail.value,
                    script_pubkey: detail.address.script_pubkey(),
                };
                Utxo::new(outpoint, txout, detail.address.clone(), 0, false)
            });
        }
    }
}

/// Whether `lock` really locks `stored`, so upgrading its context is safe.
///
/// The lock map is keyed by the stored txid and a record's txid is stored
/// beside its transaction, so neither is proof on its own. A mismatch keeps
/// the stored context: the lock's conflict sweep must not drop history on the
/// strength of a lock that belongs to another transaction.
pub(crate) fn lock_matches_record(lock: &InstantLock, stored: &StoredTransaction) -> bool {
    let transaction_txid = stored.transaction.txid();
    let matches = lock.txid == stored.txid && transaction_txid == stored.txid;
    if !matches {
        tracing::warn!(
            record_txid = %stored.txid,
            transaction_txid = %transaction_txid,
            lock_txid = %lock.txid,
            "persisted InstantSend lock does not match its transaction record; replaying without it"
        );
    }
    matches
}

/// Order records as the chain would deliver them: every in-set parent ahead of
/// its children, otherwise confirmed by block position, then unconfirmed.
///
/// Dependencies span both partitions: a parent's stored record can still say
/// mempool after it confirmed (a height-only confirmation never rewrites an
/// existing record), while its child's record is already confirmed.
fn replay_order(records: Vec<StoredTransaction>) -> Vec<StoredTransaction> {
    let mut records = records;
    records.sort_by_key(|record| {
        let block = record.context.block_info();
        (
            block.is_none(),
            block.map(|block| (block.height(), block.position())),
            record.txid,
        )
    });
    let index: HashMap<Txid, usize> = records
        .iter()
        .enumerate()
        .map(|(position, record)| (record.txid, position))
        .collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); records.len()];
    let mut waiting_on: Vec<usize> = vec![0; records.len()];
    for (child, record) in records.iter().enumerate() {
        let parents: BTreeSet<usize> = record
            .transaction
            .input
            .iter()
            .filter_map(|input| index.get(&input.previous_output.txid).copied())
            .filter(|parent| *parent != child)
            .collect();
        waiting_on[child] = parents.len();
        for parent in parents {
            children[parent].push(child);
        }
    }
    // Sorted positions, so the smallest ready one is always next in chain order.
    let mut ready: BTreeSet<usize> = (0..records.len())
        .filter(|position| waiting_on[*position] == 0)
        .collect();
    let mut emitted = vec![false; records.len()];
    let mut order = Vec::with_capacity(records.len());
    while let Some(position) = ready.pop_first() {
        emitted[position] = true;
        order.push(position);
        for &child in &children[position] {
            waiting_on[child] -= 1;
            if waiting_on[child] == 0 {
                ready.insert(child);
            }
        }
    }
    // Unreachable for real transactions (txids cannot form a cycle); keep the
    // rest in chain order rather than drop a reservation.
    order.extend((0..records.len()).filter(|position| !emitted[*position]));
    let mut slots: Vec<Option<StoredTransaction>> = records.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|position| slots[position].take())
        .collect()
}

/// Account identity of a funds account, stable across replay mutations.
fn funds_account_type(account: &ManagedCoreFundsAccount) -> AccountType {
    account.managed_account_type().to_account_type()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use dpp::identity::state_transition::asset_lock_proof::{
        AssetLockProof, InstantAssetLockProof,
    };
    use key_wallet::bip32::ChildIndex;
    use std::collections::BTreeMap;

    use crate::changeset::{DashPayBackfillRecord, IdentityManagerStartState};
    use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};
    use crate::wallet::asset_lock::tracked::TrackedAssetLock;
    use key_wallet::managed_account::transaction_record::TransactionRecord;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use key_wallet::Network;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    /// The test wallet, built from a fixed mnemonic: every txid a test derives
    /// from its addresses is the same in each run, so no test depends on how
    /// random txids happen to sort.
    fn test_wallet(accounts: WalletAccountCreationOptions) -> Wallet {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
        Wallet::from_mnemonic(mnemonic, Network::Testnet, accounts).unwrap()
    }

    pub(crate) fn authorize(
        wallet: &key_wallet::Wallet,
        info: &key_wallet::wallet::ManagedWalletInfo,
        address: &dashcore::Address,
        mut tx: dashcore::Transaction,
    ) -> dashcore::Transaction {
        use dashcore::script::{Builder, PushBytesBuf};
        use dashcore::sighash::SighashCache;
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        let path = info
            .accounts
            .all_funding_accounts()
            .into_iter()
            .find_map(|account| account.address_derivation_path(address))
            .unwrap();
        let key = wallet.derive_private_key(&path).unwrap();
        for index in 0..tx.input.len() {
            let hash = SighashCache::new(&tx)
                .legacy_signature_hash(index, &address.script_pubkey(), 1)
                .unwrap();
            let mut sig = key.sign(&hash.to_byte_array()).with_der(|der| der.to_vec());
            sig.push(1);
            tx.input[index].script_sig = Builder::new()
                .push_slice(PushBytesBuf::try_from(sig).unwrap())
                .push_slice(key.public_key().to_compressed())
                .into_script();
        }
        tx
    }

    /// A lock for `transaction` and its evidence, as the SPV runtime hands it
    /// over after verification. No quorum signed the lock: the replay trusts
    /// the evidence and never re-verifies it.
    // TODO(rust-dashcore#1640): sign the lock with dash_spv::test_utils once the fixture is back.
    pub(crate) async fn checked_instant_lock(
        transaction: &dashcore::Transaction,
    ) -> (InstantLock, ReplayEvidence) {
        let lock = InstantLock {
            txid: transaction.txid(),
            inputs: InstantLock::lock_inputs(transaction),
            signature: dashcore::bls_sig_utils::BLSSignature::from([0x11; 96]),
            ..Default::default()
        };
        (
            lock.clone(),
            ReplayEvidence {
                instant_locks: [(
                    lock.txid,
                    crate::changeset::CheckedInstantLock::new(lock, Network::Testnet),
                )]
                .into(),
                ..Default::default()
            },
        )
    }

    /// Stored history built from checker-produced records.
    fn history(
        records: Vec<TransactionRecord>,
        instant_locks: BTreeMap<Txid, InstantLock>,
    ) -> RecordedHistory {
        RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions: records.into_iter().map(StoredTransaction::from).collect(),
            instant_locks,
        }
    }

    /// The test wallet and its first BIP44 receive address.
    pub(crate) fn wallet_with_receive_address() -> (Wallet, ManagedWalletInfo, dashcore::Address) {
        let wallet = test_wallet(WalletAccountCreationOptions::Default);
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let address = info
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .next_receive_address(Some(&xpub))
            .unwrap();
        (wallet, info, address)
    }

    /// A confirmed funding with two outputs and a confirmed spend of output 0,
    /// as checker-produced records, plus the persisted projection that holds
    /// only the unspent output 1.
    pub(crate) async fn confirmed_spend_fixture() -> (
        Wallet,
        ManagedWalletInfo,
        dashcore::Transaction,
        Vec<TransactionRecord>,
        OutPoint,
    ) {
        use dashcore::{BlockHash, Transaction, TxIn, TxOut};
        use key_wallet::transaction_checking::BlockInfo;
        use key_wallet::Utxo;

        let (mut wallet, mut info, address) = wallet_with_receive_address();
        let funding = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from_byte_array([31; 32]), 0),
                ..Default::default()
            }],
            output: [100_000, 20_000]
                .map(|value| TxOut {
                    value,
                    script_pubkey: address.script_pubkey(),
                })
                .to_vec(),
            special_transaction_payload: None,
        };
        let spent = OutPoint::new(funding.txid(), 0);
        let available = OutPoint::new(funding.txid(), 1);
        let spending = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: spent,
                ..Default::default()
            }],
            output: vec![TxOut {
                value: 99_000,
                script_pubkey: dashcore::ScriptBuf::new(),
            }],
            special_transaction_payload: None,
        };
        let spending = authorize(&wallet, &info, &address, spending);
        let block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                BlockHash::from_byte_array([height as u8; 32]),
                height,
            ))
        };
        let mut records = info
            .check_core_transaction(&funding, block(100), &mut wallet, true, true)
            .await
            .new_records;
        records.extend(
            info.check_core_transaction(&spending, block(101), &mut wallet, true, true)
                .await
                .new_records,
        );
        assert_eq!(records.len(), 2);

        let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
        restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .utxos
            .insert(
                available,
                Utxo {
                    outpoint: available,
                    txout: funding.output[1].clone(),
                    address,
                    height: 100,
                    is_coinbase: false,
                    is_confirmed: true,
                    is_instantlocked: false,
                    is_locked: false,
                    is_trusted: false,
                },
            );
        restored.update_balance();
        (wallet, restored, funding, records, spent)
    }

    async fn stale_consumed_asset_lock_fixture() -> (ClientWalletStartState, OutPoint) {
        use crate::wallet::asset_lock::tracked::TrackedAssetLock;
        use crate::AssetLockFundingType;
        use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;

        let (wallet, mut info, funding, records, spent) = confirmed_spend_fixture().await;
        let address =
            Address::from_script(&funding.output[0].script_pubkey, wallet.network).unwrap();
        info.accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .utxos
            .insert(
                spent,
                Utxo::new(
                    spent,
                    funding.output[0].clone(),
                    address.clone(),
                    100,
                    false,
                ),
            );
        let asset_lock = authorize(
            &wallet,
            &info,
            &address,
            Transaction {
                version: 3,
                lock_time: 0,
                input: vec![dashcore::TxIn {
                    previous_output: spent,
                    ..Default::default()
                }],
                output: vec![TxOut {
                    value: 99_000,
                    script_pubkey: dashcore::script::Builder::new()
                        .push_opcode(dashcore::opcodes::all::OP_RETURN)
                        .into_script(),
                }],
                special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(
                    AssetLockPayload::new(vec![TxOut {
                        value: 99_000,
                        script_pubkey: address.script_pubkey(),
                    }]),
                )),
            },
        );
        let out_point = OutPoint::new(asset_lock.txid(), 0);
        let mut history = history(vec![records[0].clone()], BTreeMap::new());
        history.transactions.push(StoredTransaction {
            txid: asset_lock.txid(),
            transaction: asset_lock.clone(),
            context: TransactionContext::Mempool,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs: vec![],
        });
        let tracked = TrackedAssetLock {
            operation_id: None,
            shielded_recipient: None,
            out_point,
            transaction: asset_lock,
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount: 99_000,
            status: AssetLockStatus::Consumed,
            proof: None,
        };
        info.update_balance();
        (
            ClientWalletStartState {
                wallet,
                wallet_info: info,
                identity_manager: Default::default(),
                unused_asset_locks: [(0, [(out_point, tracked)].into())].into(),
                unconfirmed_outgoing_txs: vec![],
                recorded_history: history,
                dashpay_backfill: Default::default(),
                funding_issuance_floors: Default::default(),
            },
            spent,
        )
    }

    #[tokio::test]
    async fn should_remove_stale_consumed_asset_lock_input_from_spendable_projection() {
        let (mut state, spent) = stale_consumed_asset_lock_fixture().await;
        assert!(state
            .wallet_info
            .utxos()
            .iter()
            .any(|coin| coin.outpoint == spent));
        replay_wallet_history_blocking(&mut state, &ReplayEvidence::default()).unwrap();
        let account = &state.wallet_info.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
        assert_eq!(
            (
                account
                    .spendable_utxos(200)
                    .iter()
                    .any(|coin| coin.outpoint == spent),
                state.wallet_info.balance.total()
            ),
            (false, 20_000),
            "send funding must exclude the consumed coin while preserving the unrelated coin"
        );
        assert!(
            !state.wallet_info.utxos().iter().any(|coin| coin.outpoint == spent),
            "a terminal asset lock consumed this restored coin; a claim alone cannot make it unspendable"
        );
        assert_eq!(state.wallet_info.balance.total(), 20_000);
    }

    #[tokio::test]
    async fn should_persist_hold_for_stale_consumed_asset_lock_input() {
        let (mut state, spent) = stale_consumed_asset_lock_fixture().await;
        let outcome =
            replay_wallet_history_blocking(&mut state, &ReplayEvidence::default()).unwrap();
        let effects = outcome
            .storage_effects(&state.recorded_history.transactions, &[])
            .unwrap();
        assert!(
            matches!(effects.claims.get(&spent), Some(ReplayClaimEffect::Hold { .. })),
            "the atomic adapter must durably repair the stale spent flag before publishing the wallet"
        );
    }

    #[tokio::test]
    async fn should_preserve_existing_claim_provenance_when_withholding_final_asset_lock_input() {
        for claimant in [None, Some(Txid::from_byte_array([71; 32]))] {
            for mined_height in [None, Some(123)] {
                let (mut state, spent) = stale_consumed_asset_lock_fixture().await;
                let outcome =
                    replay_wallet_history_blocking(&mut state, &ReplayEvidence::default()).unwrap();
                let existing = StoredReplayClaim {
                    outpoint: spent,
                    claimant,
                    mined_height,
                };
                let effects = outcome
                    .storage_effects(&state.recorded_history.transactions, &[existing])
                    .unwrap();
                assert_eq!(
                    effects.claims[&spent],
                    ReplayClaimEffect::Hold {
                        claimant,
                        mined_height
                    }
                );
                assert!(effects.removed_records.is_empty());
                assert!(effects.removed_evidence.is_empty());
            }
        }
    }

    /// The bug the replay exists for: a funding transaction redelivered after
    /// load (rescan, gap-limit rediscovery) must not resurrect an output a
    /// confirmed spend already consumed. The control half pins that the same
    /// redelivery does resurrect it when no history is replayed.
    #[tokio::test]
    async fn should_not_resurrect_confirmed_spent_output_on_funding_redelivery() {
        use dashcore::BlockHash;
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, restored, funding, records, spent) = confirmed_spend_fixture().await;
        let redelivery = TransactionContext::InBlock(BlockInfo::new(
            100,
            BlockHash::from_byte_array([100; 32]),
            100,
        ));

        let mut replayed = restored.clone();
        let count = replay_recorded_history(
            &mut replayed,
            &mut wallet,
            history(records, BTreeMap::new()),
        )
        .await
        .unwrap()
        .replayed;
        assert_eq!(count, 2);
        replayed
            .check_core_transaction(&funding, redelivery.clone(), &mut wallet, true, true)
            .await;
        assert!(
            !replayed.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&spent),
            "a redelivered funding must not re-credit a confirmed-spent output"
        );
        assert_eq!(replayed.balance.total(), 20_000);

        let mut unguarded = restored;
        unguarded
            .check_core_transaction(&funding, redelivery, &mut wallet, true, true)
            .await;
        assert!(
            unguarded.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&spent),
            "control: without the replay the redelivery resurrects the output"
        );
    }

    /// A spend whose funding survives only as a height row (no record to
    /// replay, spent output excluded from the projection) still rebuilds its
    /// spent mark from the stored owned inputs, and the staged coin does not
    /// outlive the replay. Finality then prunes the observed spend, and the
    /// redelivery is still not credited.
    #[tokio::test]
    async fn should_rebuild_spent_mark_for_height_only_funding_from_owned_inputs() {
        use dashcore::bls_sig_utils::BLSSignature;
        use dashcore::ephemerealdata::chain_lock::ChainLock;
        use dashcore::BlockHash;
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, restored, funding, records, spent) = confirmed_spend_fixture().await;
        let spender: Vec<StoredTransaction> = records
            .into_iter()
            .filter(|record| record.txid != funding.txid())
            .map(StoredTransaction::from)
            .collect();
        assert_eq!(spender.len(), 1);
        assert_eq!(spender[0].owned_inputs.len(), 1);
        let redelivery = TransactionContext::InBlock(BlockInfo::new(
            100,
            BlockHash::from_byte_array([100; 32]),
            100,
        ));
        let replay = |transactions| RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions,
            instant_locks: BTreeMap::new(),
        };
        let finalize = |info: &mut ManagedWalletInfo| {
            info.apply_chain_lock(ChainLock {
                block_height: 300,
                block_hash: BlockHash::from_byte_array([30; 32]),
                signature: BLSSignature::from([0; 96]),
            });
            info.update_synced_height(300);
            assert!(info.observed_spent_outpoints().is_empty());
        };

        let mut replayed = restored.clone();
        replay_recorded_history(&mut replayed, &mut wallet, replay(spender.clone()))
            .await
            .unwrap();
        assert!(
            !replayed.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&spent),
            "the staged input must not survive the replay"
        );
        assert_eq!(replayed.balance.total(), 20_000);
        finalize(&mut replayed);
        replayed
            .check_core_transaction(&funding, redelivery.clone(), &mut wallet, true, true)
            .await;
        assert!(
            !replayed.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&spent),
            "a redelivered height-only funding must not re-credit a spent output"
        );
        assert_eq!(replayed.balance.total(), 20_000);
    }

    #[tokio::test]
    async fn should_not_finalize_stored_history_by_checkpoint_height_alone() {
        use dashcore::ephemerealdata::chain_lock::ChainLock;
        use dashcore::BlockHash;

        let (mut wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let contexts: BTreeMap<_, _> = records
            .iter()
            .map(|record| (record.txid, record.context.clone()))
            .collect();
        info.accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .extend(records.iter().map(|record| (record.txid, record.clone())));
        info.metadata.last_applied_chain_lock = Some(ChainLock {
            block_height: 300,
            block_hash: BlockHash::from_byte_array([30; 32]),
            signature: Default::default(),
        });

        replay_recorded_history(&mut info, &mut wallet, history(records, BTreeMap::new()))
            .await
            .unwrap();

        for account in info.accounts.all_accounts() {
            for (txid, context) in &contexts {
                if let Some(record) = account.transactions().get(txid) {
                    assert_eq!(
                        &record.context, context,
                        "a checkpoint height does not prove this block is an ancestor"
                    );
                }
            }
        }
        assert_eq!(
            info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .transactions()
                .len(),
            contexts.len()
        );
    }

    #[tokio::test]
    async fn should_fail_before_resend_without_persisted_lock_verification() {
        let (mut wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let mut spender = records[1].clone();
        spender.context = TransactionContext::Mempool;
        let lock = InstantLock {
            txid: spender.txid,
            inputs: spender
                .transaction
                .input
                .iter()
                .map(|input| input.previous_output)
                .collect(),
            ..Default::default()
        };
        let txid = spender.txid;
        let outcome = replay_recorded_history(
            &mut info,
            &mut wallet,
            history(vec![spender], BTreeMap::from([(lock.txid, lock)])),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(outcome, HistoryReplayError::MissingFinalityEvidence { txids } if txids.contains(&txid))
        );
    }

    #[tokio::test]
    async fn should_retry_verified_history_before_unsafe_amounts_and_rebind_the_snapshot() {
        let (wallet, original, _, records, _) = confirmed_spend_fixture().await;
        let mut locked = records[1].clone();
        locked.context = TransactionContext::Mempool;
        locked.input_details[0].value = u64::MAX;
        let mut competitor = records[1].clone();
        competitor.transaction.output[0].value -= 1;
        competitor.txid = competitor.transaction.txid();
        let (lock, evidence) = checked_instant_lock(&locked.transaction).await;
        let raw = history(
            vec![locked.clone(), competitor],
            BTreeMap::from([(locked.txid, lock)]),
        );

        let pending = replay_recorded_history_with_evidence(
            &mut original.clone(),
            &mut wallet.clone(),
            raw.clone(),
            &ReplayEvidence::default(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(pending, HistoryReplayError::MissingFinalityEvidence { txids } if txids.contains(&locked.txid))
        );

        let ready = replay_recorded_history_with_evidence(
            &mut original.clone(),
            &mut wallet.clone(),
            raw.clone(),
            &evidence,
        )
        .await
        .unwrap();
        assert!(
            !ready.defeated.contains(&locked.txid),
            "unsafe stored arithmetic cannot let a plain block defeat verified InstantSend"
        );

        let mut observation = raw.clone();
        observation.required_instant_locks.insert(locked.txid);
        observation.instant_locks.clear();
        assert!(matches!(
            replay_recorded_history_with_evidence(
                &mut original.clone(),
                &mut wallet.clone(),
                observation.clone(),
                &ReplayEvidence::default()
            )
            .await,
            Err(HistoryReplayError::MissingFinalityEvidence { .. })
        ));
        let ready = replay_recorded_history_with_evidence(
            &mut original.clone(),
            &mut wallet.clone(),
            observation,
            &evidence,
        )
        .await
        .unwrap();
        assert!(!ready.defeated.contains(&locked.txid));

        for change_body in [false, true] {
            let mut changed = raw.clone();
            if change_body {
                changed.transactions[0].transaction.output[0].value -= 2;
            } else {
                changed
                    .instant_locks
                    .get_mut(&locked.txid)
                    .unwrap()
                    .signature = Default::default();
            }
            let deferred = replay_recorded_history_with_evidence(
                &mut original.clone(),
                &mut wallet.clone(),
                changed,
                &evidence,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(deferred, HistoryReplayError::MissingFinalityEvidence { txids } if txids.contains(&locked.txid))
            );
        }
    }

    #[tokio::test]
    async fn should_not_require_an_archived_instant_lock_for_a_chain_final_transaction() {
        for exact_checkpoint in [false, true] {
            let (mut wallet, mut info, _, mut records, _) = confirmed_spend_fixture().await;
            let transaction = records[1].transaction.clone();
            let TransactionContext::InBlock(block) = records[1].context else {
                unreachable!()
            };
            if exact_checkpoint {
                info.metadata.last_applied_chain_lock = Some(dashcore::ChainLock {
                    block_height: block.height(),
                    block_hash: block.block_hash(),
                    signature: Default::default(),
                });
            } else {
                records[1].context = TransactionContext::InChainLockedBlock(block);
            }
            let raw = InstantLock {
                txid: transaction.txid(),
                inputs: transaction
                    .input
                    .iter()
                    .map(|input| input.previous_output)
                    .collect(),
                ..Default::default()
            };
            let mut stored = history(records, [(transaction.txid(), raw)].into());
            stored.required_instant_locks.insert(transaction.txid());
            replay_recorded_history(&mut info, &mut wallet, stored)
                .await
                .unwrap();
            assert!(
                !info.instant_send_locks().contains(&transaction.txid()),
                "unused raw metadata must not mint authenticated IS state"
            );
        }
    }

    async fn assert_chain_final_rival_evidence(chain_final: bool, child_observation: u8) {
        let (mut wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let mut loser = records[1].clone();
        let raw = InstantLock {
            txid: loser.txid,
            inputs: loser
                .transaction
                .input
                .iter()
                .map(|input| input.previous_output)
                .collect(),
            ..Default::default()
        };
        loser.context = TransactionContext::InstantSend(raw.clone());
        let mut winner = records[1].clone();
        winner.transaction.output[0].value -= 1;
        winner.txid = winner.transaction.txid();
        if chain_final {
            let TransactionContext::InBlock(block) = winner.context else {
                unreachable!()
            };
            winner.context = TransactionContext::InChainLockedBlock(block);
        }
        let mut child = loser.clone();
        child.transaction.input[0].previous_output = OutPoint::new(loser.txid, 0);
        child.txid = child.transaction.txid();
        let child_lock = InstantLock {
            txid: child.txid,
            inputs: vec![child.transaction.input[0].previous_output],
            ..Default::default()
        };
        child.context = TransactionContext::Mempool;
        let mut stored = history(
            vec![
                records[0].clone(),
                loser.clone(),
                winner.clone(),
                child.clone(),
            ],
            [(loser.txid, raw), (child.txid, child_lock)].into(),
        );
        if child_observation != 1 {
            stored.instant_locks.remove(&child.txid);
        }
        if child_observation == 2 {
            stored.required_instant_locks.insert(child.txid);
        }
        let result = replay_recorded_history(&mut info, &mut wallet, stored).await;
        if chain_final && child_observation == 0 {
            let outcome = result.unwrap();
            assert!(outcome.defeated.contains(&loser.txid));
            assert!(outcome.defeated.contains(&child.txid));
            assert!(!outcome.defeated.contains(&winner.txid));
        } else {
            assert!(matches!(
                result,
                Err(HistoryReplayError::MissingFinalityEvidence { .. })
            ));
        }
    }

    #[tokio::test]
    async fn should_remove_mempool_descendants_only_after_a_chain_final_rival_settles() {
        assert_chain_final_rival_evidence(false, 0).await;
        assert_chain_final_rival_evidence(true, 0).await;
    }

    #[tokio::test]
    async fn should_require_a_descendants_own_raw_instant_lock_after_parent_is_defeated() {
        assert_chain_final_rival_evidence(true, 1).await;
    }

    #[tokio::test]
    async fn should_require_a_descendants_own_instant_send_marker_without_payload() {
        assert_chain_final_rival_evidence(true, 2).await;
    }

    #[tokio::test]
    async fn should_reject_history_proven_on_another_network() {
        let (mut wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let mut locked = records[1].clone();
        locked.context = TransactionContext::Mempool;
        let (lock, _) = checked_instant_lock(&locked.transaction).await;
        // Checked by a mainnet client, replayed into a testnet wallet.
        let proof = crate::changeset::CheckedInstantLock::new(lock.clone(), Network::Mainnet);
        assert_eq!(proof.network(), dashcore::Network::Mainnet);
        assert_eq!(info.network(), dashcore::Network::Testnet);
        let outcome = replay_recorded_history_with_evidence(
            &mut info,
            &mut wallet,
            history(vec![locked.clone()], BTreeMap::from([(locked.txid, lock)])),
            &ReplayEvidence {
                instant_locks: BTreeMap::from([(locked.txid, proof)]),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(outcome, HistoryReplayError::MissingFinalityEvidence { txids } if txids.contains(&locked.txid))
        );
    }

    #[tokio::test]
    async fn should_replay_unverifiable_instant_lock_as_pending_and_still_defer_without_evidence() {
        let (wallet, original, _, records, _) = confirmed_spend_fixture().await;
        let funding = records[0].clone();
        let mut spend = records[1].clone();
        spend.context = TransactionContext::Mempool;
        let txid = spend.txid;
        let (lock, _) = checked_instant_lock(&spend.transaction).await;

        let mut locked_spend = spend.clone();
        locked_spend.context = TransactionContext::InstantSend(lock.clone());
        let mut locked_history = history(
            vec![funding.clone(), locked_spend],
            BTreeMap::from([(txid, lock)]),
        );
        locked_history.required_instant_locks.insert(txid);

        // Neither verified nor marked unverifiable (no running SPV client) still defers.
        let deferred = replay_recorded_history_with_evidence(
            &mut original.clone(),
            &mut wallet.clone(),
            locked_history.clone(),
            &ReplayEvidence::default(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(deferred, HistoryReplayError::MissingFinalityEvidence { txids } if txids.contains(&txid))
        );

        // Marked unverifiable by a running SPV client replays identically to a record without lock bytes.
        let mut unverifiable_info = original.clone();
        let unverifiable_outcome = replay_recorded_history_with_evidence(
            &mut unverifiable_info,
            &mut wallet.clone(),
            locked_history,
            &ReplayEvidence {
                unverifiable_instant_locks: BTreeSet::from([txid]),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let mut plain_info = original.clone();
        let plain_outcome = replay_recorded_history_with_evidence(
            &mut plain_info,
            &mut wallet.clone(),
            history(vec![funding, spend], BTreeMap::new()),
            &ReplayEvidence::default(),
        )
        .await
        .unwrap();

        assert_eq!(
            unverifiable_outcome.replayed_txids,
            plain_outcome.replayed_txids
        );
        assert_eq!(unverifiable_outcome.defeated, plain_outcome.defeated);
        assert_eq!(unverifiable_outcome.retired, plain_outcome.retired);
        assert!(!unverifiable_info.instant_send_locks().contains(&txid));
        assert_eq!(
            unverifiable_info.instant_send_locks(),
            plain_info.instant_send_locks()
        );
        let restored_context = unverifiable_info
            .accounts
            .all_accounts()
            .into_iter()
            .find_map(|account| account.transactions().get(&txid))
            .map(|record| record.context.clone())
            .expect("spend record restored");
        assert_eq!(restored_context, TransactionContext::Mempool);
    }

    fn wallet_start_state(
        wallet: Wallet,
        wallet_info: ManagedWalletInfo,
        recorded_history: RecordedHistory,
        unused_asset_locks: BTreeMap<u32, BTreeMap<OutPoint, TrackedAssetLock>>,
    ) -> ClientWalletStartState {
        ClientWalletStartState {
            wallet,
            wallet_info,
            identity_manager: IdentityManagerStartState::default(),
            unused_asset_locks,
            unconfirmed_outgoing_txs: Vec::new(),
            recorded_history,
            dashpay_backfill: DashPayBackfillRecord::default(),
            funding_issuance_floors: BTreeMap::new(),
        }
    }

    fn tracked_lock(
        transaction: Transaction,
        status: AssetLockStatus,
        proof: Option<AssetLockProof>,
    ) -> TrackedAssetLock {
        TrackedAssetLock {
            operation_id: None,
            out_point: OutPoint::new(transaction.txid(), 0),
            transaction,
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount: 100_000,
            status,
            proof,
            shielded_recipient: None,
        }
    }

    #[tokio::test]
    async fn should_allow_mined_status_only_instant_send_asset_lock_without_lock_material() {
        let (wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let funding = records[0].clone();
        let txid = funding.txid;
        let TransactionContext::InBlock(block) = funding.context else {
            panic!("fixture funding must be InBlock");
        };
        info.metadata.birth_height = 10;
        info.update_synced_height(500);
        let lock = tracked_lock(
            funding.transaction.clone(),
            AssetLockStatus::InstantSendLocked,
            None,
        );
        let out_point = lock.out_point;
        let unused = BTreeMap::from([(0, BTreeMap::from([(out_point, lock)]))]);
        let stored = history(vec![funding.clone()], BTreeMap::new());

        for evidence in [
            ReplayEvidence::default(),
            ReplayEvidence {
                unverifiable_instant_locks: BTreeSet::from([txid]),
                ..Default::default()
            },
        ] {
            let mut state =
                wallet_start_state(wallet.clone(), info.clone(), stored.clone(), unused.clone());
            replay_wallet_history(&mut state, &evidence)
                .await
                .expect("mined status-only asset lock must load without MissingFinalityEvidence");
            let account = &state.wallet_info.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
            assert_eq!(
                account.transactions()[&txid].context,
                TransactionContext::InBlock(block),
                "mined funding must keep its block context"
            );
            assert!(
                account.utxos[&OutPoint::new(txid, 1)].is_confirmed,
                "mined funding UTXO must remain confirmed"
            );
            assert_eq!(
                state.unused_asset_locks[&0][&out_point].status,
                AssetLockStatus::InstantSendLocked,
                "mined status-only asset lock must not downgrade"
            );
            assert_eq!(
                state.wallet_info.synced_height(),
                500,
                "mined status-only asset lock must not rewind synced_height"
            );
        }
    }

    #[tokio::test]
    async fn should_keep_block_context_and_confirmation_for_mined_row_with_unverifiable_sidecar_lock(
    ) {
        let (mut wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let funding = records[0].clone();
        let txid = funding.txid;
        let TransactionContext::InBlock(block) = funding.context else {
            panic!("fixture funding must be InBlock");
        };
        let out_point = OutPoint::new(txid, 1);
        {
            let coin = info
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .utxos
                .get_mut(&out_point)
                .unwrap();
            coin.is_confirmed = true;
            coin.is_instantlocked = true;
        }
        let (lock, _) = checked_instant_lock(&funding.transaction).await;
        let stored = history(vec![funding], BTreeMap::from([(txid, lock)]));

        replay_recorded_history_with_evidence(
            &mut info,
            &mut wallet,
            stored,
            &ReplayEvidence {
                unverifiable_instant_locks: BTreeSet::from([txid]),
                ..Default::default()
            },
        )
        .await
        .expect("mined row with unverifiable sidecar lock must load");

        let account = &info.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
        assert_eq!(
            account.transactions()[&txid].context,
            TransactionContext::InBlock(block)
        );
        let coin = &account.utxos[&out_point];
        assert!(coin.is_confirmed, "mined coin must remain confirmed");
        assert!(
            !coin.is_instantlocked,
            "mined coin with unverifiable sidecar lock must lose is_instantlocked"
        );
    }

    #[tokio::test]
    async fn should_downgrade_unverifiable_asset_lock_clear_instant_proof_rewind_and_log() {
        let (wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let mut funding = records[0].clone();
        let txid = funding.txid;
        let (instant_lock, _) = checked_instant_lock(&funding.transaction).await;
        funding.context = TransactionContext::InstantSend(instant_lock.clone());
        info.metadata.birth_height = 100;
        info.update_synced_height(500);
        let proof = AssetLockProof::Instant(InstantAssetLockProof::new(
            instant_lock.clone(),
            funding.transaction.clone(),
            0,
        ));
        let lock = tracked_lock(
            funding.transaction.clone(),
            AssetLockStatus::InstantSendLocked,
            Some(proof),
        );
        let out_point = lock.out_point;
        let unused = BTreeMap::from([(0, BTreeMap::from([(out_point, lock)]))]);
        let stored = history(vec![funding], BTreeMap::from([(txid, instant_lock)]));
        let mut state = wallet_start_state(wallet, info, stored, unused);

        let events = RecordedEvents::default();
        let _guard = RecordingGuard::install(events.clone());
        replay_wallet_history(
            &mut state,
            &ReplayEvidence {
                unverifiable_instant_locks: BTreeSet::from([txid]),
                ..Default::default()
            },
        )
        .await
        .expect("unverifiable asset lock must downgrade and load");

        let downgraded_lock = &state.unused_asset_locks[&0][&out_point];
        assert_eq!(downgraded_lock.status, AssetLockStatus::Broadcast);
        assert!(
            downgraded_lock.proof.is_none(),
            "downgraded asset lock must clear its in-memory Instant proof"
        );
        assert_eq!(
            state.wallet_info.synced_height(),
            99,
            "unverifiable downgrade must rewind synced_height to birth_height - 1"
        );
        assert!(
            events.entries().iter().any(|(level, message)| {
                *level == tracing::Level::WARN
                    && message.contains("stored InstantLock failed SPV verification")
                    && message.contains("rewound filter scan to wallet birth")
            }),
            "expected wallet-level WARN for unverifiable downgrade and rewind; got {:?}",
            events.entries()
        );
    }

    #[tokio::test]
    async fn should_reserve_input_coin_of_unverifiable_outgoing_spend_via_restore_spent_outpoints()
    {
        let (wallet, mut info, _, records, funding_outpoint) = confirmed_spend_fixture().await;
        let funding = records[0].clone();
        let mut spend = records[1].clone();
        spend.context = TransactionContext::Mempool;
        let spend_txid = spend.txid;
        let (instant_lock, _) = checked_instant_lock(&spend.transaction).await;

        // Seed the spent input outpoint as an unspent UTXO so replay must reserve it.
        {
            let account = info
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap();
            let mut coin = account.utxos[&OutPoint::new(funding.txid, 1)].clone();
            coin.outpoint = funding_outpoint;
            coin.txout = funding.transaction.output[0].clone();
            account.utxos.insert(funding_outpoint, coin);
        }

        // Omit the funding body and owned_inputs so only restore_spent_outpoints
        // can reserve the funding UTXO for this downgraded outgoing spend.
        let stored = RecordedHistory {
            transactions: vec![StoredTransaction {
                txid: spend_txid,
                transaction: spend.transaction.clone(),
                context: TransactionContext::Mempool,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            }],
            instant_locks: BTreeMap::from([(spend_txid, instant_lock)]),
            required_instant_locks: BTreeSet::from([spend_txid]),
            owned_prevouts: BTreeMap::new(),
        };
        let mut state = wallet_start_state(wallet, info, stored, BTreeMap::new());
        assert!(
            state.wallet_info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&funding_outpoint),
            "precondition: funding UTXO starts unspent"
        );

        replay_wallet_history(
            &mut state,
            &ReplayEvidence {
                unverifiable_instant_locks: BTreeSet::from([spend_txid]),
                ..Default::default()
            },
        )
        .await
        .expect("unverifiable outgoing spend must load as pending");

        assert!(
            !state.wallet_info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&funding_outpoint),
            "funding coin spent by unverifiable outgoing tx must be removed from UTXOs"
        );
        // Re-delivering the funding transaction must not re-credit the coin
        // reserved via restore_spent_outpoints.
        state
            .wallet_info
            .check_core_transaction(
                &funding.transaction,
                funding.context.clone(),
                &mut state.wallet,
                true,
                true,
            )
            .await;
        assert!(
            !state.wallet_info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&funding_outpoint),
            "re-delivered funding must not re-credit the input coin reserved via restore_spent_outpoints"
        );
    }

    #[tokio::test]
    async fn should_format_missing_finality_evidence_without_txids_and_with_start_spv_remedy() {
        let (mut wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let mut spend = records[1].clone();
        spend.context = TransactionContext::Mempool;
        let txid = spend.txid;
        let (lock, _) = checked_instant_lock(&spend.transaction).await;
        let stored = history(
            vec![records[0].clone(), spend],
            BTreeMap::from([(txid, lock)]),
        );

        let events = RecordedEvents::default();
        let _guard = RecordingGuard::install(events.clone());
        let error = replay_recorded_history_with_evidence(
            &mut info,
            &mut wallet,
            stored,
            &ReplayEvidence::default(),
        )
        .await
        .expect_err("without evidence, stored InstantLock must fail");

        let rendered = error.to_string();
        assert!(
            rendered.contains("start SPV and retry load"),
            "error text must tell callers to start SPV and retry load: {rendered}"
        );
        assert!(
            !rendered.contains("synchronize SPV"),
            "error text must not say synchronize SPV: {rendered}"
        );
        assert!(
            !rendered.contains(&txid.to_string()),
            "error text must not embed Debug txids: {rendered}"
        );
        assert!(
            events.entries().iter().any(|(level, message)| {
                *level == tracing::Level::WARN
                    && message.contains("wallet history requires verified finality evidence")
            }),
            "MissingFinalityEvidence must be logged; got {:?}",
            events.entries()
        );
    }

    #[tokio::test]
    async fn should_retain_verified_mined_lock_when_history_is_rewound() {
        let (mut wallet, mut info, _, records, _) = confirmed_spend_fixture().await;
        let locked = records[1].clone();
        let (lock, evidence) = checked_instant_lock(&locked.transaction).await;
        replay_recorded_history_with_evidence(
            &mut info,
            &mut wallet,
            history(records, BTreeMap::from([(locked.txid, lock)])),
            &evidence,
        )
        .await
        .unwrap();
        assert!(info.instant_send_locks().contains(&locked.txid));
        let before = info.accounts.standard_bip44_accounts[&ChildIndex::ZERO].transactions()
            [&locked.txid]
            .clone();
        assert_eq!(
            before.context, locked.context,
            "InstantSend evidence must preserve the mined block context"
        );
        info.truncate_above(100).unwrap();
        assert!(
            info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .transactions()
                .contains_key(&locked.txid),
            "verified InstantSend survives removal of its mining block"
        );
    }

    /// A persister that stores no per-input ownership leaves the replay
    /// nothing to stage, so a spend whose funding is not in the history marks
    /// no coin spent. A spend no fork can drop, in a chain-locked block or
    /// under an InstantSend lock, must still keep its inputs from being
    /// credited once finality has pruned the observed spend. A plain mempool
    /// spend can still be evicted and guards nothing, and a coin no stored
    /// record spends is credited as ever.
    ///
    /// A spend in a block above the restored chain lock gets no claim either:
    /// a fork can still drop it, and nothing retires a claim. That leaves a
    /// double credit open for a spend that is all of these at once: in a
    /// block not yet chain-locked when the wallet loads, paying nothing to
    /// the wallet, its funding not replayable, and its funding block
    /// delivered again in the same session without its own block. The next
    /// load claims it once its block is chain-locked.
    #[tokio::test]
    async fn should_guard_unreplayed_funding_against_irreversible_spends_only() {
        use dashcore::bls_sig_utils::BLSSignature;
        use dashcore::ephemerealdata::chain_lock::ChainLock;
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, restored, funding, records, spent) = confirmed_spend_fixture().await;
        let spender = records
            .into_iter()
            .find(|record| record.txid != funding.txid())
            .map(StoredTransaction::from)
            .unwrap();
        let block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                BlockHash::from_byte_array([height as u8; 32]),
                height,
            ))
        };
        let (lock, evidence) = checked_instant_lock(&spender.transaction).await;
        let locked = TransactionContext::InstantSend(lock);
        // A payment the stored history knows nothing about.
        let unrelated = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from_byte_array([32; 32]), 0),
                ..Default::default()
            }],
            output: vec![TxOut {
                value: 5_000,
                script_pubkey: funding.output[0].script_pubkey.clone(),
            }],
            special_transaction_payload: None,
        };

        let chain_lock = |block_height| ChainLock {
            block_height,
            block_hash: BlockHash::from_byte_array([block_height as u8; 32]),
            signature: BLSSignature::from([0; 96]),
        };
        let in_block = spender.context.clone();
        assert_eq!(in_block.block_info().map(|block| block.height()), Some(101));

        for (case, context, chain_locked, guarded) in [
            ("in a chain-locked block", in_block.clone(), Some(101), true),
            (
                "in a block above the chain lock",
                in_block,
                Some(100),
                false,
            ),
            ("InstantSend-locked", locked, None, true),
            ("mempool", TransactionContext::Mempool, None, false),
        ] {
            let mut info = restored.clone();
            info.metadata.last_applied_chain_lock = chain_locked.map(chain_lock);
            let without_ownership = StoredTransaction {
                context,
                owned_inputs: Vec::new(),
                ..spender.clone()
            };
            let history = RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: vec![without_ownership],
                instant_locks: BTreeMap::new(),
            };
            replay_recorded_history_with_evidence(&mut info, &mut wallet, history, &evidence)
                .await
                .unwrap();
            info.apply_chain_lock(chain_lock(300));
            info.update_synced_height(300);
            assert!(info.observed_spent_outpoints().is_empty(), "{case}");

            for (transaction, height) in [(&funding, 100), (&unrelated, 301)] {
                info.check_core_transaction(transaction, block(height), &mut wallet, true, true)
                    .await;
            }

            let coins = &info.accounts.standard_bip44_accounts[&ChildIndex::ZERO].utxos;
            assert_eq!(
                coins.contains_key(&spent),
                !guarded,
                "{case}: only a spend no fork can drop keeps its input from being credited"
            );
            assert!(
                coins.contains_key(&OutPoint::new(unrelated.txid(), 0)),
                "{case}: a coin no stored record spends must be credited"
            );
        }
    }

    /// A block above the chain lock can be reorged out. When the fork drops a
    /// restored spend, the coin it spent is unspent again, and a delivery of
    /// its funding must credit it.
    #[tokio::test]
    async fn should_credit_funding_again_after_a_fork_drops_the_restored_spend() {
        use dashcore::BlockHash;
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, restored, funding, records, spent) = confirmed_spend_fixture().await;
        let spender = records
            .into_iter()
            .find(|record| record.txid != funding.txid())
            .map(StoredTransaction::from)
            .unwrap();
        assert_eq!(
            spender.context.block_info().map(|block| block.height()),
            Some(101)
        );
        let mut info = restored;
        let history = RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions: vec![StoredTransaction {
                owned_inputs: Vec::new(),
                ..spender
            }],
            instant_locks: BTreeMap::new(),
        };
        replay_recorded_history(&mut info, &mut wallet, history)
            .await
            .unwrap();

        info.truncate_above(100).unwrap();
        let block = BlockInfo::new(100, BlockHash::from_byte_array([100; 32]), 100);
        info.check_core_transaction(
            &funding,
            TransactionContext::InBlock(block),
            &mut wallet,
            true,
            true,
        )
        .await;

        assert!(
            info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&spent),
            "the fork dropped the spend, so the coin is unspent again"
        );
    }

    /// A host that keeps the coin of an unconfirmed spend as unspent, as the
    /// SwiftData store does for mempool and InstantSend-locked spends, needs
    /// no claim: the replay spends the restored coin and the account's own
    /// mark keeps a later funding delivery from crediting it again.
    #[tokio::test]
    async fn should_guard_restored_coin_of_unconfirmed_spend_without_owned_inputs() {
        use dashcore::bls_sig_utils::BLSSignature;
        use dashcore::ephemerealdata::chain_lock::ChainLock;
        use dashcore::BlockHash;
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, restored, funding, records, spent) = confirmed_spend_fixture().await;
        let spender = records
            .into_iter()
            .find(|record| record.txid != funding.txid())
            .map(StoredTransaction::from)
            .unwrap();
        let mut info = restored;
        let address = info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
            .utxos
            .values()
            .next()
            .unwrap()
            .address
            .clone();
        info.accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .utxos
            .insert(
                spent,
                Utxo::new(spent, funding.output[0].clone(), address, 100, false),
            );
        let history = RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions: vec![StoredTransaction {
                context: TransactionContext::Mempool,
                owned_inputs: Vec::new(),
                ..spender
            }],
            instant_locks: BTreeMap::new(),
        };
        replay_recorded_history(&mut info, &mut wallet, history)
            .await
            .unwrap();
        info.apply_chain_lock(ChainLock {
            block_height: 300,
            block_hash: BlockHash::from_byte_array([30; 32]),
            signature: BLSSignature::from([0; 96]),
        });
        info.update_synced_height(300);

        let block = BlockInfo::new(100, BlockHash::from_byte_array([100; 32]), 100);
        info.check_core_transaction(
            &funding,
            TransactionContext::InBlock(block),
            &mut wallet,
            true,
            true,
        )
        .await;

        assert!(
            !info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&spent),
            "the unconfirmed spend still holds the coin"
        );
    }

    #[tokio::test]
    async fn should_rebuild_guards_for_raw_restored_records() {
        for mempool in [false, true] {
            let (mut wallet, mut restored, funding, mut records, spent) =
                confirmed_spend_fixture().await;
            if mempool {
                records[1].context = TransactionContext::Mempool;
            }
            let mut held = records[1].clone();
            held.label = "retained label".into();
            held.fee = Some(1_000);
            let txid = held.txid;
            restored
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .transactions_mut()
                .insert(txid, held);

            let count = replay_recorded_history(
                &mut restored,
                &mut wallet,
                history(records.clone(), BTreeMap::new()),
            )
            .await
            .unwrap()
            .replayed;
            restored
                .check_core_transaction(
                    &funding,
                    records[0].context.clone(),
                    &mut wallet,
                    true,
                    true,
                )
                .await;
            let account = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
            assert!(!account.utxos.contains_key(&spent), "mempool={mempool}");
            assert_eq!(restored.balance.total(), 20_000);
            assert_eq!(count, 2);
            let held = &account.transactions()[&txid];
            assert_eq!(held.label, "retained label");
            assert_eq!(held.fee, Some(1_000));
        }
    }

    #[tokio::test]
    async fn should_retain_raw_record_without_matching_utxos() {
        let (mut wallet, mut restored, _, records, _) = confirmed_spend_fixture().await;
        let mut held = records[1].clone();
        held.context = TransactionContext::Mempool;
        held.label = "proof lookup".into();
        let txid = held.txid;
        restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(txid, held.clone());
        replay_recorded_history(
            &mut restored,
            &mut wallet,
            history(vec![held], BTreeMap::new()),
        )
        .await
        .unwrap();
        assert_eq!(
            restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO].transactions()[&txid]
                .label,
            "proof lookup"
        );
    }

    #[tokio::test]
    async fn should_drop_raw_conflict_without_matching_utxos() {
        let (mut wallet, restored, _, records, _) = confirmed_spend_fixture().await;
        for instant in [false, true] {
            let mut info = restored.clone();
            let mut loser = records[1].clone();
            loser.context = TransactionContext::Mempool;
            let mut child = loser.clone();
            child.transaction.input[0].previous_output = OutPoint::new(loser.txid, 0);
            child.txid = child.transaction.txid();
            child.input_details.clear();
            let mut winner = loser.clone();
            winner.transaction.output[0].value -= 1;
            winner.txid = winner.transaction.txid();
            let evidence = if instant {
                let (lock, evidence) = checked_instant_lock(&winner.transaction).await;
                winner.context = TransactionContext::InstantSend(lock);
                evidence
            } else {
                winner.context = records[1].context.clone();
                ReplayEvidence::default()
            };
            info.accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .transactions_mut()
                .insert(loser.txid, loser.clone());
            info.accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .transactions_mut()
                .insert(child.txid, child.clone());
            replay_recorded_history_with_evidence(
                &mut info,
                &mut wallet,
                history(vec![loser.clone(), child.clone(), winner], BTreeMap::new()),
                &evidence,
            )
            .await
            .unwrap();
            assert!(
                !info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                    .transactions()
                    .contains_key(&loser.txid),
                "instant={instant}"
            );
            assert!(
                !info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                    .transactions()
                    .contains_key(&child.txid),
                "instant={instant}"
            );
            assert_eq!(info.balance.total(), 20_000);
        }
    }

    /// The replay takes an unconfirmed record already attached to the wallet
    /// as unconfirmed, whether the history holds it or not: a stored spend in
    /// a block retires it. The load therefore detaches the attached record of
    /// a funding it keeps out of the replay.
    #[tokio::test]
    async fn should_settle_an_attached_unconfirmed_record_the_history_does_not_hold() {
        let (mut wallet, mut restored, _, records, _) = confirmed_spend_fixture().await;
        let mut attached = records[1].clone();
        attached.context = TransactionContext::Mempool;
        let mut winner = attached.clone();
        winner.transaction.output[0].value -= 1;
        winner.txid = winner.transaction.txid();
        winner.context = records[1].context.clone();
        restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(attached.txid, attached.clone());

        let outcome = replay_recorded_history(
            &mut restored,
            &mut wallet,
            history(vec![winner], BTreeMap::new()),
        )
        .await
        .unwrap();

        assert!(
            !restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .transactions()
                .contains_key(&attached.txid)
        );
        assert!(outcome.defeated.contains(&attached.txid));
    }

    /// A held, unattributable child of a conflict loser must go with its
    /// parent even when the loser was attributable (its spent input staged
    /// from the stored owned inputs) and a sweep already removed it before
    /// the fallback restore. Covers both sibling replay orders.
    #[tokio::test]
    async fn should_drop_orphaned_raw_descendant_of_swept_conflict_in_either_order() {
        let (mut wallet, restored, _, records, _) = confirmed_spend_fixture().await;
        let mut loser = records[1].clone();
        loser.context = TransactionContext::Mempool;
        let mut child = loser.clone();
        child.transaction.input[0].previous_output = OutPoint::new(loser.txid, 0);
        child.txid = child.transaction.txid();
        child.input_details.clear();
        let winner_with = |delta: u64| {
            let mut winner = loser.clone();
            winner.transaction.output[0].value -= delta;
            winner.txid = winner.transaction.txid();
            winner
        };
        for winner_first in [true, false] {
            let mut winner = (1..)
                .map(winner_with)
                .find(|winner| (winner.txid < loser.txid) == winner_first)
                .unwrap();
            let (lock, evidence) = checked_instant_lock(&winner.transaction).await;
            winner.context = TransactionContext::InstantSend(lock);
            let mut info = restored.clone();
            let account = info
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap();
            for raw in [&loser, &child] {
                account.transactions_mut().insert(raw.txid, raw.clone());
            }
            replay_recorded_history_with_evidence(
                &mut info,
                &mut wallet,
                history(vec![loser.clone(), child.clone(), winner], BTreeMap::new()),
                &evidence,
            )
            .await
            .unwrap();
            let transactions =
                info.accounts.standard_bip44_accounts[&ChildIndex::ZERO].transactions();
            assert!(
                !transactions.contains_key(&loser.txid),
                "winner_first={winner_first}: the loser must be swept"
            );
            assert!(
                !transactions.contains_key(&child.txid),
                "winner_first={winner_first}: the loser's raw child must not come back"
            );
            assert_eq!(info.balance.total(), 20_000, "winner_first={winner_first}");
        }
    }

    /// A wallet-paying child of a conflict loser must go with its parent
    /// wherever the InstantSend winner falls in the replay order. Between the
    /// two, the loser is already swept when the child replays, and the checker
    /// would rebuild the child from the output it pays the wallet.
    #[tokio::test]
    async fn should_drop_attributable_descendant_of_swept_conflict_for_any_replay_order() {
        use dashcore::{BlockHash, Transaction, TxIn, TxOut};
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, mut info, address) = wallet_with_receive_address();
        let signing_wallet = wallet.clone();
        let signing_info = info.clone();
        let pay = |previous_output: OutPoint, outputs: &[(u64, bool)]| {
            authorize(
                &signing_wallet,
                &signing_info,
                &address,
                Transaction {
                    version: 1,
                    lock_time: 0,
                    input: vec![TxIn {
                        previous_output,
                        ..Default::default()
                    }],
                    output: outputs
                        .iter()
                        .map(|(value, ours)| TxOut {
                            value: *value,
                            script_pubkey: if *ours {
                                address.script_pubkey()
                            } else {
                                dashcore::ScriptBuf::new()
                            },
                        })
                        .collect(),
                    special_transaction_payload: None,
                },
            )
        };
        let funding = pay(
            OutPoint::new(Txid::from_byte_array([51; 32]), 0),
            &[(100_000, true)],
        );
        let coin = OutPoint::new(funding.txid(), 0);
        let loser = pay(coin, &[(59_000, false), (40_000, true)]);
        let loser_change = OutPoint::new(loser.txid(), 1);
        let block = TransactionContext::InBlock(BlockInfo::new(
            100,
            BlockHash::from_byte_array([9; 32]),
            100,
        ));
        let funded = info
            .check_core_transaction(&funding, block, &mut wallet, true, true)
            .await
            .new_records;

        for position in ["first", "between", "last"] {
            // Unconfirmed records replay by txid, a child after its parent.
            let (winner, child) = (1..64_u64)
                .flat_map(|w| (1..64_u64).map(move |c| (w, c)))
                .map(|(w, c)| {
                    (
                        pay(coin, &[(68_000 - w, false), (30_000, true)]),
                        pay(loser_change, &[(39_000 - c, true)]),
                    )
                })
                .find(|(winner, child)| {
                    let (winner, loser, child) = (winner.txid(), loser.txid(), child.txid());
                    match position {
                        "first" => winner < loser,
                        "between" => loser < winner && winner < child,
                        _ => loser < winner && child < winner,
                    }
                })
                .unwrap();
            let child_output = OutPoint::new(child.txid(), 0);
            let winner_change = OutPoint::new(winner.txid(), 1);

            // Every spend as stored: unconfirmed, the winner's lock kept apart.
            let mut records = funded.clone();
            let mut losing = info.clone();
            for tx in [&loser, &child] {
                records.extend(
                    losing
                        .check_core_transaction(
                            tx,
                            TransactionContext::Mempool,
                            &mut wallet,
                            true,
                            true,
                        )
                        .await
                        .new_records,
                );
            }
            records.extend(
                info.clone()
                    .check_core_transaction(
                        &winner,
                        TransactionContext::Mempool,
                        &mut wallet,
                        true,
                        true,
                    )
                    .await
                    .new_records,
            );
            assert_eq!(records.len(), 4, "{position}");
            // Persisted as unspent: the winner's change and the child's output.
            let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
            let account = restored
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap();
            for (outpoint, txout) in [
                (winner_change, &winner.output[1]),
                (child_output, &child.output[0]),
            ] {
                account.utxos.insert(
                    outpoint,
                    Utxo::new(outpoint, txout.clone(), address.clone(), 0, false),
                );
            }
            let (lock, evidence) = checked_instant_lock(&winner).await;
            let locks = [(winner.txid(), lock)].into_iter().collect();

            replay_recorded_history_with_evidence(
                &mut restored,
                &mut wallet,
                history(records, locks),
                &evidence,
            )
            .await
            .unwrap();

            let account = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
            for (name, txid) in [("loser", loser.txid()), ("child", child.txid())] {
                assert!(
                    !account.transactions().contains_key(&txid),
                    "{position}: the {name} must be swept"
                );
            }
            assert!(
                !account.utxos.contains_key(&child_output),
                "{position}: the swept child's output must not stay selectable"
            );
            assert!(
                account.utxos.contains_key(&winner_change),
                "{position}: the winner's change stays"
            );
            assert_eq!(restored.balance.total(), 30_000, "{position}");
        }
    }

    /// A confirmed winner must also take a loser's descendant that pays a
    /// different account: the per-account conflict sweep reaches a descendant
    /// only through a parent recorded in the same account.
    #[tokio::test]
    async fn should_remove_cross_account_descendant_of_conflicting_spend() {
        use dashcore::{BlockHash, Transaction, TxIn, TxOut};
        use key_wallet::transaction_checking::BlockInfo;

        let mut wallet = test_wallet(WalletAccountCreationOptions::BIP44AccountsOnly(
            [ChildIndex::ZERO, ChildIndex::new_const(1)]
                .into_iter()
                .collect(),
        ));
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let addresses: Vec<_> = [0, 1]
            .into_iter()
            .map(|index| {
                let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::new_const(index)]
                    .account_xpub;
                info.accounts
                    .standard_bip44_accounts
                    .get_mut(&ChildIndex::new_const(index))
                    .unwrap()
                    .next_receive_address(Some(&xpub))
                    .unwrap()
            })
            .collect();
        let pay = |previous_output: OutPoint, value: u64, script_pubkey| Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output,
                ..Default::default()
            }],
            output: vec![TxOut {
                value,
                script_pubkey,
            }],
            special_transaction_payload: None,
        };
        let funding = pay(
            OutPoint::new(Txid::from_byte_array([41; 32]), 0),
            100_000,
            addresses[0].script_pubkey(),
        );
        let coin = OutPoint::new(funding.txid(), 0);
        let root = pay(coin, 99_000, addresses[0].script_pubkey());
        let child = pay(
            OutPoint::new(root.txid(), 0),
            98_000,
            addresses[1].script_pubkey(),
        );
        let winner = pay(coin, 97_000, dashcore::ScriptBuf::new());
        let block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                BlockHash::from_byte_array([42; 32]),
                height,
            ))
        };
        let mut records = info
            .check_core_transaction(&funding, block(100), &mut wallet, true, true)
            .await
            .new_records;
        let mut winning = info.clone();
        for tx in [&root, &child] {
            records.extend(
                info.check_core_transaction(
                    tx,
                    TransactionContext::Mempool,
                    &mut wallet,
                    true,
                    true,
                )
                .await
                .new_records,
            );
        }
        records.extend(
            winning
                .check_core_transaction(&winner, block(101), &mut wallet, true, true)
                .await
                .new_records,
        );
        crate::test_support::fold_wallet_records(&mut records);
        assert_eq!(records.len(), 4);

        // Persisted as unspent: only the child's output, in the other account.
        let child_output = OutPoint::new(child.txid(), 0);
        let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
        restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::new_const(1))
            .unwrap()
            .utxos
            .insert(
                child_output,
                Utxo::new(
                    child_output,
                    child.output[0].clone(),
                    addresses[1].clone(),
                    0,
                    false,
                ),
            );

        replay_recorded_history(
            &mut restored,
            &mut wallet,
            history(records, BTreeMap::new()),
        )
        .await
        .unwrap();

        for (index, account) in &restored.accounts.standard_bip44_accounts {
            for (name, txid) in [("root", root.txid()), ("child", child.txid())] {
                assert!(
                    !account.transactions().contains_key(&txid),
                    "account {index}: the conflicting {name} must be swept"
                );
            }
            assert!(
                !account.utxos.contains_key(&child_output),
                "account {index}: a conflicting descendant must not stay selectable"
            );
        }
        assert_eq!(restored.balance.total(), 0);
    }

    /// Stored amounts no valid transaction can carry must not reach the
    /// checker's signed arithmetic: the record is left out of the replay, and
    /// a restored coin it spends stays reserved instead of coming back
    /// spendable. Only an unconfirmed record holding such a coin stays on
    /// record, for a later conflict to find.
    #[tokio::test]
    async fn should_keep_unsafe_amounts_from_the_checker_and_reserve_the_coins_they_spend() {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::managed_account::transaction_record::InputDetail;
        use key_wallet::transaction_checking::BlockInfo;

        const HALF: u64 = 1 << 62;
        let block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                BlockHash::from_byte_array([height as u8; 32]),
                height,
            ))
        };
        for (case, outputs, staged, settled) in [
            ("single output", vec![2 * HALF], None, false),
            ("summed outputs", vec![HALF, HALF], None, false),
            ("staged input", vec![], Some(2 * HALF), false),
            ("settled record", vec![2 * HALF], None, true),
        ] {
            let (mut wallet, mut info, address) = wallet_with_receive_address();
            let pay = |previous_output: OutPoint, values: &[u64]| Transaction {
                version: 1,
                lock_time: 0,
                input: vec![TxIn {
                    previous_output,
                    ..Default::default()
                }],
                output: values
                    .iter()
                    .map(|value| TxOut {
                        value: *value,
                        script_pubkey: address.script_pubkey(),
                    })
                    .collect(),
                special_transaction_payload: None,
            };
            let funding = pay(OutPoint::new(Txid::from_byte_array([61; 32]), 0), &[1]);
            let coin = OutPoint::new(funding.txid(), 0);
            let funded = info
                .check_core_transaction(&funding, block(100), &mut wallet, true, true)
                .await
                .new_records;
            // A staged input stands for a funding the store holds no record of.
            let spent = if staged.is_some() {
                OutPoint::new(Txid::from_byte_array([62; 32]), 0)
            } else {
                coin
            };
            let unsafe_spend = authorize(&wallet, &info, &address, pay(spent, &outputs));
            let mut stored: Vec<StoredTransaction> =
                funded.into_iter().map(StoredTransaction::from).collect();
            stored.push(StoredTransaction {
                txid: unsafe_spend.txid(),
                transaction: unsafe_spend.clone(),
                context: if settled {
                    block(101)
                } else {
                    TransactionContext::Mempool
                },
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: staged
                    .map(|value| InputDetail {
                        index: 0,
                        value,
                        address: address.clone(),
                    })
                    .into_iter()
                    .collect(),
            });
            // An unconfirmed spend never flips the coin's persisted spent flag.
            let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
            restored
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .utxos
                .insert(
                    coin,
                    Utxo::new(coin, funding.output[0].clone(), address.clone(), 100, false),
                );

            let replayed = replay_recorded_history(
                &mut restored,
                &mut wallet,
                RecordedHistory {
                    required_instant_locks: Default::default(),
                    owned_prevouts: Default::default(),
                    transactions: stored,
                    instant_locks: BTreeMap::new(),
                },
            )
            .await;
            if settled {
                assert!(
                    matches!(replayed,
                        Err(HistoryReplayError::UnsafeMinedAmounts { txids })
                            if txids.contains(&unsafe_spend.txid())
                    ),
                    "mined unsafe operands must fail load"
                );
                continue;
            }
            let replayed = replayed.unwrap().replayed;
            restored
                .check_core_transaction(&funding, block(100), &mut wallet, true, true)
                .await;

            assert_eq!(replayed, 1, "{case}: only the funding is replayed");
            let account = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
            assert_eq!(
                account.transactions().contains_key(&unsafe_spend.txid()),
                !settled,
                "{case}: an unconfirmed record with owned inputs stays on record"
            );
            assert_eq!(
                account.utxos.contains_key(&coin),
                staged.is_some(),
                "{case}: a coin the unsafe record spends stays reserved"
            );
            assert_eq!(
                restored.balance.total(),
                u64::from(staged.is_some()),
                "{case}"
            );
        }
    }

    /// An unconfirmed record with unsafe amounts that spends coins A and B,
    /// the confirmed winner that beats it on A alone, and B's funding, which
    /// the store holds no record of. The projection still holds both coins.
    async fn unsafe_loser_fixture() -> (
        Wallet,
        ManagedWalletInfo,
        Vec<StoredTransaction>,
        StoredTransaction,
        dashcore::Transaction,
        [OutPoint; 2],
    ) {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, mut info, address) = wallet_with_receive_address();
        let spend = |spends: &[OutPoint], value: u64, script_pubkey| Transaction {
            version: 1,
            lock_time: 0,
            input: spends
                .iter()
                .map(|previous_output| TxIn {
                    previous_output: *previous_output,
                    ..Default::default()
                })
                .collect(),
            output: vec![TxOut {
                value,
                script_pubkey,
            }],
            special_transaction_payload: None,
        };
        let block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                BlockHash::from_byte_array([height as u8; 32]),
                height,
            ))
        };
        let fund = |byte, value| {
            let unknown = OutPoint::new(Txid::from_byte_array([byte; 32]), 0);
            spend(&[unknown], value, address.script_pubkey())
        };
        let (funding_a, funding_b) = (fund(71, 10_000), fund(72, 20_000));
        let coins = [funding_a.txid(), funding_b.txid()].map(|txid| OutPoint::new(txid, 0));
        let stored = |transaction: Transaction, context| StoredTransaction {
            txid: transaction.txid(),
            transaction,
            context,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs: Vec::new(),
        };
        let mut history: Vec<StoredTransaction> = info
            .check_core_transaction(&funding_a, block(100), &mut wallet, true, true)
            .await
            .new_records
            .into_iter()
            .map(StoredTransaction::from)
            .collect();
        history.push(stored(
            authorize(
                &wallet,
                &info,
                &address,
                spend(&coins, 1 << 63, address.script_pubkey()),
            ),
            TransactionContext::Mempool,
        ));
        let winner = stored(
            spend(&coins[..1], 9_000, dashcore::ScriptBuf::new()),
            block(101),
        );

        let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
        let account = restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        for (coin, funding) in coins.iter().zip([&funding_a, &funding_b]) {
            account.utxos.insert(
                *coin,
                Utxo::new(*coin, funding.output[0].clone(), address.clone(), 99, false),
            );
        }
        (wallet, restored, history, winner, funding_b, coins)
    }

    /// A stored confirmed winner settles an unsafe unconfirmed loser like any
    /// other: the loser is gone and the coin only the loser spent is free.
    #[tokio::test]
    async fn should_release_other_input_of_unsafe_loser_beaten_by_stored_winner() {
        let (mut wallet, mut restored, mut history, winner, _, [coin_a, coin_b]) =
            unsafe_loser_fixture().await;
        let loser = history[1].txid;
        history.push(winner);

        replay_recorded_history(
            &mut restored,
            &mut wallet,
            RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: history,
                instant_locks: BTreeMap::new(),
            },
        )
        .await
        .unwrap();

        let account = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
        assert!(!account.transactions().contains_key(&loser));
        assert!(
            !account.utxos.contains_key(&coin_a),
            "the winner spent this coin"
        );
        assert!(
            account.utxos.contains_key(&coin_b),
            "the coin only the swept loser spent must be spendable again"
        );
        assert_eq!(restored.balance.total(), 20_000);
    }

    /// With no winner stored, the unsafe unconfirmed record keeps both coins
    /// reserved and stays on record, so a winner delivered after the load
    /// sweeps it and releases the coin it does not spend itself.
    #[tokio::test]
    async fn should_release_other_input_of_unsafe_loser_beaten_after_load() {
        use dashcore::BlockHash;
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, mut restored, history, winner, funding_b, [coin_a, coin_b]) =
            unsafe_loser_fixture().await;
        let loser = history[1].txid;
        let funded_b = TransactionContext::InBlock(BlockInfo::new(
            99,
            BlockHash::from_byte_array([99; 32]),
            99,
        ));

        replay_recorded_history(
            &mut restored,
            &mut wallet,
            RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: history,
                instant_locks: BTreeMap::new(),
            },
        )
        .await
        .unwrap();

        let account = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
        assert!(account.transactions().contains_key(&loser));
        assert!(!account.utxos.contains_key(&coin_a) && !account.utxos.contains_key(&coin_b));
        assert_eq!(restored.balance.total(), 0);
        // Control: while the record stands, its reservation holds.
        let mut reserved = restored.clone();
        reserved
            .check_core_transaction(&funding_b, funded_b.clone(), &mut wallet, true, true)
            .await;
        assert!(
            !reserved.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&coin_b),
            "a coin the unsafe record spends must stay reserved"
        );

        let settled = restored
            .check_core_transaction(
                &winner.transaction,
                winner.context.clone(),
                &mut wallet,
                true,
                true,
            )
            .await;
        assert_eq!(settled.swept_transactions, vec![loser]);
        assert_eq!(settled.released_outpoints, vec![coin_b]);
        restored
            .check_core_transaction(&funding_b, funded_b, &mut wallet, true, true)
            .await;

        let account = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
        assert!(!account.transactions().contains_key(&loser));
        assert!(
            !account.utxos.contains_key(&coin_a),
            "the winner spent this coin"
        );
        assert!(
            account.utxos.contains_key(&coin_b),
            "the released coin must be credited when its funding is seen"
        );
        assert_eq!(restored.balance.total(), 20_000);
    }

    /// Unsafe stored metadata must not erase ownership or spend reservations
    /// when the store has already removed the funding coins from its projection.
    #[tokio::test]
    async fn should_reserve_absent_inputs_of_unsafe_stored_record_until_swept() {
        let (mut wallet, mut restored, mut records, winner, funding_b, [coin_a, coin_b]) =
            unsafe_loser_fixture().await;
        let account = restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        let address = account.utxos[&coin_b].address.clone();
        account.utxos.clear();
        let mut loser = records.pop().unwrap();
        loser.transaction.output[0].value = 25_000;
        loser.transaction = authorize(&wallet, &restored, &address, loser.transaction);
        loser.txid = loser.transaction.txid();
        loser.owned_inputs = vec![InputDetail {
            index: 1,
            value: 1 << 63,
            address,
        }];
        let loser_txid = loser.txid;
        let outcome = replay_recorded_history(
            &mut restored,
            &mut wallet,
            RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: vec![loser],
                instant_locks: BTreeMap::new(),
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.replayed, 0);
        assert!(
            restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .transactions()
                .contains_key(&loser_txid),
            "the owned-input record must remain available for a later conflict sweep"
        );
        let mut reserved = restored.clone();
        reserved
            .check_core_transaction(
                &funding_b,
                TransactionContext::Mempool,
                &mut wallet,
                true,
                true,
            )
            .await;
        assert!(
            !reserved.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .contains_key(&coin_b),
            "funding redelivery must not make an unsafe stored spender's input available"
        );
        let settled = restored
            .check_core_transaction(&winner.transaction, winner.context, &mut wallet, true, true)
            .await;
        assert_eq!(settled.swept_transactions, vec![loser_txid]);
        assert_eq!(settled.released_outpoints, vec![coin_b]);
        restored
            .check_core_transaction(
                &funding_b,
                TransactionContext::Mempool,
                &mut wallet,
                true,
                true,
            )
            .await;
        let account = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
        assert!(!account.transactions().contains_key(&loser_txid));
        assert!(!account.utxos.contains_key(&coin_a));
        assert!(
            account.utxos.contains_key(&coin_b),
            "the input unused by the winner becomes available after its claimant is swept"
        );
    }

    /// Amounts stored beside a transaction do not make it invalid, so an
    /// InstantSend-locked record unsafe only by them still settles its
    /// conflicts: an unconfirmed competitor for its input cannot confirm.
    #[tokio::test]
    async fn should_let_instant_locked_record_with_unsafe_stored_amounts_sweep_its_competitor() {
        use dashcore::{Transaction, TxIn};

        let (mut wallet, mut restored, address) = wallet_with_receive_address();
        let coin = OutPoint::new(Txid::from_byte_array([73; 32]), 0);
        restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .utxos
            .insert(
                coin,
                Utxo::new(
                    coin,
                    TxOut {
                        value: 10_000,
                        script_pubkey: address.script_pubkey(),
                    },
                    address.clone(),
                    99,
                    false,
                ),
            );
        let spend = |value| Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: coin,
                ..Default::default()
            }],
            output: vec![TxOut {
                value,
                script_pubkey: dashcore::ScriptBuf::new(),
            }],
            special_transaction_payload: None,
        };
        let winner = spend(9_000);
        let competitor = authorize(&wallet, &restored, &address, spend(8_000));
        let (lock, evidence) = checked_instant_lock(&winner).await;
        let history = RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions: vec![
                StoredTransaction {
                    txid: winner.txid(),
                    transaction: winner.clone(),
                    context: TransactionContext::InstantSend(lock),
                    stored_net_amount: None,
                    stored_direction: None,
                    owned_inputs: vec![InputDetail {
                        index: 0,
                        value: 1 << 63,
                        address,
                    }],
                },
                StoredTransaction {
                    txid: competitor.txid(),
                    transaction: competitor.clone(),
                    context: TransactionContext::Mempool,
                    stored_net_amount: None,
                    stored_direction: None,
                    owned_inputs: Vec::new(),
                },
            ],
            instant_locks: BTreeMap::new(),
        };
        let operands: Vec<ReplayOperands<'_>> = history
            .transactions
            .iter()
            .map(|stored| {
                (
                    stored.txid,
                    &stored.transaction,
                    stored.owned_inputs.as_slice(),
                )
            })
            .collect();
        assert_eq!(
            unsafe_replay_amounts(&restored, &operands).get(&winner.txid()),
            Some(&UnsafeAmounts::Stored)
        );

        let outcome =
            replay_recorded_history_with_evidence(&mut restored, &mut wallet, history, &evidence)
                .await
                .unwrap();

        assert!(
            outcome.defeated.contains(&competitor.txid()),
            "the locked record must sweep the competitor for its input"
        );
        assert!(
            !restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .transactions()
                .contains_key(&competitor.txid())
        );
    }

    /// Planning must not run one whole-history sweep per settled record that
    /// merely shares an input with an unconfirmed one: a sweep is worth
    /// running only while a competitor it could remove is still there, and it
    /// looks only at the records it could remove.
    #[test]
    fn should_plan_sweeps_only_while_a_competitor_remains() {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;

        const SPENDERS: u32 = 200;
        let (_wallet, info, address) = wallet_with_receive_address();
        let outpoint = |index: u32| {
            let mut bytes = [7_u8; 32];
            bytes[..4].copy_from_slice(&index.to_le_bytes());
            OutPoint::new(Txid::from_byte_array(bytes), 0)
        };
        let stored = |spends: Vec<u32>, lock_time, context| {
            let transaction = Transaction {
                version: 1,
                lock_time,
                input: spends
                    .into_iter()
                    .map(|index| TxIn {
                        previous_output: outpoint(index),
                        ..Default::default()
                    })
                    .collect(),
                output: vec![TxOut {
                    value: 1_000,
                    script_pubkey: address.script_pubkey(),
                }],
                special_transaction_payload: None,
            };
            StoredTransaction {
                txid: transaction.txid(),
                transaction,
                context,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            }
        };
        let confirmed: Vec<StoredTransaction> = (0..SPENDERS)
            .map(|index| {
                let block = BlockInfo::new(100 + index, BlockHash::from_byte_array([1; 32]), 0);
                stored(vec![index], index, TransactionContext::InBlock(block))
            })
            .collect();

        // One unconfirmed record contests every confirmed spender at once.
        let greedy = stored((0..SPENDERS).collect(), 0, TransactionContext::Mempool);
        let mut records = confirmed.clone();
        records.push(greedy.clone());
        let plan = plan_replay_sweeps(&info, &records, &HashSet::new());
        assert_eq!(plan.removed, HashSet::from([greedy.txid]));
        assert_eq!(
            plan.sweeps, 1,
            "the competitor is gone after the first sweep"
        );

        // Each confirmed spender has a competitor of its own, next to
        // unconfirmed records nothing contests.
        let competitors: Vec<StoredTransaction> = (0..SPENDERS)
            .map(|index| stored(vec![index], SPENDERS + index, TransactionContext::Mempool))
            .collect();
        let bystanders: Vec<StoredTransaction> = (0..SPENDERS)
            .map(|index| {
                stored(
                    vec![SPENDERS + index],
                    2 * SPENDERS + index,
                    TransactionContext::Mempool,
                )
            })
            .collect();
        let records: Vec<StoredTransaction> =
            [&confirmed[..], &competitors[..], &bystanders[..]].concat();
        let plan = plan_replay_sweeps(&info, &records, &HashSet::new());
        assert_eq!(
            plan.removed,
            competitors.iter().map(|stored| stored.txid).collect()
        );
        assert_eq!(plan.sweeps, SPENDERS as usize);
        assert_eq!(
            plan.examined, SPENDERS as usize,
            "each sweep looks at its own competitor, never at the bystanders"
        );
    }

    /// The host lists its unconfirmed sends for re-dispatch from its own rows,
    /// so the list can name transactions the replay retired. Those must not
    /// go out again; every other send must, stored or not.
    #[tokio::test]
    async fn should_withhold_retired_sends_from_re_dispatch() {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, signing_info, address) = wallet_with_receive_address();
        let coin = |byte: u8| OutPoint::new(Txid::from_byte_array([byte; 32]), 0);
        let signing_wallet = wallet.clone();
        let spend = |spends: &[OutPoint], value: u64| {
            authorize(
                &signing_wallet,
                &signing_info,
                &address,
                Transaction {
                    version: 1,
                    lock_time: 0,
                    input: spends
                        .iter()
                        .map(|previous_output| TxIn {
                            previous_output: *previous_output,
                            ..Default::default()
                        })
                        .collect(),
                    output: vec![TxOut {
                        value,
                        script_pubkey: address.script_pubkey(),
                    }],
                    special_transaction_payload: None,
                },
            )
        };
        // The winner took coin 1 in a block; the loser wanted coins 1 and 2.
        let winner = spend(&[coin(1)], 9_000);
        let loser = spend(&[coin(1), coin(2)], 29_000);
        let descendant = spend(&[OutPoint::new(loser.txid(), 0)], 28_000);
        let survivor = spend(&[coin(3)], 39_000);
        let unsafe_send = spend(&[coin(4)], 1 << 63);
        let unrecorded = spend(&[coin(5)], 59_000);
        let stored = |transaction: &Transaction, context| StoredTransaction {
            txid: transaction.txid(),
            transaction: transaction.clone(),
            context,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs: Vec::new(),
        };
        let block = BlockInfo::new(101, BlockHash::from_byte_array([101; 32]), 101);
        let history = RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions: vec![
                stored(&winner, TransactionContext::InBlock(block)),
                stored(&loser, TransactionContext::Mempool),
                stored(&descendant, TransactionContext::Mempool),
                stored(&survivor, TransactionContext::Mempool),
                stored(&unsafe_send, TransactionContext::Mempool),
            ],
            instant_locks: BTreeMap::new(),
        };
        let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
        let account = restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        // Persisted as unspent: every coin but the one the block spent.
        for (byte, value) in [(2, 20_000), (3, 40_000), (4, 50_000), (5, 60_000)] {
            let txout = TxOut {
                value,
                script_pubkey: address.script_pubkey(),
            };
            account.utxos.insert(
                coin(byte),
                Utxo::new(coin(byte), txout, address.clone(), 99, false),
            );
        }

        let outcome = replay_recorded_history(&mut restored, &mut wallet, history)
            .await
            .unwrap();

        for (retired, why) in [
            (&loser, "the loser of a settled conflict"),
            (&descendant, "a descendant of that loser"),
        ] {
            assert!(outcome.retired.contains(&retired.txid()), "{why}");
        }
        assert!(
            outcome.retired.contains(&unsafe_send.txid()),
            "a record with unsafe amounts must not reach the checker by re-dispatch either"
        );
        assert_eq!(
            outcome.defeated,
            HashSet::from([loser.txid(), descendant.txid()]),
            "a record left out for unsafe amounts lost no conflict"
        );
        let sends = vec![
            loser.clone(),
            descendant.clone(),
            survivor.clone(),
            unsafe_send.clone(),
            unrecorded.clone(),
        ];
        let resendable: Vec<Txid> = outcome
            .resendable(sends)
            .iter()
            .map(Transaction::txid)
            .collect();
        assert_eq!(
            resendable,
            vec![survivor.txid(), unrecorded.txid()],
            "a surviving stored send and one the history never held still go out"
        );
    }

    /// Planning by whole-history sweeps, kept as the reference the narrowed
    /// planner must agree with: every unconfirmed stored record sits in the
    /// scratch account, and every settled record sweeps all of it.
    fn plan_by_whole_history_sweeps(
        wallet_info: &ManagedWalletInfo,
        records: &[StoredTransaction],
        unsafe_txids: &HashSet<Txid>,
    ) -> HashSet<Txid> {
        let mut conflicts = wallet_info.clone();
        let account = conflicts
            .accounts
            .all_funding_accounts_mut()
            .into_iter()
            .next()
            .unwrap();
        let owner = funds_account_type(account);
        account.transactions_mut().extend(
            records
                .iter()
                .filter(|stored| stored.context.block_info().is_none())
                .map(|stored| (stored.txid, raw_record(stored, owner))),
        );
        let mut winners: Vec<&StoredTransaction> = records
            .iter()
            .filter(|stored| !matches!(stored.context, TransactionContext::Mempool))
            .filter(|stored| !unsafe_txids.contains(&stored.txid))
            .collect();
        winners.sort_by_key(|stored| {
            let priority = match stored.context {
                TransactionContext::InChainLockedBlock(_) => 0,
                TransactionContext::InstantSend(_) => 1,
                _ => 2,
            };
            (priority, stored.txid)
        });
        let mut removed = HashSet::new();
        for stored in winners {
            if !removed.contains(&stored.txid) {
                let sweep = conflicts.sweep_conflicts(&stored.transaction, &stored.context);
                removed.extend(sweep.txids);
            }
        }
        removed
    }

    /// Handing each sweep only the records it could remove must not change
    /// what planning decides. Compared against whole-history sweeps on a
    /// fixed InstantSend shape and on generated histories mixing winners,
    /// competitors, descendants, bystanders and locked competitors.
    #[test]
    fn should_plan_the_same_removals_as_whole_history_sweeps() {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;
        use rand::rngs::StdRng;
        use rand::{Rng, SeedableRng};

        let (_wallet, info, address) = wallet_with_receive_address();
        let coin = |index: u8| OutPoint::new(Txid::from_byte_array([index; 32]), 0);
        let block = |height| BlockInfo::new(height, BlockHash::from_byte_array([1; 32]), 0);
        let stored = |spends: Vec<OutPoint>, lock_time: u32, settlement: u8| {
            let transaction = Transaction {
                version: 1,
                lock_time,
                input: spends
                    .iter()
                    .map(|previous_output| TxIn {
                        previous_output: *previous_output,
                        ..Default::default()
                    })
                    .collect(),
                output: vec![TxOut {
                    value: 1_000,
                    script_pubkey: address.script_pubkey(),
                }],
                special_transaction_payload: None,
            };
            let txid = transaction.txid();
            let context = match settlement {
                0 => TransactionContext::Mempool,
                1 => TransactionContext::InstantSend(InstantLock {
                    txid,
                    inputs: spends,
                    ..Default::default()
                }),
                2 => TransactionContext::InBlock(block(100 + lock_time)),
                _ => TransactionContext::InChainLockedBlock(block(100 + lock_time)),
            };
            StoredTransaction {
                txid,
                transaction,
                context,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            }
        };

        // A plain block cannot overrule a lock; a chain lock can, and takes
        // the locked competitor's unconfirmed child with it.
        let competitor = stored(vec![coin(1)], 1, 1);
        let child = stored(vec![OutPoint::new(competitor.txid, 0)], 2, 0);
        for (settlement, expected) in [
            (2, HashSet::new()),
            (3, HashSet::from([competitor.txid, child.txid])),
        ] {
            let records = [
                stored(vec![coin(1)], 0, settlement),
                competitor.clone(),
                child.clone(),
            ];
            let plan = plan_replay_sweeps(&info, &records, &HashSet::new());
            assert_eq!(plan.removed, expected, "winner settlement {settlement}");
            assert_eq!(
                plan_by_whole_history_sweeps(&info, &records, &HashSet::new()),
                expected
            );
        }

        // How many generated histories held each shape, so none goes untested.
        let (mut swept, mut swept_descendant, mut locked_survivor, mut bystander) = (0, 0, 0, 0);
        for seed in 0..500 {
            let mut rng = StdRng::seed_from_u64(seed);
            let mut records: Vec<StoredTransaction> = Vec::new();
            for index in 0..rng.gen_range(2..=14) {
                let spends: BTreeSet<OutPoint> = (0..rng.gen_range(1..=2))
                    .map(|_| {
                        if !records.is_empty() && rng.gen_bool(0.35) {
                            OutPoint::new(records[rng.gen_range(0..records.len())].txid, 0)
                        } else {
                            coin(rng.gen_range(0..6))
                        }
                    })
                    .collect();
                let settlement = match rng.gen_range(0..10) {
                    0..=4 => 0,
                    5..=6 => 1,
                    7..=8 => 2,
                    _ => 3,
                };
                records.push(stored(spends.into_iter().collect(), index, settlement));
            }
            let unsafe_txids: HashSet<Txid> = records
                .iter()
                .filter(|_| rng.gen_bool(0.1))
                .map(|stored| stored.txid)
                .collect();

            let expected = plan_by_whole_history_sweeps(&info, &records, &unsafe_txids);
            let plan = plan_replay_sweeps(&info, &records, &unsafe_txids);
            assert_eq!(plan.removed, expected, "seed {seed}");

            let shares_input = |a: &StoredTransaction, b: &StoredTransaction| {
                a.txid != b.txid
                    && a.transaction.input.iter().any(|input| {
                        b.transaction
                            .input
                            .iter()
                            .any(|other| other.previous_output == input.previous_output)
                    })
            };
            swept += usize::from(!expected.is_empty());
            swept_descendant += usize::from(records.iter().any(|stored| {
                expected.contains(&stored.txid)
                    && stored
                        .transaction
                        .input
                        .iter()
                        .any(|input| expected.contains(&input.previous_output.txid))
            }));
            locked_survivor += usize::from(records.iter().any(|locked| {
                matches!(locked.context, TransactionContext::InstantSend(_))
                    && !expected.contains(&locked.txid)
                    && records.iter().any(|winner| {
                        matches!(winner.context, TransactionContext::InBlock(_))
                            && !unsafe_txids.contains(&winner.txid)
                            && shares_input(winner, locked)
                    })
            }));
            bystander += usize::from(records.iter().any(|stored| {
                stored.context.block_info().is_none()
                    && !expected.contains(&stored.txid)
                    && !records.iter().any(|other| shares_input(other, stored))
            }));
        }
        for (shape, histories) in [
            ("a swept competitor", swept),
            ("a swept descendant", swept_descendant),
            (
                "a locked competitor surviving a plain block",
                locked_survivor,
            ),
            ("an uncontested bystander", bystander),
        ] {
            assert!(histories >= 25, "only {histories} histories held {shape}");
        }
    }

    /// A wallet with BIP44 accounts 0 and 1 and a receive address of each.
    fn two_account_wallet() -> (Wallet, ManagedWalletInfo, [dashcore::Address; 2]) {
        let wallet = test_wallet(WalletAccountCreationOptions::BIP44AccountsOnly(
            [ChildIndex::ZERO, ChildIndex::new_const(1)]
                .into_iter()
                .collect(),
        ));
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let addresses = [0, 1].map(|index| {
            let xpub =
                wallet.accounts.standard_bip44_accounts[&ChildIndex::new_const(index)].account_xpub;
            info.accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::new_const(index))
                .unwrap()
                .next_receive_address(Some(&xpub))
                .unwrap()
        });
        (wallet, info, addresses)
    }

    /// The projection can park a coin in a fallback account while its funding,
    /// replayed, credits it to the account that derives it. A stored spend of
    /// that coin must still count it once: summed over both copies, the
    /// checker's wallet total doubles and a large coin overflows it.
    #[tokio::test]
    async fn should_spend_coin_parked_in_fallback_account_once() {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;

        for value in [1_u64 << 62, 100_000] {
            let (mut wallet, restored, addresses) = two_account_wallet();
            let pay = |previous_output: OutPoint, value: u64| Transaction {
                version: 1,
                lock_time: 0,
                input: vec![TxIn {
                    previous_output,
                    ..Default::default()
                }],
                output: vec![TxOut {
                    value,
                    script_pubkey: addresses[1].script_pubkey(),
                }],
                special_transaction_payload: None,
            };
            let funding = pay(OutPoint::new(Txid::from_byte_array([81; 32]), 0), value);
            let coin = OutPoint::new(funding.txid(), 0);
            let child = authorize(&wallet, &restored, &addresses[1], pay(coin, 1));
            let stored = |transaction: Transaction, context| StoredTransaction {
                txid: transaction.txid(),
                transaction,
                context,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            };
            let block = BlockInfo::new(100, BlockHash::from_byte_array([82; 32]), 100);
            let history = RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: vec![
                    stored(funding.clone(), TransactionContext::InBlock(block)),
                    stored(child.clone(), TransactionContext::Mempool),
                ],
                instant_locks: BTreeMap::new(),
            };
            let mut restored = restored;
            // Parked in account 0, though account 1 derives its address.
            restored
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .utxos
                .insert(
                    coin,
                    Utxo::new(
                        coin,
                        funding.output[0].clone(),
                        addresses[1].clone(),
                        100,
                        false,
                    ),
                );

            replay_recorded_history(&mut restored, &mut wallet, history)
                .await
                .unwrap();

            let [fallback, owner] = [0, 1].map(|index| {
                &restored.accounts.standard_bip44_accounts[&ChildIndex::new_const(index)]
            });
            assert!(
                !fallback.utxos.contains_key(&coin) && !owner.utxos.contains_key(&coin),
                "{value}: the stored spend took the coin"
            );
            assert!(
                !fallback.transactions().contains_key(&child.txid()),
                "{value}: the fallback account never owned the coin the spend took"
            );
            assert_eq!(
                owner.transactions()[&child.txid()].net_amount,
                1 - value as i64,
                "{value}: the spend counts the coin once"
            );
        }
    }

    /// Two unconfirmed records with unsafe amounts that both spend one shared
    /// coin, each next to a coin of its own, replayed onto a projection
    /// holding all three coins. A record is unsafe by its own output, or,
    /// where `by_stored_amounts` says so, only by the input amount the store
    /// recorded beside an ordinary transaction.
    ///
    /// Returns the wallet after the replay, the two records ordered by txid,
    /// the shared coin with its funding, each record's own coin, and which
    /// of the ordered records is unsafe by stored amounts only.
    async fn overlapping_unsafe_spends_fixture(
        by_stored_amounts: [bool; 2],
    ) -> (
        Wallet,
        ManagedWalletInfo,
        [dashcore::Transaction; 2],
        (OutPoint, dashcore::Transaction),
        [OutPoint; 2],
        [bool; 2],
    ) {
        use dashcore::{Transaction, TxIn};

        let (mut wallet, _, address) = wallet_with_receive_address();
        let spend = |spends: &[OutPoint], value: u64| Transaction {
            version: 1,
            lock_time: 0,
            input: spends
                .iter()
                .map(|previous_output| TxIn {
                    previous_output: *previous_output,
                    ..Default::default()
                })
                .collect(),
            output: vec![TxOut {
                value,
                script_pubkey: address.script_pubkey(),
            }],
            special_transaction_payload: None,
        };
        let fundings = [(85, 10_000), (86, 20_000), (87, 30_000)].map(|(byte, value)| {
            spend(
                &[OutPoint::new(Txid::from_byte_array([byte; 32]), 0)],
                value,
            )
        });
        let [shared, one, other] = [0, 1, 2].map(|index| OutPoint::new(fundings[index].txid(), 0));
        let value = |stored: bool| if stored { 25_000 } else { 1 << 63 };
        let mut spends = [
            (
                spend(&[shared, one], value(by_stored_amounts[0])),
                one,
                by_stored_amounts[0],
            ),
            (
                spend(&[shared, other], value(by_stored_amounts[1])),
                other,
                by_stored_amounts[1],
            ),
        ];
        let (_, signing_info, _) = wallet_with_receive_address();
        for (spend, _, _) in &mut spends {
            *spend = authorize(&wallet, &signing_info, &address, spend.clone());
        }
        spends.sort_by_key(|(spend, _, _)| spend.txid());
        let own = [spends[0].1, spends[1].1];
        let stored_only = [spends[0].2, spends[1].2];
        let unsafe_spends = spends.map(|(spend, _, _)| spend);

        let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
        let account = restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        for (coin, funding) in [shared, one, other].iter().zip(&fundings) {
            account.utxos.insert(
                *coin,
                Utxo::new(*coin, funding.output[0].clone(), address.clone(), 99, false),
            );
        }
        let history = RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions: unsafe_spends
                .iter()
                .zip(stored_only)
                .map(|(transaction, stored_only)| StoredTransaction {
                    txid: transaction.txid(),
                    transaction: transaction.clone(),
                    context: TransactionContext::Mempool,
                    stored_net_amount: None,
                    stored_direction: None,
                    owned_inputs: if stored_only {
                        vec![InputDetail {
                            index: 0,
                            value: 1 << 63,
                            address: address.clone(),
                        }]
                    } else {
                        Vec::new()
                    },
                })
                .collect(),
            instant_locks: BTreeMap::new(),
        };
        replay_recorded_history(&mut restored, &mut wallet, history)
            .await
            .unwrap();
        assert_eq!(
            restored.balance.total(),
            0,
            "every coin an unsafe record spends is reserved"
        );
        let [funding, _, _] = fundings;
        (
            wallet,
            restored,
            unsafe_spends,
            (shared, funding),
            own,
            stored_only,
        )
    }

    /// A confirmed spend of `coins`, delivered to `info` after the load.
    async fn deliver_confirmed_spend(
        info: &mut ManagedWalletInfo,
        wallet: &mut Wallet,
        coins: &[OutPoint],
    ) -> key_wallet::transaction_checking::TransactionCheckResult {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;

        let winner = Transaction {
            version: 1,
            lock_time: 0,
            input: coins
                .iter()
                .map(|previous_output| TxIn {
                    previous_output: *previous_output,
                    ..Default::default()
                })
                .collect(),
            output: vec![TxOut {
                value: 1_000,
                script_pubkey: dashcore::ScriptBuf::new(),
            }],
            special_transaction_payload: None,
        };
        let block = BlockInfo::new(101, BlockHash::from_byte_array([101; 32]), 101);
        info.check_core_transaction(
            &winner,
            TransactionContext::InBlock(block),
            wallet,
            true,
            true,
        )
        .await
    }

    /// Whether a redelivery of `funding` credits `coin` to the wallet.
    async fn redelivery_credits(
        info: &ManagedWalletInfo,
        wallet: &mut Wallet,
        funding: &dashcore::Transaction,
        coin: &OutPoint,
    ) -> bool {
        use dashcore::BlockHash;
        use key_wallet::transaction_checking::BlockInfo;

        let mut info = info.clone();
        let block = BlockInfo::new(99, BlockHash::from_byte_array([99; 32]), 99);
        info.check_core_transaction(
            funding,
            TransactionContext::InBlock(block),
            wallet,
            true,
            true,
        )
        .await;
        info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
            .utxos
            .contains_key(coin)
    }

    /// Two records left out for unsafe amounts can spend the same restored
    /// coin. Once a settled transaction has swept both, nothing spends the
    /// coin any more: it must be released and credited when its funding is
    /// seen again.
    #[tokio::test]
    async fn should_release_coin_shared_by_two_unsafe_records_once_both_are_swept() {
        let (mut wallet, mut restored, unsafe_spends, (shared, funding), own, _) =
            overlapping_unsafe_spends_fixture([false, false]).await;
        assert!(!redelivery_credits(&restored, &mut wallet, &funding, &shared).await);

        let settled = deliver_confirmed_spend(&mut restored, &mut wallet, &own).await;

        let mut swept = settled.swept_transactions.clone();
        swept.sort_unstable();
        assert_eq!(swept, unsafe_spends.map(|spend| spend.txid()));
        assert_eq!(
            settled.released_outpoints,
            vec![shared],
            "the coin only the swept records spent must be released"
        );
        assert!(
            redelivery_credits(&restored, &mut wallet, &funding, &shared).await,
            "the released coin must be credited when its funding is seen"
        );
    }

    /// Stored unconfirmed parents pay the wallet `1 << 62` twice; two signed
    /// spends consume both parent outputs and one genuine coin. The parents' bodies prove the spends take in more than
    /// can exist, so neither spend can ever confirm, and once a settled
    /// transaction has swept both, the genuine coin must be released.
    #[tokio::test]
    async fn should_release_coin_shared_by_spends_of_impossible_recorded_amounts() {
        use dashcore::{Transaction, TxIn};

        for one_parent in [false, true] {
            let (mut wallet, signing_info, address) = wallet_with_receive_address();
            let pay = |spends: &[OutPoint], values: &[u64]| Transaction {
                version: 1,
                lock_time: 0,
                input: spends
                    .iter()
                    .map(|previous_output| TxIn {
                        previous_output: *previous_output,
                        ..Default::default()
                    })
                    .collect(),
                output: values
                    .iter()
                    .map(|value| TxOut {
                        value: *value,
                        script_pubkey: address.script_pubkey(),
                    })
                    .collect(),
                special_transaction_payload: None,
            };
            let foreign = |byte| OutPoint::new(Txid::from_byte_array([byte; 32]), 0);
            // One parent with both outputs is itself left out for its own
            // outputs; its body still proves what its children take in.
            let parents = if one_parent {
                vec![pay(&[foreign(81)], &[1 << 62, 1 << 62])]
            } else {
                vec![
                    pay(&[foreign(81)], &[1 << 62]),
                    pay(&[foreign(82)], &[1 << 62]),
                ]
            };
            let fakes: Vec<OutPoint> = parents
                .iter()
                .flat_map(|parent| {
                    (0..parent.output.len() as u32).map(|vout| OutPoint::new(parent.txid(), vout))
                })
                .collect();
            let fundings = [
                pay(&[foreign(85)], &[10_000]),
                pay(&[foreign(86)], &[20_000]),
                pay(&[foreign(87)], &[30_000]),
            ];
            let [genuine, one, other] =
                [0, 1, 2].map(|index| OutPoint::new(fundings[index].txid(), 0));
            let forged = [(one, 5_000), (other, 6_000)].map(|(own, value)| {
                authorize(
                    &wallet,
                    &signing_info,
                    &address,
                    pay(&[fakes[0], fakes[1], genuine, own], &[value]),
                )
            });

            let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
            let account = restored
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap();
            for funding in parents.iter().chain(&fundings) {
                for (vout, txout) in funding.output.iter().enumerate() {
                    let coin = OutPoint::new(funding.txid(), vout as u32);
                    account.utxos.insert(
                        coin,
                        Utxo::new(coin, txout.clone(), address.clone(), 0, false),
                    );
                }
            }
            let history = RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: parents
                    .iter()
                    .chain(&forged)
                    .map(|transaction| StoredTransaction {
                        txid: transaction.txid(),
                        transaction: transaction.clone(),
                        context: TransactionContext::Mempool,
                        stored_net_amount: None,
                        stored_direction: None,
                        owned_inputs: Vec::new(),
                    })
                    .collect(),
                instant_locks: BTreeMap::new(),
            };
            replay_recorded_history(&mut restored, &mut wallet, history)
                .await
                .unwrap();
            assert!(!redelivery_credits(&restored, &mut wallet, &fundings[0], &genuine).await);

            let settled = deliver_confirmed_spend(&mut restored, &mut wallet, &[one, other]).await;

            let mut swept = settled.swept_transactions.clone();
            swept.sort_unstable();
            let mut expected = forged.map(|spend| spend.txid());
            expected.sort_unstable();
            assert_eq!(swept, expected, "one parent: {one_parent}");
            assert!(
                redelivery_credits(&restored, &mut wallet, &fundings[0], &genuine).await,
                "one parent: {one_parent}: nothing spends the genuine coin any more"
            );
        }
    }

    /// The wallet can name one claimant per reserved coin, so a coin shared
    /// by records unsafe by their own outputs is held for the one with the
    /// smaller txid. Accepted consequence:
    /// sweeping that record alone drops the guard although the other record
    /// still names the coin, and sweeping the other one alone drops nothing.
    /// Neither is reported as a release while a record on file spends the
    /// coin. A record with unsafe amounts can never confirm, so neither
    /// costs funds.
    #[tokio::test]
    async fn should_hold_shared_coin_for_the_unsafe_record_with_the_smaller_txid() {
        for (swept, drops_guard) in [(0, true), (1, false)] {
            let (mut wallet, mut restored, unsafe_spends, (shared, funding), own, _) =
                overlapping_unsafe_spends_fixture([false, false]).await;

            let settled =
                deliver_confirmed_spend(&mut restored, &mut wallet, &own[swept..=swept]).await;

            assert_eq!(
                settled.swept_transactions,
                vec![unsafe_spends[swept].txid()]
            );
            assert_eq!(
                settled.released_outpoints,
                vec![],
                "record {swept} swept alone: the other record still spends the coin"
            );
            assert_eq!(
                redelivery_credits(&restored, &mut wallet, &funding, &shared).await,
                drops_guard,
                "record {swept} swept alone"
            );
        }
    }

    /// A coin the replay moves from its fallback account to the account that
    /// derives it keeps what persistence stored on it: the spend lock and the
    /// InstantSend status.
    #[tokio::test]
    async fn should_keep_restored_flags_of_coin_moved_from_fallback_account() {
        use dashcore::{Transaction, TxIn};

        let (mut wallet, mut restored, addresses) = two_account_wallet();
        let funding = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from_byte_array([88; 32]), 0),
                ..Default::default()
            }],
            output: vec![TxOut {
                value: 100_000,
                script_pubkey: addresses[1].script_pubkey(),
            }],
            special_transaction_payload: None,
        };
        let coin = OutPoint::new(funding.txid(), 0);
        let mut parked = Utxo::new(
            coin,
            funding.output[0].clone(),
            addresses[1].clone(),
            0,
            false,
        );
        parked.is_locked = true;
        parked.is_instantlocked = true;
        // A stored spend lock comes back through the wallet's lock set, which
        // is what sets a coin's lock flag.
        restored.lock_outpoint(coin);
        // Parked in account 0, though account 1 derives its address.
        restored
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .utxos
            .insert(coin, parked);
        let history = RecordedHistory {
            required_instant_locks: Default::default(),
            owned_prevouts: Default::default(),
            transactions: vec![StoredTransaction {
                txid: funding.txid(),
                transaction: funding,
                context: TransactionContext::Mempool,
                stored_net_amount: None,
                stored_direction: None,
                owned_inputs: Vec::new(),
            }],
            instant_locks: BTreeMap::new(),
        };

        replay_recorded_history(&mut restored, &mut wallet, history)
            .await
            .unwrap();

        let [fallback, owner] = [0, 1]
            .map(|index| &restored.accounts.standard_bip44_accounts[&ChildIndex::new_const(index)]);
        assert!(!fallback.utxos.contains_key(&coin));
        let moved = &owner.utxos[&coin];
        assert!(moved.is_locked, "a locked coin must stay locked");
        assert!(
            moved.is_instantlocked,
            "an InstantSend-locked coin must stay so"
        );
    }

    /// The replay rebuilds a coin from its stored funding record, which can
    /// be older than the coin: a height-only confirmation never rewrites the
    /// record. The confirmation persistence stored on the coin must survive,
    /// nothing may be promoted beyond it, and where the replay itself
    /// confirmed the coin, the record's block stands.
    #[tokio::test]
    async fn should_restore_only_the_confirmation_persistence_stored_on_a_coin() {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;

        let in_block = |height| {
            TransactionContext::InBlock(BlockInfo::new(
                height,
                BlockHash::from_byte_array([height as u8; 32]),
                height,
            ))
        };
        // (case, persisted confirmation, stored record, expected confirmation)
        for (case, persisted, recorded, expected) in [
            (
                "stale mempool record",
                Some(99),
                TransactionContext::Mempool,
                Some(99),
            ),
            ("unconfirmed coin", None, TransactionContext::Mempool, None),
            (
                "record names another block",
                Some(90),
                in_block(100),
                Some(100),
            ),
        ] {
            let (mut wallet, _, address) = wallet_with_receive_address();
            let funding = Transaction {
                version: 1,
                lock_time: 0,
                input: vec![TxIn {
                    previous_output: OutPoint::new(Txid::from_byte_array([89; 32]), 0),
                    ..Default::default()
                }],
                output: vec![TxOut {
                    value: 100_000,
                    script_pubkey: address.script_pubkey(),
                }],
                special_transaction_payload: None,
            };
            let coin = OutPoint::new(funding.txid(), 0);
            let mut stored_coin = Utxo::new(
                coin,
                funding.output[0].clone(),
                address.clone(),
                persisted.unwrap_or(0),
                false,
            );
            stored_coin.is_confirmed = persisted.is_some();
            let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
            restored
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .utxos
                .insert(coin, stored_coin);
            let history = RecordedHistory {
                required_instant_locks: Default::default(),
                owned_prevouts: Default::default(),
                transactions: vec![StoredTransaction {
                    txid: funding.txid(),
                    transaction: funding,
                    context: recorded,
                    stored_net_amount: None,
                    stored_direction: None,
                    owned_inputs: Vec::new(),
                }],
                instant_locks: BTreeMap::new(),
            };

            replay_recorded_history(&mut restored, &mut wallet, history)
                .await
                .unwrap();

            let kept = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO].utxos[&coin];
            assert_eq!(kept.is_confirmed.then_some(kept.height), expected, "{case}");
            assert!(!kept.is_locked && !kept.is_instantlocked, "{case}");
        }
    }

    /// A record unsafe only by amounts the store recorded beside it holds a
    /// valid transaction that may still confirm, so the coin it spends must
    /// stay guarded while it stands, whichever other record is swept. Two
    /// such records sharing a coin leave no single claimant to name: the
    /// coin then stays guarded for the rest of the run, even once both are
    /// swept.
    #[tokio::test]
    async fn should_hold_shared_coin_while_a_record_that_may_confirm_spends_it() {
        for swept in [&[0][..], &[1], &[0, 1]] {
            let (mut wallet, mut restored, _, (shared, funding), own, _) =
                overlapping_unsafe_spends_fixture([true, true]).await;
            let coins: Vec<OutPoint> = swept.iter().map(|index| own[*index]).collect();

            let settled = deliver_confirmed_spend(&mut restored, &mut wallet, &coins).await;

            assert_eq!(settled.swept_transactions.len(), swept.len());
            assert_eq!(settled.released_outpoints, vec![], "swept {swept:?}");
            assert!(
                !redelivery_credits(&restored, &mut wallet, &funding, &shared).await,
                "swept {swept:?}: the coin stays guarded"
            );
        }

        // Next to a record that can never confirm, the coin is held for the
        // one that may, whichever of the two has the smaller txid.
        for by_stored_amounts in [[true, false], [false, true]] {
            for swept in [0, 1] {
                let (mut wallet, mut restored, _, (shared, funding), own, stored_only) =
                    overlapping_unsafe_spends_fixture(by_stored_amounts).await;

                deliver_confirmed_spend(&mut restored, &mut wallet, &own[swept..=swept]).await;

                assert_eq!(
                    redelivery_credits(&restored, &mut wallet, &funding, &shared).await,
                    stored_only[swept],
                    "{by_stored_amounts:?}, record {swept} swept: only removing the record \
                     that may confirm drops the guard"
                );
            }
        }
    }

    /// A transaction recorded in two accounts is one spender of its inputs,
    /// not a competitor of itself: with no other spender it is uncontested.
    #[tokio::test]
    async fn should_not_count_multi_account_record_as_its_own_competitor() {
        use dashcore::{BlockHash, Transaction, TxIn};
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, mut info, addresses) = two_account_wallet();
        let pay = |previous_output: OutPoint, value: u64, to: usize| Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output,
                ..Default::default()
            }],
            output: vec![TxOut {
                value,
                script_pubkey: addresses[to].script_pubkey(),
            }],
            special_transaction_payload: None,
        };
        let funding = pay(
            OutPoint::new(Txid::from_byte_array([83; 32]), 0),
            100_000,
            0,
        );
        let coin = OutPoint::new(funding.txid(), 0);
        let transfer = pay(coin, 99_000, 1);
        let locked = TransactionContext::InstantSend(InstantLock {
            txid: transfer.txid(),
            inputs: vec![coin],
            ..Default::default()
        });
        let block = BlockInfo::new(100, BlockHash::from_byte_array([84; 32]), 100);
        info.check_core_transaction(
            &funding,
            TransactionContext::InBlock(block),
            &mut wallet,
            true,
            true,
        )
        .await;
        info.check_core_transaction(&transfer, locked.clone(), &mut wallet, true, true)
            .await;
        for index in [0, 1] {
            assert!(
                info.accounts.standard_bip44_accounts[&ChildIndex::new_const(index)]
                    .transactions()
                    .contains_key(&transfer.txid()),
                "the transfer must be on record in account {index}"
            );
        }
        let stored = StoredTransaction {
            txid: transfer.txid(),
            transaction: transfer,
            context: locked,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs: Vec::new(),
        };

        assert!(!is_contested(&stored, &unconfirmed_spends(&info)));
    }

    /// An empty history leaves the restored projection untouched.
    #[tokio::test]
    async fn should_leave_projection_untouched_without_history() {
        let (mut wallet, restored, _, _, _) = confirmed_spend_fixture().await;
        let mut info = restored.clone();
        let count = replay_recorded_history(&mut info, &mut wallet, RecordedHistory::default())
            .await
            .unwrap()
            .replayed;
        assert_eq!(count, 0);
        assert_eq!(info.balance.total(), restored.balance.total());
        assert_eq!(
            info.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .len(),
            restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .utxos
                .len()
        );
    }

    /// Same-block funding and spend, with and without in-block positions: an
    /// output the load projection still parks as unspent must end up excluded,
    /// and recorded as observed spent, whichever of the two is stored first.
    #[tokio::test]
    async fn should_exclude_spent_output_for_either_same_height_replay_order() {
        use dashcore::{BlockHash, Transaction, TxIn, TxOut};
        use key_wallet::transaction_checking::BlockInfo;
        use key_wallet::Utxo;

        for (spend_first, positioned) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let case = format!("spend_first={spend_first} positioned={positioned}");
            let (mut wallet, mut info, address) = wallet_with_receive_address();
            let funding = Transaction {
                version: 1,
                lock_time: 0,
                input: vec![TxIn {
                    previous_output: OutPoint::new(Txid::from_byte_array([15; 32]), 0),
                    ..Default::default()
                }],
                output: [100_000, 20_000]
                    .map(|value| TxOut {
                        value,
                        script_pubkey: address.script_pubkey(),
                    })
                    .to_vec(),
                special_transaction_payload: None,
            };
            let (spent, available) = (
                OutPoint::new(funding.txid(), 0),
                OutPoint::new(funding.txid(), 1),
            );
            let spending = Transaction {
                version: 1,
                lock_time: 0,
                input: vec![TxIn {
                    previous_output: spent,
                    ..Default::default()
                }],
                output: vec![TxOut {
                    value: 99_000,
                    script_pubkey: dashcore::ScriptBuf::new(),
                }],
                special_transaction_payload: None,
            };
            let context = |position: u32| {
                let block = BlockInfo::new(100, BlockHash::from_byte_array([7; 32]), 100);
                TransactionContext::InBlock(if positioned {
                    block.with_position(position)
                } else {
                    block
                })
            };
            let mut records = info
                .check_core_transaction(&funding, context(1), &mut wallet, true, true)
                .await
                .new_records;
            records.extend(
                info.check_core_transaction(&spending, context(2), &mut wallet, true, true)
                    .await
                    .new_records,
            );
            assert_eq!(records.len(), 2);
            assert!(records.iter().all(|r| r
                .block_info()
                .is_some_and(|b| b.position().is_some() == positioned)));
            if spend_first {
                records.reverse();
            }

            // A stale projection that still parks the spent output as unspent.
            let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
            let account = restored
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap();
            for outpoint in [spent, available] {
                account.utxos.insert(
                    outpoint,
                    Utxo {
                        outpoint,
                        txout: funding.output[outpoint.vout as usize].clone(),
                        address: address.clone(),
                        height: 100,
                        is_coinbase: false,
                        is_confirmed: true,
                        is_instantlocked: false,
                        is_locked: false,
                        is_trusted: false,
                    },
                );
            }
            replay_recorded_history(
                &mut restored,
                &mut wallet,
                history(records, BTreeMap::new()),
            )
            .await
            .unwrap();

            let coins = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO].utxos;
            assert!(!coins.contains_key(&spent), "{case}");
            assert!(coins.contains_key(&available), "{case}");
            assert!(
                restored.observed_spent_outpoints().contains_key(&spent),
                "{case}"
            );
            assert_eq!(restored.balance.total(), 20_000, "{case}");
        }
    }

    /// A lock that arrived after its transaction was stored lives only in
    /// `core_instant_locks`; the stored record still says mempool. Replay must
    /// restore the InstantSend context and run its conflict sweep, since the
    /// already-marked lock deduplicates any later lock event.
    #[tokio::test]
    async fn should_replay_mempool_record_with_persisted_lock_as_instant_send() {
        use dashcore::{BlockHash, Transaction, TxIn, TxOut};
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, mut info, address) = wallet_with_receive_address();
        let funding = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from_byte_array([21; 32]), 0),
                ..Default::default()
            }],
            output: vec![TxOut {
                value: 100_000,
                script_pubkey: address.script_pubkey(),
            }],
            special_transaction_payload: None,
        };
        let signing_wallet = wallet.clone();
        let signing_info = info.clone();
        let spend = |value| {
            authorize(
                &signing_wallet,
                &signing_info,
                &address,
                Transaction {
                    version: 1,
                    lock_time: 0,
                    input: vec![TxIn {
                        previous_output: OutPoint::new(funding.txid(), 0),
                        ..Default::default()
                    }],
                    output: vec![TxOut {
                        value,
                        script_pubkey: dashcore::ScriptBuf::new(),
                    }],
                    special_transaction_payload: None,
                },
            )
        };
        let block = TransactionContext::InBlock(BlockInfo::new(
            100,
            BlockHash::from_byte_array([8; 32]),
            100,
        ));
        let mut records = info
            .check_core_transaction(&funding, block, &mut wallet, true, true)
            .await
            .new_records;
        // Both double spends as stored: unconfirmed, recorded independently.
        let (mut winner, mut loser) = (spend(99_000), spend(98_000));
        for tx in [&winner, &loser] {
            let mut scratch = info.clone();
            records.extend(
                scratch
                    .check_core_transaction(
                        tx,
                        TransactionContext::Mempool,
                        &mut wallet,
                        true,
                        true,
                    )
                    .await
                    .new_records,
            );
        }
        assert_eq!(records.len(), 3);
        // Unconfirmed siblings replay by txid: lock the later one so the
        // loser is already recorded when the winner's sweep runs.
        if winner.txid() < loser.txid() {
            std::mem::swap(&mut winner, &mut loser);
        }
        let (lock, evidence) = checked_instant_lock(&winner).await;
        let locks: BTreeMap<Txid, InstantLock> = [(winner.txid(), lock)].into_iter().collect();

        let record_of = |txid: Txid| records.iter().find(|r| r.txid == txid).unwrap().clone();

        // Alone, the locked spend comes back InstantSend.
        let mut alone = ManagedWalletInfo::from_wallet(&wallet, 0);
        let pair = vec![record_of(funding.txid()), record_of(winner.txid())];
        replay_recorded_history_with_evidence(
            &mut alone,
            &mut wallet,
            history(pair, locks.clone()),
            &evidence,
        )
        .await
        .unwrap();
        assert!(
            alone.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .transactions()
                .get(&winner.txid())
                .is_some_and(|record| matches!(record.context, TransactionContext::InstantSend(_))),
            "the locked record must come back InstantSend, not mempool"
        );

        // Replayed after a conflicting spend, its lock sweeps that spend.
        let mut contested = ManagedWalletInfo::from_wallet(&wallet, 0);
        contested
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(loser.txid(), record_of(loser.txid()));
        contested
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(winner.txid(), record_of(winner.txid()));
        replay_recorded_history_with_evidence(
            &mut contested,
            &mut wallet,
            history(records.clone(), locks.clone()),
            &evidence,
        )
        .await
        .unwrap();
        assert!(
            !contested.accounts.standard_bip44_accounts[&ChildIndex::ZERO]
                .transactions()
                .contains_key(&loser.txid()),
            "the lock's conflict sweep must drop the competing spend"
        );
    }

    /// Settled spends must sweep persisted competing change after all siblings
    /// replay, and a raw restored loser must not come back as a fallback. Only a
    /// chainlock overrules a competitor that holds its own InstantSend lock.
    #[tokio::test]
    async fn should_sweep_conflicting_spend_for_either_sibling_replay_order() {
        use dashcore::ephemerealdata::chain_lock::ChainLock;
        use dashcore::{BlockHash, Transaction, TxIn, TxOut};
        use key_wallet::transaction_checking::BlockInfo;

        let settlements = [
            ("instant_send", false),
            ("block", false),
            ("chainlock", false),
            ("block", true),
            ("chainlock", true),
            ("persisted_chainlock", true),
            ("persisted_chainlock_below", true),
        ];
        let orders = [(false, false), (true, false), (false, true), (true, true)];
        for (settlement, locked_competitor) in settlements {
            for (winner_later_txid, raw_restored) in orders {
                let case = format!(
                    "{settlement}, locked_competitor={locked_competitor}, \
                     winner_later_txid={winner_later_txid}, raw_restored={raw_restored}"
                );
                let (mut wallet, mut info, address) = wallet_with_receive_address();
                let funding = Transaction {
                    version: 1,
                    lock_time: 0,
                    input: vec![TxIn {
                        previous_output: OutPoint::new(Txid::from_byte_array([23; 32]), 0),
                        ..Default::default()
                    }],
                    output: vec![TxOut {
                        value: 100_000,
                        script_pubkey: address.script_pubkey(),
                    }],
                    special_transaction_payload: None,
                };
                let signing_wallet = wallet.clone();
                let signing_info = info.clone();
                let spend = |change| {
                    authorize(
                        &signing_wallet,
                        &signing_info,
                        &address,
                        Transaction {
                            version: 1,
                            lock_time: 0,
                            input: vec![TxIn {
                                previous_output: OutPoint::new(funding.txid(), 0),
                                ..Default::default()
                            }],
                            output: vec![
                                TxOut {
                                    value: 99_000 - change,
                                    script_pubkey: dashcore::ScriptBuf::new(),
                                },
                                TxOut {
                                    value: change,
                                    script_pubkey: address.script_pubkey(),
                                },
                            ],
                            special_transaction_payload: None,
                        },
                    )
                };
                let block = TransactionContext::InBlock(BlockInfo::new(
                    100,
                    BlockHash::from_byte_array([9; 32]),
                    100,
                ));
                let mut records = info
                    .check_core_transaction(&funding, block, &mut wallet, true, true)
                    .await
                    .new_records;
                let (mut winner, mut loser) = (spend(40_000), spend(30_000));
                if (winner.txid() > loser.txid()) != winner_later_txid {
                    std::mem::swap(&mut winner, &mut loser);
                }
                // Both siblings as stored: unconfirmed, each credited its change.
                let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
                for tx in [&winner, &loser] {
                    let mut scratch = info.clone();
                    records.extend(
                        scratch
                            .check_core_transaction(
                                tx,
                                TransactionContext::Mempool,
                                &mut wallet,
                                true,
                                true,
                            )
                            .await
                            .new_records,
                    );
                    let change = OutPoint::new(tx.txid(), 1);
                    restored
                        .accounts
                        .standard_bip44_accounts
                        .get_mut(&ChildIndex::ZERO)
                        .unwrap()
                        .utxos
                        .insert(
                            change,
                            Utxo::new(change, tx.output[1].clone(), address.clone(), 0, false),
                        );
                }
                assert_eq!(records.len(), 3, "{case}");
                let mut evidence = ReplayEvidence::default();
                let mut locks = BTreeMap::new();
                if settlement == "instant_send" {
                    let (lock, checked) = checked_instant_lock(&winner).await;
                    locks.insert(winner.txid(), lock);
                    evidence.instant_locks.extend(checked.instant_locks);
                } else {
                    let block = BlockInfo::new(101, BlockHash::from_byte_array([10; 32]), 101);
                    let record = records
                        .iter_mut()
                        .find(|record| record.txid == winner.txid())
                        .unwrap();
                    record.context = if settlement == "chainlock" {
                        TransactionContext::InChainLockedBlock(block)
                    } else {
                        TransactionContext::InBlock(block)
                    };
                }
                if settlement.starts_with("persisted_chainlock") {
                    restored.metadata.last_applied_chain_lock = Some(ChainLock {
                        block_height: if settlement == "persisted_chainlock" {
                            101
                        } else {
                            100
                        },
                        block_hash: BlockHash::from_byte_array([10; 32]),
                        signature: [0; 96].into(),
                    });
                }
                if locked_competitor {
                    let (lock, checked) = checked_instant_lock(&loser).await;
                    locks.insert(loser.txid(), lock);
                    evidence.instant_locks.extend(checked.instant_locks);
                }
                if raw_restored {
                    let account = restored
                        .accounts
                        .standard_bip44_accounts
                        .get_mut(&ChildIndex::ZERO)
                        .unwrap();
                    for record in &records {
                        account
                            .transactions_mut()
                            .insert(record.txid, record.clone());
                    }
                }

                replay_recorded_history_with_evidence(
                    &mut restored,
                    &mut wallet,
                    history(records, locks),
                    &evidence,
                )
                .await
                .unwrap();

                let account = &restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
                let keep_competitor = matches!(settlement, "block" | "persisted_chainlock_below")
                    && locked_competitor;
                assert_eq!(
                    account.transactions().contains_key(&loser.txid()),
                    keep_competitor,
                    "{case}: only a chainlock can overrule an InstantSend lock"
                );
                assert_eq!(
                    account.utxos.contains_key(&OutPoint::new(loser.txid(), 1)),
                    keep_competitor,
                    "{case}: the swept spend's change must not stay selectable"
                );
                assert!(
                    account.utxos.contains_key(&OutPoint::new(winner.txid(), 1)),
                    "{case}: the winner's change stays"
                );
                let expected_balance = winner.output[1].value
                    + if keep_competitor {
                        loser.output[1].value
                    } else {
                        0
                    };
                assert_eq!(restored.balance.total(), expected_balance, "{case}");
            }
        }
    }

    /// Mismatched persisted finality evidence fails without upgrading or replaying records.
    #[tokio::test]
    async fn should_not_upgrade_record_to_instant_send_with_mismatched_lock() {
        use dashcore::{BlockHash, Transaction, TxIn, TxOut};
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::transaction_checking::BlockInfo;

        let (mut wallet, mut info, address) = wallet_with_receive_address();
        let funding = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from_byte_array([23; 32]), 0),
                ..Default::default()
            }],
            output: vec![TxOut {
                value: 100_000,
                script_pubkey: address.script_pubkey(),
            }],
            special_transaction_payload: None,
        };
        let spend = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(funding.txid(), 0),
                ..Default::default()
            }],
            output: vec![TxOut {
                value: 99_000,
                script_pubkey: dashcore::ScriptBuf::new(),
            }],
            special_transaction_payload: None,
        };
        let block = TransactionContext::InBlock(BlockInfo::new(
            100,
            BlockHash::from_byte_array([8; 32]),
            100,
        ));
        let mut records = info
            .check_core_transaction(&funding, block, &mut wallet, true, true)
            .await
            .new_records;
        records.extend(
            info.check_core_transaction(
                &spend,
                TransactionContext::Mempool,
                &mut wallet,
                true,
                true,
            )
            .await
            .new_records,
        );
        assert_eq!(records.len(), 2);
        let mut foreign_transaction = spend.clone();
        foreign_transaction.output[0].value -= 1;
        let foreign = foreign_transaction.txid();
        let (foreign_lock, evidence) = checked_instant_lock(&foreign_transaction).await;
        let mut forged_record = records.clone();
        forged_record
            .iter_mut()
            .find(|record| record.txid == spend.txid())
            .unwrap()
            .txid = foreign;
        let cases = [
            // The lock row is keyed under the record but locks another txid.
            (
                "lock txid",
                records.clone(),
                spend.txid(),
                foreign_lock.clone(),
            ),
            // Record and lock agree, but the record's transaction is another one.
            ("record txid", forged_record, foreign, foreign_lock.clone()),
        ];
        for (case, records, key, lock) in cases {
            let locks: BTreeMap<Txid, InstantLock> = [(key, lock)].into_iter().collect();
            let mut restored = ManagedWalletInfo::from_wallet(&wallet, 0);
            let before = restored.clone();
            let result = replay_recorded_history_with_evidence(
                &mut restored,
                &mut wallet,
                history(records, locks),
                &evidence,
            );
            assert!(
                result.await.is_err(),
                "{case}: mismatched finality evidence must fail"
            );
            let transactions =
                restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO].transactions();
            assert!(
                !transactions
                    .values()
                    .any(|record| matches!(record.context, TransactionContext::InstantSend(_))),
                "{case}: a mismatched lock must not upgrade any record"
            );
            assert!(
                transactions.is_empty(),
                "{case}: failed replay must not attach transaction records"
            );
            assert_eq!(restored.balance, before.balance, "{case}");
            assert_eq!(
                restored.accounts.standard_bip44_accounts[&ChildIndex::ZERO].utxos,
                before.accounts.standard_bip44_accounts[&ChildIndex::ZERO].utxos,
                "{case}"
            );
        }
    }

    /// A record spending `parents` (output 0 of each); `value` keeps txids distinct.
    fn replay_record(
        parents: &[Txid],
        value: u64,
        context: TransactionContext,
    ) -> TransactionRecord {
        use dashcore::{Transaction, TxIn, TxOut};
        use key_wallet::account::StandardAccountType;
        use key_wallet::managed_account::transaction_record::TransactionDirection;
        use key_wallet::transaction_checking::TransactionType;

        let transaction = Transaction {
            version: 1,
            lock_time: 0,
            input: parents
                .iter()
                .map(|parent| TxIn {
                    previous_output: OutPoint::new(*parent, 0),
                    ..Default::default()
                })
                .collect(),
            output: vec![TxOut {
                value,
                script_pubkey: dashcore::ScriptBuf::new(),
            }],
            special_transaction_payload: None,
        };
        TransactionRecord::new(
            transaction,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            context,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        )
    }

    fn in_block(height: u32, position: Option<u32>) -> TransactionContext {
        use key_wallet::transaction_checking::BlockInfo;

        let block = BlockInfo::new(height, dashcore::BlockHash::all_zeros(), height);
        TransactionContext::InBlock(position.map_or(block, |p| block.with_position(p)))
    }

    fn replayed_txids(records: Vec<TransactionRecord>) -> Vec<Txid> {
        replay_order(records.into_iter().map(Into::into).collect())
            .into_iter()
            .map(|r| r.txid)
            .collect()
    }

    /// An unconfirmed child whose txid sorts ahead of its parent's still
    /// replays after it, so its input reserves the parent's output.
    #[test]
    fn should_replay_unconfirmed_parent_before_its_child() {
        let parent = replay_record(
            &[Txid::from_byte_array([1; 32])],
            1_000,
            TransactionContext::Mempool,
        );
        let child = (0..)
            .map(|value| replay_record(&[parent.txid], value, TransactionContext::Mempool))
            .find(|child| child.txid < parent.txid)
            .unwrap();
        let expected = vec![parent.txid, child.txid];

        assert_eq!(replayed_txids(vec![child, parent]), expected);
    }

    /// A parent whose stored record is still mempool replays ahead of a child
    /// already recorded as confirmed.
    #[test]
    fn should_replay_mempool_parent_before_its_confirmed_child() {
        let parent = replay_record(
            &[Txid::from_byte_array([2; 32])],
            1_000,
            TransactionContext::Mempool,
        );
        let child = replay_record(&[parent.txid], 900, in_block(50, Some(3)));
        let unrelated = replay_record(&[Txid::from_byte_array([3; 32])], 700, in_block(40, None));
        let expected = vec![unrelated.txid, parent.txid, child.txid];

        assert_eq!(replayed_txids(vec![child, unrelated, parent]), expected);
    }

    /// Independent records follow chain order: height, then in-block
    /// position, then unconfirmed.
    #[test]
    fn should_order_independent_records_by_height_then_block_position() {
        let funding = |marker| [Txid::from_byte_array([marker; 32])];
        let pending = replay_record(&funding(4), 1, TransactionContext::Mempool);
        let late_second = replay_record(&funding(5), 2, in_block(10, Some(2)));
        let late_first = replay_record(&funding(6), 3, in_block(10, Some(1)));
        let early = replay_record(&funding(7), 4, in_block(9, Some(5)));
        let expected = vec![early.txid, late_first.txid, late_second.txid, pending.txid];

        assert_eq!(
            replayed_txids(vec![pending, late_second, late_first, early]),
            expected
        );
    }

    /// Within one block, in-block position decides: a spend follows the
    /// funding transaction it spends, and unrelated transactions keep their
    /// place around the pair.
    #[test]
    fn should_keep_block_position_order_for_same_block_spends() {
        let parent = replay_record(&[Txid::from_byte_array([9; 32])], 10, in_block(20, Some(1)));
        let child = replay_record(&[parent.txid], 9, in_block(20, Some(2)));
        let before = replay_record(&[Txid::from_byte_array([10; 32])], 8, in_block(20, Some(0)));
        let after = replay_record(&[Txid::from_byte_array([11; 32])], 7, in_block(20, Some(3)));
        let expected = vec![before.txid, parent.txid, child.txid, after.txid];

        assert_eq!(replayed_txids(vec![after, child, before, parent]), expected);
    }

    /// Records that name each other as parents (impossible for real txids)
    /// still all replay, after everything that is ready.
    #[test]
    fn should_keep_every_record_of_a_dependency_cycle() {
        let (a, b) = (
            Txid::from_byte_array([0xAA; 32]),
            Txid::from_byte_array([0xBB; 32]),
        );
        let mut first = replay_record(&[b], 1, TransactionContext::Mempool);
        first.txid = a;
        let mut second = replay_record(&[a], 2, TransactionContext::Mempool);
        second.txid = b;
        let ready = replay_record(
            &[Txid::from_byte_array([8; 32])],
            3,
            TransactionContext::Mempool,
        );
        let expected = vec![ready.txid, a, b];

        assert_eq!(replayed_txids(vec![second, first, ready]), expected);
    }
}
