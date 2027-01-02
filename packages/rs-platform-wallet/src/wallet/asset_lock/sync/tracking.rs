//! Asset lock state management: tracking, removing, and advancing status.

use crate::broadcaster::TransactionBroadcaster;
use crate::WalletResult;
use dashcore::OutPoint;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, MutexGuard, PoisonError};

use crate::changeset::changeset::AssetLockChangeSet;
use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::changeset::ShieldedRecipientRaw;
use crate::changeset::core_bridge::linked_lock_coins;
use crate::changeset::Merge;
use crate::changeset::PersistenceCapabilities;
use crate::changeset::PersistenceErrorKind;
use crate::changeset::PlatformAddressRecipients;
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use dpp::prelude::{AssetLockProof, Identifier};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::super::manager::AssetLockManager;
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};

/// `changes` to store, with the Core coins of every lock they end. An ended row can be left out of
/// the next load, and then nothing but the stored coins keeps the lock's inputs spent.
pub(in crate::wallet::asset_lock) fn with_coins_of_ended_locks(
    info: &PlatformWalletInfo,
    changes: AssetLockChangeSet,
) -> PlatformWalletChangeSet {
    let ended = changes
        .asset_locks
        .iter()
        .filter(|(_, entry)| entry.status.is_consumed())
        .map(|(out_point, _)| out_point.txid);
    let core = linked_lock_coins(info, ended);
    PlatformWalletChangeSet {
        core: (!core.is_empty()).then_some(core),
        asset_locks: Some(changes),
        ..Default::default()
    }
}

/// One resume's hold on an outpoint's cleanup-exclusion window.
pub(crate) struct ResumeDispatchClaim<'a> {
    claims: &'a std::sync::Mutex<BTreeMap<OutPoint, usize>>,
    out_point: OutPoint,
    release_on_drop: bool,
}

impl ResumeDispatchClaim<'_> {
    pub(crate) fn preserve_on_drop(&mut self) {
        self.release_on_drop = false;
    }

    pub(crate) fn release_on_drop(&mut self) {
        self.release_on_drop = true;
    }
}

