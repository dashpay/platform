//! The rule about unfinished identity asset locks, and the way past it.
//!
//! A new registration or top-up funds a new lock. While an earlier lock for the same purpose is
//! unfinished it may still execute, and then both pay. So the wallet refuses the new payment and
//! names the earlier locks: the user resumes one, or acknowledges them and pays with a new one
//! knowingly.
//!
//! When the rule itself finds out that an earlier lock was used, that payment went through and the
//! user, who pays again, does not know it. So this one payment is refused too, and the next one
//! passes.
//!
//! What the rule counts is the list a host shows ([`IdentityWallet::unfinished_locks`]), so every
//! lock a refusal names is one the user sees there.

use std::collections::BTreeSet;
use std::sync::{MutexGuard, PoisonError};

use dashcore::OutPoint;
use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::identity_id_of;
use super::list::{UnfinishedLock, UnfinishedLockAction};
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::identity::network::{IdentityKeySeedResolver, IdentityWallet};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::WalletResult;

/// A payment that funds a new asset lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NewLockPayment {
    /// The registration of an identity, at any slot.
    Registration,
    TopUp {
        identity_id: Identifier,
    },
}

impl UnfinishedLock {
    /// Whether this lock was built for what `payment` asks for.
    ///
    /// The slot of a registration does not matter: after a restart a host proposes the next free
    /// one, and the user means the same identity. A top-up lock whose identity the wallet does not
    /// know stands against no top-up.
    fn is_for(&self, payment: NewLockPayment) -> bool {
        match payment {
            NewLockPayment::Registration => {
                self.funding_type == AssetLockFundingType::IdentityRegistration
            }
            NewLockPayment::TopUp { identity_id } => {
                self.action == UnfinishedLockAction::TopUpIdentity { identity_id }
            }
        }
    }

    /// Whether a resume is known to pay with this lock.
    fn is_resumable(&self) -> bool {
        self.status.is_resumable()
            && match self.action {
                UnfinishedLockAction::RegisterIdentity { .. }
                | UnfinishedLockAction::TopUpIdentity { .. } => true,
                UnfinishedLockAction::RegistrationSlotTaken { .. }
                | UnfinishedLockAction::LoadIdentity { .. }
                | UnfinishedLockAction::AssignRecipient => false,
            }
    }
}

/// A new payment the rule let through ([`IdentityWallet::refuse_beside_an_unfinished_lock`]).
///
/// Another payment can have built its lock since. So the build asks once more, with
/// [`Self::refuse_beside_a_lock_built_since`], where no other build of the wallet runs: of two
/// payments started at once, one is refused.
pub(crate) struct NewLockAdmission<'a> {
    wallet: &'a IdentityWallet,
    payment: NewLockPayment,
    /// The locks whose read the network does not serve. A build cannot ask again.
    not_served: BTreeSet<OutPoint>,
}

impl NewLockAdmission<'_> {
    /// The rule once more, on `info` alone: no network, no seed.
    pub(in crate::wallet::asset_lock) fn refuse_beside_a_lock_built_since(
        &self,
        info: &PlatformWalletInfo,
    ) -> WalletResult<()> {
        let blocking = self
            .wallet
            .locks_against(info, self.payment, &self.not_served)?;
        self.wallet
            .refused_beside()
            .extend(blocking.iter().map(|lock| lock.out_point));
        refuse_beside(self.payment, blocking)
    }
}

fn refuse_beside(payment: NewLockPayment, blocking: Vec<UnfinishedLock>) -> WalletResult<()> {
    if blocking.is_empty() {
        return Ok(());
    }
    let top_up_to_resume = match payment {
        // The refused registration holds nothing, whatever the earlier lock is for: its slot is
        // free again, and must not be tied to the lock of another one.
        NewLockPayment::Registration => None,
        NewLockPayment::TopUp { .. } => blocking
            .iter()
            .find(|lock| lock.is_resumable())
            .map(|lock| lock.out_point),
    };
    Err(PlatformWalletError::UnfinishedAssetLocks {
        out_points: blocking.into_iter().map(|lock| lock.out_point).collect(),
        top_up_to_resume,
    })
}

