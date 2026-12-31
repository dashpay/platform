//! Which identity slot a registration lock is for.
//!
//! The lock's transaction does not say: every registration lock is funded through the one
//! registration account, whatever slot it was made for. Only the wallet that built the lock knows,
//! and records it. A lock rebuilt from the chain records [`UNKNOWN_REGISTRATION_SLOT`] and can be
//! resumed at any slot the wallet has free; the resume records the slot it takes before anything
//! is sent ([`IdentityWallet::take_slot_for_lock`]), and from then on the lock is for that one.
//!
//! [`IdentityWallet::take_slot_for_lock`]: crate::wallet::identity::network::IdentityWallet::take_slot_for_lock

use std::collections::BTreeSet;

use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::tracked::TrackedAssetLock;
use super::unfinished::identity_id_of;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::manager::IdentityManager;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::WalletResult;

/// The [`identity_index`](TrackedAssetLock::identity_index) of a registration lock whose slot is
/// not known. No slot has this index: the wallet derives identity keys below 2^31. Stored as it
/// is by every backend, so it must not change.
pub const UNKNOWN_REGISTRATION_SLOT: u32 = u32::MAX;

/// The slot the registration lock `lock` is for, `None` when the wallet does not know it.
///
/// A lock recorded for slot 0 while another identity is there counts as unknown too: wallets
/// restored before [`UNKNOWN_REGISTRATION_SLOT`] existed recorded 0 for every rebuilt lock, and
/// Platform refuses a second registration of that slot's keys either way. Until a discovery scan
/// found that identity such a row still counts as slot 0, and Platform refuses its resume.
pub(crate) fn registration_slot(
    lock: &TrackedAssetLock,
    identities: &IdentityManager,
    wallet_id: &WalletId,
) -> Option<u32> {
    match lock.identity_index {
        UNKNOWN_REGISTRATION_SLOT => None,
        0 if identities.identity_id_at_index(wallet_id, 0).is_some()
            && own_identity_slot(lock, identities, wallet_id).is_none() =>
        {
            None
        }
        recorded => Some(recorded),
    }
}

/// The slot to resume the registration lock `lock` at: its own, the one the wallet holds its
/// identity at, or else `free_slot`, the lowest the wallet has free.
pub(crate) fn slot_to_resume_at(
    lock: &TrackedAssetLock,
    identities: &IdentityManager,
    wallet_id: &WalletId,
    free_slot: u32,
) -> u32 {
    registration_slot(lock, identities, wallet_id)
        .or_else(|| own_identity_slot(lock, identities, wallet_id))
        .unwrap_or(free_slot)
}

/// The slot the wallet holds the identity `lock` registered at, when it holds it.
pub(crate) fn own_identity_slot(
    lock: &TrackedAssetLock,
    identities: &IdentityManager,
    wallet_id: &WalletId,
) -> Option<u32> {
    identities
        .wallet_identity(wallet_id, &identity_id_of(&lock.out_point))
        .and_then(|held| held.identity_index)
}

/// The slots a new identity cannot take: those of the wallet's identities, and those its
/// unconsumed registration locks are for.
pub(crate) fn used_identity_slots(
    info: &PlatformWalletInfo,
    wallet_id: &WalletId,
) -> BTreeSet<u32> {
    let identities = &info.identity_manager;
    let stored = identities
        .wallet_identities
        .get(wallet_id)
        .into_iter()
        .flat_map(|by_index| by_index.keys().copied());
    let funded = info
        .tracked_asset_locks
        .values()
        .filter(|lock| is_open_registration(lock))
        .filter_map(|lock| registration_slot(lock, identities, wallet_id));
    stored.chain(funded).collect()
}

pub(crate) fn is_open_registration(lock: &TrackedAssetLock) -> bool {
    lock.funding_type == AssetLockFundingType::IdentityRegistration && !lock.status.is_consumed()
}

/// Refuse to register from `lock`, which has no slot of its own, at `identity_index` when another
/// identity or another open registration lock of the wallet has that slot. A lock whose identity
/// the wallet holds passes: its resume returns that identity and registers nothing. Nothing was
/// sent, as for a lock asked to register at a slot that is not its own.
pub(crate) fn refuse_a_used_slot(
    info: &PlatformWalletInfo,
    wallet_id: &WalletId,
    lock: &TrackedAssetLock,
    identity_index: u32,
) -> WalletResult<()> {
    if own_identity_slot(lock, &info.identity_manager, wallet_id).is_some()
        || !used_identity_slots(info, wallet_id).contains(&identity_index)
    {
        return Ok(());
    }
    Err(PlatformWalletError::InvalidParameter(format!(
        "identity slot {identity_index} of this wallet already has an identity or an unfinished \
         registration: resume asset lock {} at a free slot",
        lock.out_point
    )))
}

/// Refuse a new lock for a registration at `identity_index` when the wallet has an identity there.
/// The new lock would register the same keys, so Platform would refuse the registration and charge
/// the lock, which is for no other slot. Nothing is built yet.
///
/// An unfinished registration lock of the slot is no reason: the user agreed to pay beside it, and
/// it may never pay itself. A host that registers at one slot only has no other way then.
pub(crate) fn refuse_a_new_lock_at_the_slot_of_an_identity(
    info: &PlatformWalletInfo,
    wallet_id: &WalletId,
    identity_index: u32,
) -> WalletResult<()> {
    let identities = &info.identity_manager;
    match identities.identity_id_at_index(wallet_id, identity_index) {
        None => Ok(()),
        Some(identity_id) => Err(PlatformWalletError::InvalidParameter(format!(
            "identity slot {identity_index} of this wallet already has identity {identity_id}: \
             nothing was paid. Use that identity, or register at a free slot"
        ))),
    }
}
