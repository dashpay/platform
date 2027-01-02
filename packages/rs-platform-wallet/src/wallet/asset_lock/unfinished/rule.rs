//! The rule about unfinished asset locks, and the way past it.
//!
//! A new registration, a top-up, or a payment from Core to someone else's Platform addresses
//! funds a new lock. While an earlier lock for the same purpose is unfinished it may still
//! execute, and then both pay. So the wallet refuses the new payment and names the earlier locks:
//! the user resumes one, or acknowledges them and pays with a new one knowingly.
//!
//! When the rule itself finds out that an earlier lock was used, that payment went through and the
//! user, who pays again, does not know it. So this one payment is refused too, and the next one
//! passes.
//!
//! For an identity the rule counts the list a host shows ([`IdentityWallet::unfinished_locks`]), so
//! every lock such a refusal names is one the user sees there. A payment to someone else is matched
//! by who it pays, as its lock's row records it. Those locks are not in that list: a host finds
//! them among its tracked locks by the outpoint. One without a record, built before rows had it or
//! rebuilt from the chain, is not counted.

use std::collections::BTreeSet;
use std::sync::{MutexGuard, PoisonError};

use dashcore::OutPoint;
use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::identity_id_of;
use super::list::{
    is_unfinished_payment_to_an_address, LockToReconcile, UnfinishedLock, UnfinishedLockAction,
};
use crate::changeset::PlatformAddressRecipients;
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::identity::network::{IdentityKeySeedResolver, IdentityWallet};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::WalletResult;

/// A payment that funds a new asset lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NewLockPayment<'a> {
    /// The registration of an identity, at any slot.
    Registration,
    TopUp {
        identity_id: Identifier,
    },
    /// A payment to Platform addresses of someone else.
    ToPlatformAddresses {
        recipients: &'a PlatformAddressRecipients,
    },
}

impl NewLockPayment<'_> {
    /// Whether `lock` was built to pay one of the same recipients. The amounts do not matter: a
    /// user who repeats a payment may enter another one.
    fn pays_a_recipient_of(&self, lock: &TrackedAssetLock) -> bool {
        match self {
            Self::Registration | Self::TopUp { .. } => false,
            Self::ToPlatformAddresses { recipients } => lock
                .platform_address_recipients
                .as_ref()
                .is_some_and(|recorded| recorded.shares_a_payee_with(recipients)),
        }
    }
}

/// An unfinished lock that stands against a new payment.
struct BlockingLock {
    lock: LockToReconcile,
    /// Whether it is a top-up that a resume is known to pay with.
    is_resumable_top_up: bool,
    /// Whether the wallet knows it only from the chain: a past payment of a restored wallet, or one
    /// of another device.
    is_past_payment: bool,
}

impl UnfinishedLock {
    /// Whether this lock was built for what `payment` asks for.
    ///
    /// The slot of a registration does not matter: after a restart a host proposes the next free
    /// one, and the user means the same identity. A top-up lock whose identity the wallet does not
    /// know stands against no top-up.
    fn is_for(&self, payment: NewLockPayment<'_>) -> bool {
        match payment {
            NewLockPayment::Registration => {
                self.funding_type == AssetLockFundingType::IdentityRegistration
            }
            NewLockPayment::TopUp { identity_id } => {
                self.action == UnfinishedLockAction::TopUpIdentity { identity_id }
            }
            NewLockPayment::ToPlatformAddresses { .. } => false,
        }
    }

    /// Whether this is a top-up that a resume is known to pay with.
    fn is_resumable_top_up(&self) -> bool {
        self.status.is_resumable()
            && matches!(self.action, UnfinishedLockAction::TopUpIdentity { .. })
    }
}

/// A new payment the rule let through ([`IdentityWallet::refuse_beside_an_unfinished_lock`]).
///
/// Another payment can have built its lock since. So the build asks once more, with
/// [`Self::refuse_beside_a_lock_built_since`], where no other build of the wallet runs: of two
/// payments started at once, one is refused.
pub(crate) struct NewLockAdmission<'a> {
    wallet: &'a IdentityWallet,
    payment: NewLockPayment<'a>,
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
        if blocking.is_empty() {
            return Ok(());
        }
        let out_points: Vec<_> = blocking.iter().map(|held| held.lock.out_point).collect();
        self.wallet.refused_beside().extend(&out_points);
        Err(PlatformWalletError::UnfinishedAssetLocks {
            out_points,
            // Only for a top-up. Any other refused payment holds nothing, whatever the earlier
            // lock is for: the slot of a registration is free again, and must not be tied to the
            // lock of another one.
            top_up_to_resume: blocking
                .iter()
                .find(|held| held.is_resumable_top_up)
                .map(|held| held.lock.out_point),
        })
    }
}

