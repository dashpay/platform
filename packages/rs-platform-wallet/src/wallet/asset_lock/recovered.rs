//! Settling the asset locks a chain scan rebuilt, without a resume.
//!
//! A wallet restored from its phrase finds every asset lock it ever made on the Core chain and
//! tracks each as [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain): final on Core, its
//! use on Platform unknown. Platform used most of them long ago, and hosts offer them all to be
//! resumed. So the resume loop ([`PendingOperationsManager`]) asks Platform about each, with a
//! proof, through the read a resume makes ([`AssetLockManager::reconcile_with_outpoint`]).
//!
//! One answer settles a lock for good: used up, it becomes `Consumed`; with value left, it becomes
//! `ChainLocked` and stays offered. Both are stored, so a settled wallet asks nothing, after a
//! restart too, unless the store failed: the lock is then asked about again after the restart. A
//! read without a verified answer leaves the lock as it is.
//!
//! [`PendingOperationsManager`]: crate::manager::pending_operations::PendingOperationsManager

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use dashcore::OutPoint;
use dpp::prelude::AssetLockProof;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::manager::AssetLockManager;
use super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::unfinished::LockReconciliation;
use crate::broadcaster::TransactionBroadcaster;
use crate::outbox::policy::ResumePolicy;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// How many locks one pass asks about. The query takes one outpoint at a time; the rest wait for
/// the next pass.
const READS_PER_PASS: usize = 20;

/// How many reads in a row may go without an answer before the wallet stops asking, until a wallet
/// is loaded or created again. With the waits of [`ResumePolicy::DEFAULT`] that is about 25
/// minutes.
const MAX_UNANSWERED_READS: u32 = 8;

/// When the locks a chain scan rebuilt are asked about. Kept in memory: a restart asks about the
/// ones still unsettled at once.
#[derive(Default)]
pub(crate) struct RecoveredLockReads(Mutex<Pace>);

#[derive(Default)]
struct Pace {
    /// The locks whose last read gave no answer. They are asked about after the others, so that
    /// one lock that cannot be read does not keep the others unsettled.
    unanswered: BTreeSet<OutPoint>,
    /// How many reads in a row gave no answer.
    in_a_row: u32,
    /// When the next read is due after one without an answer, in seconds since the Unix epoch.
    due_at: u64,
}

impl RecoveredLockReads {
    fn pace(&self) -> MutexGuard<'_, Pace> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ask again whatever happened before: a wallet was loaded or created.
    pub(crate) fn start_over(&self) {
        *self.pace() = Pace::default();
    }

    fn is_due(&self, now: u64) -> bool {
        let pace = self.pace();
        pace.in_a_row < MAX_UNANSWERED_READS && now >= pace.due_at
    }

    fn answered(&self, out_point: &OutPoint) {
        let mut pace = self.pace();
        pace.unanswered.remove(out_point);
        pace.in_a_row = 0;
    }

    fn unanswered(&self, out_point: OutPoint, policy: &ResumePolicy, now: u64) {
        let mut pace = self.pace();
        pace.due_at = now.saturating_add(policy.check_delay(pace.in_a_row));
        pace.in_a_row = pace.in_a_row.saturating_add(1);
        pace.unanswered.insert(out_point);
    }

    /// One pass: ask about the locks of `wallets` that need it
    /// ([`AssetLockManager::recovered_locks_to_settle`]), at most [`READS_PER_PASS`] of them. The
    /// first read without an answer ends the pass, since the next would most likely wait for the
    /// same timeouts.
    ///
    /// `clock` gives the time in seconds since the Unix epoch. It is asked again when a read
    /// fails, so that the wait for the next one starts there and not where the pass began.
    ///
    /// May be dropped at any point: no await separates the write of a lock's live status from the
    /// attempt to store it. If the store fails, the live lock stays settled, and a restart asks
    /// again.
    pub(crate) async fn settle<B: TransactionBroadcaster + ?Sized>(
        &self,
        wallets: &[Arc<AssetLockManager<B>>],
        policy: &ResumePolicy,
        clock: impl Fn() -> u64,
    ) {
        if !self.is_due(clock()) {
            return;
        }
        let mut locks = Vec::new();
        for wallet in wallets {
            for out_point in wallet.recovered_locks_to_settle().await {
                locks.push((wallet, out_point));
            }
        }
        {
            let pace = self.pace();
            locks.sort_by_key(|(_, out_point)| pace.unanswered.contains(out_point));
        }
        for (wallet, out_point) in locks.into_iter().take(READS_PER_PASS) {
            match wallet.reconcile_with_outpoint(&out_point).await {
                Ok(LockReconciliation::Consumed { .. } | LockReconciliation::Unconsumed) => {}
                Ok(LockReconciliation::ReadFailed | LockReconciliation::NotServed) => {
                    self.unanswered(out_point, policy, clock());
                    return;
                }
                // Platform answered, and there was no lock left to settle: its wallet was removed,
                // or it was swept or used up during the read. No later pass lists it.
                Err(error) => tracing::info!(outpoint = %out_point, %error,
                    "an asset lock found on the chain was gone before it could be settled"),
            }
            self.answered(&out_point);
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// The tracked locks whose use on Platform is unknown and which one answer about their
    /// outpoint settles.
    async fn recovered_locks_to_settle(&self) -> Vec<OutPoint> {
        // A removed wallet has none.
        let Ok(info) = self.core.read_info().await else {
            return Vec::new();
        };
        info.tracked_asset_locks
            .values()
            .filter(|lock| is_settled_by_its_outpoint(lock, &info, &self.core.wallet_id))
            .map(|lock| lock.out_point)
            .collect()
    }
}

/// Whether one answer about its outpoint takes `lock` out of
/// [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain) without losing anything.
fn is_settled_by_its_outpoint(
    lock: &TrackedAssetLock,
    info: &PlatformWalletInfo,
    wallet_id: &[u8; 32],
) -> bool {
    // Every rebuilt lock holds its ChainLock proof. One without it, taken off by a resume, would
    // stay as it is when it still holds value, and be asked about over and over.
    let (AssetLockStatus::RecoveredFromChain, Some(AssetLockProof::Chain(proof))) =
        (&lock.status, &lock.proof)
    else {
        return false;
    };
    // Built here, not rebuilt, and the outpoint does not say how it was used: only its own flow
    // can tell a completed drain, and a payment to others from its refund.
    if lock.operation_id.is_some() || lock.platform_address_recipients.is_some() {
        return false;
    }
    // A used registration lock is the way back to an identity the wallet does not hold, or could
    // not store: a resume takes it in. It is settled once the wallet holds the identity, found by a
    // discovery scan.
    lock.funding_type != AssetLockFundingType::IdentityRegistration
        || info
            .identity_manager
            .is_done_with_its_lock(wallet_id, &proof.create_identifier())
}

#[cfg(test)]
mod tests;
