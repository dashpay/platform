//! Asset lock state management: tracking, removing, and advancing status.

use crate::broadcaster::TransactionBroadcaster;
use dashcore::OutPoint;
use std::collections::BTreeMap;

use crate::changeset::changeset::AssetLockChangeSet;
use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::PersistenceCapabilities;
use crate::error::PlatformWalletError;
use crate::wallet::persister::NotDurable;

use super::super::manager::AssetLockManager;
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};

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

    fn resume_cleanup_excluded(&self, out_point: &OutPoint) -> bool {
        self.resume_dispatch_claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(out_point)
    }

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

    pub(crate) async fn built_here_for_no_wallet_drain(&self, out_point: &OutPoint) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .is_some_and(|lock| lock.shielded_recipient.is_some() && lock.operation_id.is_none())
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_operation_id(&self, out_point: &OutPoint) -> Option<[u8; 16]> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .and_then(|lock| lock.operation_id)
    }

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
    pub(crate) async fn untrack_asset_lock(&self, out_point: &OutPoint) -> AssetLockChangeSet {
        let mut wm = self.wallet_manager.write().await;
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

    pub(crate) async fn consume_asset_lock(
        &self,
        out_point: &OutPoint,
    ) -> Result<AssetLockChangeSet, PlatformWalletError> {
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
