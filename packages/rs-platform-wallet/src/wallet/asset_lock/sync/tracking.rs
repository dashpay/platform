//! Asset lock state management: tracking, removing, and advancing status.

use crate::broadcaster::TransactionBroadcaster;
use dashcore::OutPoint;
use std::collections::BTreeMap;

use crate::changeset::changeset::AssetLockChangeSet;
use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::PersistenceCapabilities;
use crate::error::PlatformWalletError;
use crate::wallet::persister::NotDurable;
use crate::wallet::platform_wallet::PlatformWalletInfo;

use super::super::manager::AssetLockManager;
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};

/// One resume's hold on an outpoint's cleanup-exclusion window.
///
/// Held from the moment the resume snapshots the tracked row until it has
/// sent the transaction and recorded that send by advancing the row — the
/// span in which the resume is committed to broadcasting a transaction it
/// has already read out of the map. While it stands,
/// [`untrack_asset_lock`](AssetLockManager::untrack_asset_lock) refuses to
/// remove the row, which is what keeps the initial build's rejection
/// cleanup from releasing the funding reservation and the in-broadcast
/// fence under a send that is still coming.
///
/// A claim releases on drop until the resume observes local finality or
/// enters a broadcast that may have side effects. From that point it becomes
/// sticky: cancellation cannot prove that releasing the inputs is safe, so
/// the exclusion survives until a status transition makes the `Built`
/// cleanup inapplicable. Exits proven to be pre-dispatch restore ordinary
/// RAII release.
pub(crate) struct ResumeDispatchClaim<'a> {
    claims: &'a std::sync::Mutex<BTreeMap<OutPoint, usize>>,
    out_point: OutPoint,
    release_on_drop: bool,
}

impl ResumeDispatchClaim<'_> {
    /// Preserve cleanup exclusion if this future is cancelled before it can
    /// record the transaction's send or proof.
    pub(crate) fn preserve_on_drop(&mut self) {
        self.release_on_drop = false;
    }

    /// Restore ordinary RAII release after the current attempt is proven not
    /// to have left the device and no local finality was observed.
    pub(crate) fn release_on_drop(&mut self) {
        self.release_on_drop = true;
    }
}

