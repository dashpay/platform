//! The identity asset locks a wallet has not finished, for a host to list and resume.
//!
//! A lock is unfinished while nothing in the wallet says that Platform used it up. The list is read
//! from the wallet's own rows. [`IdentityWallet::refresh_unfinished_locks`] asks Platform about each
//! of them, so that the list read after it leaves out the ones already used.

use std::collections::BTreeSet;

use dashcore::OutPoint;
use dpp::prelude::Identifier;
use futures::{stream, StreamExt};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::{identity_id_of, LockReconciliation};
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::registration_slot::{registration_slot, slot_to_resume_at};
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::identity::network::{IdentityKeySeedResolver, IdentityWallet};
use crate::wallet::identity::state::manager::IdentityManager;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::WalletResult;

/// How many locks a refresh asks about at once: enough that a Platform that does not answer costs
/// the timeouts of a few reads, not of one per lock.
const READS_AT_ONCE: usize = 8;

/// An asset lock for an identity's registration or top-up that nothing says Platform used up.
#[derive(Debug, Clone, PartialEq)]
pub struct UnfinishedLock {
    pub out_point: OutPoint,
    /// `IdentityRegistration`, `IdentityTopUp` or `IdentityTopUpNotBound`.
    pub funding_type: AssetLockFundingType,
    /// Never a consumed one. [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain) says that
    /// Platform may have used the lock: no read has proved yet whether it did.
    pub status: AssetLockStatus,
    pub amount_duffs: u64,
    pub action: UnfinishedLockAction,
    /// Whether the user agreed to pay with a new lock although this one is unfinished
    /// ([`IdentityWallet::acknowledge_unfinished_lock`]). It can still be resumed.
    pub acknowledged: bool,
}

/// What takes an [`UnfinishedLock`] further.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnfinishedLockAction {
    /// Resume the registration at this slot
    /// ([`PlatformWallet::register_identity_with_funding`]). When the lock already registered its
    /// identity, held by the wallet or not, the resume returns that one and sends nothing.
    ///
    /// For a lock rebuilt from the chain, whose slot is not known, it is the lowest slot the wallet
    /// has free. Several such locks name the same one: read the list again after each resume.
    ///
    /// [`PlatformWallet::register_identity_with_funding`]: crate::PlatformWallet::register_identity_with_funding
    RegisterIdentity { identity_index: u32 },
    /// Nothing: another identity is at the slot the lock registers. Platform refuses a second
    /// identity with the keys of that slot and charges the lock for the attempt.
    RegistrationSlotTaken { identity_index: u32 },
    /// Resume the top-up, which pays this identity
    /// ([`IdentityWallet::resume_identity_top_up_to_recorded_recipient`]).
    TopUpIdentity { identity_id: Identifier },
    /// Load the identity of this slot: the lock tops it up, and the wallet does not hold it.
    LoadIdentity { identity_index: u32 },
    /// Assign the identity the top-up pays
    /// ([`IdentityWallet::assign_identity_top_up_recipient`]): the lock records none.
    AssignRecipient,
}

/// What a refresh got no answer about. Both are 0 when Platform answered for every lock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnfinishedLocksRefresh {
    /// Locks whose read failed, for a reason that can pass.
    pub read_failed: usize,
    /// Locks whose state the network does not serve yet: its protocol version is below 16.
    pub not_served: usize,
}

impl UnfinishedLock {
    /// `None` for a consumed lock, and for one that funds no registration or top-up of an identity:
    /// an invitation is resumed only by its own reclaim, and the locks that pay Platform and
    /// shielded addresses have their own flows.
    pub(super) fn of(
        lock: &TrackedAssetLock,
        identities: &IdentityManager,
        wallet_id: &WalletId,
        free_slot: u32,
        acknowledged: &BTreeSet<OutPoint>,
    ) -> Option<Self> {
        if lock.status.is_consumed() {
            return None;
        }
        let identity_index = lock.identity_index;
        let at_slot = identities.identity_id_at_index(wallet_id, identity_index);
        let action = match lock.funding_type {
            AssetLockFundingType::IdentityRegistration => {
                let its_own = identity_id_of(&lock.out_point);
                if registration_slot(lock, identities, wallet_id).is_none() {
                    UnfinishedLockAction::RegisterIdentity {
                        identity_index: slot_to_resume_at(lock, identities, wallet_id, free_slot),
                    }
                } else if at_slot.is_none()
                    || identities.wallet_identity(wallet_id, &its_own).is_some()
                {
                    UnfinishedLockAction::RegisterIdentity { identity_index }
                } else {
                    UnfinishedLockAction::RegistrationSlotTaken { identity_index }
                }
            }
            AssetLockFundingType::IdentityTopUp => match at_slot {
                Some(identity_id) => UnfinishedLockAction::TopUpIdentity { identity_id },
                None => UnfinishedLockAction::LoadIdentity { identity_index },
            },
            AssetLockFundingType::IdentityTopUpNotBound => match lock.identity_recipient {
                Some(identity_id) => UnfinishedLockAction::TopUpIdentity { identity_id },
                None => UnfinishedLockAction::AssignRecipient,
            },
            AssetLockFundingType::IdentityInvitation
            | AssetLockFundingType::AssetLockAddressTopUp
            | AssetLockFundingType::AssetLockShieldedAddressTopUp => return None,
        };
        Some(Self {
            out_point: lock.out_point,
            funding_type: lock.funding_type,
            status: lock.status.clone(),
            amount_duffs: lock.amount,
            action,
            acknowledged: acknowledged.contains(&lock.out_point),
        })
    }

