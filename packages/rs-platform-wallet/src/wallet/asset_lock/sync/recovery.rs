//! Crash recovery and resume for asset locks.

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::WalletResult;
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dashcore::Address as DashAddress;
use dashcore::{OutPoint, Transaction, Txid};
use dpp::prelude::{AssetLockProof, CoreBlockHeight};
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use super::super::orchestration::verified_network_version;
use crate::changeset::{AssetLockChangeSet, CoreChangeSet, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::address_pool_restore::mark_funding_addresses_paid_by;
use crate::wallet::core::WatchedSend;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::{asset_lock::shielded_fee::shield_from_asset_lock_num_actions, PlatformWallet};

use super::super::catch_up::{CatchUpAttempt, Sent};
use super::super::input_cap_violation;
use super::super::manager::AssetLockManager;
use super::super::orchestration::{CatchUpSend, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT};
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::super::unsent_locks::{give_back_coins_of, was_sent, UnsentLock};
use super::tracking::{ResumeAuthorization, ResumeDispatchClaim, TrackedResumeMetadata};

enum ResumeStep<'a> {
    Dispatch(PendingDispatch<'a>),
    Validate(AssetLockProof),
    Recover,
}

struct PendingDispatch<'a> {
    transaction: Transaction,
    claim: ResumeDispatchClaim<'a>,
    built: bool,
    conflict: bool,
    /// The lock's coins are the wallet's to spend again.
    given_back: bool,
    proof: Option<AssetLockProof>,
    shield_amount_and_minimum: Option<(u64, Option<u64>)>,
    /// From the read of the row on: a load or an earlier send already recorded the transaction.
    watched: WatchedSend,
}

/// What a resume and its caller tell each other about the send.
#[derive(Default)]
struct ResumeSend {
    /// The transport has the transaction and keeps announcing it, so only the proof is awaited.
    /// Set by the caller.
    already_out: bool,
    /// The transport was not ready in time.
    transport_missed: bool,
    /// This resume sent the transaction, and it may have reached the network.
    handed_over: bool,
}