impl IdentityWallet {
    /// Refuse `payment` with [`PlatformWalletError::UnfinishedAssetLocks`] while an unfinished lock
    /// of this wallet was built for the same: any registration lock for a registration, a lock that
    /// pays the same identity for a top-up, a lock whose row records one of the same recipients for
    /// a payment to someone else. Nothing is built or sent either way.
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
    /// lock blocks, and its resume returns that identity. A lock that gave no answer blocks too.
    /// Where the network does not serve the read nothing can settle a lock, so two kinds do not
    /// block there:
    /// - A recovered lock of a bound top-up: a restored wallet holds one for every past top-up. One
    ///   sent from this device and interrupted before its proof looks the same.
    /// - An unbound top-up or a payment to someone else whose resume a node answered with "already
    ///   used", as long as no proof says otherwise. The user was told so, and no later resume says
    ///   more. When the node was wrong, both pay. Only this process knows of the answer, so once the
    ///   wallet is loaded again the lock blocks until its next resume.
    ///
    /// Any other recovered lock of the second kind blocks there as well. A ChainLock buried it
    /// before its proof was stored, so it was never submitted, and its resume pays. One rebuilt from
    /// the chain does not say who it pays and stands against nothing. A registration lock needs no
    /// exception: a used one is settled by its identity, which every network serves.
    ///
    /// A lock the user acknowledged ([`Self::acknowledge_unfinished_lock`]) is neither asked about
    /// nor counted.
    ///
    /// Hand what it returns to the build of the new lock, which checks once more
    /// ([`NewLockAdmission`]).
    pub(crate) async fn refuse_beside_an_unfinished_lock<'a>(
        &'a self,
        payment: NewLockPayment<'a>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> WalletResult<NewLockAdmission<'a>> {
        let mut admission = NewLockAdmission {
            wallet: self,
            payment,
            not_served: BTreeSet::new(),
        };
        let (candidates, mut outcome_not_shown) = {
            let info = self.core.ledger().read().await?;
            let blocking = self.locks_against(&info, payment, &admission.not_served)?;
            let holds_its_identity = |lock: &LockToReconcile| {
                lock.registration_slot.is_some()
                    && info.identity_manager.is_done_with_its_lock(
                        &self.core.wallet_id,
                        &identity_id_of(&lock.out_point),
                    )
            };
            let outcome_not_shown: Vec<_> = blocking
                .iter()
                .filter(|held| !held.is_past_payment && !holds_its_identity(&held.lock))
                .map(|held| held.lock.out_point)
                .collect();
            let candidates: Vec<_> = blocking.into_iter().map(|held| held.lock).collect();
            (candidates, outcome_not_shown)
        };
        if candidates.is_empty() {
            return Ok(admission);
        }
        admission.not_served = self.reconcile_locks(candidates, key_seed).await.not_served;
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
        payment: NewLockPayment<'_>,
        not_served: &BTreeSet<OutPoint>,
    ) -> WalletResult<Vec<BlockingLock>> {
        let reported_used = self.reported_used();
        let told_used = self.asset_locks.told_used();
        // A row takes the recovered status from the chain only before it holds a proof, so before
        // its lock can be submitted here. A lock submitted here takes it too, when a node reports
        // the lock used. An unbound top-up that counts here names its identity, which nothing on
        // the chain does, so it is never a past payment.
        let is_past_payment = |lock: &UnfinishedLock| {
            lock.status == AssetLockStatus::RecoveredFromChain
                && lock.funding_type != AssetLockFundingType::IdentityTopUpNotBound
                && !reported_used.contains(&lock.out_point)
        };
        let is_used_as_far_as_can_be_known =
            |out_point: &OutPoint| told_used.contains(out_point) && not_served.contains(out_point);
        match payment {
            NewLockPayment::Registration | NewLockPayment::TopUp { .. } => Ok(self
                .unfinished_locks_of(info)?
                .iter()
                .filter(|lock| {
                    let passes_without_the_read = match lock.funding_type {
                        AssetLockFundingType::IdentityTopUp => {
                            lock.status == AssetLockStatus::RecoveredFromChain
                                && not_served.contains(&lock.out_point)
                        }
                        AssetLockFundingType::IdentityTopUpNotBound => {
                            is_used_as_far_as_can_be_known(&lock.out_point)
                        }
                        _ => false,
                    };
                    lock.is_for(payment) && !lock.acknowledged && !passes_without_the_read
                })
                .map(|lock| BlockingLock {
                    lock: lock.into(),
                    is_resumable_top_up: lock.is_resumable_top_up(),
                    is_past_payment: is_past_payment(lock),
                })
                .collect()),
            NewLockPayment::ToPlatformAddresses { .. } => {
                let acknowledged = self.acknowledged_locks();
                Ok(info
                    .tracked_asset_locks
                    .values()
                    .filter(|lock| {
                        is_unfinished_payment_to_an_address(lock)
                            && payment.pays_a_recipient_of(lock)
                            && !acknowledged.contains(&lock.out_point)
                            && !is_used_as_far_as_can_be_known(&lock.out_point)
                    })
                    .map(|lock| BlockingLock {
                        lock: LockToReconcile {
                            out_point: lock.out_point,
                            registration_slot: None,
                        },
                        is_resumable_top_up: false,
                        // Its row says who it pays, which nothing on the chain does.
                        is_past_payment: false,
                    })
                    .collect())
            }
        }
    }

    /// Record that the user agreed to pay with a new lock although the one at `out_point` is
    /// unfinished: it no longer stands against a new payment. When it executes after all, both pay,
    /// so ask the user with a warning that names this lock.
    ///
    /// Holds for this lock only, until the wallet is loaded again: a lock built later at the same
    /// outpoint is another one. The lock can still be resumed, and one of an identity stays in
    /// [`Self::unfinished_locks`].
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
    /// - [`PlatformWalletError::InvalidParameter`] for a lock that stands against no payment: an
    ///   invitation, a wallet drain, or one that pays an address and does not record which.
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
        let is_of_an_identity = UnfinishedLock::of(
            lock,
            &info.identity_manager,
            &self.core.wallet_id,
            free_slot,
            &acknowledged,
        )
        .is_some();
        if !is_of_an_identity && !is_unfinished_payment_to_an_address(lock) {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "no new payment is refused beside asset lock {out_point}"
            )));
        }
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