impl IdentityWallet {
    /// Refuse `payment` with [`PlatformWalletError::UnfinishedAssetLocks`] while an unfinished lock
    /// of this wallet was built for the same: any registration lock for a registration, a lock that
    /// pays the same identity for a top-up. Nothing is built or sent either way.
    ///
    /// Only for a payment that funds a new lock. A resume pays with the lock it names, and an
    /// invitation is a new voucher each time.
    ///
    /// Asks Platform about those locks first and writes what it proves, so a lock already used does
    /// not block the payments after this one. This one is refused, once, with
    /// [`PlatformWalletError::EarlierAssetLocksUsed`]: the user may be repeating the payment that
    /// went through. For a top-up the balance of the identity is read again first, so that the user
    /// sees it. Two used locks are no news, and the payment passes: a registration lock whose
    /// identity the wallet held already, and one
    /// [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain) that was not submitted here. A
    /// wallet restored from its seed holds a recovered lock for every past payment, and the user
    /// repeats none of them. A bound top-up submitted here takes that status as well when a node
    /// reports its lock used without a proof. Only this process knows that one from the others, so
    /// a wallet loaded again lets a payment after it pass.
    ///
    /// With `key_seed` the identity a used registration lock created is taken in; without it such a
    /// lock blocks, and its resume returns that identity. A lock that gave no answer blocks too,
    /// with one exception: a recovered lock of a bound top-up on a network that does not serve the
    /// read. Nothing could settle the past top-ups of a restored wallet there. One sent from this
    /// device and interrupted before its proof looks the same, so until the network serves the read
    /// it does not block either.
    /// The other kinds need no exception: a used registration lock is settled by its identity,
    /// which every network serves, and an unbound top-up rebuilt from the chain names no identity.
    ///
    /// A lock the user acknowledged ([`Self::acknowledge_unfinished_lock`]) is neither asked about
    /// nor counted.
    ///
    /// Hand what it returns to the build of the new lock, which checks once more
    /// ([`NewLockAdmission`]).
    pub(crate) async fn refuse_beside_an_unfinished_lock(
        &self,
        payment: NewLockPayment,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> WalletResult<NewLockAdmission<'_>> {
        let mut admission = NewLockAdmission {
            wallet: self,
            payment,
            not_served: BTreeSet::new(),
        };
        let (candidates, mut outcome_not_shown) = {
            let info = self.core.ledger().read().await?;
            let candidates = self.locks_against(&info, payment, &admission.not_served)?;
            let holds_its_identity = |lock: &UnfinishedLock| {
                lock.funding_type == AssetLockFundingType::IdentityRegistration
                    && info.identity_manager.is_done_with_its_lock(
                        &self.core.wallet_id,
                        &identity_id_of(&lock.out_point),
                    )
            };
            let reported_used = self.reported_used();
            // A row takes the recovered status from the chain only before it holds a proof, so
            // before its lock can be submitted here. Such a lock that was used is a past payment
            // of a restored wallet, or one of another device. A lock submitted here takes the
            // status too when a node reports it used. An unbound top-up that counts here names its
            // identity, which nothing on the chain does, so it is never a past payment.
            let is_past_payment = |lock: &UnfinishedLock| {
                lock.status == AssetLockStatus::RecoveredFromChain
                    && lock.funding_type != AssetLockFundingType::IdentityTopUpNotBound
                    && !reported_used.contains(&lock.out_point)
            };
            let outcome_not_shown: Vec<_> = candidates
                .iter()
                .filter(|lock| !is_past_payment(lock) && !holds_its_identity(lock))
                .map(|lock| lock.out_point)
                .collect();
            (candidates, outcome_not_shown)
        };
        if candidates.is_empty() {
            return Ok(admission);
        }
        admission.not_served = self.reconcile_locks(&candidates, key_seed).await.not_served;
        {
            let info = self.core.ledger().read().await?;
            outcome_not_shown.retain(|out_point| {
                info.tracked_asset_locks
                    .get(out_point)
                    .is_some_and(|lock| lock.status.is_consumed())
            });
        }
        // Before the locks that still block: those are refused again by the next call, and only
        // this one can tell that these were used.
        if !outcome_not_shown.is_empty() {
            if let NewLockPayment::TopUp { identity_id } = payment {
                self.refresh_balance_after_operation(&identity_id, true)
                    .await;
            }
            return Err(PlatformWalletError::EarlierAssetLocksUsed {
                out_points: outcome_not_shown,
            });
        }
        // Read again: a reconciliation settled some, and a lock built meanwhile counts too.
        let info = self.core.ledger().read().await?;
        admission.refuse_beside_a_lock_built_since(&info)?;
        Ok(admission)
    }

