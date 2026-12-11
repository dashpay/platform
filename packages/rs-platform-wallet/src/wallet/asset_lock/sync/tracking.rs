//! Asset lock state management: tracking, removing, and advancing status.

use crate::broadcaster::TransactionBroadcaster;
use dashcore::OutPoint;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::changeset::changeset::AssetLockChangeSet;
use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::changeset::ShieldedRecipientRaw;
use crate::changeset::PersistenceCapabilities;
use crate::changeset::PlatformAddressRecipients;
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::persister::NotDurable;
use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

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
    pub(crate) fn resume_cleanup_excluded(&self, out_point: &OutPoint) -> bool {
        self.resume_dispatch_claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(out_point)
    }

    /// Snapshot the funding role, bound index, status and recorded identity
    /// used to authorize an existing-lock resume. Taking them under one read
    /// lock avoids a role/status time-of-check/time-of-use split in the
    /// resolver.
    pub(crate) async fn tracked_resume_metadata(
        &self,
        out_point: &OutPoint,
    ) -> Option<TrackedResumeMetadata> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .map(TrackedResumeMetadata::of)
    }

    /// The wallet-drain operation a tracked lock belongs to, if any.
    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_operation_id(&self, out_point: &OutPoint) -> Option<[u8; 16]> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .and_then(|lock| lock.operation_id)
    }

    /// The Platform addresses a tracked external Platform-address funding was
    /// built to pay, if its row recorded them (see
    /// [`TrackedAssetLock::platform_address_recipients`]).
    pub async fn tracked_platform_address_recipients(
        &self,
        out_point: &OutPoint,
    ) -> Option<PlatformAddressRecipients> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .and_then(|lock| lock.platform_address_recipients.clone())
    }

    /// Assign the identity an unbound identity top-up lock pays, for a lock
    /// that records none (see [`TrackedAssetLock::is_unassigned_identity_top_up`]):
    /// one rebuilt from the chain after a restore or recovered from a host's
    /// record, whose credit output names no identity. The user chooses the identity; afterwards a resume pays it
    /// and refuses any other, exactly as for a lock built with a recipient.
    /// Callers outside the crate go through
    /// `IdentityWallet::assign_identity_top_up_recipient`, which first checks
    /// that Platform knows the identity.
    ///
    /// Refused on a backend that cannot keep the assignment
    /// ([`PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS`]). Only an
    /// unbound top-up lock that is not consumed can be assigned
    /// ([`PlatformWalletError::AssetLockAlreadyConsumed`] otherwise). Every
    /// build of an unbound lock records its recipient, so one without a
    /// recipient was not built with one, and Platform may already have used
    /// it whatever its status: it is assigned only when the caller
    /// acknowledges that (`acknowledge_unknown_consumption`), and is
    /// [`PlatformWalletError::AssetLockConsumptionUnknown`] otherwise. Platform
    /// uses an outpoint once, so a lock it already used is refused there and
    /// the resume reports it consumed: the acknowledgement risks no second
    /// payment, only the user's choice of identity.
    ///
    /// The recipient alone is written, by the backend at once
    /// ([`PlatformWalletPersistence::assign_asset_lock_identity_recipient`](crate::changeset::PlatformWalletPersistence::assign_asset_lock_identity_recipient)),
    /// never a snapshot of the row: a proof or status sync recorded meanwhile
    /// stays, and a lock the backend no longer stores (a sweep) is refused
    /// rather than written back. Only once it is committed is it recorded in
    /// memory, where a resume reads it, and only on a lock that is still
    /// tracked and assignable: a lock swept meanwhile is
    /// [`PlatformWalletError::AssetLockNotTracked`]. A refused backend write
    /// ([`PlatformWalletError::Persistence`]) stored nothing of this call, in
    /// memory or in the backend, but the backend may already record another
    /// recipient (it refuses to overwrite one). An error after the commit (the
    /// lock swept, consumed, or recording another recipient by then) leaves
    /// the recipient stored. After any error the caller reads the tracked lock
    /// before offering another identity.
    ///
    /// `generation` is the caller's handle's wallet generation. A wallet
    /// removed, or re-created under its id, since the handle was taken is
    /// refused with [`PlatformWalletError::WalletRemovedBeforeSend`] and
    /// nothing is assigned or stored.
    pub(crate) async fn assign_identity_top_up_recipient(
        &self,
        out_point: &OutPoint,
        identity: Identifier,
        acknowledge_unknown_consumption: bool,
        generation: &Arc<WalletGeneration>,
    ) -> Result<(), PlatformWalletError> {
        self.require_identity_recipient_persistence()?;
        // The caller may have awaited a Platform lookup since it took its
        // handle, and a replacement generation can track a lock at the same
        // outpoint (one it restored from the store): assigning there would make
        // a later resume pay this caller's identity from the replacement's
        // lock. The generation's lifecycle gate is held from the check through
        // the publication, taken before the manager lock as teardown takes
        // them, so a removal cannot land between them.
        let _lifecycle = generation.payment_guard().await;
        let _serial = self.recipient_assignment_serial.lock().await;
        {
            let wm = self.wallet_manager.read().await;
            let lock = wm
                .get_wallet_info(&self.wallet_id)
                .filter(|info| Arc::ptr_eq(&info.generation, generation))
                .ok_or_else(|| {
                    PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id))
                })?
                .tracked_asset_locks
                .get(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            check_identity_recipient_assignable(lock, identity, acknowledge_unknown_consumption)?;
        }
        self.persister
            .assign_asset_lock_identity_recipient(*out_point, identity)
            .map_err(|error| {
                PlatformWalletError::Persistence(format!(
                    "asset-lock identity recipient was not assigned, and nothing of it was \
                     stored: {error}"
                ))
            })?;
        // The backend has committed the recipient, so it is published even if
        // this call is dropped while it waits for the manager lock: memory
        // would otherwise show no recipient where the store holds one, and a
        // resume would refuse the lock until a reload. A spawned task runs to
        // its end whatever happens to this future. While this call is not
        // dropped it is still under the lifecycle gate, so the generation
        // checked above is still the wallet's, and the serial gate keeps any
        // other assignment out; once dropped, the generation check below
        // still keeps a replacement wallet from taking the recipient. Nothing
        // else sets a recipient on a tracked lock but a build, which records
        // it with the row. Sync may have moved the lock meanwhile, or the row
        // may have been recreated for another recipient: it is published
        // only where it still applies.
        let wallet_manager = Arc::clone(&self.wallet_manager);
        let wallet_id = self.wallet_id;
        let generation = Arc::clone(generation);
        let out_point = *out_point;
        tokio::spawn(async move {
            let mut wm = wallet_manager.write().await;
            let lock = wm
                .get_wallet_info_mut(&wallet_id)
                .filter(|info| Arc::ptr_eq(&info.generation, &generation))
                .and_then(|info| info.tracked_asset_locks.get_mut(&out_point))
                .ok_or(PlatformWalletError::AssetLockNotTracked(out_point))?;
            if lock.status.is_consumed() {
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(out_point));
            }
            // The row may not be the one assigned: rejection cleanup can
            // remove that one and a build for another identity recreate the
            // same outpoint (same inputs and key, deterministic signing) with
            // its own recipient, which the store keeps. Never overwrite it.
            match lock.identity_recipient {
                Some(recorded) if recorded != identity => {
                    Err(assignment_recipient_mismatch(lock, recorded, identity))
                }
                _ => {
                    lock.identity_recipient = Some(identity);
                    Ok(())
                }
            }
        })
        .await
        .map_err(|error| {
            PlatformWalletError::AssetLockTransaction(format!(
                "the committed identity recipient of {out_point} was not published: {error}"
            ))
        })?
    }

    /// Track a new asset lock in memory, returning a changeset describing
    /// the inserted entry.
    ///
    /// If an entry already exists at `out_point`, it is overwritten.
    ///
    /// Only on `generation`, the one the lock was built on: the build awaits
    /// between its build and this insert, and a wallet re-created under the
    /// same id in that window must not be handed a lock it never built — it
    /// could resume it while the build reports the removal. On any other
    /// generation nothing is inserted and the changeset is empty.
    pub(crate) async fn track_asset_lock(
        &self,
        lock: TrackedAssetLock,
        generation: &Arc<WalletGeneration>,
    ) -> AssetLockChangeSet {
        let mut wm = self.wallet_manager.write().await;
        let mut cs = AssetLockChangeSet::default();
        if let Some(info) = wm
            .get_wallet_info_mut(&self.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, generation))
        {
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
            let mut cs = AssetLockChangeSet::default();
            match info.tracked_asset_locks.get_mut(out_point) {
                Some(entry) if entry.operation_id.is_some() => {
                    return Err(PlatformWalletError::Persistence(
                        "wallet drains require authenticated completion through drain reconciliation".into(),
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
            cs
        };
        self.queue_asset_lock_changeset(cs.clone());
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

/// Whether `lock` may be assigned `identity` as its recipient: an unconsumed
/// unbound top-up lock recording no identity, or this one already.
fn check_identity_recipient_assignable(
    lock: &TrackedAssetLock,
    identity: Identifier,
    acknowledge_unknown_consumption: bool,
) -> Result<(), PlatformWalletError> {
    if lock.funding_type != AssetLockFundingType::IdentityTopUpNotBound {
        return Err(not_an_unbound_top_up(
            lock.out_point,
            lock.funding_type,
            lock.identity_index,
        ));
    }
    if lock.status.is_consumed() {
        return Err(PlatformWalletError::AssetLockAlreadyConsumed(
            lock.out_point,
        ));
    }
    // A lock that already records this identity may be assigned it again; a
    // recipient-less one only when the caller acknowledges that Platform may
    // already have used it. Every build of an unbound lock records its
    // recipient, so a lock without one was not built here with one: it was
    // rebuilt from the chain, recovered from a host's record, or built before
    // recipients were recorded, and whether Platform used it is unknown
    // whatever its status.
    if lock.identity_recipient.is_none() && !acknowledge_unknown_consumption {
        return Err(PlatformWalletError::AssetLockConsumptionUnknown(
            lock.out_point,
        ));
    }
    match lock.identity_recipient {
        Some(recorded) if recorded != identity => {
            Err(assignment_recipient_mismatch(lock, recorded, identity))
        }
        _ => Ok(()),
    }
}

/// An assignment refused because `lock` records another identity. The lock
/// is named as held only while a resume can take it on, as on a resume: a
/// lock recovered from the chain is `MaybeSent`, with no held outpoint, and
/// the code and the recorded identity stay in the diagnostic.
fn assignment_recipient_mismatch(
    lock: &TrackedAssetLock,
    recorded: Identifier,
    requested: Identifier,
) -> PlatformWalletError {
    let error = PlatformWalletError::AssetLockIdentityRecipientMismatch {
        out_point: lock.out_point,
        recorded,
        requested,
    };
    if lock.status.is_resumable() {
        error
    } else {
        error.without_held_lock()
    }
}

/// The funding-mismatch error for an operation that needs an unbound identity
/// top-up lock (assigning or resuming to a recorded recipient) and was handed
/// a lock of another funding type.
pub(crate) fn not_an_unbound_top_up(
    out_point: OutPoint,
    funding_type: AssetLockFundingType,
    identity_index: u32,
) -> PlatformWalletError {
    PlatformWalletError::AssetLockFundingMismatch {
        out_point,
        expected_funding_type: AssetLockFundingType::IdentityTopUpNotBound,
        expected_identity_index: 0,
        actual_funding_type: funding_type,
        actual_identity_index: identity_index,
    }
}

/// What an existing-lock resume reads off a tracked row (see
/// [`AssetLockManager::tracked_resume_metadata`]).
///
/// Its `Debug` leaves out both recipients: next to the outpoint a log line
/// carries, either one would tie the public Core transaction to the identity
/// or shielded address it pays, which the transaction itself does not show.
#[derive(Clone)]
pub(crate) struct TrackedResumeMetadata {
    pub funding_type: AssetLockFundingType,
    pub identity_index: u32,
    pub status: AssetLockStatus,
    pub identity_recipient: Option<Identifier>,
    pub shielded_recipient: Option<ShieldedRecipientRaw>,
    /// Whether the lock is one this wallet built itself for a funding that is
    /// no wallet drain: its row carries the shielded recipient recorded when
    /// it was built, and no drain operation id. Read with the rest of the
    /// row: a row can be swept and reconstructed from the chain, which drops
    /// both, so two reads could pair a drain's recipient with the
    /// reconstructed row's missing operation id.
    pub built_here_for_no_wallet_drain: bool,
}

impl std::fmt::Debug for TrackedResumeMetadata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackedResumeMetadata")
            .field("funding_type", &self.funding_type)
            .field("identity_index", &self.identity_index)
            .field("status", &self.status)
            .field("has_identity_recipient", &self.identity_recipient.is_some())
            .field("has_shielded_recipient", &self.shielded_recipient.is_some())
            .field(
                "built_here_for_no_wallet_drain",
                &self.built_here_for_no_wallet_drain,
            )
            .finish()
    }
}

impl TrackedResumeMetadata {
    pub(crate) fn of(lock: &TrackedAssetLock) -> Self {
        Self {
            funding_type: lock.funding_type,
            identity_index: lock.identity_index,
            status: lock.status.clone(),
            identity_recipient: lock.identity_recipient,
            shielded_recipient: lock.shielded_recipient,
            built_here_for_no_wallet_drain: lock.shielded_recipient.is_some()
                && lock.operation_id.is_none(),
        }
    }

    /// Whether `other` is the lock this row was, as far as a resume's
    /// authorization can tell: same role, same index, same identity or
    /// shielded recipient. Status is left out; it is what a resume moves.
    /// The transaction is left out too: a row at the same outpoint carries
    /// the same txid, so the same transaction.
    pub(crate) fn same_lock_as(&self, other: &Self) -> bool {
        self.funding_type == other.funding_type
            && self.identity_index == other.identity_index
            && self.identity_recipient == other.identity_recipient
            && self.shielded_recipient == other.shielded_recipient
    }
}

/// Approves or refuses a resume of the tracked row it is shown
/// ([`AssetLockManager::resume_authorized_asset_lock`]).
pub(crate) type ResumeAuthorization<'a> =
    dyn Fn(&TrackedResumeMetadata) -> Result<(), PlatformWalletError> + Send + Sync + 'a;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changeset::SHIELDED_RECIPIENT_SIZE;

    /// An assignment that names another identity than the lock records names
    /// the lock as held only while a resume can take it on: a lock recovered
    /// from the chain is `MaybeSent`, with no held outpoint.
    #[test]
    fn should_name_a_lock_held_on_an_assignment_mismatch_only_while_it_is_resumable() {
        let out_point = OutPoint::new(dashcore::Txid::from_byte_array([0x31; 32]), 0);
        let recorded = Identifier::from([0x41; 32]);
        let requested = Identifier::from([0x42; 32]);
        for (status, expected) in [
            (
                AssetLockStatus::Broadcast,
                crate::PaymentDelivery::LockHeld(out_point),
            ),
            (
                AssetLockStatus::RecoveredFromChain,
                crate::PaymentDelivery::MaybeSent,
            ),
        ] {
            let lock = TrackedAssetLock {
                platform_address_recipients: None,
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: Some(recorded),
                out_point,
                transaction: dashcore::Transaction {
                    version: 3,
                    lock_time: 0,
                    input: Vec::new(),
                    output: Vec::new(),
                    special_transaction_payload: None,
                },
                account_index: 0,
                funding_type: AssetLockFundingType::IdentityTopUpNotBound,
                identity_index: 0,
                amount: 1_000_000,
                status: status.clone(),
                proof: None,
            };
            let error = check_identity_recipient_assignable(&lock, requested, true)
                .expect_err("the lock records another identity");
            assert!(
                matches!(
                    error.dispatched_source(),
                    PlatformWalletError::AssetLockIdentityRecipientMismatch { recorded: r, .. }
                        if *r == recorded
                ),
                "{status:?}: {error:?}"
            );
            assert_eq!(error.payment_delivery(), expected, "{status:?}");
        }
    }

    /// A resume snapshot's `Debug`, which the deferred-resume logs can carry
    /// next to the outpoint, never shows either recipient.
    #[test]
    fn should_leave_recipients_out_of_a_resume_snapshot_debug() {
        let row = TrackedResumeMetadata {
            funding_type: AssetLockFundingType::IdentityTopUpNotBound,
            identity_index: 0,
            status: AssetLockStatus::Built,
            identity_recipient: Some(Identifier::from([0xab; 32])),
            shielded_recipient: Some([0xcd; SHIELDED_RECIPIENT_SIZE]),
            built_here_for_no_wallet_drain: true,
        };
        let shown = format!("{row:?}");
        assert!(shown.contains("has_identity_recipient: true"), "{shown}");
        assert!(shown.contains("has_shielded_recipient: true"), "{shown}");
        for byte in ["171", "205", "ab", "cd", "AB", "CD"] {
            assert!(!shown.contains(byte), "{byte} in {shown}");
        }
    }
}