/// Whether an asset lock was left between its build and its proof: its Core transaction may not
/// have been sent, or not have reached the network.
pub(in crate::wallet::asset_lock) fn needs_a_proof(lock: &TrackedAssetLock) -> bool {
    lock.proof.is_none()
        && matches!(
            lock.status,
            AssetLockStatus::Built | AssetLockStatus::Broadcast
        )
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Blocking version of [`recover_asset_lock`](Self::recover_asset_lock).
    ///
    /// The key the lock is funded to counts as used from here on, as it does once sync sees the
    /// lock: a later lock funded to it would share it, and a voucher's key is handed out.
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
        proof: Option<AssetLockProof>,
    ) {
        let in_memory_record = {
            let Ok(info) = self.core.ledger().blocking_write() else {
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
                    AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                    AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
                };
                (status, proof)
            }
            None => self.resolve_status_with_in_memory(in_memory_record, account_index, &out_point),
        };

        // A build in flight stores its own picture of the pools, which must not come after the
        // used mark stored here.
        let _build_persist_guard = self.operations.build_persist_serial.blocking_lock();
        let changes = {
            let Ok(mut info) = self.core.ledger().blocking_write() else {
                return;
            };
            if info.tracked_asset_locks.contains_key(&out_point) {
                return;
            }
            let marked_used = mark_funding_addresses_paid_by(&tx, &mut info.core_wallet);
            let lock = TrackedAssetLock {
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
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
            PlatformWalletChangeSet {
                core: (!marked_used.is_empty()).then(|| CoreChangeSet {
                    addresses_marked_used: marked_used,
                    ..Default::default()
                }),
                asset_locks: Some(cs),
                ..Default::default()
            }
        };
        if let Err(error) = self.persister.store_or_owe(changes) {
            tracing::error!(%out_point, %error, "an imported asset lock is not stored");
        }
    }

    fn resolve_status_with_in_memory(
        &self,
        in_memory: Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
        account_index: u32,
        out_point: &OutPoint,
    ) -> (AssetLockStatus, Option<AssetLockProof>) {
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
                        let proof = AssetLockProof::Chain(ChainAssetLockProof {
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

pub(in crate::wallet::asset_lock) const BROADCAST_TRANSPORT_READY_WAIT: Duration =
    Duration::from_secs(15);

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
    ) -> (Option<Duration>, bool) {
        let budget = timeout.map_or(BROADCAST_TRANSPORT_READY_WAIT, |t| {
            t.min(BROADCAST_TRANSPORT_READY_WAIT)
        });
        let started = tokio::time::Instant::now();
        let ready = self.core.broadcaster.wait_until_ready(budget).await;
        if !ready {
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
        (timeout.map(|limit| limit.saturating_sub(waited)), ready)
    }

    pub(crate) async fn status_needing_a_send(
        &self,
        out_point: &OutPoint,
    ) -> Option<AssetLockStatus> {
        self.row_needing_a_send(out_point)
            .await
            .map(|row| row.status)
    }

    /// The row `out_point` would be deferred from: its current metadata
    /// when its status is one of the two that still need a send, `None` for
    /// a row that is settled, consumed or gone.
    async fn row_needing_a_send(&self, out_point: &OutPoint) -> Option<TrackedResumeMetadata> {
        let info = self.core.read_info().await.ok()?;
        info.tracked_asset_locks
            .get(out_point)
            .map(TrackedResumeMetadata::of)
            .filter(|row| {
                matches!(
                    row.status,
                    AssetLockStatus::Built | AssetLockStatus::Broadcast
                )
            })
    }

    fn resume_when_transport_ready(
        &self,
        out_point: OutPoint,
        deferred_from: TrackedResumeMetadata,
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
            let current = manager.row_needing_a_send(&out_point).await;
            let unchanged = current.as_ref().is_some_and(|row| {
                row.status == deferred_from.status && row.same_lock_as(&deferred_from)
            });
            if !unchanged {
                tracing::info!(
                    outpoint = %out_point,
                    deferred_status = ?deferred_from.status,
                    current_status = ?current.as_ref().map(|row| &row.status),
                    "deferred resume: the row moved on since the deferral; \
                     standing down"
                );
                return;
            }
            // Re-checked under the retry's own claim: the row can still be
            // replaced, or moved on by another resume, between the read above
            // and the dispatch.
            let same_lock = |row: &TrackedResumeMetadata| {
                if row.status == deferred_from.status && row.same_lock_as(&deferred_from) {
                    Ok(())
                } else {
                    Err(PlatformWalletError::AssetLockProofWait(format!(
                        "asset lock {out_point} was replaced or moved on since its resume was \
                         deferred"
                    )))
                }
            };
            match manager
                .resume_asset_lock_attempt(&out_point, timeout, &same_lock)
                .await
            {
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

        let info = self.core.read_info().await.ok()?;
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
        let (input, spent_by, height) = first_confirmed_input_conflict(&info, lock)?;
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

    /// Resume a tracked lock and return the proof and one-time credit-output path. Use the same
    /// signer that built the lock to consume it on Platform.
    ///
    /// An existing proof completes locally, upgrading stale InstantSend material to a ChainLock
    /// proof when necessary. Finalized or recovered rows never rebroadcast. For `Built` and
    /// `Broadcast`, probe for local finality before waiting for transport; a proof may have arrived
    /// without a waiter. If admitted, make one send attempt even if readiness timed out. A `Built`
    /// row advances to `Broadcast` unless definitely rejected before dispatch. If readiness was
    /// missed and a send is still needed, defer a retry until transport starts. Refusal at the
    /// lifecycle gate schedules no retry, even if removal is later cancelled.
    ///
    /// `timeout` bounds proof acquisition, including the fallback for a recovered row missing its
    /// proof. `None` selects `UNCONFIRMED_BROADCAST_PROOF_TIMEOUT`, **not** an infinite wait: even
    /// an accepted send can lose to a competing spend. Expiry on `Built` or `Broadcast` preserves
    /// the row for a later proof, and reports [`PlatformWalletError::FinalityTimeout`] for a
    /// `timeout` the caller chose and [`PlatformWalletError::TransactionBroadcastUnconfirmed`] for
    /// `None`.
    ///
    /// An input that an InstantSend-locked transaction already spent ends the attempt with
    /// [`PlatformWalletError::TransactionSuperseded`]: the lock can never confirm, and its row is
    /// removed.
    ///
    /// Any other input conflict can shorten the wait, never veto the attempt. Restored records
    /// can predate an offline reorg and do not prove finalized ancestry. Recheck before reporting a
    /// provisional conflict; a recoverable proof wins, and finality without a proof suppresses the
    /// conflict but leaves submission unconfirmed. If a `Broadcast` retry missed readiness and
    /// failed before dispatch, a rechecked conflict can return immediately. A clean check does not
    /// prove the lock is live. This method never returns a terminal `AssetLockInputConflict` or
    /// discards a contested lock.
    ///
    /// Errors leaving a tracked, unconsumed lock report
    /// [`PaymentDelivery::LockHeld`](crate::PaymentDelivery::LockHeld) via
    /// [`PlatformWalletError::PaymentAlreadyDispatched`]. Inspect
    /// [`PlatformWalletError::dispatched_source`] for the underlying diagnostic. Unknown and
    /// already consumed locks retain their own error classification.
    pub async fn resume_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        self.resume_authorized_asset_lock(out_point, timeout, &|_| Ok(()))
            .await
    }

    /// [`Self::resume_asset_lock`] for a lock `authorize` must approve, run
    /// on the tracked row under the wallet read guard the resume claims its
    /// dispatch window under ([`Self::claim_resume_dispatch`]).
    ///
    /// Authorization read before the resume, a separate guard, could approve
    /// a row that rejection cleanup then removed and another build recreated
    /// at the same outpoint, paying another recipient: deterministic signing
    /// over the same inputs and key gives the same transaction. Under the
    /// claim's guard the row approved is the one kept for the resume.
    pub(crate) async fn resume_authorized_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        authorize: &ResumeAuthorization<'_>,
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        let mut send = ResumeSend::default();
        // The row `authorize` approved, so a deferred retry resumes that lock
        // and no other: cleanup may remove it meanwhile and a build for
        // another recipient recreate the same outpoint.
        let approved: Mutex<Option<TrackedResumeMetadata>> = Mutex::new(None);
        let recording = |row: &TrackedResumeMetadata| {
            authorize(row)?;
            *approved.lock().unwrap_or_else(|e| e.into_inner()) = Some(row.clone());
            Ok(())
        };
        let result = self
            .resume_asset_lock_with(out_point, timeout, &mut send, &recording)
            .await;
        if send.transport_missed {
            let approved = approved.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let (Some(approved), Some(current)) =
                (approved, self.row_needing_a_send(out_point).await)
            {
                if approved.same_lock_as(&current) {
                    self.resume_when_transport_ready(*out_point, current, timeout);
                }
            }
        }
        match result {
            Ok(resumed) => Ok(resumed),
            Err(error) => Err(self.resume_error(error, out_point).await),
        }
    }

    /// One attempt to get the interrupted lock at `out_point` its proof, unasked by the user: what
    /// [`Self::resume_asset_lock`] does, except that
    ///
    /// - it does not send a lock whose payment Platform may refuse at the protocol version the
    ///   network runs ([`Self::catch_up_send`]), and gives back the coins of one that is too small
    ///   for its registration ([`Self::give_back_coins_of_unsent`]);
    /// - without a connection to send over it sends nothing, and defers no retry of its own: the
    ///   loop that calls it comes back;
    /// - it does not send twice in one run of a transport that keeps announcing what it was given
    ///   ([`TransactionBroadcaster::sending_run`]), as long as it does. `sent` is the send of an
    ///   earlier attempt, and is set to the one of this attempt.
    ///
    /// A lock the wallet's own record already proves final needs no send, and gets its proof from
    /// the record. `connected` answers whether there is a connection to send over, and may wait
    /// for one.
    pub(in crate::wallet::asset_lock) async fn catch_up_asset_lock<Fut>(
        &self,
        out_point: &OutPoint,
        limit: Duration,
        sent: &mut Option<Sent>,
        connected: impl FnOnce() -> Fut,
    ) -> CatchUpAttempt
    where
        Fut: Future<Output = bool>,
    {
        if !self.lock_needs_a_proof(out_point).await {
            return CatchUpAttempt::Settled;
        }
        let already_final = self
            .wait_for_proof(out_point, Some(Duration::ZERO))
            .await
            .is_ok();
        if !already_final && !connected().await {
            return CatchUpAttempt::NotConnected;
        }
        let sending_run = || self.core.broadcaster.sending_run();
        let announced_in = |run| sent.is_some_and(|sent| sent.is_announced_in(run));
        if !already_final && !announced_in(sending_run()) {
            match self.catch_up_send(out_point).await {
                Ok(CatchUpSend::Allowed) => {}
                Ok(CatchUpSend::NotCredited(refusal)) => {
                    tracing::warn!(
                        %out_point,
                        %refusal,
                        "catch-up: Platform would not credit what this asset lock pays; leaving \
                         it for a resume the user asks for"
                    );
                    return CatchUpAttempt::NotCredited;
                }
                Ok(CatchUpSend::BelowMinimum(refusal)) => {
                    if !self.give_back_coins_of_unsent(out_point).await {
                        return CatchUpAttempt::InOtherHands;
                    }
                    tracing::warn!(
                        %out_point,
                        %refusal,
                        "catch-up: this asset lock is too small for its registration and was never \
                         sent; its coins are spendable again"
                    );
                    return CatchUpAttempt::BelowMinimum;
                }
                Err(error) => return CatchUpAttempt::Failed(error),
            }
        }
        // Read before the send: a run that begins meanwhile is then not taken for the one that has
        // the transaction.
        let run = sending_run();
        let mut send = ResumeSend {
            already_out: announced_in(run),
            ..Default::default()
        };
        let result = self
            .resume_asset_lock_with(out_point, Some(limit), &mut send, &|_| Ok(()))
            .await;
        if send.handed_over {
            *sent = run.map(Sent::in_run);
        }
        match result {
            Ok(_) => CatchUpAttempt::Settled,
            // Used, removed or settled by another flow meanwhile.
            Err(_) if !self.lock_needs_a_proof(out_point).await => CatchUpAttempt::Settled,
            Err(PlatformWalletError::FinalityTimeout(_)) => CatchUpAttempt::AwaitingProof,
            // The connection was lost after `connected` answered.
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
                if send.transport_missed =>
            {
                CatchUpAttempt::NotConnected
            }
            Err(error) => CatchUpAttempt::Failed(error),
        }
    }

    /// Give back the coins held for the lock at `out_point`, which the catch-up does not send. Its
    /// row stays, so that the user sees why. Returns whether the coins are spendable: not while a
    /// resume of the user may send the lock, nor once the wallet has seen its transaction.
    async fn give_back_coins_of_unsent(&self, out_point: &OutPoint) -> bool {
        let Ok(mut info) = self.core.write_info().await else {
            return false;
        };
        let unsent = info
            .tracked_asset_locks
            .get(out_point)
            .is_some_and(|lock| lock.status == AssetLockStatus::Built)
            && !was_sent(
                &info.core_wallet,
                &info.tracked_asset_locks,
                &out_point.txid,
            );
        // A resume claims the lock under the same guard, so it sees what is decided here.
        if !unsent || self.resume_cleanup_excluded(out_point) {
            return false;
        }
        give_back_coins_of(&mut info, out_point);
        true
    }

    /// Whether the tracked lock at `out_point` still [needs a proof](needs_a_proof). `false` for
    /// one the wallet does not track.
    pub(in crate::wallet::asset_lock) async fn lock_needs_a_proof(
        &self,
        out_point: &OutPoint,
    ) -> bool {
        self.core.read_info().await.is_ok_and(|info| {
            info.tracked_asset_locks
                .get(out_point)
                .is_some_and(needs_a_proof)
        })
    }

    /// Remove the locks of `txid`, a transaction that lost an input to an InstantSend-locked one.
    ///
    /// The sweep is not enough: it names only transactions the wallet recorded, and one that had
    /// already lost when it was loaded never is. Its row would stand against every new registration
    /// or top-up. A lock that has a proof meanwhile stays.
    async fn remove_superseded_locks(&self, txid: &Txid) {
        let mut removal = AssetLockChangeSet::default();
        if let Ok(mut info) = self.core.write_info().await {
            info.tracked_asset_locks.retain(|out_point, lock| {
                let lost = out_point.txid == *txid && needs_a_proof(lock);
                if lost {
                    removal.removed.insert(*out_point);
                }
                !lost
            });
        }
        self.queue_asset_lock_changeset(removal);
    }

    async fn resume_asset_lock_attempt(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        authorize: &ResumeAuthorization<'_>,
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        self.resume_asset_lock_with(out_point, timeout, &mut ResumeSend::default(), authorize)
            .await
    }

    async fn resume_pending(
        &self,
        out_point: &OutPoint,
        pending: PendingDispatch<'_>,
        timeout: Option<Duration>,
        send: &mut ResumeSend,
    ) -> WalletResult<AssetLockProof> {
        let PendingDispatch {
            transaction,
            mut claim,
            built,
            conflict,
            given_back,
            shield_amount_and_minimum,
            watched,
            ..
        } = pending;
        if given_back {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "asset lock {out_point} holds less than a new identity needs and was not sent: its \
                 coins are spendable again, so it is not sent now either; register with a new lock"
            )));
        }
        if let Some(error) = input_cap_violation(&transaction, self.core.sdk.version(), true) {
            return Err(error);
        }
        // Generic resume can relay a shield without going through the funding
        // planner. Only proofless rows need to fund a new Core send.
        if let Some((amount, minimum)) = shield_amount_and_minimum {
            let version =
                verified_network_version(|| self.core.sdk.network_protocol_version_now()).await?;
            let actions = shield_from_asset_lock_num_actions(0);
            PlatformWallet::check_drain_minimum(actions, amount, minimum, version)?;
            PlatformWallet::checked_lock_floor_fee(actions, Some(amount), version)?;
        }
        let (timeout, ready, delivery) = if send.already_out {
            (timeout, true, Ok(transaction.txid()))
        } else {
            let (timeout, ready) = self.await_broadcast_ready(out_point, timeout).await;
            let _generation = self.core.try_asset_lock_dispatch_guard().await?;
            send.transport_missed = !ready;
            if built {
                claim.preserve_on_drop();
            }
            let delivery = self.core.send(&transaction).await;
            send.handed_over = !delivery.as_ref().is_err_and(BroadcastError::frees_inputs);
            // No proof can come any more. The guard stays until the row is gone: a wallet removed
            // in between would leave it stored.
            if let Err(lost @ BroadcastError::Superseded { .. }) = delivery {
                claim.release_on_drop();
                self.remove_superseded_locks(&transaction.txid()).await;
                return Err(lost.into());
            }
            (timeout, ready, delivery)
        };
        drop(watched);
        let rejected = matches!(delivery, Err(BroadcastError::Rejected { .. }));
        if let Err(rejection @ BroadcastError::Rejected { .. }) = &delivery {
            claim.release_on_drop();
            if let Some(proof) = self
                .probe_rejection(out_point, rejection, built, conflict, !ready)
                .await?
            {
                if built {
                    claim.preserve_on_drop();
                }
                return Ok(proof);
            }
        } else if built {
            if let Some(changes) = self
                .advance_asset_lock_status_if(
                    out_point,
                    |current| *current == AssetLockStatus::Built,
                    AssetLockStatus::Broadcast,
                    None,
                )
                .await?
            {
                self.queue_changeset(changes);
            }
        }

        let mut contested_build = (built && rejected).then_some(claim);
        let bounded = if conflict {
            conflict_capped_proof_wait(timeout)
        } else {
            timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
        };
        match self.wait_for_resumed_proof(out_point, bounded).await {
            Ok(proof) => {
                if let Some(claim) = &mut contested_build {
                    claim.preserve_on_drop();
                }
                Ok(proof)
            }
            Err(expiry @ PlatformWalletError::FinalityTimeout(_)) => {
                if let Some(contested) = self.input_conflict_verdict(out_point).await {
                    return Err(contested);
                }
                if timeout.is_some() {
                    return Err(expiry);
                }
                let limit = UNCONFIRMED_BROADCAST_PROOF_TIMEOUT;
                let reason = match (built, delivery) {
                    (false, _) => format!("asset lock {out_point} is tracked as broadcast but no \
                        InstantSend/ChainLock proof arrived within {limit:?}; the lock remains tracked and resumable"),
                    (true, Err(error @ BroadcastError::Rejected { .. })) => format!(
                        "asset lock {out_point} remains tracked at Built after the re-broadcast was rejected \
                         before dispatch and no InstantSend/ChainLock proof arrived within {limit:?}; an \
                         earlier attempt may still be on the network: {error}"),
                    (true, Err(BroadcastError::MaybeSent { reason })) => format!(
                        "asset lock {out_point} was re-broadcast with an unknown outcome and no \
                         InstantSend/ChainLock proof arrived within {limit:?}: {reason}"),
                    (true, Err(lost @ BroadcastError::Superseded { .. })) => return Err(lost.into()),
                    (true, Ok(_)) => format!("asset lock {out_point} was re-broadcast but no \
                        InstantSend/ChainLock proof arrived within {limit:?}; the lock remains tracked and resumable"),
                };
                Err(PlatformWalletError::TransactionBroadcastUnconfirmed(reason))
            }
            Err(error) => Err(error),
        }
    }

    async fn probe_rejection(
        &self,
        out_point: &OutPoint,
        rejection: &BroadcastError,
        built: bool,
        conflict: bool,
        missed: bool,
    ) -> WalletResult<Option<AssetLockProof>> {
        if let Ok(proof) = self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
            return Ok(Some(proof));
        }
        if conflict {
            if built || !missed {
                return Ok(None);
            }
            if let Some(contested) = self.input_conflict_verdict(out_point).await {
                return Err(contested);
            }
            let attached = self
                .core
                .read_info()
                .await
                .ok()
                .and_then(|info| info.tracked_asset_locks.get(out_point)?.proof.clone());
            if attached.is_some() {
                return Ok(attached);
            }
            match self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
                Ok(proof) => return Ok(Some(proof)),
                Err(PlatformWalletError::FinalityTimeout(_)) => {}
                Err(error) => return Err(error),
            }
        }
        let reason = if built {
            format!("asset lock {out_point} remains tracked at Built after the re-broadcast was rejected \
                before dispatch; an earlier broadcast may still be on the network: {rejection}")
        } else {
            format!("asset lock {out_point} remains tracked after the defensive re-broadcast was rejected \
                before dispatch; an earlier attempt may still be on the network: {rejection}")
        };
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(reason))
    }

    async fn resume_asset_lock_with(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        send: &mut ResumeSend,
        authorize: &ResumeAuthorization<'_>,
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        let (step, status, account_index) = {
            let info = self.core.read_info().await?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            authorize(&TrackedResumeMetadata::of(lock))?;
            if lock.operation_id.is_some() {
                self.require_wallet_drain_persistence()?;
            }
            let step = match lock.status {
                AssetLockStatus::Built | AssetLockStatus::Broadcast => {
                    let conflict = first_confirmed_input_conflict(&info, lock);
                    if let Some((input, spent_by, height)) = conflict {
                        tracing::warn!(%out_point, %input, %spent_by, ?height, "Possible input conflict; bounding proof wait");
                    }
                    ResumeStep::Dispatch(PendingDispatch {
                        transaction: lock.transaction.clone(),
                        claim: self.claim_resume_dispatch(*out_point),
                        built: lock.status == AssetLockStatus::Built,
                        conflict: conflict.is_some(),
                        given_back: info.unsent_locks.get(out_point)
                            == Some(&UnsentLock::GivenBack),
                        proof: lock.proof.clone(),
                        watched: info.generation.sends_in_flight().watch(&lock.transaction),
                        shield_amount_and_minimum: (lock.funding_type
                            == AssetLockFundingType::AssetLockShieldedAddressTopUp
                            || lock.shielded_recipient.is_some())
                        .then_some((lock.amount, lock.minimum_recipient_credits)),
                    })
                }
                AssetLockStatus::InstantSendLocked | AssetLockStatus::ChainLocked => {
                    ResumeStep::Validate(lock.proof.clone().ok_or_else(|| {
                        PlatformWalletError::AssetLockProofWait(format!(
                            "Asset lock {} is marked as {:?} but has no proof attached",
                            out_point, lock.status
                        ))
                    })?)
                }
                AssetLockStatus::RecoveredFromChain => lock
                    .proof
                    .clone()
                    .map_or(ResumeStep::Recover, ResumeStep::Validate),
                AssetLockStatus::Consumed
                | AssetLockStatus::DrainCompleted
                | AssetLockStatus::Refunded => {
                    return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
                }
            };
            (step, lock.status.clone(), lock.account_index)
        };

        let mut local_claim = None;
        let proof = match step {
            ResumeStep::Dispatch(mut pending) => {
                let local_finality = match pending.proof.take() {
                    Some(proof) => Some(proof),
                    None => self
                        .wait_for_proof(out_point, Some(Duration::ZERO))
                        .await
                        .ok(),
                };
                if let Some(proof) = local_finality {
                    if pending.built {
                        pending.claim.preserve_on_drop();
                    }
                    local_claim = Some(pending.claim);
                    proof
                } else {
                    self.resume_pending(out_point, pending, timeout, send)
                        .await?
                }
            }
            ResumeStep::Validate(proof) => proof,
            ResumeStep::Recover => {
                let bound = timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT));
                match self.wait_for_resumed_proof(out_point, bound).await? {
                    AssetLockProof::Instant(_) => {
                        self.upgrade_to_chain_lock_proof(out_point, bound).await?
                    }
                    chain => chain,
                }
            }
        };
        let proof = self
            .validate_or_upgrade_proof(proof, account_index, out_point)
            .await?;

        self.record_flow_proof(out_point, &status, &proof).await?;
        drop(local_claim);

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
        // A lock rebuilt from the chain need not be the first output of its transaction.
        let credit_output = asset_lock_payload
            .credit_outputs
            .get(lock.out_point.vout as usize)
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "AssetLockPayload has no credit output for {}",
                    lock.out_point
                ))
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