    /// The slot the list names for this lock if it is of a registration.
    fn registration_slot(&self) -> Option<u32> {
        match self.action {
            UnfinishedLockAction::RegisterIdentity { identity_index }
            | UnfinishedLockAction::RegistrationSlotTaken { identity_index } => {
                Some(identity_index)
            }
            UnfinishedLockAction::TopUpIdentity { .. }
            | UnfinishedLockAction::LoadIdentity { .. }
            | UnfinishedLockAction::AssignRecipient => None,
        }
    }
}

/// Whether `lock` is unfinished and pays Platform addresses its row records. They are someone
/// else's, as an own funding records none.
///
/// A wallet drain is not counted: only its own resume can find it used.
pub(super) fn is_unfinished_payment_to_an_address(lock: &TrackedAssetLock) -> bool {
    !lock.status.is_consumed()
        && lock.operation_id.is_none()
        && match lock.funding_type {
            AssetLockFundingType::AssetLockAddressTopUp => {
                lock.platform_address_recipients.is_some()
            }
            AssetLockFundingType::IdentityRegistration
            | AssetLockFundingType::IdentityTopUp
            | AssetLockFundingType::IdentityTopUpNotBound
            | AssetLockFundingType::IdentityInvitation
            | AssetLockFundingType::AssetLockShieldedAddressTopUp => false,
        }
}

/// A lock Platform is asked about.
pub(super) struct LockToReconcile {
    pub(super) out_point: OutPoint,
    /// For a registration lock, the slot its identity is taken in at.
    pub(super) registration_slot: Option<u32>,
}

impl From<&UnfinishedLock> for LockToReconcile {
    fn from(lock: &UnfinishedLock) -> Self {
        Self {
            out_point: lock.out_point,
            registration_slot: lock.registration_slot(),
        }
    }
}

impl IdentityWallet {
    /// This wallet's unfinished identity asset locks, in the order of their outpoints. Reads only
    /// what the wallet holds; a lock that a running registration or top-up of this process is
    /// paying with is among them.
    pub async fn unfinished_locks(&self) -> WalletResult<Vec<UnfinishedLock>> {
        let info = self.core.ledger().read().await?;
        self.unfinished_locks_of(&info)
    }

    /// [`Self::unfinished_locks`] of this wallet's `info`.
    pub(super) fn unfinished_locks_of(
        &self,
        info: &PlatformWalletInfo,
    ) -> WalletResult<Vec<UnfinishedLock>> {
        let free_slot = self.lowest_free_slot(info)?;
        let acknowledged = self.acknowledged_locks();
        Ok(info
            .tracked_asset_locks
            .values()
            .filter_map(|lock| {
                UnfinishedLock::of(
                    lock,
                    &info.identity_manager,
                    &self.core.wallet_id,
                    free_slot,
                    &acknowledged,
                )
            })
            .collect())
    }

    /// Ask Platform about every lock of [`Self::unfinished_locks`] and write what it proves: a used
    /// one becomes [`Consumed`](AssetLockStatus::Consumed) and leaves the list, and a
    /// [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain) one that still holds value
    /// becomes [`ChainLocked`](AssetLockStatus::ChainLocked). A lock without an answer stays as it
    /// is and is counted in the result; that is no error.
    ///
    /// Sends no transition and needs no seed. So a used registration lock whose identity the wallet
    /// does not hold, or could not store, stays in the list: its resume takes the identity in.
    ///
    /// Reads the network, so with a Platform that does not answer it takes as long as the SDK's
    /// timeouts.
    pub async fn refresh_unfinished_locks(&self) -> WalletResult<UnfinishedLocksRefresh> {
        let locks = self.unfinished_locks().await?;
        let locks = locks.iter().map(LockToReconcile::from).collect();
        let unanswered = self.reconcile_locks(locks, None).await;
        Ok(UnfinishedLocksRefresh {
            read_failed: unanswered.read_failed,
            not_served: unanswered.not_served.len(),
        })
    }

    /// Reconcile each of `locks` with what Platform proves about it
    /// ([`Self::reconcile_unfinished_lock`]), and return what gave no answer. With `key_seed` a
    /// registration is settled as by a resume at the slot the list names.
    pub(super) async fn reconcile_locks(
        &self,
        locks: Vec<LockToReconcile>,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> Unanswered {
        let mut answers = stream::iter(locks)
            .map(|lock| async move {
                let LockToReconcile {
                    out_point,
                    registration_slot,
                } = lock;
                let resume = registration_slot.zip(key_seed);
                let answer = Box::pin(self.reconcile_unfinished_lock(&out_point, resume)).await;
                (out_point, answer)
            })
            .buffer_unordered(READS_AT_ONCE);
        let mut unanswered = Unanswered::default();
        while let Some((out_point, answer)) = answers.next().await {
            match answer {
                Ok(LockReconciliation::Consumed { .. } | LockReconciliation::Unconsumed) => {}
                Ok(LockReconciliation::ReadFailed)
                | Err(PlatformWalletError::IdentityLookupFailed { .. }) => {
                    unanswered.read_failed += 1
                }
                Ok(LockReconciliation::NotServed) => {
                    unanswered.not_served.insert(out_point);
                }
                // Swept, used up or removed with its wallet during the read, or, with a seed, an
                // identity that could not be taken in. The row says which.
                Err(error) => tracing::info!(
                    %out_point,
                    %error,
                    "an unfinished asset lock was not settled"
                ),
            }
        }
        unanswered
    }
}

/// The locks a reconciliation got no answer about.
#[derive(Default)]
pub(super) struct Unanswered {
    read_failed: usize,
    pub(super) not_served: BTreeSet<OutPoint>,
}
