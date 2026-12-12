//! Crash recovery, double-spend conflict screening, and resume for asset locks.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::{Address as DashAddress, OutPoint, Transaction, Txid};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::prelude::{AssetLockProof, CoreBlockHeight};
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::changeset::changeset::AssetLockChangeSet;
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::{ObservedInputConflict, PlatformWalletInfo};

use super::super::input_cap_violation;
use super::super::manager::AssetLockManager;
use super::super::orchestration::UNCONFIRMED_BROADCAST_PROOF_TIMEOUT;
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::proof::{
    funding_tx_is_finalized, funding_tx_record, record_holds_local_finality, record_or_persister,
};
use super::tracking::ResumeDispatchClaim;

/// Maximum time a resume waits for broadcaster transport readiness before attempting broadcast.
const BROADCAST_TRANSPORT_READY_WAIT: Duration = Duration::from_secs(15);

/// Maximum time a background readiness-deferred retry waits for the transport.
const DEFERRED_RESUME_TRANSPORT_WAIT: Duration = Duration::from_secs(10 * 60);

struct DeferredResumeMembership {
    deferred: Arc<Mutex<BTreeSet<OutPoint>>>,
    out_point: OutPoint,
}

impl Drop for DeferredResumeMembership {
    fn drop(&mut self) {
        lock_unpoisoned(&self.deferred).remove(&self.out_point);
    }
}

/// Find the first input of `lock` already spent by another confirmed transaction
/// of this wallet (live history or session memory after promotion-eviction).
///
/// Provisional sighting only: bounds the proof wait and surfaces
/// `AssetLockInputContested` if still standing after expiry, never refusing
/// broadcast outright because restored records cannot be retracted on reorg.
fn first_confirmed_input_conflict(
    info: &PlatformWalletInfo,
    lock: &TrackedAssetLock,
) -> Option<(OutPoint, Txid, Option<CoreBlockHeight>)> {
    let lock_txid = lock.transaction.txid();
    let lock_inputs: BTreeSet<OutPoint> = lock
        .transaction
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();

    let history = info.core_wallet.transaction_history();

    if let Some((input, spender, height)) = history
        .iter()
        .filter(|record| record.txid != lock_txid && record.is_confirmed())
        .find_map(|record| {
            let conflicting_input = record
                .transaction
                .input
                .iter()
                .map(|input| input.previous_output)
                .find(|outpoint| lock_inputs.contains(outpoint))?;
            Some((conflicting_input, record.txid, record.height()))
        })
    {
        if let (Some(h), Ok(mut cache)) = (height, info.observed_input_conflicts.lock()) {
            cache.insert(input, ObservedInputConflict { spender, height: h });
        }
        return Some((input, spender, height));
    }

    let Ok(mut cache) = info.observed_input_conflicts.lock() else {
        return None;
    };
    for input in &lock_inputs {
        let Some(observed) = cache.get(input).copied() else {
            continue;
        };
        if observed.spender == lock_txid {
            continue;
        }
        if let Some(record) = history.iter().find(|r| r.txid == observed.spender) {
            if !record.is_confirmed() {
                cache.remove(input);
            }
            continue;
        }
        return Some((*input, observed.spender, Some(observed.height)));
    }
    None
}

fn conflict_capped_proof_wait(timeout: Option<Duration>) -> Option<Duration> {
    Some(
        timeout.map_or(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, |caller| {
            caller.min(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT)
        }),
    )
}

