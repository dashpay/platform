//! Crash recovery and resume for asset locks.

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::WalletResult;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dashcore::Address as DashAddress;
use dashcore::{OutPoint, Txid};
use dpp::prelude::CoreBlockHeight;
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::changeset::changeset::AssetLockChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::PlatformWalletInfo;

use super::super::input_cap_violation;
use super::super::manager::AssetLockManager;
use super::super::orchestration::UNCONFIRMED_BROADCAST_PROOF_TIMEOUT;
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Blocking version of [`recover_asset_lock`](Self::recover_asset_lock).
    ///
    /// Uses `tokio::sync::RwLock::blocking_write` / `blocking_read` — must NOT
    /// be called from within a tokio async context.
    #[allow(clippy::too_many_arguments)]
    pub fn recover_asset_lock_blocking(
        &self,
        tx: dashcore::Transaction,
        amount: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        out_point: OutPoint,
        proof: Option<dpp::prelude::AssetLockProof>,
    ) {
        let in_memory_record = {
            let mut wm = self.core.wallet_manager.blocking_write();
            let Some(info) = self.core.registered_info_mut(&mut wm) else {
                return;
            };
            if info.tracked_asset_locks.contains_key(&out_point) {
                return;
            }
            // Only fetch the in-memory record when we actually need
            // it (no proof was provided). Otherwise the proof we
            // already have determines the status without a lookup.
            if proof.is_none() {
                super::proof::funding_tx_record(
                    &info.core_wallet.accounts,
                    account_index,
                    &out_point.txid,
                )
            } else {
                None
            }
        };

        let (status, proof) = match proof {
            Some(ref p) => {
                let status = match p {
                    dpp::prelude::AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                    dpp::prelude::AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
                };
                (status, proof)
            }
            None => self.resolve_status_with_in_memory(in_memory_record, account_index, &out_point),
        };

        let cs = {
            let mut wm = self.core.wallet_manager.blocking_write();
            let Some(info) = self.core.registered_info_mut(&mut wm) else {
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
        in_memory: Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
        account_index: u32,
        out_point: &OutPoint,
    ) -> (AssetLockStatus, Option<dpp::prelude::AssetLockProof>) {
        use super::proof::record_or_persister;

        let record = match record_or_persister(in_memory, &self.persister, &out_point.txid) {
            Ok(opt) => opt,
            Err(e) => {
                tracing::error!(
                    txid = %out_point.txid,
                    account_index,
                    error = %e,
                    "Persister fallback failed during asset-lock status \
                     recovery; classifying as Broadcast (resume will \
                     re-derive the proof via SPV)"
                );
                None
            }
        };

        match record {
            Some(record) => match &record.context {
                TransactionContext::InChainLockedBlock(_) => {
                    if let Some(height) = record.height() {
                        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
                        let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
                            core_chain_locked_height: height,
                            out_point: *out_point,
                        });
                        (AssetLockStatus::ChainLocked, Some(proof))
                    } else {
                        (AssetLockStatus::ChainLocked, None)
                    }
                }
                TransactionContext::InstantSend(_) => (AssetLockStatus::InstantSendLocked, None),
                _ => (AssetLockStatus::Broadcast, None),
            },
            None => (AssetLockStatus::Broadcast, None),
        }
    }
}

const BROADCAST_TRANSPORT_READY_WAIT: Duration = Duration::from_secs(15);

const DEFERRED_RESUME_TRANSPORT_WAIT: Duration = Duration::from_secs(10 * 60);

/// RAII membership in the manager's deferred-resume set: dropped on every
/// exit of the retry task — completion, expiry, or the runtime tearing the
/// task down — so an outpoint can be deferred again afterwards.
struct DeferredResumeMembership {
    deferred: Arc<Mutex<BTreeSet<OutPoint>>>,
    out_point: OutPoint,
}