    /// The unfinished locks that stand against `payment`. `not_served` are the ones whose read the
    /// network does not serve.
    fn locks_against(
        &self,
        info: &PlatformWalletInfo,
        payment: NewLockPayment,
        not_served: &BTreeSet<OutPoint>,
    ) -> WalletResult<Vec<UnfinishedLock>> {
        let mut locks = self.unfinished_locks_of(info)?;
        locks.retain(|lock| {
            lock.is_for(payment)
                && !lock.acknowledged
                && !(lock.funding_type == AssetLockFundingType::IdentityTopUp
                    && lock.status == AssetLockStatus::RecoveredFromChain
                    && not_served.contains(&lock.out_point))
        });
        Ok(locks)
    }

    /// Record that the user agreed to pay with a new lock although the one at `out_point` is
    /// unfinished: it no longer stands against a new registration or top-up. When it executes after
    /// all, both pay, so ask the user with a warning that names this lock.
    ///
    /// Holds for this lock only, until the wallet is loaded again: a lock built later at the same
    /// outpoint is another one. The lock stays in [`Self::unfinished_locks`] and can still be
    /// resumed.
    ///
    /// # Errors
    ///
    /// Nothing is recorded, and there is nothing to agree to:
    /// - [`PlatformWalletError::AssetLockNotTracked`] for a lock this wallet does not track.
    /// - [`PlatformWalletError::UnfinishedAssetLockNotNamed`] for one no refusal has named since it
    ///   was built or the wallet was loaded: the warning was about an earlier lock at this outpoint.
    ///   A new payment is refused with a warning of its own when this one stands against it.
    /// - [`PlatformWalletError::AssetLockAlreadyConsumed`] for a lock that was used meanwhile. The
    ///   payment it was built for may have gone through, so look before paying again.
    /// - [`PlatformWalletError::InvalidParameter`] for a lock that funds no registration or top-up
    ///   of an identity.
    pub async fn acknowledge_unfinished_lock(&self, out_point: &OutPoint) -> WalletResult<()> {
        let info = self.core.ledger().read().await?;
        let lock = info
            .tracked_asset_locks
            .get(out_point)
            .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
        if lock.status.is_consumed() {
            return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
        }
        let free_slot = self.lowest_free_slot(&info)?;
        let mut acknowledged = self.acknowledged_locks();
        UnfinishedLock::of(
            lock,
            &info.identity_manager,
            &self.core.wallet_id,
            free_slot,
            &acknowledged,
        )
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "asset lock {out_point} funds no registration or top-up of an identity"
            ))
        })?;
        if !self.refused_beside().contains(out_point) {
            return Err(PlatformWalletError::UnfinishedAssetLockNotNamed(*out_point));
        }
        acknowledged.insert(*out_point);
        Ok(())
    }

    pub(super) fn acknowledged_locks(&self) -> MutexGuard<'_, BTreeSet<OutPoint>> {
        self.asset_locks
            .operations
            .acknowledged_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn refused_beside(&self) -> MutexGuard<'_, BTreeSet<OutPoint>> {
        self.asset_locks
            .operations
            .refused_beside
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn reported_used(&self) -> MutexGuard<'_, BTreeSet<OutPoint>> {
        self.asset_locks
            .operations
            .reported_used
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
