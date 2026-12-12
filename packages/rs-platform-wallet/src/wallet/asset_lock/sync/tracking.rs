//! Asset lock state management: tracking, removing, and advancing status.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use dashcore::OutPoint;
use dpp::prelude::AssetLockProof;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::changeset::{AssetLockChangeSet, PlatformWalletChangeSet};
use crate::changeset::{PersistenceCapabilities, ShieldedRecipientRaw};
use crate::error::{is_asset_lock_proof_transaction_height_invalid, PlatformWalletError};
use crate::util::lock_unpoisoned;
use crate::wallet::persister::NotDurable;

use super::super::manager::AssetLockManager;
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};

/// One resume's hold on an outpoint's cleanup-exclusion window, preventing
/// `untrack_asset_lock` from removing a `Built` row while a resume may still
/// dispatch it or after an ambiguous cancellation.
pub(crate) struct ResumeDispatchClaim<'a> {
    claims: &'a Mutex<BTreeMap<OutPoint, usize>>,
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
        let mut claims = lock_unpoisoned(self.claims);
        if let Some(count) = claims.get_mut(&self.out_point) {
            *count -= 1;
            if *count == 0 {
                claims.remove(&self.out_point);
            }
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Claim `out_point`'s dispatch window while holding the wallet read guard
    /// used to snapshot the tracked row (serialized against `untrack_asset_lock`'s
    /// write guard).
    pub(crate) fn claim_resume_dispatch(&self, out_point: OutPoint) -> ResumeDispatchClaim<'_> {
        *lock_unpoisoned(&self.resume_dispatch_claims)
            .entry(out_point)
            .or_insert(0) += 1;
        ResumeDispatchClaim {
            claims: &self.resume_dispatch_claims,
            out_point,
            release_on_drop: true,
        }
    }

    fn resume_cleanup_excluded(&self, out_point: &OutPoint) -> bool {
        lock_unpoisoned(&self.resume_dispatch_claims).contains_key(out_point)
    }

    /// Atomically snapshot funding role, bound index, status, and recorded
    /// shielded recipient under one read lock.
    pub(crate) async fn tracked_resume_metadata(
        &self,
        out_point: &OutPoint,
    ) -> Option<(
        AssetLockFundingType,
        u32,
        AssetLockStatus,
        Option<ShieldedRecipientRaw>,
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

    /// True when the tracked lock carries a recorded shielded recipient and no
    /// drain operation id (both read under one guard).
    pub(crate) async fn built_here_for_no_wallet_drain(&self, out_point: &OutPoint) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .is_some_and(|lock| lock.shielded_recipient.is_some() && lock.operation_id.is_none())
    }

    /// The wallet-drain operation id a tracked lock belongs to, if any.
    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_operation_id(&self, out_point: &OutPoint) -> Option<[u8; 16]> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .and_then(|lock| lock.operation_id)
    }

    /// Track (or overwrite) an asset lock in memory and return its changeset.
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

    /// Remove a `Built` tracked lock whose broadcast was definitively rejected.
    /// Refuses removal (returning an empty changeset) if the row advanced past
    /// `Built` or has an active/sticky resume dispatch claim.
    pub(crate) async fn untrack_asset_lock(&self, out_point: &OutPoint) -> AssetLockChangeSet {
        let mut wm = self.wallet_manager.write().await;
        let cleanup_excluded = self.resume_cleanup_excluded(out_point);
        let mut cs = AssetLockChangeSet::default();
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            match info.tracked_asset_locks.get(out_point) {
                Some(_) if cleanup_excluded => tracing::warn!(
                    outpoint = %out_point,
                    "untrack_asset_lock: resume state excludes cleanup of Built lock"
                ),
                Some(entry) if entry.status == AssetLockStatus::Built => {
                    info.tracked_asset_locks.remove(out_point);
                    cs.removed.insert(*out_point);
                }
                Some(entry) => tracing::warn!(
                    outpoint = %out_point,
                    status = ?entry.status,
                    "untrack_asset_lock: lock advanced past Built concurrently"
                ),
                None => {}
            }
        }
        cs
    }

    /// Mark a tracked non-drain asset lock as `Consumed` and queue its changeset.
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
                        "wallet drains require authenticated completion through drain reconciliation"
                            .into(),
                    ));
                }
                Some(entry) if !entry.status.is_consumed() => {
                    entry.status = AssetLockStatus::Consumed;
                    entry.proof = None;
                    cs.asset_locks.insert(*out_point, (&*entry).into());
                    lock_unpoisoned(&self.resume_dispatch_claims).remove(out_point);
                }
                Some(_) => {
                    tracing::debug!(outpoint = %out_point, "consume_asset_lock: already consumed");
                }
                None => {
                    tracing::warn!(outpoint = %out_point, "consume_asset_lock: never tracked");
                }
            }
            cs
        };
        self.queue_asset_lock_changeset(cs.clone());
        Ok(cs)
    }

    /// Durably move a tracked lock to `RecoveredFromChain` with a ChainLock
    /// proof after an unauthenticated already-consumed report, rolling back in
    /// memory when the persistence failure guarantees nothing was staged/committed.
    pub(crate) async fn mark_asset_lock_consumption_unknown(
        &self,
        out_point: &OutPoint,
        chain_proof: AssetLockProof,
    ) -> Result<AssetLockChangeSet, PlatformWalletError> {
        if !matches!(&chain_proof, AssetLockProof::Chain(_)) {
            return Err(PlatformWalletError::AssetLockProofWait(format!(
                "Asset lock {out_point} cannot enter consumption-unknown state without a ChainLock proof"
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
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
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
            if may_rollback {
                let mut wm = self.wallet_manager.write().await;
                if let Some(current) = wm
                    .get_wallet_info_mut(&self.wallet_id)
                    .and_then(|info| info.tracked_asset_locks.get_mut(out_point))
                {
                    if current.status == candidate.status && current.proof == candidate.proof {
                        *current = previous;
                    }
                }
            }
            return Err(PlatformWalletError::Persistence(error));
        }

        Ok(cs)
    }

    /// Unconditionally advance status (preserving `Consumed` as absorbing).
    pub(crate) async fn advance_asset_lock_status(
        &self,
        out_point: &OutPoint,
        new_status: AssetLockStatus,
        proof: Option<AssetLockProof>,
    ) -> Result<AssetLockChangeSet, PlatformWalletError> {
        self.advance_asset_lock_status_inner(out_point, |_| true, new_status, proof, false)
            .await?
            .ok_or_else(|| {
                PlatformWalletError::AssetLockProofWait(format!(
                    "Asset lock {out_point} unconditional status advance unexpectedly skipped"
                ))
            })
    }

    /// Conditionally advance status when `expected(&current)` holds, leaving
    /// existing proof untouched when `proof` is `None`.
    pub(crate) async fn advance_asset_lock_status_if(
        &self,
        out_point: &OutPoint,
        expected: impl FnOnce(&AssetLockStatus) -> bool,
        new_status: AssetLockStatus,
        proof: Option<AssetLockProof>,
    ) -> Result<Option<AssetLockChangeSet>, PlatformWalletError> {
        self.advance_asset_lock_status_inner(out_point, expected, new_status, proof, false)
            .await
    }

    /// Conditionally advance status and explicitly clear the row's proof.
    pub(crate) async fn advance_asset_lock_status_clearing_proof_if(
        &self,
        out_point: &OutPoint,
        expected: impl FnOnce(&AssetLockStatus) -> bool,
        new_status: AssetLockStatus,
    ) -> Result<Option<AssetLockChangeSet>, PlatformWalletError> {
        self.advance_asset_lock_status_inner(out_point, expected, new_status, None, true)
            .await
    }

    async fn advance_asset_lock_status_inner(
        &self,
        out_point: &OutPoint,
        expected: impl FnOnce(&AssetLockStatus) -> bool,
        new_status: AssetLockStatus,
        proof: Option<AssetLockProof>,
        clear_proof: bool,
    ) -> Result<Option<AssetLockChangeSet>, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let entry = info.tracked_asset_locks.get_mut(out_point).ok_or_else(|| {
            PlatformWalletError::AssetLockProofWait(format!(
                "Asset lock {out_point} is not tracked"
            ))
        })?;
        if entry.status.is_consumed() {
            tracing::warn!(
                outpoint = %out_point,
                attempted = ?new_status,
                "advance_asset_lock_status: lock already consumed; keeping tombstone"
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
                "advance_asset_lock_status: row moved on; leaving untouched"
            );
            return Ok(None);
        }
        entry.status = new_status;
        if clear_proof {
            entry.proof = None;
        } else if proof.is_some() {
            entry.proof = proof;
        }

        let mut cs = AssetLockChangeSet::default();
        cs.asset_locks.insert(*out_point, (&*entry).into());
        if !clear_proof && entry.status != AssetLockStatus::Built {
            lock_unpoisoned(&self.resume_dispatch_claims).remove(out_point);
        }
        Ok(Some(cs))
    }

    /// True when a ChainLock submission failed because Platform rejected its height.
    pub(crate) fn rejected_chain_proof_needs_invalidation(
        submitted: &AssetLockProof,
        error: &dash_sdk::Error,
    ) -> bool {
        matches!(submitted, AssetLockProof::Chain(_))
            && is_asset_lock_proof_transaction_height_invalid(error)
    }

    /// Best-effort invalidation of a persisted ChainLock proof whose height
    /// Platform rejected, replacing it with whatever local finality supports or
    /// dropping it so the next resume rebuilds a proof.
    pub(crate) async fn invalidate_rejected_chain_proof(
        &self,
        out_point: &OutPoint,
        submitted: &AssetLockProof,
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
            .wait_for_proof(out_point, Some(Duration::ZERO))
            .await
            .ok();
        let (expected, status, replacement) = match (current, &from_record) {
            (Some(AssetLockStatus::ChainLocked), Some(proof @ AssetLockProof::Instant(_))) => (
                AssetLockStatus::ChainLocked,
                AssetLockStatus::InstantSendLocked,
                Some(proof.clone()),
            ),
            (
                Some(
                    current @ (AssetLockStatus::ChainLocked | AssetLockStatus::RecoveredFromChain),
                ),
                Some(proof @ AssetLockProof::Chain(_)),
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
                    "rejected ChainLock proof height on non-ChainLocked/RecoveredFromChain row"
                );
                return;
            }
        };

        let advanced = match &replacement {
            Some(proof) => {
                self.advance_asset_lock_status_if(
                    out_point,
                    |cur| *cur == expected,
                    status.clone(),
                    Some(proof.clone()),
                )
                .await
            }
            None => {
                self.advance_asset_lock_status_clearing_proof_if(
                    out_point,
                    |cur| *cur == expected,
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
                    "Platform rejected ChainLock proof height; updated row"
                );
            }
            Ok(None) => tracing::warn!(
                outpoint = %out_point,
                "rejected ChainLock proof height, but row moved off {expected:?}"
            ),
            Err(e) => tracing::warn!(
                outpoint = %out_point,
                error = %e,
                "could not clear rejected ChainLock proof"
            ),
        }
    }
}