impl Drop for DeferredResumeMembership {
    fn drop(&mut self) {
        self.deferred
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.out_point);
    }
}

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

    if let Some(hit) = history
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
        let (input, spender, height) = hit;
        if let (Some(h), Ok(mut cache)) = (height, info.observed_input_conflicts.lock()) {
            cache.insert(
                input,
                crate::wallet::platform_wallet::ObservedInputConflict { spender, height: h },
            );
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
        // Same invariant as the live scan's `record.txid != lock_txid`:
        // a lock's own spend of its input is not a conflict with itself,
        // full stop. Two tracked locks sharing an input can cross-remember
        // each other, and after the winner's record is promotion-evicted a
        // resume of the WINNER must not read the memory as evidence
        // against it.
        if observed.spender == lock_txid {
            continue;
        }
        if let Some(record) = history
            .iter()
            .find(|record| record.txid == observed.spender)
        {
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
            let Some(record) = history.iter().find(|record| {
                record.txid != lock_txid
                    && record.is_confirmed()
                    && record
                        .transaction
                        .input
                        .iter()
                        .any(|i| i.previous_output == input)
            }) else {
                continue;
            };
            let Some(height) = record.height() else {
                continue;
            };
            cache.insert(
                input,
                crate::wallet::platform_wallet::ObservedInputConflict {
                    spender: record.txid,
                    height,
                },
            );
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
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
        if !self.core.broadcaster.wait_until_ready(budget).await {
            missed.store(true, Ordering::Relaxed);
            tracing::warn!(
                outpoint = %out_point,
                ?budget,
                "resume_asset_lock: broadcast transport still not ready; \
                 attempting the broadcast anyway"
            );
        }
        let waited = started.elapsed();
        tracing::debug!(
            outpoint = %out_point,
            ?waited,
            "resume_asset_lock: broadcast transport wait finished"
        );
        timeout.map(|t| t.saturating_sub(waited))
    }

    pub(crate) async fn status_needing_a_send(
        &self,
        out_point: &OutPoint,
    ) -> Option<AssetLockStatus> {
        let wm = self.core.wallet_manager.read().await;
        self.core
            .registered_info(&wm)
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
                "resume_asset_lock: transport not ready and no runtime to \
                 defer the retry onto; leaving the lock for the next catch-up"
            );
            return;
        };
        {
            let mut deferred = self
                .operations
                .deferred_resumes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !deferred.insert(out_point) {
                tracing::debug!(
                    outpoint = %out_point,
                    "resume_asset_lock: a readiness-deferred retry is already \
                     waiting for this lock"
                );
                return;
            }
        }
        tracing::info!(
            outpoint = %out_point,
            ceiling = ?DEFERRED_RESUME_TRANSPORT_WAIT,
            "resume_asset_lock: transport not ready within the bounded wait; \
             deferring a retry until it comes up"
        );
        let manager = self.shared_handle();
        runtime.spawn(async move {
            let _membership = DeferredResumeMembership {
                deferred: Arc::clone(&manager.operations.deferred_resumes),
                out_point,
            };
            if !manager
                .core
                .broadcaster
                .wait_until_ready(DEFERRED_RESUME_TRANSPORT_WAIT)
                .await
            {
                tracing::warn!(
                    outpoint = %out_point,
                    ceiling = ?DEFERRED_RESUME_TRANSPORT_WAIT,
                    "deferred resume: transport never came up; leaving the \
                     lock tracked for the next catch-up"
                );
                return;
            }
            let current = manager.status_needing_a_send(&out_point).await;
            if current.as_ref() != Some(&deferred_from) {
                tracing::info!(
                    outpoint = %out_point,
                    ?deferred_from,
                    ?current,
                    "deferred resume: the row moved on since the deferral; \
                     standing down"
                );
                return;
            }
            match manager.resume_asset_lock_attempt(&out_point, timeout).await {
                Ok(_) => tracing::info!(
                    outpoint = %out_point,
                    "deferred resume: completed once the transport came up"
                ),
                Err(error) => tracing::warn!(
                    outpoint = %out_point,
                    %error,
                    "deferred resume: the retry did not settle the lock; it \
                     stays tracked and resumable"
                ),
            }
        });
    }

    async fn input_conflict_verdict(&self, out_point: &OutPoint) -> Option<PlatformWalletError> {
        if self
            .wait_for_proof(out_point, Some(Duration::ZERO))
            .await
            .is_ok()
        {
            tracing::info!(
                outpoint = %out_point,
                "resume_asset_lock: local finality is present before the input \
                 conflict verdict — the conflict is not the explanation and no \
                 contested verdict is reported"
            );
            return None;
        }

        let wm = self.core.wallet_manager.read().await;
        let info = self.core.registered_info(&wm)?;
        let lock = info.tracked_asset_locks.get(out_point)?;
        {
            use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
            let wallet_chain_lock_height = info
                .core_wallet
                .metadata
                .last_applied_chain_lock
                .as_ref()
                .map(|chain_lock| chain_lock.block_height);
            let networks_match = info.network() == self.core.sdk.network;
            let record_is_final = super::proof::funding_tx_record(
                &info.core_wallet.accounts,
                lock.account_index,
                &out_point.txid,
            )
            .is_some_and(|record| {
                super::proof::record_holds_local_finality(
                    &record,
                    wallet_chain_lock_height,
                    networks_match,
                )
            });
            if record_is_final
                || super::proof::funding_tx_is_finalized(
                    &info.core_wallet.accounts,
                    lock.account_index,
                    &out_point.txid,
                )
            {
                tracing::info!(
                    outpoint = %out_point,
                    "resume_asset_lock: the funding transaction reached finality \
                     while the input conflict verdict was being read — the \
                     conflict is not the explanation and no contested verdict \
                     is reported"
                );
                return None;
            }
        }
        if lock.proof.is_some()
            || !matches!(
                lock.status,
                AssetLockStatus::Built | AssetLockStatus::Broadcast
            )
        {
            tracing::info!(
                outpoint = %out_point,
                status = ?lock.status,
                has_proof = lock.proof.is_some(),
                "resume_asset_lock: the tracked lock was settled before the input \
                 conflict verdict — no contested verdict is reported"
            );
            return None;
        }
        let (input, spent_by, height) = first_confirmed_input_conflict(info, lock)?;
        tracing::warn!(
            outpoint = %out_point,
            %input,
            %spent_by,
            ?height,
            "resume_asset_lock: the input conflict is still standing on the \
             verdict's fresh read; reporting it as the provisional verdict"
        );
        Some(PlatformWalletError::AssetLockInputContested {
            out_point: *out_point,
            input,
            spent_by,
            height,
        })
    }

    /// Resume a tracked asset lock from whatever stage it's at.
    ///
    /// Looks up the tracked lock by `txid`, then:
    ///
    /// - **`Built`**: re-broadcasts the transaction, advances an attempt that
    ///   was not definitely rejected before dispatch to `Broadcast`, and waits
    ///   for a proof.
    /// - **`Broadcast`**: defensively re-broadcasts and waits for a proof.
    /// - **`InstantSendLocked` / `ChainLocked`**: uses the existing proof
    ///   (upgrading a stale IS-lock to a ChainLock proof if necessary).
    ///
    /// After obtaining the proof, advances the tracked lock status and re-derives the one-time
    /// credit-output derivation path from the wallet's funding-account address pool.
    ///
    /// Returns `(proof, derivation_path)` ready for use in identity registration or top-up via the
    /// `_with_signer` SDK methods. The caller passes `derivation_path` to the same signer used for
    /// the build phase when the credit output is later consumed on Platform.
    ///
    /// Before either broadcasting arm touches the transport, the local record is probed once under
    /// a zero bound: a row that already holds finality — the ordinary state after a send whose
    /// proof arrived with no waiter active — completes offline, sending nothing and waiting for
    /// nothing. Only a row that still needs a send gives the broadcaster's transport a bounded
    /// chance to come up (see [`await_broadcast_ready`](Self::await_broadcast_ready)), so a resume
    /// driven by the app-launch catch-up doesn't spend its one send on an SPV client that has not
    /// started yet. `InstantSendLocked` / `ChainLocked` / `RecoveredFromChain` broadcast nothing at
    /// all and never wait for the transport.
    ///
    /// `timeout` is `Option<Duration>` and is only consulted when the lock still needs a proof:
    /// `Built` / `Broadcast` rows that the local probe did not settle, and the defensive fallback
    /// for a `RecoveredFromChain` row whose persisted proof was lost. Everywhere else — including a
    /// `RecoveredFromChain` row that still carries its proof, which is what reconstruction assigns
    /// that status with — the proof already exists and no wait happens, so the value is moot.
    ///
    /// `None` does not request an unbounded wait — it declines to name a bound, and every
    /// proof-waiting path then substitutes [`UNCONFIRMED_BROADCAST_PROOF_TIMEOUT`]. No evidence a
    /// resume can gather rules out a wait that can never end: even a re-broadcast the broadcaster
    /// positively accepted only establishes that the transaction reached the network, and a sibling
    /// spending the same outpoint may confirm the instant afterwards, at which point no proof for
    /// this transaction can ever arrive. The wait itself cannot see that happen — it wakes on lock
    /// events and re-reads the tracked funding transaction only — so an unbounded one is a `Notify`
    /// loop with no terminating event, which under the FFI's `runtime().block_on(...)` pins a host
    /// thread permanently rather than merely delaying an answer. Expiry leaves the tracked row
    /// untouched, so the next resume picks up a proof that arrives later straight from the record;
    /// on the `Built` and `Broadcast` arms it is reported as
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`].
    ///
    /// A `Built` / `Broadcast` lock is screened by
    /// [`first_confirmed_input_conflict`], and a hit never refuses the send
    /// attempt. When the transport was ready, it caps the proof wait at the
    /// policy's own bound — a caller's longer budget only delays a verdict a
    /// lock no peer will relay cannot escape — and the verdict is re-read
    /// afterwards by [`Self::input_conflict_verdict`]. In the `Broadcast` arm,
    /// when readiness was missed and the send was rejected before dispatch,
    /// no live transport can deliver a new proof, so a freshly re-checked
    /// conflict returns immediately and the readiness-deferred retry owns the
    /// next proof wait. The conflict verdict is coherent as of the snapshot
    /// read by [`Self::input_conflict_verdict`]: a recoverable proof settles
    /// the lock, while finality evidence without a recoverable proof can only
    /// suppress the contested verdict and returns
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`]. Any contested
    /// verdict is provisional as of that refreshed snapshot; a proof arriving
    /// afterwards is reported by the next resume. Blocking the send attempt
    /// outright is what this evidence does NOT support:
    /// the screen also reads records the load path rebuilt from persisted
    /// rows, which no event can demote once their block has been
    /// reorganized out behind an offline wallet, so a pre-emptive refusal
    /// would return the same verdict on every launch for a lock that is
    /// free to confirm. Proving the spender's block is on the finalized
    /// branch would take an ancestry predicate the wallet does not have —
    /// chainlock contexts and applied chainlock heights are promotion
    /// artifacts, not ancestry proofs — so the terminal
    /// [`PlatformWalletError::AssetLockInputConflict`] is never
    /// constructed here. A conflict that persists across sessions is in
    /// practice permanent, but acting on that (discarding the tracked
    /// lock) is host and user policy; the SDK does not license it
    /// unilaterally on this evidence. The screen is one-sided — read its
    /// docs before treating a clean pass as evidence the lock is alive.
    ///
    /// A `Built` / `Broadcast` resume whose bounded transport wait expires still makes its one
    /// attempt and reports what it drew — but if the row still needs a send afterwards, a retry is
    /// deferred until the transport comes up, off this thread. See
    /// [`resume_when_transport_ready`](Self::resume_when_transport_ready).
    ///
    /// Whatever ends a resume, an error that leaves the lock tracked and
    /// unconsumed names it ([`PaymentDelivery::LockHeld`](crate::PaymentDelivery::LockHeld)
    /// through [`PlatformWalletError::PaymentAlreadyDispatched`]), keeping the
    /// failed step's diagnostic: the variants named above are then its
    /// [`dispatched_source`](PlatformWalletError::dispatched_source). An entry
    /// refusal (the lock not tracked, already consumed) keeps its own class.
    pub async fn resume_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath)> {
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

    /// The catch-up of a tracked lock that the host runs, unasked by the user, for every row
    /// still `Built` or `Broadcast` when a wallet loads (and again on foreground or
    /// reconnect): [`Self::resume_asset_lock`], except where that resume would broadcast the
    /// lock's Core transaction for a payment Platform may refuse at the protocol version the
    /// network runs ([`Self::refuse_uncreditable_catch_up_send`]).
    pub async fn catch_up_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> WalletResult<Option<(dpp::prelude::AssetLockProof, DerivationPath)>> {
        if let Err(refusal) = self.refuse_uncreditable_catch_up_send(out_point).await {
            tracing::warn!(
                outpoint = %out_point,
                %refusal,
                "catch_up_asset_lock: resuming the lock would broadcast its Core transaction, \
                 and the network's protocol version, asked afresh, does not show that Platform \
                 takes what its payment can credit; not sending it, and leaving the row as it \
                 is for the next catch-up or an explicit resume"
            );
            return Ok(None);
        }
        self.resume_asset_lock(out_point, timeout).await.map(Some)
    }

    async fn resume_asset_lock_attempt(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath)> {
        self.resume_asset_lock_with(out_point, timeout, &AtomicBool::new(false))
            .await
    }

    async fn resume_asset_lock_with(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        transport_missed: &AtomicBool,
    ) -> WalletResult<(dpp::prelude::AssetLockProof, DerivationPath)> {
        tracing::info!(outpoint = %out_point, ?timeout, "resume_asset_lock: entered");

        let (tx, status, existing_proof, account_index, input_conflict, mut dispatch_claim) = {
            let info = self.core.read_info().await?;
            let tracked_count = info.tracked_asset_locks.len();
            let lock = info.tracked_asset_locks.get(out_point).ok_or_else(|| {
                tracing::warn!(
                    outpoint = %out_point,
                    tracked_count,
                    "resume_asset_lock: asset lock not in tracked_asset_locks map"
                );
                PlatformWalletError::AssetLockNotTracked(*out_point)
            })?;
            tracing::info!(
                outpoint = %out_point,
                status = ?lock.status,
                has_proof = lock.proof.is_some(),
                account_index = lock.account_index,
                "resume_asset_lock: lock looked up"
            );
            // A drain's lock is settled under the drain persistence contract
            // whichever path resumes it (same-UUID resume, the generic
            // exact-outpoint resume behind "Finish now", a readiness-deferred
            // retry), so the admission policy applies here, before any
            // dispatch or lifecycle write. Untagged legacy locks are unaffected.
            if lock.operation_id.is_some() {
                self.require_wallet_drain_persistence()?;
            }
            let input_conflict = match lock.status {
                AssetLockStatus::Built | AssetLockStatus::Broadcast => {
                    first_confirmed_input_conflict(&info, lock)
                }
                AssetLockStatus::InstantSendLocked
                | AssetLockStatus::ChainLocked
                | AssetLockStatus::RecoveredFromChain
                | AssetLockStatus::Consumed
                | AssetLockStatus::DrainCompleted => None,
            };
            let dispatch_claim = matches!(
                lock.status,
                AssetLockStatus::Built | AssetLockStatus::Broadcast
            )
            .then(|| self.claim_resume_dispatch(*out_point));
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
                "resume_asset_lock: asset lock double-spends an outpoint a \
                 confirmed transaction of this wallet already consumed; \
                 resuming under a bounded wait rather than refusing, since \
                 the sighting may be restored evidence no live event can \
                 retract"
            );
        }

        let local_finality = match status {
            AssetLockStatus::Built | AssetLockStatus::Broadcast => self
                .wait_for_proof(out_point, Some(Duration::ZERO))
                .await
                .ok(),
            AssetLockStatus::InstantSendLocked
            | AssetLockStatus::ChainLocked
            | AssetLockStatus::RecoveredFromChain
            | AssetLockStatus::Consumed
            | AssetLockStatus::DrainCompleted => None,
        };
        if status == AssetLockStatus::Built && local_finality.is_some() {
            dispatch_claim
                .as_mut()
                .expect("Built resumes hold a cleanup-exclusion claim")
                .preserve_on_drop();
        }

        if local_finality.is_none() {
            if let Some(cap_error) = match status {
                AssetLockStatus::Built | AssetLockStatus::Broadcast => {
                    input_cap_violation(&tx, self.core.sdk.version(), true)
                }
                AssetLockStatus::InstantSendLocked
                | AssetLockStatus::ChainLocked
                | AssetLockStatus::RecoveredFromChain
                | AssetLockStatus::Consumed
                | AssetLockStatus::DrainCompleted => None,
            } {
                tracing::warn!(
                    outpoint = %out_point,
                    inputs = tx.input.len(),
                    "resume_asset_lock: the asset lock is over the input cap and no \
                     peer will relay it — not sending it, and leaving the row as it is"
                );
                return Err(cap_error);
            }
        }

        let proof = match (&status, local_finality) {
            (AssetLockStatus::Built | AssetLockStatus::Broadcast, Some(proof)) => {
                tracing::info!(
                    outpoint = %out_point,
                    status = ?status,
                    "resume_asset_lock: the local record already holds finality — \
                     completing the resume without waiting for the broadcast \
                     transport or sending anything"
                );
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::Built, None) => {
                let timeout = self
                    .await_broadcast_ready(out_point, timeout, transport_missed)
                    .await;

                // No verdict this broadcaster can return ends the resume by
                // itself. `MaybeSent` means the outcome is unknown — and for
                // a lock stuck at `Built` that is the expected answer when
                // the app died between a successful broadcast and this
                // status advance: the tx is in a mempool (or mined) and
                // every re-broadcast reports the same ambiguity. Failing on
                // it left the lock at `Built` forever, so each recovery pass
                // repeated the same broadcast and the same abort, and the
                // top-up never completed. Advancing to `Broadcast` and
                // waiting matches what the `Broadcast` arm below already
                // does with the identical signal.
                //
                // `MaybeSent` is however ALSO what the broadcaster reports
                // for a genuinely rejected transaction: `DapiBroadcaster`
                // classifies every failure that way by construction, and the
                // SPV broadcaster only reaches `Rejected` on `NotConnected`.
                // So the advance above cannot be read as evidence the tx is
                // live, and the expiry of the bounded wait that follows it is
                // translated back into the same `TransactionBroadcastUnconfirmed`
                // an immediate failure reports.
                //
                // A DEFINITE `Rejected` is scoped to the attempt that
                // produced it, exactly as on the `Broadcast` arm below: with
                // the production `SpvBroadcaster` it is reachable only from
                // an unstarted client and dash-spv's zero-connected-peers
                // check, so it means "*this* send never left the device". It
                // is not a statement about the row. A lock sits at `Built`
                // after a SUCCESSFUL broadcast too — the app killed between
                // the send and the status advance is the very case this arm
                // exists for — so the original may be in a mempool or already
                // mined, and the record may already carry its proof. The
                // rejection is therefore handled here rather than returned:
                // probe the local record once without waiting, and where a
                // conflict was sighted go on to the bounded wait, which is
                // the only path that can produce the sighting's verdict.
                //
                // What must NOT happen is the raw conversion. `Rejected`
                // becomes `TransactionBroadcast`, the FFI's definite-
                // rejection code 26, whose contract is that Core rejected the
                // transaction, the inputs' reservation was released, and a
                // rebuild is safe. Only the initial build path performs that
                // untrack-and-release; the resume keeps both the row and its
                // reservation, so a host honouring code 26 here would rebuild
                // from other UTXOs and create a SECOND asset lock beside a
                // possibly-live one. The non-terminal
                // `TransactionBroadcastUnconfirmed` is the contract that
                // matches what this arm actually knows: outcome unknown,
                // inputs still reserved, do not retry.
                let mut local_proof = None;
                let mut maybe_sent_reason = None;
                let mut undispatched = None;
                let generation = self.core.checked_payment_guard().await?;
                dispatch_claim
                    .as_mut()
                    .expect("Built resumes hold a cleanup-exclusion claim")
                    .preserve_on_drop();
                let delivery = self.core.broadcaster.broadcast(&tx).await;
                drop(generation);
                match delivery {
                    Ok(_) => {}
                    Err(BroadcastError::MaybeSent { reason }) => {
                        tracing::warn!(
                            outpoint = %out_point,
                            reason = %reason,
                            "resume_asset_lock: re-broadcast of a Built lock returned an \
                             unknown outcome (the network may already hold this tx, or may \
                             have rejected it — the broadcaster cannot tell); advancing to \
                             Broadcast and waiting for proof under a bounded timeout"
                        );
                        maybe_sent_reason = Some(reason);
                    }
                    Err(rejected @ BroadcastError::Rejected { .. }) => {
                        dispatch_claim
                            .as_mut()
                            .expect("Built resumes hold a cleanup-exclusion claim")
                            .release_on_drop();
                        match self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
                            Ok(proof) => {
                                dispatch_claim
                                    .as_mut()
                                    .expect("Built resumes hold a cleanup-exclusion claim")
                                    .preserve_on_drop();
                                tracing::info!(
                                    outpoint = %out_point,
                                    error = %rejected,
                                    "resume_asset_lock: re-broadcast of a Built lock was \
                                     rejected before dispatch, but the local record already \
                                     holds finality — completing the resume from the local \
                                     proof"
                                );
                                local_proof = Some(proof);
                            }
                            Err(probe_err) => {
                                if input_conflict.is_none() {
                                    tracing::warn!(
                                        outpoint = %out_point,
                                        error = %rejected,
                                        probe = %probe_err,
                                        "resume_asset_lock: re-broadcast of a Built lock \
                                         was rejected before dispatch and no local proof \
                                         exists — this attempt proves nothing about an \
                                         earlier send; leaving the row tracked at Built \
                                         and failing the resume as an unknown outcome"
                                    );
                                    return Err(
                                        PlatformWalletError::TransactionBroadcastUnconfirmed(
                                            format!(
                                                "asset lock {out_point} remains tracked at \
                                                 Built after the re-broadcast was rejected \
                                                 before dispatch; an earlier broadcast may \
                                                 still be on the network: {rejected}"
                                            ),
                                        ),
                                    );
                                }
                                tracing::warn!(
                                    outpoint = %out_point,
                                    error = %rejected,
                                    probe = %probe_err,
                                    "resume_asset_lock: re-broadcast of a Built lock was \
                                     rejected before dispatch with an input conflict \
                                     sighted; entering the bounded proof wait, since the \
                                     sighting bounds the wait rather than replacing it and \
                                     its verdict is only readable afterwards"
                                );
                                undispatched = Some(rejected.to_string());
                            }
                        }
                    }
                }
                let proof = if let Some(proof) = local_proof {
                    proof
                } else {
                    // The status advance belongs to a send that actually
                    // dispatched. An attempt rejected before dispatch leaves
                    // the row exactly where it was, so the next resume
                    // re-sends the transaction instead of dropping into the
                    // `Broadcast` arm's wait for a send that never happened.
                    //
                    // The advance is conditional on the row still reading
                    // `Built`. It records "this send dispatched", nothing
                    // more; a concurrent resume that already carried the
                    // row to a proof-bearing status must not be regressed,
                    // and a `Consumed` tombstone laid down by an explicit
                    // funding flow while this resume was suspended must
                    // stay one — that case ends the resume here, as the
                    // consumed lock has nothing left to wait for.
                    if undispatched.is_none() {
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
                    let bounded = if input_conflict.is_some() {
                        conflict_capped_proof_wait(timeout)
                    } else {
                        timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
                    };
                    match self.wait_for_resumed_proof(out_point, bounded).await {
                        Ok(proof) => {
                            if undispatched.is_some() {
                                dispatch_claim
                                    .as_mut()
                                    .expect("Built resumes hold a cleanup-exclusion claim")
                                    .preserve_on_drop();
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
                            if let Some(rejection) = undispatched {
                                return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                    format!(
                                        "asset lock {} remains tracked at Built after the \
                                         re-broadcast was rejected before dispatch and no \
                                         InstantSend/ChainLock proof arrived within {:?}; an \
                                         earlier attempt may still be on the network: {}",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, rejection
                                    ),
                                ));
                            }
                            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                match &maybe_sent_reason {
                                    Some(reason) => format!(
                                        "asset lock {} was re-broadcast with an unknown \
                                         outcome and no InstantSend/ChainLock proof arrived \
                                         within {:?}: {}",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, reason
                                    ),
                                    None => format!(
                                        "asset lock {} was re-broadcast but no \
                                         InstantSend/ChainLock proof arrived within {:?}; \
                                         the lock remains tracked and resumable",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                                    ),
                                },
                            ));
                        }
                        Err(e) => return Err(e),
                    }
                };
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::Broadcast, None) => {
                let timeout = self
                    .await_broadcast_ready(out_point, timeout, transport_missed)
                    .await;

                // A lock can sit at `Broadcast` across app restarts long
                // enough for its funding tx to be evicted from every mempool
                // (Core's default `-mempoolexpiry` is two weeks), or the
                // original broadcast may have reached no peers at all (SPV
                // connectivity gap). Once no node holds the tx, no IS/CL
                // proof can ever arrive and the wait below can only run out
                // its bound. A re-broadcast revives an evicted/undelivered
                // tx, so it is worth attempting before every wait.
                //
                // Best-effort for the AMBIGUOUS verdict only: `Broadcast`
                // records an attempt that was not definitely rejected before
                // dispatch; it does not prove network delivery. That or an
                // earlier attempt may still have reached a mempool or already
                // been mined — in which case the network reports "already
                // known" / "already in block chain", which the broadcaster
                // cannot distinguish from a real rejection and reports as
                // `MaybeSent`. We log that and proceed to `wait_for_proof`
                // rather than failing the resume on a tx that is actually
                // fine. If the tx really was mined, `wait_for_proof` resolves
                // immediately from the SPV/persisted record.
                //
                // Without a standing input conflict, a DEFINITE `Rejected`
                // ends the resume early — but it says NOTHING about the row,
                // and must not be read as one. A standing conflict only falls
                // through to the bounded proof wait when transport readiness
                // succeeded; after a readiness miss there is no live source
                // for a new proof, so the deferred retry owns that wait. The
                // local finality and conflict reads are refreshed before the
                // fast verdict, because already-queued finality can still land
                // while the transport is down. A lock can sit at `Broadcast`
                // while its transaction record carries an IS lock or a
                // chain-locked context, because
                // finality that arrives with no waiter active enriches the
                // record without advancing the tracked status
                // (`LockNotifyHandler` only wakes waiters, and
                // `enrich_from_record` upgrades only chain-locked records
                // on scan paths). So before surfacing the rejection, probe
                // the record once, without waiting — `wait_for_proof` with
                // a zero bound performs exactly one local record/persister
                // check and expires before touching the network. On the
                // canonical trigger (`catchUpStuckAssetLocks` resuming
                // rows at launch before SPV connects) that probe is the
                // difference between completing an already-final lock
                // entirely offline and failing it every launch until
                // connectivity returns.
                //
                // `Rejected` is scoped to the attempt that produced it. With
                // the production `SpvBroadcaster` it is reachable from
                // exactly two places, an unstarted client and dash-spv's
                // zero-connected-peers check (`spv/runtime.rs`), so it means
                // "*this* send never left the device" — not "the transaction
                // is not on the network". Any earlier attempt represented by
                // this row may still have succeeded, and its outcome is
                // untouched by a re-broadcast that never dispatched.
                //
                // So there is no untrack here. `catchUpStuckAssetLocks` runs
                // on every wallet load, selects `statusRaw < 2` (which
                // includes `Broadcast` = 1) and has no SPV-connected gate, so
                // dropping the row on this verdict deleted tracking for a
                // possibly-mined asset lock on an ordinary offline relaunch —
                // and reconstruction only re-inserts on a FRESH detection
                // event, which an already-recorded mined transaction never
                // produces again. The row stays exactly as it was; a later
                // resume, once SPV is connected, re-broadcasts and resolves
                // it normally.
                //
                // The error type follows the same logic. `Rejected` converts
                // to `TransactionBroadcast`, which the FFI surfaces as the
                // definite-rejection code: it promises the host that Core
                // rejected the transaction, that its inputs' reservation was
                // released, and that rebuilding is therefore safe. None of
                // that holds here — the row and its reservation are kept
                // precisely because the original may still confirm, so a host
                // honouring that contract would rebuild from other UTXOs and
                // create a SECOND asset lock beside a live one. The resume
                // fails as `TransactionBroadcastUnconfirmed` instead: outcome
                // unknown, inputs still reserved, do not retry.
                //
                // Nor is there a state on this path where non-dispatch of the
                // original send IS provable: a row can sit at `Built` after a
                // successful broadcast too (app killed between the send and
                // the status advance), which is precisely why the `Built` arm
                // above reaches the same verdict from the same position.
                let mut local_proof = None;
                let delivery = {
                    let _generation = self.core.checked_payment_guard().await?;
                    self.core.broadcaster.broadcast(&tx).await
                };
                if let Err(e) = delivery {
                    if matches!(e, BroadcastError::Rejected { .. }) {
                        match self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
                            Ok(proof) => {
                                tracing::info!(
                                    outpoint = %out_point,
                                    error = %e,
                                    "resume_asset_lock: defensive re-broadcast of a \
                                     Broadcast-status lock was rejected, but the \
                                     local record already holds finality — \
                                     completing the resume from the local proof"
                                );
                                local_proof = Some(proof);
                            }
                            Err(probe_err) => {
                                if input_conflict.is_some() {
                                    if transport_missed.load(Ordering::Relaxed) {
                                        if let Some(contested) =
                                            self.input_conflict_verdict(out_point).await
                                        {
                                            tracing::warn!(
                                                outpoint = %out_point,
                                                error = %e,
                                                probe = %probe_err,
                                                "resume_asset_lock: defensive re-broadcast was \
                                                 rejected after transport readiness was missed; \
                                                 the refreshed conflict still stands, so returning \
                                                 it immediately and leaving the next proof wait to \
                                                 the deferred retry"
                                            );
                                            return Err(contested);
                                        }

                                        let attached_proof = {
                                            let wm = self.core.wallet_manager.read().await;
                                            self.core
                                                .registered_info(&wm)
                                                .and_then(|info| {
                                                    info.tracked_asset_locks.get(out_point)
                                                })
                                                .and_then(|lock| lock.proof.clone())
                                        };
                                        match attached_proof {
                                            Some(proof) => local_proof = Some(proof),
                                            None => match self
                                                .wait_for_proof(out_point, Some(Duration::ZERO))
                                                .await
                                            {
                                                Ok(proof) => local_proof = Some(proof),
                                                Err(
                                                    refresh_err
                                                    @ PlatformWalletError::FinalityTimeout(_),
                                                ) => {
                                                    tracing::warn!(
                                                        outpoint = %out_point,
                                                        error = %e,
                                                        probe = %probe_err,
                                                        refresh = %refresh_err,
                                                        "resume_asset_lock: defensive re-broadcast \
                                                         was rejected after transport readiness was \
                                                         missed, but the refreshed conflict no longer \
                                                         stands and no reportable local proof is \
                                                         available; preserving the Broadcast row and \
                                                         returning an unknown outcome"
                                                    );
                                                    return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                                        format!(
                                                            "asset lock {out_point} remains tracked after the \
                                                             defensive re-broadcast was rejected before dispatch; \
                                                             an earlier attempt may still be on the network: {e}"
                                                        ),
                                                    ));
                                                }
                                                Err(refresh_err) => return Err(refresh_err),
                                            },
                                        }
                                    } else {
                                        tracing::warn!(
                                            outpoint = %out_point,
                                            error = %e,
                                            probe = %probe_err,
                                            "resume_asset_lock: defensive re-broadcast of a \
                                             Broadcast-status lock was rejected before dispatch \
                                             with an input conflict sighted over a ready transport; \
                                             entering the bounded proof wait so live synchronization \
                                             can settle the lock before the conflict verdict is re-read"
                                        );
                                    }
                                } else {
                                    tracing::warn!(
                                        outpoint = %out_point,
                                        error = %e,
                                        probe = %probe_err,
                                        "resume_asset_lock: defensive re-broadcast of a \
                                         Broadcast-status lock was rejected before \
                                         dispatch and no local proof exists — this \
                                         attempt never left the device, which proves \
                                         nothing about any earlier attempt; leaving \
                                         the row tracked at Broadcast and failing the \
                                         resume as an unknown outcome"
                                    );
                                    return Err(
                                        PlatformWalletError::TransactionBroadcastUnconfirmed(
                                            format!(
                                                "asset lock {out_point} remains tracked after the \
                                                 defensive re-broadcast was rejected before \
                                                 dispatch; an earlier attempt may still be on \
                                                 the network: {e}"
                                            ),
                                        ),
                                    );
                                }
                            }
                        }
                    } else {
                        tracing::debug!(
                            outpoint = %out_point,
                            error = %e,
                            "resume_asset_lock: defensive re-broadcast of a \
                             Broadcast-status lock returned an unknown outcome (likely \
                             already in a mempool or mined); proceeding to wait \
                             for proof"
                        );
                    }
                }
                drop(dispatch_claim.take());

                let proof = if let Some(proof) = local_proof {
                    proof
                } else {
                    let bounded = if input_conflict.is_some() {
                        conflict_capped_proof_wait(timeout)
                    } else {
                        timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
                    };
                    match self.wait_for_resumed_proof(out_point, bounded).await {
                        Ok(proof) => proof,
                        Err(expiry @ PlatformWalletError::FinalityTimeout(_)) => {
                            if let Some(contested) = self.input_conflict_verdict(out_point).await {
                                return Err(contested);
                            }
                            if timeout.is_some() {
                                return Err(expiry);
                            }
                            let reason = format!(
                                "asset lock {} is tracked as broadcast but no \
                                 InstantSend/ChainLock proof arrived within {:?}; the \
                                 lock remains tracked and resumable",
                                out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                            );
                            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                reason,
                            ));
                        }
                        Err(e) => return Err(e),
                    }
                };
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::InstantSendLocked | AssetLockStatus::ChainLocked, _) => {
                let proof = existing_proof.ok_or_else(|| {
                    PlatformWalletError::AssetLockProofWait(format!(
                        "Asset lock {} is marked as {:?} but has no proof attached",
                        out_point, status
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
                        dpp::prelude::AssetLockProof::Instant(_) => {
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

        let new_status = if status == AssetLockStatus::RecoveredFromChain {
            AssetLockStatus::RecoveredFromChain
        } else {
            match &proof {
                dpp::prelude::AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                dpp::prelude::AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
            }
        };
        let cs = self
            .advance_asset_lock_status(out_point, new_status, Some(proof.clone()))
            .await?;
        self.queue_asset_lock_changeset(cs);
        drop(dispatch_claim.take());

        // 4. Re-derive the one-time credit-output derivation path. One read
        //    guard for the whole step: the re-derivation reads the funding
        //    account through the same `info`, so it must not take the lock
        //    again (a second `read()` under a live guard parks behind any
        //    queued writer, which then waits for this guard — a deadlock
        //    that froze a host's main thread for good).
        let path = {
            let info = self.core.read_info().await?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or_else(|| PlatformWalletError::AssetLockNotTracked(*out_point))?;
            self.rederive_credit_output_path(&info, lock)?
        };

        Ok((proof, path))
    }

    fn rederive_credit_output_path(
        &self,
        info: &PlatformWalletInfo,
        lock: &TrackedAssetLock,
    ) -> WalletResult<DerivationPath> {
        use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

        let payload = lock
            .transaction
            .special_transaction_payload
            .as_ref()
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(
                    "Transaction has no special transaction payload".to_string(),
                )
            })?;
        let asset_lock_payload = match payload {
            TransactionPayload::AssetLockPayloadType(p) => p,
            _ => {
                return Err(PlatformWalletError::AssetLockTransaction(
                    "Transaction payload is not an AssetLockPayload".to_string(),
                ));
            }
        };
        let credit_output = asset_lock_payload.credit_outputs.first().ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(
                "AssetLockPayload has no credit outputs".to_string(),
            )
        })?;

        let address = DashAddress::from_script(&credit_output.script_pubkey, self.core.sdk.network)
            .map_err(|e| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Failed to derive address from credit output script: {}",
                    e
                ))
            })?;

        let wi = &info.core_wallet;
        let funding_account = match lock.funding_type {
            AssetLockFundingType::IdentityRegistration => {
                wi.accounts.identity_registration.as_ref()
            }
            AssetLockFundingType::IdentityTopUp => ChildIndex::new(lock.identity_index)
                .ok()
                .and_then(|index| wi.accounts.identity_topup.get(&index)),
            AssetLockFundingType::IdentityTopUpNotBound => {
                wi.accounts.identity_topup_not_bound.as_ref()
            }
            AssetLockFundingType::IdentityInvitation => wi.accounts.identity_invitation.as_ref(),
            AssetLockFundingType::AssetLockAddressTopUp => {
                wi.accounts.asset_lock_address_topup.as_ref()
            }
            AssetLockFundingType::AssetLockShieldedAddressTopUp => {
                wi.accounts.asset_lock_shielded_address_topup.as_ref()
            }
        };

        let funding_account = funding_account.ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(format!(
                "Funding account {:?} not found for re-derivation",
                lock.funding_type
            ))
        })?;

        let derivation_path = funding_account
            .address_derivation_path(&address)
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Address {} not found in funding account {:?}",
                    address, lock.funding_type
                ))
            })?;

        Ok(derivation_path)
    }
}

#[cfg(test)]
mod tests;