/// Seed `observed_input_conflicts` from restored wallet state before any
/// chainlock promotion can evict confirmed spender records.
pub(crate) fn seed_observed_input_conflicts(info: &PlatformWalletInfo) {
    let Ok(mut cache) = info.observed_input_conflicts.lock() else {
        return;
    };
    let history = info.core_wallet.transaction_history();
    for lock in info.tracked_asset_locks.values() {
        if !matches!(
            lock.status,
            AssetLockStatus::Built | AssetLockStatus::Broadcast
        ) {
            continue;
        }
        let lock_txid = lock.transaction.txid();
        for input in lock.transaction.input.iter().map(|i| i.previous_output) {
            let Some(record) = history.iter().find(|r| {
                r.txid != lock_txid
                    && r.is_confirmed()
                    && r.transaction
                        .input
                        .iter()
                        .any(|i| i.previous_output == input)
            }) else {
                continue;
            };
            if let Some(height) = record.height() {
                cache.insert(
                    input,
                    ObservedInputConflict {
                        spender: record.txid,
                        height,
                    },
                );
            }
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Blocking recovery helper (for synchronous contexts; do not call in tokio).
    #[allow(clippy::too_many_arguments)]
    pub fn recover_asset_lock_blocking(
        &self,
        tx: Transaction,
        amount: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        out_point: OutPoint,
        proof: Option<AssetLockProof>,
    ) {
        let in_memory_record = {
            let mut wm = self.wallet_manager.blocking_write();
            let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
                return;
            };
            if info.tracked_asset_locks.contains_key(&out_point) {
                return;
            }
            if proof.is_none() {
                funding_tx_record(&info.core_wallet.accounts, account_index, &out_point.txid)
            } else {
                None
            }
        };

        let (status, proof) = match proof {
            Some(ref p) => {
                let status = match p {
                    AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                    AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
                };
                (status, proof)
            }
            None => self.resolve_status_with_in_memory(in_memory_record, account_index, &out_point),
        };

        let cs = {
            let mut wm = self.wallet_manager.blocking_write();
            let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
                return;
            };
            if info.tracked_asset_locks.contains_key(&out_point) {
                return;
            }
            let lock = TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction: tx,
                account_index,
                funding_type,
                identity_index,
                amount,
                status,
                proof,
            };
            let mut cs = AssetLockChangeSet::default();
            cs.asset_locks.insert(out_point, (&lock).into());
            info.tracked_asset_locks.insert(out_point, lock);
            cs
        };
        self.queue_asset_lock_changeset(cs);
    }

    fn resolve_status_with_in_memory(
        &self,
        in_memory: Option<TransactionRecord>,
        account_index: u32,
        out_point: &OutPoint,
    ) -> (AssetLockStatus, Option<AssetLockProof>) {
        let record = match record_or_persister(in_memory, &self.persister, &out_point.txid) {
            Ok(opt) => opt,
            Err(e) => {
                tracing::error!(
                    txid = %out_point.txid,
                    account_index,
                    error = %e,
                    "Persister fallback failed during status recovery; classifying as Broadcast"
                );
                None
            }
        };

        match record {
            Some(record) => match &record.context {
                TransactionContext::InChainLockedBlock(_) => match record.height() {
                    Some(height) => (
                        AssetLockStatus::ChainLocked,
                        Some(AssetLockProof::Chain(ChainAssetLockProof {
                            core_chain_locked_height: height,
                            out_point: *out_point,
                        })),
                    ),
                    None => (AssetLockStatus::ChainLocked, None),
                },
                TransactionContext::InstantSend(_) => (AssetLockStatus::InstantSendLocked, None),
                _ => (AssetLockStatus::Broadcast, None),
            },
            None => (AssetLockStatus::Broadcast, None),
        }
    }

    async fn await_broadcast_ready(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        missed: &AtomicBool,
    ) -> Option<Duration> {
        let budget = timeout.map_or(BROADCAST_TRANSPORT_READY_WAIT, |t| {
            t.min(BROADCAST_TRANSPORT_READY_WAIT)
        });
        let started = tokio::time::Instant::now();
        if !self.broadcaster.wait_until_ready(budget).await {
            missed.store(true, Ordering::Relaxed);
            tracing::warn!(
                outpoint = %out_point,
                ?budget,
                "resume_asset_lock: broadcast transport not ready; attempting anyway"
            );
        }
        let waited = started.elapsed();
        timeout.map(|t| t.saturating_sub(waited))
    }

    /// Current status of `out_point` if it still needs a send (`Built` or `Broadcast`).
    pub(crate) async fn status_needing_a_send(
        &self,
        out_point: &OutPoint,
    ) -> Option<AssetLockStatus> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .map(|lock| lock.status.clone())
            .filter(|status| matches!(status, AssetLockStatus::Built | AssetLockStatus::Broadcast))
    }

    fn resume_when_transport_ready(
        &self,
        out_point: OutPoint,
        deferred_from: AssetLockStatus,
        timeout: Option<Duration>,
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(
                outpoint = %out_point,
                "resume_asset_lock: no runtime to defer retry; leaving for next catch-up"
            );
            return;
        };
        if !lock_unpoisoned(&self.deferred_resumes).insert(out_point) {
            return;
        }
        tracing::info!(
            outpoint = %out_point,
            ceiling = ?DEFERRED_RESUME_TRANSPORT_WAIT,
            "resume_asset_lock: deferring retry until broadcast transport is ready"
        );
        let manager = self.shared_handle();
        runtime.spawn(async move {
            let _membership = DeferredResumeMembership {
                deferred: Arc::clone(&manager.deferred_resumes),
                out_point,
            };
            if !manager
                .broadcaster
                .wait_until_ready(DEFERRED_RESUME_TRANSPORT_WAIT)
                .await
            {
                tracing::warn!(outpoint = %out_point, "deferred resume: transport never ready");
                return;
            }
            if manager.status_needing_a_send(&out_point).await.as_ref() != Some(&deferred_from) {
                tracing::info!(outpoint = %out_point, "deferred resume: row moved on; standing down");
                return;
            }
            match manager.resume_asset_lock_attempt(&out_point, timeout).await {
                Ok(_) => tracing::info!(outpoint = %out_point, "deferred resume completed"),
                Err(error) => tracing::warn!(outpoint = %out_point, %error, "deferred resume failed"),
            }
        });
    }

    /// Re-check local finality and confirmed input conflicts under one wallet
    /// snapshot after a proof wait expires. Any finality evidence suppresses
    /// the contested verdict.
    async fn input_conflict_verdict(&self, out_point: &OutPoint) -> Option<PlatformWalletError> {
        if self
            .wait_for_proof(out_point, Some(Duration::ZERO))
            .await
            .is_ok()
        {
            return None;
        }

        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id)?;
        let lock = info.tracked_asset_locks.get(out_point)?;

        let wallet_cl_height = info
            .core_wallet
            .metadata
            .last_applied_chain_lock
            .as_ref()
            .map(|cl| cl.block_height);
        let networks_match = info.network() == self.sdk.network;
        let record_is_final = funding_tx_record(
            &info.core_wallet.accounts,
            lock.account_index,
            &out_point.txid,
        )
        .is_some_and(|rec| record_holds_local_finality(&rec, wallet_cl_height, networks_match));
        if record_is_final
            || funding_tx_is_finalized(
                &info.core_wallet.accounts,
                lock.account_index,
                &out_point.txid,
            )
        {
            return None;
        }
        if lock.proof.is_some()
            || !matches!(
                lock.status,
                AssetLockStatus::Built | AssetLockStatus::Broadcast
            )
        {
            return None;
        }
        let (input, spent_by, height) = first_confirmed_input_conflict(info, lock)?;
        tracing::warn!(
            outpoint = %out_point,
            %input,
            %spent_by,
            ?height,
            "resume_asset_lock: input conflict stands on fresh read"
        );
        Some(PlatformWalletError::AssetLockInputContested {
            out_point: *out_point,
            input,
            spent_by,
            height,
        })
    }

    /// Resume a tracked asset lock from whatever lifecycle stage it is at,
    /// returning `(proof, credit_output_derivation_path)`.
    pub async fn resume_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<(AssetLockProof, DerivationPath), PlatformWalletError> {
        let transport_missed = AtomicBool::new(false);
        let result = self
            .resume_asset_lock_with(out_point, timeout, &transport_missed)
            .await;
        if transport_missed.load(Ordering::Relaxed) {
            if let Some(deferred_from) = self.status_needing_a_send(out_point).await {
                self.resume_when_transport_ready(*out_point, deferred_from, timeout);
            }
        }
        match result {
            Ok(resumed) => Ok(resumed),
            Err(error) => Err(self.resume_error(error, out_point).await),
        }
    }

    /// Host-initiated automatic catch-up resume: skips broadcasting locks whose
    /// payment flow can credit address types rejected at the network's verified
    /// protocol version, returning `Ok(None)` without modifying the row.
    pub async fn catch_up_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<Option<(AssetLockProof, DerivationPath)>, PlatformWalletError> {
        if let Err(refusal) = self.refuse_uncreditable_catch_up_send(out_point).await {
            tracing::warn!(
                outpoint = %out_point,
                %refusal,
                "catch_up_asset_lock: skipping broadcast due to network protocol version check"
            );
            return Ok(None);
        }
        self.resume_asset_lock(out_point, timeout).await.map(Some)
    }

    async fn resume_asset_lock_attempt(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<(AssetLockProof, DerivationPath), PlatformWalletError> {
        self.resume_asset_lock_with(out_point, timeout, &AtomicBool::new(false))
            .await
    }

    /// Unified handler for unproven `Built` (`is_built = true`) and `Broadcast`
    /// (`is_built = false`) rows: waits for transport readiness, re-broadcasts,
    /// manages `dispatch_claim`, probes local finality on pre-dispatch rejection,
    /// advances `Built → Broadcast` on dispatch, and runs the bounded proof wait.
    #[allow(clippy::too_many_arguments)]
    async fn resume_unproven_lock(
        &self,
        is_built: bool,
        out_point: &OutPoint,
        tx: &Transaction,
        account_index: u32,
        input_conflict: bool,
        timeout: Option<Duration>,
        transport_missed: &AtomicBool,
        dispatch_claim: &mut Option<ResumeDispatchClaim<'_>>,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        let timeout = self
            .await_broadcast_ready(out_point, timeout, transport_missed)
            .await;

        let mut local_proof = None;
        let mut maybe_sent_reason = None;
        let mut undispatched = None;

        if is_built {
            if let Some(claim) = dispatch_claim.as_mut() {
                claim.preserve_on_drop();
            }
        }

        match self.broadcaster.broadcast(tx).await {
            Ok(_) => {}
            Err(BroadcastError::MaybeSent { reason }) => {
                tracing::warn!(
                    outpoint = %out_point,
                    is_built,
                    %reason,
                    "resume_asset_lock: re-broadcast returned unknown outcome; waiting for proof"
                );
                maybe_sent_reason = Some(reason);
            }
            Err(rejected @ BroadcastError::Rejected { .. }) => {
                if is_built {
                    if let Some(claim) = dispatch_claim.as_mut() {
                        claim.release_on_drop();
                    }
                }
                match self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
                    Ok(proof) => {
                        if is_built {
                            if let Some(claim) = dispatch_claim.as_mut() {
                                claim.preserve_on_drop();
                            }
                        }
                        tracing::info!(
                            outpoint = %out_point,
                            error = %rejected,
                            "resume_asset_lock: re-broadcast rejected before dispatch, but local proof exists"
                        );
                        local_proof = Some(proof);
                    }
                    Err(probe_err) => {
                        if !input_conflict {
                            tracing::warn!(
                                outpoint = %out_point,
                                is_built,
                                error = %rejected,
                                probe = %probe_err,
                                "resume_asset_lock: re-broadcast rejected before dispatch with no local proof"
                            );
                            let msg = if is_built {
                                format!(
                                    "asset lock {out_point} remains tracked at Built after the \
                                     re-broadcast was rejected before dispatch; an earlier \
                                     broadcast may still be on the network: {rejected}"
                                )
                            } else {
                                format!(
                                    "asset lock {out_point} remains tracked after the defensive \
                                     re-broadcast was rejected before dispatch; an earlier \
                                     attempt may still be on the network: {rejected}"
                                )
                            };
                            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(msg));
                        }

                        if !is_built && transport_missed.load(Ordering::Relaxed) {
                            if let Some(contested) = self.input_conflict_verdict(out_point).await {
                                return Err(contested);
                            }
                            let attached_proof = {
                                let wm = self.wallet_manager.read().await;
                                wm.get_wallet_info(&self.wallet_id)
                                    .and_then(|info| info.tracked_asset_locks.get(out_point))
                                    .and_then(|lock| lock.proof.clone())
                            };
                            match attached_proof {
                                Some(proof) => local_proof = Some(proof),
                                None => {
                                    match self.wait_for_proof(out_point, Some(Duration::ZERO)).await
                                    {
                                        Ok(proof) => local_proof = Some(proof),
                                        Err(PlatformWalletError::FinalityTimeout(_)) => {
                                            return Err(
                                            PlatformWalletError::TransactionBroadcastUnconfirmed(
                                                format!(
                                                    "asset lock {out_point} remains tracked after the \
                                                     defensive re-broadcast was rejected before dispatch; \
                                                     an earlier attempt may still be on the network: {rejected}"
                                                ),
                                            ),
                                        );
                                        }
                                        Err(other) => return Err(other),
                                    }
                                }
                            }
                        } else {
                            tracing::warn!(
                                outpoint = %out_point,
                                is_built,
                                error = %rejected,
                                probe = %probe_err,
                                "resume_asset_lock: rejected with sighted conflict; entering bounded wait"
                            );
                            undispatched = Some(rejected.to_string());
                        }
                    }
                }
            }
        }

        if !is_built {
            drop(dispatch_claim.take());
        }

        let proof = if let Some(proof) = local_proof {
            proof
        } else {
            if is_built && undispatched.is_none() {
                if let Some(cs) = self
                    .advance_asset_lock_status_if(
                        out_point,
                        |current| *current == AssetLockStatus::Built,
                        AssetLockStatus::Broadcast,
                        None,
                    )
                    .await?
                {
                    self.queue_asset_lock_changeset(cs);
                }
                drop(dispatch_claim.take());
            }

            let bounded = if input_conflict {
                conflict_capped_proof_wait(timeout)
            } else {
                timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
            };
            match self.wait_for_resumed_proof(out_point, bounded).await {
                Ok(proof) => {
                    if is_built && undispatched.is_some() {
                        if let Some(claim) = dispatch_claim.as_mut() {
                            claim.preserve_on_drop();
                        }
                    }
                    proof
                }
                Err(expiry @ PlatformWalletError::FinalityTimeout(_)) => {
                    if let Some(contested) = self.input_conflict_verdict(out_point).await {
                        return Err(contested);
                    }
                    if timeout.is_some() {
                        return Err(expiry);
                    }
                    let msg = if is_built {
                        if let Some(rejection) = undispatched {
                            format!(
                                "asset lock {out_point} remains tracked at Built after the \
                                 re-broadcast was rejected before dispatch and no \
                                 InstantSend/ChainLock proof arrived within {:?}; an earlier \
                                 attempt may still be on the network: {rejection}",
                                UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                            )
                        } else if let Some(reason) = maybe_sent_reason {
                            format!(
                                "asset lock {out_point} was re-broadcast with an unknown \
                                 outcome and no InstantSend/ChainLock proof arrived within \
                                 {:?}: {reason}",
                                UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                            )
                        } else {
                            format!(
                                "asset lock {out_point} was re-broadcast but no \
                                 InstantSend/ChainLock proof arrived within {:?}; the lock \
                                 remains tracked and resumable",
                                UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                            )
                        }
                    } else {
                        format!(
                            "asset lock {out_point} is tracked as broadcast but no \
                             InstantSend/ChainLock proof arrived within {:?}; the lock \
                             remains tracked and resumable",
                            UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                        )
                    };
                    return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(msg));
                }
                Err(e) => return Err(e),
            }
        };

        self.validate_or_upgrade_proof(proof, account_index, out_point)
            .await
    }

    async fn resume_asset_lock_with(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        transport_missed: &AtomicBool,
    ) -> Result<(AssetLockProof, DerivationPath), PlatformWalletError> {
        tracing::info!(outpoint = %out_point, ?timeout, "resume_asset_lock: entered");

        // 1. Snapshot tracked row, conflict sighting, and dispatch claim under one read guard.
        let (tx, status, existing_proof, account_index, input_conflict, mut dispatch_claim) = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let lock = info.tracked_asset_locks.get(out_point).ok_or_else(|| {
                tracing::warn!(
                    outpoint = %out_point,
                    tracked_count = info.tracked_asset_locks.len(),
                    "resume_asset_lock: asset lock not tracked"
                );
                PlatformWalletError::AssetLockNotTracked(*out_point)
            })?;
            if lock.operation_id.is_some() {
                self.require_wallet_drain_persistence()?;
            }
            let needs_send = matches!(
                lock.status,
                AssetLockStatus::Built | AssetLockStatus::Broadcast
            );
            let input_conflict = needs_send
                .then(|| first_confirmed_input_conflict(info, lock))
                .flatten();
            let dispatch_claim = needs_send.then(|| self.claim_resume_dispatch(*out_point));
            (
                lock.transaction.clone(),
                lock.status.clone(),
                lock.proof.clone(),
                lock.account_index,
                input_conflict,
                dispatch_claim,
            )
        };

        if let Some((input, spent_by, height)) = input_conflict {
            tracing::warn!(
                outpoint = %out_point,
                %input,
                %spent_by,
                ?height,
                "resume_asset_lock: confirmed input conflict sighted; bounding wait"
            );
        }

        // Probe local finality before touching transport or checking the relay input cap.
        let local_finality = match status {
            AssetLockStatus::Built | AssetLockStatus::Broadcast => self
                .wait_for_proof(out_point, Some(Duration::ZERO))
                .await
                .ok(),
            _ => None,
        };
        if status == AssetLockStatus::Built && local_finality.is_some() {
            if let Some(claim) = dispatch_claim.as_mut() {
                claim.preserve_on_drop();
            }
        }

        if local_finality.is_none()
            && matches!(status, AssetLockStatus::Built | AssetLockStatus::Broadcast)
        {
            if let Some(cap_error) = input_cap_violation(&tx, self.sdk.version(), true) {
                tracing::warn!(
                    outpoint = %out_point,
                    inputs = tx.input.len(),
                    "resume_asset_lock: asset lock exceeds input cap; refusing re-send"
                );
                return Err(cap_error);
            }
        }

        // 2. Obtain proof according to status.
        let proof = match (&status, local_finality) {
            (AssetLockStatus::Built | AssetLockStatus::Broadcast, Some(proof)) => {
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::Built, None) => {
                self.resume_unproven_lock(
                    true,
                    out_point,
                    &tx,
                    account_index,
                    input_conflict.is_some(),
                    timeout,
                    transport_missed,
                    &mut dispatch_claim,
                )
                .await?
            }
            (AssetLockStatus::Broadcast, None) => {
                self.resume_unproven_lock(
                    false,
                    out_point,
                    &tx,
                    account_index,
                    input_conflict.is_some(),
                    timeout,
                    transport_missed,
                    &mut dispatch_claim,
                )
                .await?
            }
            (AssetLockStatus::InstantSendLocked | AssetLockStatus::ChainLocked, _) => {
                let proof = existing_proof.ok_or_else(|| {
                    PlatformWalletError::AssetLockProofWait(format!(
                        "Asset lock {out_point} is marked as {status:?} but has no proof attached"
                    ))
                })?;
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::RecoveredFromChain, _) => match existing_proof {
                Some(proof) => {
                    self.validate_or_upgrade_proof(proof, account_index, out_point)
                        .await?
                }
                None => {
                    let bound = timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT));
                    let proof = match self.wait_for_resumed_proof(out_point, bound).await? {
                        AssetLockProof::Instant(_) => {
                            self.upgrade_to_chain_lock_proof(out_point, bound).await?
                        }
                        chain => chain,
                    };
                    self.validate_or_upgrade_proof(proof, account_index, out_point)
                        .await?
                }
            },
            (AssetLockStatus::Consumed | AssetLockStatus::DrainCompleted, _) => {
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
            }
        };

        // 3. Advance status (keeping `RecoveredFromChain` out of the pending window).
        let new_status = if status == AssetLockStatus::RecoveredFromChain {
            AssetLockStatus::RecoveredFromChain
        } else {
            match &proof {
                AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
            }
        };
        let cs = self
            .advance_asset_lock_status(out_point, new_status, Some(proof.clone()))
            .await?;
        self.queue_asset_lock_changeset(cs);
        drop(dispatch_claim.take());

        // 4. Re-derive credit-output path under one read guard (never re-locking).
        let path = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            self.rederive_credit_output_path(info, lock)?
        };

        Ok((proof, path))
    }

    /// Re-derive the credit-output derivation path from the funding account's
    /// address pool while the caller already holds the wallet read guard.
    fn rederive_credit_output_path(
        &self,
        info: &PlatformWalletInfo,
        lock: &TrackedAssetLock,
    ) -> Result<DerivationPath, PlatformWalletError> {
        let payload = lock
            .transaction
            .special_transaction_payload
            .as_ref()
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(
                    "Transaction has no special transaction payload".to_string(),
                )
            })?;
        let TransactionPayload::AssetLockPayloadType(asset_lock_payload) = payload else {
            return Err(PlatformWalletError::AssetLockTransaction(
                "Transaction payload is not an AssetLockPayload".to_string(),
            ));
        };
        let credit_output = asset_lock_payload.credit_outputs.first().ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(
                "AssetLockPayload has no credit outputs".to_string(),
            )
        })?;
        let address = DashAddress::from_script(&credit_output.script_pubkey, self.sdk.network)
            .map_err(|e| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Failed to derive address from credit output script: {e}"
                ))
            })?;

        let accounts = &info.core_wallet.accounts;
        let funding_account = match lock.funding_type {
            AssetLockFundingType::IdentityRegistration => accounts.identity_registration.as_ref(),
            AssetLockFundingType::IdentityTopUp => ChildIndex::new(lock.identity_index)
                .ok()
                .and_then(|idx| accounts.identity_topup.get(&idx)),
            AssetLockFundingType::IdentityTopUpNotBound => {
                accounts.identity_topup_not_bound.as_ref()
            }
            AssetLockFundingType::IdentityInvitation => accounts.identity_invitation.as_ref(),
            AssetLockFundingType::AssetLockAddressTopUp => {
                accounts.asset_lock_address_topup.as_ref()
            }
            AssetLockFundingType::AssetLockShieldedAddressTopUp => {
                accounts.asset_lock_shielded_address_topup.as_ref()
            }
        }
        .ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(format!(
                "Funding account {:?} not found for re-derivation",
                lock.funding_type
            ))
        })?;

        funding_account
            .address_derivation_path(&address)
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Address {address} not found in funding account {:?}",
                    lock.funding_type
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::Network;
    use dpp::tests::fixtures::instant_asset_lock_proof_transaction_fixture_with_inputs;
    use key_wallet::account::account_collection::AccountCollection;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::{Account, AccountType};
    use key_wallet::wallet::{ManagedWalletInfo, Wallet};
    use key_wallet_manager::WalletManager;
    use tokio::sync::{Notify, RwLock};

    use super::super::super::test_harness::{
        bip44_account_type, block_hash, chain_lock_at, chain_locked_context, chain_proof,
        dummy_tx_spending, in_block_context, instant_proof, tracked_lock, tx_record,
        AssetLockHarness, HookedCoreTxPersister, ReadinessBroadcaster,
    };
    use super::*;
    use crate::broadcast_outcome::test_sdks::cold_sdk_refusing_connections;
    use crate::manager::restore_account_address_pools;
    use crate::test_support::doubles::{mock_testnet_sdk, BroadcastOutcome, ScriptedBroadcaster};
    use crate::test_support::persisters::RecordingPersister;
    use crate::test_support::{
        cold_mock_sdk_on_network_at, funded_wallet_manager, funded_wallet_manager_with_outputs,
    };
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use crate::wallet::persister::WalletPersister;
    use crate::PaymentDelivery;

    async fn setup_lock(
        broadcaster: Arc<ScriptedBroadcaster>,
        status: AssetLockStatus,
    ) -> (AssetLockHarness<ScriptedBroadcaster>, OutPoint, Transaction) {
        let (h, _) = AssetLockHarness::funded_recording(broadcaster).await;
        let (op, tx, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::IdentityRegistration,
                0,
                status,
                None,
            )
            .await;
        (h, op, tx)
    }

    async fn insert_conflicting_spender(
        h: &AssetLockHarness<impl TransactionBroadcaster + ?Sized>,
        lock_tx: &Transaction,
        ctx: TransactionContext,
    ) -> (OutPoint, Txid) {
        let input = lock_tx.input[0].previous_output;
        let spender = dummy_tx_spending(&[input]);
        let txid = spender.txid();
        h.insert_bip44_record(tx_record(spender, bip44_account_type(0), ctx))
            .await;
        (input, txid)
    }

    #[tokio::test]
    async fn built_resume_rebroadcasts_original_and_handles_ambiguous_rejected_and_typed_errors() {
        // 1. Not-tracked & Consumed refuse without broadcasting.
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let (h, op, tx) = setup_lock(Arc::clone(&b), AssetLockStatus::Built).await;
        assert!(matches!(
            h.manager
                .resume_asset_lock(&OutPoint::null(), Some(Duration::ZERO))
                .await,
            Err(PlatformWalletError::AssetLockNotTracked(_))
        ));
        assert_eq!(b.call_count(), 0);

        // Built -> re-broadcasts exact original tx, advances to Broadcast, settles on IS record.
        h.insert_bip44_record(tx_record(
            tx.clone(),
            bip44_account_type(0),
            TransactionContext::Mempool,
        ))
        .await;
        let _ = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_millis(1)))
            .await;
        assert_eq!(b.txids(), vec![tx.txid()]);
        assert_eq!(
            h.tracked(&op).await.unwrap().status,
            AssetLockStatus::Broadcast
        );

        // Consumed returns AssetLockAlreadyConsumed without broadcasting.
        h.manager.consume_asset_lock(&op).await.unwrap();
        let before = b.call_count();
        assert!(matches!(
            h.manager
                .resume_asset_lock(&op, Some(Duration::ZERO))
                .await,
            Err(PlatformWalletError::AssetLockAlreadyConsumed(a)) if a == op
        ));
        assert_eq!(b.call_count(), before);

        // 2. Built + MaybeSent advances to Broadcast and completes if proof arrives.
        let b = Arc::new(ScriptedBroadcaster::maybe_sent("already in mempool"));
        let (h, op, tx) = setup_lock(Arc::clone(&b), AssetLockStatus::Built).await;
        let err = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_millis(1)))
            .await
            .expect_err("times out without proof");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::FinalityTimeout(a) if *a == op
        ));
        assert_eq!(
            h.tracked(&op).await.unwrap().status,
            AssetLockStatus::Broadcast
        );
        assert_eq!(b.txids(), vec![tx.txid()]);

        // 3. Built + Rejected without local proof stays Built and reports TransactionBroadcastUnconfirmed.
        let b = Arc::new(ScriptedBroadcaster::rejecting("offline"));
        let (h, op, _) = setup_lock(Arc::clone(&b), AssetLockStatus::Built).await;
        let err = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_millis(1)))
            .await
            .expect_err("rejected");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ));
        assert_eq!(h.tracked(&op).await.unwrap().status, AssetLockStatus::Built);
    }

    #[tokio::test]
    async fn topup_credit_output_path_rederives_after_restart() {
        let (h, p) =
            AssetLockHarness::funded_recording(Arc::new(ScriptedBroadcaster::accepting())).await;
        let (op, tx, original_path) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::IdentityTopUp,
                3,
                AssetLockStatus::ChainLocked,
                None,
            )
            .await;
        let cp = chain_proof(op, 55);
        h.manager
            .advance_asset_lock_status(&op, AssetLockStatus::ChainLocked, Some(cp.clone()))
            .await
            .unwrap();

        // Simulate restart: build fresh Wallet + ManagedWalletInfo from persisted registrations & pools.
        let topup_account_type = AccountType::IdentityTopUp {
            registration_index: ChildIndex::new_const(3),
        };
        let regs: Vec<_> = p
            .stored()
            .into_iter()
            .flat_map(|(_, cs)| cs.account_registrations)
            .collect();
        let pools: Vec<_> = p
            .stored()
            .into_iter()
            .flat_map(|(_, cs)| cs.account_address_pools)
            .collect();
        assert!(regs.iter().any(|r| r.account_type == topup_account_type));

        let mut accounts = AccountCollection::new();
        for r in &regs {
            let account = Account::from_xpub(
                Some(h.wallet_id),
                r.account_type,
                r.account_xpub,
                Network::Testnet,
            )
            .expect("Account::from_xpub");
            accounts.insert(account).expect("insert restored account");
        }
        let restored_wallet =
            Wallet::new_external_signable(Network::Testnet, h.wallet_id, accounts);
        let mut managed = ManagedWalletInfo::from_wallet(&restored_wallet, 0);
        let _ = restore_account_address_pools(&restored_wallet, &mut managed, pools);
        let restored_info = PlatformWalletInfo {
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            core_wallet: managed,
            generation: Arc::new(WalletGeneration::new()),
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::from([(
                op,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point: op,
                    transaction: tx,
                    account_index: 0,
                    funding_type: AssetLockFundingType::IdentityTopUp,
                    identity_index: 3,
                    amount: 1_000_000,
                    status: AssetLockStatus::ChainLocked,
                    proof: Some(cp),
                },
            )]),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        };
        let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
        let wid = wm
            .insert_wallet(restored_wallet, restored_info)
            .expect("insert restored wallet");
        assert_eq!(wid, h.wallet_id);
        let wm = Arc::new(RwLock::new(wm));
        let restarted = AssetLockManager::new(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            Arc::new(Notify::new()),
            Arc::new(ScriptedBroadcaster::rejecting("no broadcast needed")),
            WalletPersister::new(wid, Arc::new(RecordingPersister::new())),
        );
        let (_proof, rederived) = restarted
            .resume_asset_lock(&op, Some(Duration::from_secs(1)))
            .await
            .expect("re-derives after restart");
        assert_eq!(rederived, original_path);
    }

    #[tokio::test(start_paused = true)]
    async fn input_conflict_screening_seeding_provisional_verdicts_and_finality_precedence() {
        // 1. Confirmed in-block spender -> AssetLockInputContested (provisional, never terminal).
        let (h, op, tx) = setup_lock(
            Arc::new(ScriptedBroadcaster::accepting()),
            AssetLockStatus::Broadcast,
        )
        .await;
        let (input, spender_txid) =
            insert_conflicting_spender(&h, &tx, in_block_context(100, block_hash(1))).await;
        let err = h
            .manager
            .resume_asset_lock(&op, None)
            .await
            .expect_err("contested");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::AssetLockInputContested {
                out_point,
                input: actual_in,
                spent_by,
                height: Some(100),
            } if *out_point == op && *actual_in == input && *spent_by == spender_txid
        ));

        // 2. Unconfirmed mempool spender is NOT a conflict; unbounded wait terminates as unconfirmed.
        let (h, op, tx) = setup_lock(
            Arc::new(ScriptedBroadcaster::accepting()),
            AssetLockStatus::Broadcast,
        )
        .await;
        insert_conflicting_spender(&h, &tx, TransactionContext::Mempool).await;
        let err = h
            .manager
            .resume_asset_lock(&op, None)
            .await
            .expect_err("timeout");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ));

        // 3. Lock's own confirmed record is never a conflict; settled locks ignore conflicting records.
        let (h, op, tx) = setup_lock(
            Arc::new(ScriptedBroadcaster::accepting()),
            AssetLockStatus::Broadcast,
        )
        .await;
        h.insert_bip44_record(tx_record(
            tx.clone(),
            bip44_account_type(0),
            in_block_context(100, block_hash(1)),
        ))
        .await;
        h.set_chain_lock(120).await;
        assert!(h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_secs(1)))
            .await
            .is_ok());

        // 4. Seeding survives pre-resume chainlock promotion eviction and stays provisional.
        let (h, op, tx) = setup_lock(
            Arc::new(ScriptedBroadcaster::accepting()),
            AssetLockStatus::Broadcast,
        )
        .await;
        insert_conflicting_spender(&h, &tx, in_block_context(100, block_hash(1))).await;
        {
            let mut wm = h.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&h.wallet_id).unwrap();
            seed_observed_input_conflicts(info);
            info.apply_chain_lock(chain_lock_at(120));
        }
        let err = h
            .manager
            .resume_asset_lock(&op, None)
            .await
            .expect_err("remembered conflict");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::AssetLockInputContested { .. }
        ));

        // 5. Standing conflict never blocks an arrived proof (even after rejected Built re-broadcast).
        let (h, op, tx) = setup_lock(
            Arc::new(ScriptedBroadcaster::rejecting("no peers")),
            AssetLockStatus::Built,
        )
        .await;
        insert_conflicting_spender(&h, &tx, in_block_context(100, block_hash(1))).await;
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            TransactionContext::InstantSend(InstantLock::default()),
        ))
        .await;
        let (proof, _) = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_secs(1)))
            .await
            .expect("local proof beats conflict");
        assert!(matches!(proof, AssetLockProof::Instant(_)));

        // 6. Finality landing mid-verdict (via persister lookup hook) suppresses contested verdict.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let wm_hook = Arc::clone(&wm);
        let tx_slot = Arc::new(std::sync::Mutex::new(None::<Transaction>));
        let tx_slot_p = Arc::clone(&tx_slot);
        let injected = Arc::new(AtomicBool::new(false));
        let inj_p = Arc::clone(&injected);
        let hooked = HookedCoreTxPersister::new(RecordingPersister::new(), move |idx, _| {
            // Lookup 0: initial local probe; Lookup 1: wait_for_resumed_proof; Lookup 2: input_conflict_verdict probe.
            if idx == 2 && !inj_p.swap(true, Ordering::SeqCst) {
                if let Some(t) = lock_unpoisoned(&tx_slot_p).clone() {
                    let mut g = wm_hook.try_write().expect("unlocked during persister call");
                    g.get_wallet_info_mut(&wid)
                        .unwrap()
                        .core_wallet
                        .accounts
                        .standard_bip44_accounts
                        .get_mut(&ChildIndex::ZERO)
                        .unwrap()
                        .transactions_mut()
                        .insert(
                            t.txid(),
                            tx_record(
                                t,
                                bip44_account_type(0),
                                TransactionContext::InstantSend(InstantLock::default()),
                            ),
                        );
                }
            }
            Ok(None)
        });
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::accepting()),
            hooked,
        );
        let (op, tx, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockStatus::Broadcast,
                None,
            )
            .await;
        *lock_unpoisoned(&tx_slot) = Some(tx.clone());
        insert_conflicting_spender(&h, &tx, in_block_context(100, block_hash(1))).await;
        let err = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_secs(1)))
            .await
            .expect_err("suppressed conflict falls back to FinalityTimeout");
        assert!(injected.load(Ordering::SeqCst));
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::FinalityTimeout(_)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn catch_up_asset_lock_respects_network_protocol_version_and_skips_shielded() {
        for (funding_type, network, expect_sent) in [
            (AssetLockFundingType::AssetLockAddressTopUp, 15, true),
            (AssetLockFundingType::AssetLockAddressTopUp, 16, false),
            (
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                15,
                false,
            ),
            (AssetLockFundingType::IdentityRegistration, 16, true),
        ] {
            let (wm, wid, _, signer) =
                funded_wallet_manager(StandardAccountType::BIP44Account).await;
            let b = Arc::new(ScriptedBroadcaster::accepting());
            let h = AssetLockHarness::over(
                Arc::new(cold_mock_sdk_on_network_at(network)),
                wm,
                wid,
                signer,
                Arc::clone(&b),
                Arc::new(RecordingPersister::new()),
            );
            let (op, _, _) = h
                .build_and_track(1_000_000, funding_type, 0, AssetLockStatus::Built, None)
                .await;
            let res = h
                .manager
                .catch_up_asset_lock(&op, Some(Duration::from_millis(1)))
                .await;
            if expect_sent {
                assert_eq!(b.call_count(), 1, "{funding_type:?} at v{network}");
            } else {
                assert!(
                    matches!(res, Ok(None)),
                    "{funding_type:?} at v{network}: {res:?}"
                );
                assert_eq!(b.call_count(), 0);
            }
        }

        // Unreachable network leaves address-crediting lock unsent.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let (sdk, _port) = cold_sdk_refusing_connections();
        let h = AssetLockHarness::over(
            Arc::new(sdk),
            wm,
            wid,
            signer,
            Arc::clone(&b),
            Arc::new(RecordingPersister::new()),
        );
        let (op, _, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                AssetLockStatus::Built,
                None,
            )
            .await;
        assert!(h
            .manager
            .catch_up_asset_lock(&op, Some(Duration::from_millis(1)))
            .await
            .unwrap()
            .is_none());
        assert_eq!(b.call_count(), 0);

        // Already-final lock completes on catch-up without broadcasting or querying network.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let (sdk, _port) = cold_sdk_refusing_connections();
        let h = AssetLockHarness::over(
            Arc::new(sdk),
            wm,
            wid,
            signer,
            Arc::clone(&b),
            Arc::new(RecordingPersister::new()),
        );
        let (op, tx, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::AssetLockAddressTopUp,
                0,
                AssetLockStatus::Built,
                None,
            )
            .await;
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            chain_locked_context(90, block_hash(2)),
        ))
        .await;
        let resumed = h
            .manager
            .catch_up_asset_lock(&op, Some(Duration::from_secs(1)))
            .await
            .unwrap();
        assert!(resumed.is_some());
        assert_eq!(b.call_count(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn transport_readiness_wait_deferral_bounds_and_offline_shortcuts() {
        // 1. Missed transport wait defers a retry that runs once transport becomes ready.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let rb = ReadinessBroadcaster::new(
            ScriptedBroadcaster::with_sequence([
                BroadcastOutcome::Rejected("not connected".into()),
                BroadcastOutcome::Ok,
            ]),
            false,
        );
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::clone(&rb),
            Arc::new(RecordingPersister::new()),
        );
        let (op, tx, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockStatus::Built,
                None,
            )
            .await;
        let err = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_secs(20)))
            .await
            .expect_err("initial offline attempt fails");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ));
        assert_eq!(rb.last_wait_budget(), Some(BROADCAST_TRANSPORT_READY_WAIT));
        assert_eq!(rb.inner.call_count(), 1);

        // Make proof available and bring transport up -> deferred retry completes lock.
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            TransactionContext::InstantSend(InstantLock::default()),
        ))
        .await;
        rb.mark_ready();
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            h.tracked(&op).await.unwrap().status,
            AssetLockStatus::InstantSendLocked
        );
        assert!(DEFERRED_RESUME_TRANSPORT_WAIT > BROADCAST_TRANSPORT_READY_WAIT);

        // 2. Already-final row completes without waiting for transport; settled row never waits.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let rb = ReadinessBroadcaster::new(ScriptedBroadcaster::rejecting("offline"), false);
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::clone(&rb),
            Arc::new(RecordingPersister::new()),
        );
        let (op, tx, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockStatus::Broadcast,
                None,
            )
            .await;
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            TransactionContext::InstantSend(InstantLock::default()),
        ))
        .await;
        h.manager
            .resume_asset_lock(&op, None)
            .await
            .expect("offline local finality");
        assert_eq!(rb.wait_calls(), 0);
        assert_eq!(rb.inner.call_count(), 0);

        // 3. Offline Broadcast resume with standing conflict returns AssetLockInputContested immediately.
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let rb = ReadinessBroadcaster::new(ScriptedBroadcaster::rejecting("offline"), false);
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::clone(&rb),
            Arc::new(RecordingPersister::new()),
        );
        let (op, tx, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockStatus::Broadcast,
                None,
            )
            .await;
        insert_conflicting_spender(&h, &tx, in_block_context(100, block_hash(1))).await;
        let err = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_secs(30)))
            .await
            .expect_err("offline conflicted");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::AssetLockInputContested { .. }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn unbounded_and_bounded_resume_termination_and_tombstone_absorption() {
        // 1. Unbounded resume of Broadcast & proofless RecoveredFromChain terminate.
        let (h, op, _) = setup_lock(
            Arc::new(ScriptedBroadcaster::accepting()),
            AssetLockStatus::Broadcast,
        )
        .await;
        let err = h
            .manager
            .resume_asset_lock(&op, None)
            .await
            .expect_err("bounded");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        ));
        let err_bounded = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_secs(5)))
            .await
            .expect_err("caller bound");
        assert!(matches!(
            err_bounded.dispatched_source(),
            PlatformWalletError::FinalityTimeout(_)
        ));

        let (h, op, _) = setup_lock(
            Arc::new(ScriptedBroadcaster::accepting()),
            AssetLockStatus::RecoveredFromChain,
        )
        .await;
        let err = h
            .manager
            .resume_asset_lock(&op, None)
            .await
            .expect_err("terminates");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::FinalityTimeout(_)
        ));

        // 2. Consumed tombstone absorbs every later status advance; conditional advance skips moved rows.
        let (h, op, _) = setup_lock(
            Arc::new(ScriptedBroadcaster::accepting()),
            AssetLockStatus::Broadcast,
        )
        .await;
        assert!(h
            .manager
            .advance_asset_lock_status_if(
                &op,
                |s| *s == AssetLockStatus::Built,
                AssetLockStatus::ChainLocked,
                None,
            )
            .await
            .unwrap()
            .is_none());
        h.manager.consume_asset_lock(&op).await.unwrap();
        assert!(matches!(
            h.manager
                .advance_asset_lock_status(&op, AssetLockStatus::ChainLocked, None)
                .await,
            Err(PlatformWalletError::AssetLockAlreadyConsumed(a)) if a == op
        ));
    }

    #[tokio::test]
    async fn resume_enforces_input_cap_on_unproven_rows_but_completes_local_proof() {
        for status in [AssetLockStatus::Built, AssetLockStatus::Broadcast] {
            let b = Arc::new(ScriptedBroadcaster::accepting());
            let (h, _) = AssetLockHarness::funded_recording(Arc::clone(&b)).await;
            let over_tx = instant_asset_lock_proof_transaction_fixture_with_inputs(None, None, 101);
            let op = OutPoint::new(over_tx.txid(), 0);
            h.insert_tracked(tracked_lock(
                op,
                over_tx,
                AssetLockFundingType::IdentityRegistration,
                status.clone(),
                None,
            ))
            .await;

            let err = h
                .manager
                .resume_asset_lock(&op, Some(Duration::from_secs(1)))
                .await
                .expect_err("101 inputs refused");
            assert!(matches!(
                err,
                PlatformWalletError::AssetLockTooManyInputs {
                    count: 101,
                    max: 100,
                    resumed: true,
                }
            ));
            assert_eq!(err.payment_delivery(), PaymentDelivery::MaybeSent);
            assert_eq!(b.call_count(), 0);
            assert_eq!(h.tracked(&op).await.unwrap().status, status);
        }

        // 100-input row still re-broadcasts; locally proven 101-input row completes from local proof.
        let (wm, wid, _, signer) = funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &vec![1_000_000; 100],
        )
        .await;
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let h = AssetLockHarness::over(
            Arc::new(mock_testnet_sdk()),
            wm,
            wid,
            signer,
            Arc::clone(&b),
            Arc::new(RecordingPersister::new()),
        );
        let (op, _, _) = h
            .build_and_track(
                98_000_000,
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockStatus::Built,
                None,
            )
            .await;
        let _ = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_millis(1)))
            .await;
        assert_eq!(b.call_count(), 1);

        // Locally final 101-input row completes without broadcasting.
        let b = Arc::new(ScriptedBroadcaster::accepting());
        let (h, _op, tx) = setup_lock(Arc::clone(&b), AssetLockStatus::Built).await;
        let mut big = tx.clone();
        while big.input.len() < 101 {
            big.input.push(tx.input[0].clone());
        }
        let big_op = OutPoint::new(big.txid(), 0);
        h.insert_tracked(tracked_lock(
            big_op,
            big.clone(),
            AssetLockFundingType::IdentityRegistration,
            AssetLockStatus::Built,
            None,
        ))
        .await;
        h.insert_bip44_record(tx_record(
            big.clone(),
            bip44_account_type(0),
            TransactionContext::InstantSend(InstantLock::default()),
        ))
        .await;
        let (proof, _) = h
            .manager
            .resume_asset_lock(&big_op, Some(Duration::from_secs(1)))
            .await
            .expect("local proof bypasses relay input cap");
        assert_eq!(proof, instant_proof(big, 0));
        assert_eq!(b.call_count(), 0);
    }
}