impl Drop for ResumeDispatchClaim<'_> {
    fn drop(&mut self) {
        if !self.release_on_drop {
            return;
        }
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
    pub(crate) fn claim_resume_dispatch(&self, out_point: OutPoint) -> ResumeDispatchClaim<'_> {
        *self
            .operations
            .resume_dispatch_claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(out_point)
            .or_insert(0) += 1;
        ResumeDispatchClaim {
            claims: &self.operations.resume_dispatch_claims,
            out_point,
            release_on_drop: true,
        }
    }

    pub(crate) fn resume_cleanup_excluded(&self, out_point: &OutPoint) -> bool {
        self.operations
            .resume_dispatch_claims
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
        let info = self.core.read_info().await.ok()?;
        info.tracked_asset_locks
            .get(out_point)
            .map(TrackedResumeMetadata::of)
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_minimum_recipient_credits(
        &self,
        out_point: &OutPoint,
    ) -> Option<u64> {
        self.tracked_resume_metadata(out_point)
            .await?
            .minimum_recipient_credits
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_operation_id(&self, out_point: &OutPoint) -> Option<[u8; 16]> {
        let info = self.core.read_info().await.ok()?;
        info.tracked_asset_locks
            .get(out_point)
            .and_then(|lock| lock.operation_id)
    }

    /// The Platform addresses a tracked external Platform-address funding was
    /// built to pay, if its row recorded them (see
    /// [`TrackedAssetLock::platform_address_recipients`]).
    pub async fn tracked_platform_address_recipients(
        &self,
        out_point: &OutPoint,
    ) -> Option<PlatformAddressRecipients> {
        let info = self.core.read_info().await.ok()?;
        info.tracked_asset_locks
            .get(out_point)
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
    /// before offering another identity. One write leaves it open: when the
    /// store could not settle its commit
    /// ([`PersistenceErrorKind::Unsettled`](crate::changeset::PersistenceErrorKind::Unsettled)),
    /// the message says so, and a restart may find this recipient until the
    /// same or another one is assigned.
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
    ) -> WalletResult<()> {
        self.require_identity_recipient_persistence()?;
        // The caller may have awaited a Platform lookup since it took its
        // handle, and a replacement generation can track a lock at the same
        // outpoint (one it restored from the store): assigning there would make
        // a later resume pay this caller's identity from the replacement's
        // lock. The generation's lifecycle gate is held from the check through
        // the publication, taken before the manager lock as teardown takes
        // them, so a removal cannot land between them.
        let _lifecycle = generation.payment_guard().await;
        let _serial = self.operations.recipient_assignment_serial.lock().await;
        {
            let info = self
                .core
                .read_info()
                .await
                .ok()
                .filter(|info| Arc::ptr_eq(&info.generation, generation))
                .ok_or_else(|| {
                    PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
                })?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            check_identity_recipient_assignable(lock, identity, acknowledge_unknown_consumption)?;
        }
        self.persister
            .assign_asset_lock_identity_recipient(*out_point, identity)
            .map_err(|error| {
                let left = if error.kind() == Some(PersistenceErrorKind::Unsettled) {
                    "a restart may still find it, so assign the identity again"
                } else {
                    "nothing of it was stored"
                };
                PlatformWalletError::Persistence(format!(
                    "asset-lock identity recipient was not assigned, and {left}: {error}"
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
        let ledger = Arc::clone(self.core.ledger());
        let generation = Arc::clone(generation);
        let out_point = *out_point;
        tokio::spawn(async move {
            let mut state = ledger.write().await;
            let lock = state
                .as_mut()
                .ok()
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

    pub(crate) async fn track_asset_lock(&self, lock: TrackedAssetLock) -> AssetLockChangeSet {
        let mut state = self.core.write_info().await;
        let mut cs = AssetLockChangeSet::default();
        if let Ok(info) = state.as_mut() {
            let out_point = lock.out_point;
            // A build can recreate the outpoint of a lock that rejection cleanup removed, for
            // another recipient. The user was warned about that one, and may have agreed to pay
            // beside it, not beside this one.
            for of_the_earlier in [
                &self.operations.acknowledged_locks,
                &self.operations.refused_beside,
            ] {
                of_the_earlier
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&out_point);
            }
            cs.asset_locks.insert(out_point, (&lock).into());
            info.tracked_asset_locks.insert(out_point, lock);
        }
        cs
    }

    /// Remove a tracked asset lock whose funding transaction was
    /// definitively rejected at broadcast (never reached the network).
    pub(crate) async fn untrack_asset_lock(&self, out_point: &OutPoint) -> AssetLockChangeSet {
        let mut state = self.core.write_info().await;
        let cleanup_excluded = self.resume_cleanup_excluded(out_point);
        let mut cs = AssetLockChangeSet::default();
        if let Ok(info) = state.as_mut() {
            match info.tracked_asset_locks.get(out_point) {
                Some(_) if cleanup_excluded => tracing::warn!(
                    outpoint = %out_point,
                    "untrack_asset_lock: resume state excludes cleanup of this Built lock — \
                     leaving it tracked, since its transaction may already be live or \
                     committed to dispatch"
                ),
                Some(entry) if entry.status == AssetLockStatus::Built => {
                    info.untrack_lock(out_point);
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

    pub(crate) async fn consume_asset_lock(
        &self,
        out_point: &OutPoint,
    ) -> WalletResult<AssetLockChangeSet> {
        let (cs, changes) = {
            let mut info = self.core.write_info().await?;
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
                    self.operations
                        .resume_dispatch_claims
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
            let changes = with_coins_of_ended_locks(&info, cs.clone());
            (cs, changes)
        };
        self.queue_changeset(changes);
        Ok(cs)
    }

    /// Mark the lock at `out_point`, which Platform proved used, as [`AssetLockStatus::Consumed`]
    /// in `info`, the wallet's state the caller holds for writing. Returns the row for the caller
    /// to store, also when it was consumed already: the store of an earlier call may have failed.
    ///
    /// `None` when there is nothing to store: the wallet does not track the lock (an invitation's
    /// belongs to the wallet that made it), or the row ends in its own flow (a drain's, a refund's).
    pub(crate) fn consume_used_lock(
        &self,
        info: &mut PlatformWalletInfo,
        out_point: &OutPoint,
    ) -> Option<PlatformWalletChangeSet> {
        let entry = info.tracked_asset_locks.get_mut(out_point)?;
        if entry.operation_id.is_some() || entry.status.is_completion_receipt() {
            return None;
        }
        entry.status = AssetLockStatus::Consumed;
        entry.proof = None;
        let mut changes = AssetLockChangeSet::default();
        changes.asset_locks.insert(*out_point, (&*entry).into());
        self.release_resume_dispatch_claims(out_point);
        Some(with_coins_of_ended_locks(info, changes))
    }

    /// End the lock at `out_point` as [`AssetLockStatus::Refunded`] and make that durable. Called
    /// once a verified receipt shows that its refund executed, or again for a refund whose record
    /// did not reach the store ([`Self::refund_awaits_storage`]).
    ///
    /// Nothing can show this again later: Platform then only says that the lock is used, not for
    /// what. So the live row is final at once, which also keeps the lock from another dispatch,
    /// and a failed store is an error the caller sees. The refund is remembered until a call
    /// stores it.
    pub(crate) async fn record_asset_lock_refund(&self, out_point: &OutPoint) -> WalletResult<()> {
        let changes = {
            let mut changes = AssetLockChangeSet::default();
            let mut info = self.core.write_info().await?;
            let entry = info
                .tracked_asset_locks
                .get_mut(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            if !entry.status.is_consumed() {
                entry.status = AssetLockStatus::Refunded;
                entry.proof = None;
            } else if entry.status != AssetLockStatus::Refunded {
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
            }
            changes.asset_locks.insert(*out_point, (&*entry).into());
            with_coins_of_ended_locks(&info, changes)
        };
        self.release_resume_dispatch_claims(out_point);
        let stored = self.persister.store_or_owe(changes);
        let mut awaiting = self.refunds_awaiting_storage();
        match stored {
            Ok(()) => {
                awaiting.remove(out_point);
                Ok(())
            }
            Err(error) => {
                awaiting.insert(*out_point);
                Err(PlatformWalletError::Persistence(format!(
                    "Platform refunded asset lock {out_point} to this wallet, but the record of \
                     it could not be stored; ask for the refund again to store it, which sends \
                     nothing: {error}"
                )))
            }
        }
    }

    /// Whether a refund of the lock at `out_point` executed and its record is not stored yet.
    pub(crate) fn refund_awaits_storage(&self, out_point: &OutPoint) -> bool {
        self.refunds_awaiting_storage().contains(out_point)
    }

    fn refunds_awaiting_storage(&self) -> MutexGuard<'_, BTreeSet<OutPoint>> {
        self.operations
            .refunds_awaiting_storage
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) async fn mark_asset_lock_consumption_unknown(
        &self,
        out_point: &OutPoint,
        chain_proof: dpp::prelude::AssetLockProof,
    ) -> WalletResult<AssetLockChangeSet> {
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
            let mut info = self.core.write_info().await?;
            let entry = info
                .tracked_asset_locks
                .get_mut(out_point)
                .ok_or_else(|| PlatformWalletError::AssetLockNotTracked(*out_point))?;
            if entry.status.is_consumed() {
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
            }
            let previous = entry.clone();
            self.operations
                .reported_used
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(*out_point);
            entry.status = AssetLockStatus::RecoveredFromChain;
            entry.proof = Some(chain_proof);
            let candidate = entry.clone();
            let mut cs = AssetLockChangeSet::default();
            cs.asset_locks.insert(*out_point, (&*entry).into());
            (previous, candidate, cs)
        };

        if let Err(error) = self.persister.store(PlatformWalletChangeSet {
            asset_locks: Some(cs.clone()),
            ..Default::default()
        }) {
            let mut state = self.core.write_info().await;
            if let Some(current) = state
                .as_mut()
                .ok()
                .and_then(|info| info.tracked_asset_locks.get_mut(out_point))
            {
                // Do not overwrite a concurrent lifecycle advance. Roll back
                // only while the exact candidate written above is still live.
                if current.status == candidate.status && current.proof == candidate.proof {
                    *current = previous;
                }
            }
            return Err(PlatformWalletError::Persistence(error.to_string()));
        }
        // Not before: a caller whose store failed is told of that and not of the report, which then
        // must not let a new payment pass beside this lock. Nor when a proof contradicted the
        // report during the store: the row is no longer recovered then.
        if let Ok(info) = self.core.read_info().await {
            let is_as_reported = info
                .tracked_asset_locks
                .get(out_point)
                .is_some_and(|lock| lock.status == AssetLockStatus::RecoveredFromChain);
            if is_as_reported {
                self.told_used().insert(*out_point);
            }
        }

        Ok(cs)
    }

    /// The locks this wallet told the user are used, on the word of a node.
    pub(in crate::wallet::asset_lock) fn told_used(&self) -> MutexGuard<'_, BTreeSet<OutPoint>> {
        self.operations
            .told_used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Overwrite the status whatever the row holds. Tests use it to put a row in a state; no flow
    /// may, since a flow's write has to yield to what happened to the row meanwhile
    /// ([`AssetLockStatus::after_proof`]).
    #[cfg(test)]
    pub(crate) async fn advance_asset_lock_status(
        &self,
        out_point: &OutPoint,
        new_status: AssetLockStatus,
        proof: Option<AssetLockProof>,
    ) -> WalletResult<AssetLockChangeSet> {
        self.advance_asset_lock_status_with(out_point, |_| Some(new_status), proof)
            .await
            .map(|advanced| advanced.expect("an unconditional advance always applies"))
            .map(|changes| changes.asset_locks.unwrap_or_default())
    }

    pub(crate) async fn advance_asset_lock_status_if(
        &self,
        out_point: &OutPoint,
        expected: impl FnOnce(&AssetLockStatus) -> bool,
        new_status: AssetLockStatus,
        proof: Option<AssetLockProof>,
    ) -> WalletResult<Option<PlatformWalletChangeSet>> {
        self.advance_asset_lock_status_with(
            out_point,
            |row| expected(&row.status).then_some(new_status),
            proof,
        )
        .await
    }

    /// Record the proof a flow obtained for the lock it has driven since it read the row at
    /// `seen`, and store the row. The row's status follows
    /// [`AssetLockStatus::after_proof_in_flow`]; a row that moved on meanwhile is left as it is
    /// and nothing is stored. A consumed row is the error it always was.
    pub(crate) async fn record_flow_proof(
        &self,
        out_point: &OutPoint,
        seen: &AssetLockStatus,
        proof: &AssetLockProof,
    ) -> WalletResult<()> {
        let advanced = self
            .advance_asset_lock_status_with(
                out_point,
                |row| row.status.after_proof_in_flow(seen, proof),
                Some(proof.clone()),
            )
            .await?;
        if let Some(changes) = advanced {
            self.queue_changeset(changes);
        }
        Ok(())
    }

    /// Move the row to the status `decide` derives from the current row, attaching `proof` when
    /// there is one; a row that becomes consumed holds no proof any longer. `decide` runs under
    /// the write that applies its answer, so the row it reads cannot change before the write.
    /// `None` leaves the row as it is and returns `Ok(None)`. What it returns is all there is to
    /// store: a row that ends comes with its coins, read under the same write
    /// ([`with_coins_of_ended_locks`]).
    pub(crate) async fn advance_asset_lock_status_with(
        &self,
        out_point: &OutPoint,
        decide: impl FnOnce(&TrackedAssetLock) -> Option<AssetLockStatus>,
        proof: Option<AssetLockProof>,
    ) -> WalletResult<Option<PlatformWalletChangeSet>> {
        let mut info = self.core.write_info().await?;
        let entry = info.tracked_asset_locks.get_mut(out_point).ok_or_else(|| {
            PlatformWalletError::AssetLockProofWait(format!(
                "Asset lock {} is not tracked",
                out_point
            ))
        })?;
        if entry.status.is_consumed() {
            tracing::warn!(
                outpoint = %out_point,
                "advance_asset_lock_status: the lock was consumed while this \
                 transition was in flight; keeping the tombstone"
            );
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
        }
        // A resume's cleanup exclusion protects a `Built` row only. A row past `Built` drops it
        // here whether or not this write changes the row.
        if entry.status != AssetLockStatus::Built {
            self.release_resume_dispatch_claims(out_point);
        }
        let Some(new_status) = decide(entry) else {
            tracing::info!(
                outpoint = %out_point,
                current = ?entry.status,
                "advance_asset_lock_status: the row's current status takes no \
                 change from this transition; leaving it where it is"
            );
            return Ok(None);
        };
        if new_status.is_completion_receipt()
            || (entry.operation_id.is_some() && new_status == AssetLockStatus::Consumed)
        {
            return Err(PlatformWalletError::Persistence(
                "wallet drains and refunds require their own authenticated completion".into(),
            ));
        }
        entry.status = new_status;
        if entry.status.is_consumed() {
            entry.proof = None;
        } else if proof.is_some() {
            entry.proof = proof;
        }

        let mut cs = AssetLockChangeSet::default();
        cs.asset_locks.insert(*out_point, (&*entry).into());
        if entry.status != AssetLockStatus::Built {
            self.release_resume_dispatch_claims(out_point);
        }
        Ok(Some(with_coins_of_ended_locks(&info, cs)))
    }

    fn release_resume_dispatch_claims(&self, out_point: &OutPoint) {
        self.operations
            .resume_dispatch_claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(out_point);
    }

    pub(crate) async fn advance_asset_lock_status_clearing_proof_if(
        &self,
        out_point: &OutPoint,
        expected: impl FnOnce(&AssetLockStatus) -> bool,
        new_status: AssetLockStatus,
    ) -> WalletResult<Option<PlatformWalletChangeSet>> {
        let mut info = self.core.write_info().await?;
        let entry = info.tracked_asset_locks.get_mut(out_point).ok_or_else(|| {
            PlatformWalletError::AssetLockProofWait(format!(
                "Asset lock {} is not tracked",
                out_point
            ))
        })?;
        if entry.status.is_consumed() {
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
        }
        if new_status.is_completion_receipt()
            || (entry.operation_id.is_some() && new_status == AssetLockStatus::Consumed)
        {
            return Err(PlatformWalletError::Persistence(
                "wallet drains and refunds require their own authenticated completion".into(),
            ));
        }
        if !expected(&entry.status) {
            return Ok(None);
        }
        entry.status = new_status;
        entry.proof = None;

        let mut cs = AssetLockChangeSet::default();
        cs.asset_locks.insert(*out_point, (&*entry).into());
        Ok(Some(with_coins_of_ended_locks(&info, cs)))
    }

    pub(crate) fn rejected_chain_proof_needs_invalidation(
        submitted: &dpp::prelude::AssetLockProof,
        error: &dash_sdk::Error,
    ) -> bool {
        matches!(submitted, dpp::prelude::AssetLockProof::Chain(_))
            && crate::error::is_asset_lock_proof_transaction_height_invalid(error)
    }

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
            let info = self.core.read_info().await.ok();
            info.as_ref()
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
            Ok(Some(changes)) => {
                self.queue_changeset(changes);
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
) -> WalletResult<()> {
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
/// Its `Debug` leaves out every recipient: next to the outpoint a log line
/// carries, any of them would tie the public Core transaction to the identity,
/// shielded address or Platform addresses it pays, which the transaction
/// itself does not show.
#[derive(Clone)]
pub(crate) struct TrackedResumeMetadata {
    pub funding_type: AssetLockFundingType,
    pub identity_index: u32,
    pub amount_duffs: u64,
    pub status: AssetLockStatus,
    pub identity_recipient: Option<Identifier>,
    /// The Platform addresses an external Platform-address funding was built
    /// to pay. Absent for an owned funding, for one tracked before recipients
    /// were recorded, and for every other lock.
    pub platform_address_recipients: Option<PlatformAddressRecipients>,
    /// Minimum payout confirmed when building a wallet drain. Absent for legacy and other locks.
    pub minimum_recipient_credits: Option<u64>,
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
            .field("amount_duffs", &self.amount_duffs)
            .field("status", &self.status)
            .field("has_identity_recipient", &self.identity_recipient.is_some())
            .field(
                "has_platform_address_recipients",
                &self.platform_address_recipients.is_some(),
            )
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
            amount_duffs: lock.amount,
            status: lock.status.clone(),
            identity_recipient: lock.identity_recipient,
            platform_address_recipients: lock.platform_address_recipients.clone(),
            minimum_recipient_credits: lock.minimum_recipient_credits,
            shielded_recipient: lock.shielded_recipient,
            built_here_for_no_wallet_drain: lock.shielded_recipient.is_some()
                && lock.operation_id.is_none(),
        }
    }

    /// Whether `other` is the lock this row was, as far as a resume's
    /// authorization can tell: same role, same index, same identity,
    /// shielded or Platform-address recipients and confirmed minimum. A
    /// resume can move the status.
    /// The transaction and the amount are left out too: a row at the same
    /// outpoint carries the same txid, so the same transaction.
    pub(crate) fn same_lock_as(&self, other: &Self) -> bool {
        self.funding_type == other.funding_type
            && self.identity_index == other.identity_index
            && self.identity_recipient == other.identity_recipient
            && self.shielded_recipient == other.shielded_recipient
            && self.platform_address_recipients == other.platform_address_recipients
            && self.minimum_recipient_credits == other.minimum_recipient_credits
    }
}

/// Approves or refuses a resume of the tracked row it is shown
/// ([`AssetLockManager::resume_authorized_asset_lock`]).
pub(crate) type ResumeAuthorization<'a> =
    dyn Fn(&TrackedResumeMetadata) -> WalletResult<()> + Send + Sync + 'a;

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
                minimum_recipient_credits: None,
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
            amount_duffs: 1_000_000,
            status: AssetLockStatus::Built,
            identity_recipient: Some(Identifier::from([0xab; 32])),
            platform_address_recipients: Some(
                PlatformAddressRecipients::new(
                    [(dpp::address_funds::PlatformAddress::P2pkh([0xef; 20]), None)].into(),
                )
                .expect("one remainder recipient"),
            ),
            minimum_recipient_credits: None,
            shielded_recipient: Some([0xcd; SHIELDED_RECIPIENT_SIZE]),
            built_here_for_no_wallet_drain: true,
        };
        let shown = format!("{row:?}");
        assert!(shown.contains("has_identity_recipient: true"), "{shown}");
        assert!(shown.contains("has_shielded_recipient: true"), "{shown}");
        assert!(
            shown.contains("has_platform_address_recipients: true"),
            "{shown}"
        );
        for byte in ["171", "205", "239", "ab", "cd", "ef", "AB", "CD", "EF"] {
            assert!(!shown.contains(byte), "{byte} in {shown}");
        }
    }
}
