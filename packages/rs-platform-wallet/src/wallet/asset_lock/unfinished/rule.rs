//! The rule about unfinished identity asset locks, and the way past it.
//!
//! A new registration or top-up funds a new lock. While an earlier lock for the same purpose is
//! unfinished it may still execute, and then both pay. So the wallet refuses the new payment and
//! names the earlier locks: the user resumes one, or acknowledges them and pays with a new one
//! knowingly.
//!
//! What the rule counts is the list a host shows ([`IdentityWallet::unfinished_locks`]), so every
//! lock a refusal names is one the user sees there.

use std::collections::BTreeSet;
use std::sync::{MutexGuard, PoisonError};

use dashcore::OutPoint;
use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::list::{UnfinishedLock, UnfinishedLockAction};
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::identity::network::{IdentityKeySeedResolver, IdentityWallet};
use crate::WalletResult;

/// A payment that funds a new asset lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no payment asks the rule yet: it is switched on together with the warning a \
                  host shows for the refusal"
    )
)]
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

impl IdentityWallet {
    /// Refuse `payment` with [`PlatformWalletError::UnfinishedAssetLocks`] while an unfinished lock
    /// of this wallet was built for the same: any registration lock for a registration, a lock that
    /// pays the same identity for a top-up. Nothing is built or sent either way.
    ///
    /// Only for a payment that funds a new lock. A resume pays with the lock it names, and an
    /// invitation is a new voucher each time.
    ///
    /// Asks Platform about those locks first and writes what it proves, so a lock already used does
    /// not block. With `key_seed` the identity a used registration lock created is taken in; without
    /// it such a lock blocks, and its resume returns that identity. A lock that gave no answer
    /// blocks too, with one exception: a
    /// [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain) lock of a bound top-up on a
    /// network that does not serve the read. A wallet restored from its seed holds one for every
    /// past top-up of that kind, and nothing could settle any of them there. One sent from this
    /// device and interrupted before its proof looks the same, so until the network serves the read
    /// it does not block either.
    /// The other kinds need no exception: a used registration lock is settled by its identity,
    /// which every network serves, and an unbound top-up rebuilt from the chain names no identity.
    ///
    /// A lock the user acknowledged ([`Self::acknowledge_unfinished_lock`]) is neither asked about
    /// nor counted.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "see `NewLockPayment`: no payment asks the rule yet"
        )
    )]
    pub(crate) async fn refuse_beside_an_unfinished_lock(
        &self,
        payment: NewLockPayment,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> WalletResult<()> {
        let candidates = self.locks_against(payment, &BTreeSet::new()).await?;
        if candidates.is_empty() {
            return Ok(());
        }
        let not_served = self.reconcile_locks(&candidates, key_seed).await.not_served;
        // Read again: a reconciliation settled some, and a lock built meanwhile counts too.
        let blocking = self.locks_against(payment, &not_served).await?;
        if blocking.is_empty() {
            return Ok(());
        }
        Err(PlatformWalletError::UnfinishedAssetLocks {
            resumable: blocking
                .iter()
                .find(|lock| lock.is_resumable())
                .map(|lock| lock.out_point),
            out_points: blocking.into_iter().map(|lock| lock.out_point).collect(),
        })
    }

    /// The unfinished locks that stand against `payment`. `not_served` are the ones whose read the
    /// network does not serve.
    async fn locks_against(
        &self,
        payment: NewLockPayment,
        not_served: &BTreeSet<OutPoint>,
    ) -> WalletResult<Vec<UnfinishedLock>> {
        let mut locks = self.unfinished_locks().await?;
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
}