impl Drop for ResumeDispatchClaim<'_> {
    fn drop(&mut self) {
        if !self.release_on_drop {
            return;
        }
        // Recover from poisoning rather than skipping the release: a claim
        // that outlived its resume would block the rejection cleanup — and
        // with it the funding reservation's release — for the process's
        // remaining lifetime.
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = claims.get_mut(&self.out_point) {
            *count -= 1;
            if *count == 0 {
                claims.remove(&self.out_point);
            }
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Claim `out_point`'s dispatch window for a resume that is about to
    /// broadcast.
    ///
    /// MUST be called while the resume still holds the wallet read guard it
    /// snapshotted the tracked row under. That is where the serialization
    /// against the rejection cleanup comes from: the cleanup reads the claim
    /// under the wallet WRITE guard, so a claim taken under the read guard is
    /// either already visible to it — and the row is kept — or the cleanup
    /// went first, removed the row, and the snapshot the claim would have
    /// protected never happened.
    pub(crate) fn claim_resume_dispatch(&self, out_point: OutPoint) -> ResumeDispatchClaim<'_> {
        *self
            .resume_dispatch_claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(out_point)
            .or_insert(0) += 1;
        ResumeDispatchClaim {
            claims: &self.resume_dispatch_claims,
            out_point,
            release_on_drop: true,
        }
    }

    /// Whether active or sticky resume state excludes rejected-build cleanup.
    fn resume_cleanup_excluded(&self, out_point: &OutPoint) -> bool {
        self.resume_dispatch_claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(out_point)
    }

    /// Snapshot the funding role, bound index, status and recorded shielded
    /// recipient used to authorize an existing-lock resume. Taking them under
    /// one read lock avoids a role/status (or recipient/status)
    /// time-of-check/time-of-use split in the resolver.
    ///
    /// [`AssetLockFundingType`]:
    /// key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType
    pub(crate) async fn tracked_resume_metadata(
        &self,
        out_point: &OutPoint,
    ) -> Option<(
        key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType,
        u32,
        AssetLockStatus,
        Option<crate::changeset::ShieldedRecipientRaw>,
    )> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .map(|lock| {
                (
                    lock.funding_type,
                    lock.identity_index,
                    lock.status.clone(),
                    lock.shielded_recipient,
                )
            })
    }

    /// Whether the tracked lock is one this wallet built itself for a funding
    /// that is no wallet drain: its row carries the shielded recipient
    /// recorded when it was built, and no drain operation id. Both come from
    /// one read: a row can be swept and reconstructed from the chain, which
    /// drops both, so two reads could pair a drain's recipient with the
    /// reconstructed row's missing operation id.
    pub(crate) async fn built_here_for_no_wallet_drain(&self, out_point: &OutPoint) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .is_some_and(|lock| lock.shielded_recipient.is_some() && lock.operation_id.is_none())
    }

    /// The wallet-drain operation a tracked lock belongs to, if any.
    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_operation_id(&self, out_point: &OutPoint) -> Option<[u8; 16]> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .and_then(|lock| lock.operation_id)
    }

    /// Track a new asset lock in memory, returning a changeset describing
    /// the inserted entry.
    ///
    /// If an entry already exists at `out_point`, it is overwritten.
    pub(crate) async fn track_asset_lock(&self, lock: TrackedAssetLock) -> AssetLockChangeSet {
        let mut wm = self.wallet_manager.write().await;
        let mut cs = AssetLockChangeSet::default();
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            let out_point = lock.out_point;
            cs.asset_locks.insert(out_point, (&lock).into());
            info.tracked_asset_locks.insert(out_point, lock);
        }
        cs
    }

    /// Remove a tracked asset lock whose funding transaction was
    /// definitively rejected at broadcast (never reached the network).
    ///
    /// Unlike [`consume_asset_lock`](Self::consume_asset_lock), the
    /// persisted row is deleted too (via the changeset's `removed` set):
    /// a rejected lock's funding transaction never existed on the
    /// network, so the row has no historical value — and because the
    /// rejection released the funding UTXO reservation, leaving the
    /// `Built` row resumable would let a later `resume_asset_lock`
    /// re-broadcast a transaction whose inputs may have been re-spent.
    ///
    /// Idempotent: returns an empty changeset if the outpoint is not
    /// tracked. Guarded twice over, and both guards mean the same thing —
    /// that the transaction may be live or committed to dispatch, so the row
    /// and everything that pins its inputs must stay:
    ///
    /// 1. The row must still be [`Built`](AssetLockStatus::Built). A resume
    ///    that already re-broadcast advanced it, recording an attempt that was
    ///    not definitely rejected before dispatch.
    /// 2. No active or sticky cleanup exclusion may remain
    ///    ([`claim_resume_dispatch`](Self::claim_resume_dispatch)). A resume
    ///    that has snapshotted the row but not yet sent is still `Built`, and
    ///    cancellation after a possible send or observed proof can leave it
    ///    there. Guard 1 alone cannot distinguish either case from a clean
    ///    pre-dispatch exit.
    ///
    /// Refusing on either guard is what the caller reads back out of the
    /// changeset: an empty `removed` set keeps the funding reservation and
    /// the in-broadcast fence held and turns the definite-rejection verdict
    /// into the unknown outcome, whose contract — row tracked, inputs
    /// reserved, do not retry — is the one that actually holds. The caller
    /// queues the changeset (call sites live in `asset_lock/build.rs`,
    /// inside the module).
    pub(crate) async fn untrack_asset_lock(&self, out_point: &OutPoint) -> AssetLockChangeSet {
        let mut wm = self.wallet_manager.write().await;
        // Read under the write guard, which is what makes this atomic
        // against a resume claiming the window under its read guard.
        let cleanup_excluded = self.resume_cleanup_excluded(out_point);
        let mut cs = AssetLockChangeSet::default();
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            match info.tracked_asset_locks.get(out_point) {
                Some(_) if cleanup_excluded => tracing::warn!(
                    outpoint = %out_point,
                    "untrack_asset_lock: resume state excludes cleanup of this Built lock — \
                     leaving it tracked, since its transaction may already be live or \
                     committed to dispatch"
                ),
                Some(entry) if entry.status == AssetLockStatus::Built => {
                    info.tracked_asset_locks.remove(out_point);
                    cs.removed.insert(*out_point);
                }
                Some(entry) => tracing::warn!(
                    outpoint = %out_point,
                    status = ?entry.status,
                    "untrack_asset_lock: lock advanced past Built concurrently — leaving it tracked"
                ),
                None => {}
            }
        }
        cs
    }

    // NOTE: there is deliberately no `untrack_unproven_broadcast_asset_lock`
    // companion here. `Broadcast` records an attempt that was not definitely
    // rejected before dispatch, not that the network accepted it. A `Rejected`
    // verdict from a later attempt says only that attempt did not dispatch
    // (with the production `SpvBroadcaster`: an unstarted client or zero
    // connected peers), so it cannot prove that no earlier attempt reached the
    // network. Removing the row would therefore discard tracking for a
    // possibly-mined asset lock during an ordinary offline relaunch.
    // `resume_asset_lock` surfaces the typed error and leaves the row untouched.

    /// Mark a tracked asset lock as
    /// [`Consumed`](AssetLockStatus::Consumed) after a successful
    /// identity registration or top-up.
    ///
    /// Two-sided semantics:
    ///
    /// 1. **In-memory** (`tracked_asset_locks`) — the entry is
    ///    removed. The wallet has no further use for a consumed lock
    ///    (proof is one-shot, status will never advance again), so
    ///    keeping it in memory just costs heap.
    /// 2. **Persisted** (`PersistentAssetLock` on the Swift side) —
    ///    the row is retained with `status = Consumed`. Historical
    ///    UI lookups (e.g. the Transactions list mapping a funding
    ///    tx row back to its locked amount) need this row to
    ///    survive consumption.
    ///
    /// The changeset carries only `asset_locks` (with the consumed
    /// entry). It deliberately does NOT populate `removed`: that set
    /// drives the Swift persister to delete the row, which would
    /// undo (2). Apply-side replay in `apply.rs` detects the
    /// `Consumed` status and drops the in-memory entry on the
    /// Rust side, mirroring this method's runtime behavior.
    ///
    /// Distinguishes three outcomes via the result:
    ///
    /// - `Ok(changeset)` with a populated `asset_locks` entry — the
    ///   lock was tracked and is now `Consumed`. The changeset has
    ///   ALREADY been queued for persistence before return; the value
    ///   is surfaced for tests / future internal callers that want to
    ///   inspect the diff.
    /// - `Ok(empty changeset)` — the lock is already marked consumed,
    ///   or was never tracked. Idempotent; nothing queued.
    /// - `Err(WalletNotFound)` — the wallet id is unknown to the
    ///   manager. Always a programmer error / stale handle.
    ///
    /// **Why queue internally** (unlike `track_asset_lock` /
    /// `advance_asset_lock_status`, which return a changeset and let
    /// the caller queue it): `queue_asset_lock_changeset` is
    /// `pub(super)` to the `asset_lock` module, so the only callers
    /// of `consume_asset_lock` — the identity registration and
    /// top-up flows in `wallet/identity/network/registration.rs` —
    /// can't queue the changeset themselves. The other mutators are
    /// only called from inside `asset_lock/build.rs`, which IS in
    /// the module and queues at the call site. Queueing here closes
    /// the gap without widening the `pub(super)` visibility.
    pub(crate) async fn consume_asset_lock(
        &self,
        out_point: &OutPoint,
    ) -> Result<AssetLockChangeSet, PlatformWalletError> {
        // Build the changeset under the write lock, then release the
        // lock before queueing — `queue_asset_lock_changeset` calls
        // the persister synchronously and we don't want to hold the
        // wallet-manager write lock across that.
        let cs = {
            let mut wm = self.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            self.consume_asset_lock_in(info, out_point)?
        };
        self.queue_asset_lock_changeset(cs.clone());
        Ok(cs)
    }

    /// The row [`Self::consume_asset_lock_in`] would store for `out_point`, with nothing
    /// changed: for a caller that stores it in one changeset with something else and
    /// applies the consumption to memory only once that store succeeded. Empty for a lock
    /// already consumed or not tracked; a wallet drain's lock is refused as there.
    pub(crate) fn consumed_asset_lock_row(
        &self,
        info: &PlatformWalletInfo,
        out_point: &OutPoint,
    ) -> Result<AssetLockChangeSet, PlatformWalletError> {
        let mut cs = AssetLockChangeSet::default();
        match info.tracked_asset_locks.get(out_point) {
            Some(entry) if entry.operation_id.is_some() => {
                return Err(PlatformWalletError::Persistence(
                    "wallet drains require authenticated completion through drain reconciliation"
                        .into(),
                ));
            }
            Some(entry) if !entry.status.is_consumed() => {
                let mut consumed = entry.clone();
                consumed.status = AssetLockStatus::Consumed;
                consumed.proof = None;
                cs.asset_locks.insert(*out_point, (&consumed).into());
            }
            _ => {}
        }
        Ok(cs)
    }

    /// [`Self::consume_asset_lock`] on a wallet `info` the caller holds under the wallet
    /// manager's write lock, for a caller that decides the consumption and something else
    /// (which wallet generation it is, what the wallet holds) under that one lock. Returns
    /// the changeset for the caller to queue ([`Self::queue_asset_lock_changeset`]); nothing
    /// is queued here.
    pub(crate) fn consume_asset_lock_in(
        &self,
        info: &mut PlatformWalletInfo,
        out_point: &OutPoint,
    ) -> Result<AssetLockChangeSet, PlatformWalletError> {
        let mut cs = AssetLockChangeSet::default();
        match info.tracked_asset_locks.get_mut(out_point) {
            Some(entry) if entry.operation_id.is_some() => {
                return Err(PlatformWalletError::Persistence(
                    "wallet drains require authenticated completion through drain reconciliation"
                        .into(),
                ));
            }
            Some(entry) if !entry.status.is_consumed() => {
                entry.status = AssetLockStatus::Consumed;
                entry.proof = None; // one-shot — never relevant after consumption
                cs.asset_locks.insert(*out_point, (&*entry).into());
                // A tombstone is beyond rejected-build cleanup, so no
                // resume claim — active or sticky — has anything left
                // to exclude. Same release `advance_asset_lock_status`
                // performs when a row leaves `Built`.
                self.resume_dispatch_claims
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(out_point);
            }
            Some(_) => {
                tracing::debug!(
                    outpoint = %out_point,
                    "consume_asset_lock: outpoint is already consumed"
                );
            }
            None => {
                tracing::warn!(
                    outpoint = %out_point,
                    "consume_asset_lock: outpoint was never tracked"
                );
            }
        }
        Ok(cs)
    }

    /// Record that Platform reported an asset lock as already consumed without
    /// claiming authenticated Platform-side completion.
    ///
    /// The supplied proof must be a Core-chain-authenticated ChainLock proof.
    /// The row moves to [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain),
    /// whose contract is deliberately nonterminal: Core finality is known, but
    /// Platform consumption is not. The proof is retained so a future explicit
    /// recovery remains possible. A row already consumed is left as it is and
    /// the call fails as [`PlatformWalletError::AssetLockAlreadyConsumed`].
    ///
    /// Unlike the ordinary queued status updates, this user-visible recovery
    /// marker is stored and flushed synchronously. A failure rolls back the
    /// in-memory mutation only when the backend has not committed the store and
    /// did not retain a transient retry buffer. Before mutating, the backend
    /// must attest atomic tracked-asset-lock persistence.
    pub(crate) async fn mark_asset_lock_consumption_unknown(
        &self,
        out_point: &OutPoint,
        chain_proof: dpp::prelude::AssetLockProof,
    ) -> Result<AssetLockChangeSet, PlatformWalletError> {
        if !matches!(&chain_proof, dpp::prelude::AssetLockProof::Chain(_)) {
            return Err(PlatformWalletError::AssetLockProofWait(format!(
                "Asset lock {} cannot enter consumption-unknown state without a ChainLock proof",
                out_point
            )));
        }

        let capabilities = self.persister.persistence_capabilities();
        let required = PersistenceCapabilities::ASSET_LOCK_RECONCILIATION;
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "asset-lock reconciliation requires persistence capabilities {:?} \
                 (missing mask 0x{:x})",
                missing.names(),
                missing.bits(),
            )));
        }

        let (previous, candidate, cs) = {
            let mut wm = self.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let entry = info
                .tracked_asset_locks
                .get_mut(out_point)
                .ok_or_else(|| PlatformWalletError::AssetLockNotTracked(*out_point))?;
            // A tombstone is absorbing here as in `advance_asset_lock_status`:
            // another consumer of this lock may have recorded its spend while
            // this report was on its way, and an unauthenticated report never
            // takes that record back.
            if entry.status.is_consumed() {
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
            }
            let previous = entry.clone();
            entry.status = AssetLockStatus::RecoveredFromChain;
            entry.proof = Some(chain_proof);
            let candidate = entry.clone();
            let mut cs = AssetLockChangeSet::default();
            cs.asset_locks.insert(*out_point, (&*entry).into());
            (previous, candidate, cs)
        };

        // Durable only once no other flush of the wallet's records can have
        // dropped the row (`WalletPersister::store_durably`). The row is
        // rolled back in memory only when it is gone for good: a transient
        // failure keeps it buffered, and a flush still unsettled may yet
        // write it. A backend that commits the store in one step refuses it
        // before staging anything, so its refusal leaves nothing to write
        // later, whatever its kind.
        let refusal_stages_nothing = self.persister.offers_store_and_commit();
        let persist_failure = match self.persister.store_durably(PlatformWalletChangeSet {
            asset_locks: Some(cs.clone()),
            ..Default::default()
        }) {
            Err(not_durable) => {
                let may_rollback = match &not_durable {
                    NotDurable::Store(error) => refusal_stages_nothing || !error.is_transient(),
                    NotDurable::Flush(error) => !error.is_transient(),
                    NotDurable::Lost => true,
                    NotDurable::OtherFlushUnsettled => false,
                };
                Some((not_durable.to_string(), may_rollback))
            }
            // The store was the commit, so the flush only notifies the host:
            // its failure is reported and takes nothing back.
            Ok(()) if self.persister.store_commits_inline() => self
                .persister
                .flush()
                .err()
                .map(|error| (error.to_string(), false)),
            Ok(()) => None,
        };
        if let Some((error, may_rollback)) = persist_failure {
            if !may_rollback {
                return Err(PlatformWalletError::Persistence(error));
            }
            let mut wm = self.wallet_manager.write().await;
            if let Some(current) = wm
                .get_wallet_info_mut(&self.wallet_id)
                .and_then(|info| info.tracked_asset_locks.get_mut(out_point))
            {
                // Do not overwrite a concurrent lifecycle advance. Roll back
                // only while the exact candidate written above is still live.
                if current.status == candidate.status && current.proof == candidate.proof {
                    *current = previous;
                }
            }
            return Err(PlatformWalletError::Persistence(error));
        }

        Ok(cs)
    }

    /// Advance the status of a tracked asset lock and optionally attach the proof.
    ///
    /// Returns an [`AssetLockChangeSet`] carrying a full snapshot of the
    /// updated entry.
    ///
    /// [`Consumed`](AssetLockStatus::Consumed) is absorbing: a tombstone is
    /// never overwritten, and the attempt fails as
    /// [`PlatformWalletError::AssetLockAlreadyConsumed`]. A resume snapshots
    /// the row and then suspends — on the transport, the send and the proof
    /// wait — and an explicit funding flow can consume the very same lock in
    /// that interval. Letting the stale resume land its `Broadcast` /
    /// `InstantSendLocked` / `ChainLocked` afterwards would resurrect a
    /// spent lock in memory, and the wallet would offer it for reuse until
    /// the next restart or reconciliation put the tombstone back.
    pub(crate) async fn advance_asset_lock_status(
        &self,
        out_point: &OutPoint,
        new_status: AssetLockStatus,
        proof: Option<dpp::prelude::AssetLockProof>,
    ) -> Result<AssetLockChangeSet, PlatformWalletError> {
        self.advance_asset_lock_status_if(out_point, |_| true, new_status, proof)
            .await
            .map(|advanced| advanced.expect("an unconditional advance always applies"))
    }

    /// [`advance_asset_lock_status`](Self::advance_asset_lock_status) gated
    /// on the row's CURRENT status: the transition applies only when
    /// `expected(&current)` holds, and returns `Ok(None)` — row untouched —
    /// when it does not. `Consumed` stays absorbing regardless of the
    /// predicate.
    ///
    /// For a transition whose evidence is bound to a particular prior state.
    /// A `Built` → `Broadcast` advance records an attempt that was not
    /// definitely rejected before dispatch. A row that a concurrent flow has
    /// meanwhile carried to a proof-bearing status must not be regressed to;
    /// the predicate is therefore "still `Built`".
    pub(crate) async fn advance_asset_lock_status_if(
        &self,
        out_point: &OutPoint,
        expected: impl FnOnce(&AssetLockStatus) -> bool,
        new_status: AssetLockStatus,
        proof: Option<dpp::prelude::AssetLockProof>,
    ) -> Result<Option<AssetLockChangeSet>, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let entry = info.tracked_asset_locks.get_mut(out_point).ok_or_else(|| {
            PlatformWalletError::AssetLockProofWait(format!(
                "Asset lock {} is not tracked",
                out_point
            ))
        })?;
        if entry.status.is_consumed() {
            tracing::warn!(
                outpoint = %out_point,
                attempted = ?new_status,
                "advance_asset_lock_status: the lock was consumed while this \
                 transition was in flight; keeping the tombstone"
            );
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
        }
        if new_status == AssetLockStatus::DrainCompleted
            || (entry.operation_id.is_some() && new_status == AssetLockStatus::Consumed)
        {
            return Err(PlatformWalletError::Persistence(
                "wallet drains require authenticated completion through drain reconciliation"
                    .into(),
            ));
        }
        if !expected(&entry.status) {
            tracing::info!(
                outpoint = %out_point,
                current = ?entry.status,
                attempted = ?new_status,
                "advance_asset_lock_status: the row moved on while this \
                 transition was in flight; leaving it where it is"
            );
            return Ok(None);
        }
        entry.status = new_status;
        if proof.is_some() {
            entry.proof = proof;
        }

        let mut cs = AssetLockChangeSet::default();
        cs.asset_locks.insert(*out_point, (&*entry).into());
        if entry.status != AssetLockStatus::Built {
            // The status now excludes rejected-build cleanup on its own.
            // Clear both active claims and sticky claims left by cancelled
            // resumes; their eventual drops tolerate the absent entry.
            self.resume_dispatch_claims
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(out_point);
        }
        Ok(Some(cs))
    }

    /// [`advance_asset_lock_status_if`](Self::advance_asset_lock_status_if)
    /// that also CLEARS the row's proof.
    ///
    /// The sibling treats `None` as "leave the proof alone", which every other
    /// caller wants. Dropping a proof is its own intent — a row whose proof
    /// Platform refused must not keep it, or the next resume replays it — so it
    /// gets its own entry point rather than a flag on that one.
    pub(crate) async fn advance_asset_lock_status_clearing_proof_if(
        &self,
        out_point: &OutPoint,
        expected: impl FnOnce(&AssetLockStatus) -> bool,
        new_status: AssetLockStatus,
    ) -> Result<Option<AssetLockChangeSet>, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let entry = info.tracked_asset_locks.get_mut(out_point).ok_or_else(|| {
            PlatformWalletError::AssetLockProofWait(format!(
                "Asset lock {} is not tracked",
                out_point
            ))
        })?;
        if entry.status.is_consumed() {
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
        }
        if new_status == AssetLockStatus::DrainCompleted
            || (entry.operation_id.is_some() && new_status == AssetLockStatus::Consumed)
        {
            return Err(PlatformWalletError::Persistence(
                "wallet drains require authenticated completion through drain reconciliation"
                    .into(),
            ));
        }
        if !expected(&entry.status) {
            return Ok(None);
        }
        entry.status = new_status;
        entry.proof = None;

        let mut cs = AssetLockChangeSet::default();
        cs.asset_locks.insert(*out_point, (&*entry).into());
        Ok(Some(cs))
    }

    /// Whether a rejected submission needs its persisted Chain proof taken
    /// off the row: the proof submitted was a ChainLock proof, and Platform
    /// rejected it because the transaction is not in a block at or below its
    /// height.
    ///
    /// An InstantSend submission is not this shape, and any other rejection
    /// says nothing about the proof's height.
    pub(crate) fn rejected_chain_proof_needs_invalidation(
        submitted: &dpp::prelude::AssetLockProof,
        error: &dash_sdk::Error,
    ) -> bool {
        matches!(submitted, dpp::prelude::AssetLockProof::Chain(_))
            && crate::error::is_asset_lock_proof_transaction_height_invalid(error)
    }

    /// Take a rejected Chain proof off a `ChainLocked` or `RecoveredFromChain`
    /// row and put the row on whatever the wallet's own record can still
    /// support.
    ///
    /// Defence in depth: a looked-up height is only used once the SPV header
    /// chain and the block's merkle root confirm the transaction, but Platform
    /// judges the proof from its own Core view, which can disagree (a reorg, a
    /// lagging node). The proof is persisted before it is submitted, so left in
    /// place [`validate_or_upgrade_proof`](Self::validate_or_upgrade_proof)
    /// would hand the same rejected proof back on every later resume.
    ///
    /// The replacement comes from the record, not from the caller: a
    /// zero-timeout [`wait_for_proof`](Self::wait_for_proof) reads what local
    /// finality supports right now.
    ///
    /// - an InstantSend proof — the row goes back to `InstantSendLocked` and
    ///   the next resume runs the height lookup again;
    /// - a *different* Chain proof — the row keeps `ChainLocked` with that one;
    /// - the same proof, or none at all — the row drops to `Broadcast` with no
    ///   proof, which is the arm that rebuilds a proof from scratch
    ///   (`sync::recovery`'s `(Broadcast, None)`).
    ///
    /// A `RecoveredFromChain` row keeps its status, which says Platform-side
    /// consumption is unknown: it takes a *different* Chain proof from the
    /// record, or otherwise loses the proof, which sends the next resume
    /// through its proof-less arm (the record, then the mined-height lookup).
    ///
    /// Best-effort by design: a row at any other status is left alone, and no
    /// failure here is propagated — the caller still returns Platform's
    /// rejection.
    ///
    /// Every funding flow that submits a ChainLock proof calls this on a
    /// rejection: the proof may be one it upgraded and persisted itself
    /// ([`upgrade_to_persisted_chain_lock_proof`](Self::upgrade_to_persisted_chain_lock_proof))
    /// or one a resume loaded from the row.
    pub(crate) async fn invalidate_rejected_chain_proof(
        &self,
        out_point: &OutPoint,
        submitted: &dpp::prelude::AssetLockProof,
        error: &dash_sdk::Error,
    ) {
        if !Self::rejected_chain_proof_needs_invalidation(submitted, error) {
            return;
        }

        let current = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .and_then(|info| info.tracked_asset_locks.get(out_point))
                .map(|lock| lock.status.clone())
        };
        let from_record = self
            .wait_for_proof(out_point, Some(std::time::Duration::ZERO))
            .await
            .ok();
        let (expected, status, replacement) = match (current, &from_record) {
            (
                Some(AssetLockStatus::ChainLocked),
                Some(proof @ dpp::prelude::AssetLockProof::Instant(_)),
            ) => (
                AssetLockStatus::ChainLocked,
                AssetLockStatus::InstantSendLocked,
                Some(proof.clone()),
            ),
            (
                Some(
                    current @ (AssetLockStatus::ChainLocked | AssetLockStatus::RecoveredFromChain),
                ),
                Some(proof @ dpp::prelude::AssetLockProof::Chain(_)),
            ) if proof != submitted => (current.clone(), current, Some(proof.clone())),
            // The record offers nothing better than the proof Platform just
            // refused, so drop the proof rather than keep replaying it.
            (Some(AssetLockStatus::ChainLocked), _) => (
                AssetLockStatus::ChainLocked,
                AssetLockStatus::Broadcast,
                None,
            ),
            (Some(AssetLockStatus::RecoveredFromChain), _) => (
                AssetLockStatus::RecoveredFromChain,
                AssetLockStatus::RecoveredFromChain,
                None,
            ),
            (current, _) => {
                tracing::warn!(
                    outpoint = %out_point,
                    status = ?current,
                    "Platform rejected the ChainLock proof's height, but the row is neither \
                     ChainLocked nor RecoveredFromChain; leaving it alone"
                );
                return;
            }
        };

        let advanced = match &replacement {
            Some(proof) => {
                self.advance_asset_lock_status_if(
                    out_point,
                    |current| *current == expected,
                    status.clone(),
                    Some(proof.clone()),
                )
                .await
            }
            // Nothing better to put there: the refused proof has to go, which
            // the sibling above would not do.
            None => {
                self.advance_asset_lock_status_clearing_proof_if(
                    out_point,
                    |current| *current == expected,
                    status.clone(),
                )
                .await
            }
        };
        match advanced {
            Ok(Some(cs)) => {
                self.queue_asset_lock_changeset(cs);
                tracing::warn!(
                    outpoint = %out_point,
                    new_status = ?status,
                    replaced_with_record_proof = replacement.is_some(),
                    "Platform rejected the ChainLock proof's height; the row was taken off it"
                );
            }
            Ok(None) => {
                tracing::warn!(
                    outpoint = %out_point,
                    "Platform rejected the ChainLock proof's height, but the row had already \
                     moved off {expected:?}; leaving it alone"
                );
            }
            Err(e) => {
                tracing::warn!(
                    outpoint = %out_point,
                    error = %e,
                    "could not take the row off the rejected ChainLock proof"
                );
            }
        }
    }
}
