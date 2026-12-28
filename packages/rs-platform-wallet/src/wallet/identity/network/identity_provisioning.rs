//! A new identity of the wallet, provisioned by the wallet: the identity index (slot) it takes,
//! held for the attempt, and the keys it registers there, handed to the host's store. A
//! registration, an invitation claim or a creation from the shielded pool then registers the
//! rows unchanged at that slot.
//!
//! The slot is the lowest the wallet knows to be unused: not an identity it stores, not a
//! registration asset lock it tracks and has not consumed (a funded registration that did not
//! finish, which only that slot can resume), and not a slot a provisioning of this process still
//! holds. It is picked and held under one lock, so two flows provisioning at the same moment never
//! get the same slot, and a slot given back is taken again by the next provisioning, whose
//! identity then fills the gap the abandoned attempt left. Giving a slot back fills nothing by
//! itself: when six or more attempts overlap and only the last registers, a restore from the seed
//! made before the next identity is created stops at the empty slots below it (the search gives
//! up after five in a row). Before its keys are derived the
//! slot is looked up on Platform the way identity discovery looks an index up: a slot an identity
//! is registered at (an identity the wallet no longer stores, one another device of the seed
//! registered, or one an earlier run sent without learning the outcome) stays held and the next is
//! taken. The hold lives in memory only: a stored lease that survives a restart is not kept.
//!
//! A hold ends when provisioning fails or its result is dropped before the keys are stored, when
//! the flow that registers at the slot fails with nothing sent, and when the host gives the slot
//! up without registering ([`IdentityWallet::release_provisioned_identity_slot`]). It stays, for
//! the rest of the process, when the flow succeeds or may have sent something.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::{PaymentDelivery, WalletResult};

use super::identity_handle::IdentityWallet;
use super::master_key_lookup::look_up_by_seed;
use super::new_identity_keys::{
    append_classical_dashpay_keys, new_identity_keys_now, NewIdentityKey, NewIdentityKeys,
    PersistedNewIdentityKey,
};

/// The highest identity index the wallet derives keys at: a hardened child index is below 2^31.
const LAST_IDENTITY_INDEX: u32 = (1 << 31) - 1;

/// The identity slots this wallet's provisioning holds in this process, each with the id of the
/// reservation that took it ([`SlotReservation`]).
#[derive(Debug, Default)]
pub(crate) struct IdentitySlotHolds {
    state: Mutex<HeldSlots>,
}

#[derive(Debug, Default)]
struct HeldSlots {
    held: BTreeMap<u32, u64>,
    next_reservation: u64,
}

impl IdentitySlotHolds {
    /// The holds, also after a panic elsewhere left the lock poisoned: they stay consistent, as
    /// every change is one map insert or remove.
    fn lock(&self) -> MutexGuard<'_, HeldSlots> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds the lowest slot not in `used` and not held, for a new reservation.
    fn reserve(self: &Arc<Self>, used: &BTreeSet<u32>) -> WalletResult<SlotReservation> {
        let mut state = self.lock();
        let identity_index = lowest_free_identity_slot(|index| {
            used.contains(&index) || state.held.contains_key(&index)
        })?;
        let id = state.next_reservation;
        state.next_reservation = state.next_reservation.wrapping_add(1);
        state.held.insert(identity_index, id);
        Ok(SlotReservation {
            holds: Arc::clone(self),
            identity_index,
            id,
            armed: true,
        })
    }

    /// Ends the hold on `identity_index`, whoever took it. Returns whether there was one.
    fn release(&self, identity_index: u32) -> bool {
        self.lock().held.remove(&identity_index).is_some()
    }

    /// Ends the hold on `identity_index` only when reservation `id` still has it.
    fn release_reservation(&self, identity_index: u32, id: u64) {
        let mut state = self.lock();
        if state.held.get(&identity_index) == Some(&id) {
            state.held.remove(&identity_index);
        }
    }
}

/// A slot provisioning holds, released when this is dropped unless it was kept
/// ([`Self::keep`]): a provisioning that fails, is cancelled, or whose keys are never stored gives
/// its slot back by itself. It releases only its own hold, so a later reservation of the same slot
/// keeps its own.
#[derive(Debug)]
pub(crate) struct SlotReservation {
    holds: Arc<IdentitySlotHolds>,
    identity_index: u32,
    id: u64,
    armed: bool,
}

impl SlotReservation {
    /// Keeps the hold past this reservation: it then ends only as the module documentation says.
    pub(crate) fn keep(mut self) -> u32 {
        self.armed = false;
        self.identity_index
    }
}

impl Drop for SlotReservation {
    fn drop(&mut self) {
        if self.armed {
            self.holds.release_reservation(self.identity_index, self.id);
        }
    }
}

/// The lowest identity index `is_used` does not take. Refused, as made before anything was
/// dispatched, when every index the wallet derives keys at is taken.
fn lowest_free_identity_slot(is_used: impl Fn(u32) -> bool) -> WalletResult<u32> {
    (0..=LAST_IDENTITY_INDEX)
        .find(|index| !is_used(*index))
        .ok_or_else(|| {
            PlatformWalletError::KeyDerivation(
                "no identity slot is left: the wallet derives identity keys below 2^31".to_string(),
            )
            .before_dispatch()
        })
}

/// A new identity of the wallet, provisioned: the slot the wallet holds for it and the keys it
/// registers there, each with its private key, for the host to store
/// ([`IdentityWallet::persist_provisioned_identity_keys`]).
///
/// Only the wallet that provisioned it stores its keys: it carries that wallet's generation,
/// which no caller outside this crate can set.
#[derive(Debug)]
pub struct ProvisionedIdentityKeys {
    /// The identity index the keys were derived at, which the registration, claim or creation
    /// from the pool registers at.
    pub identity_index: u32,
    /// The keys, in key id order: the ones [`super::new_identity_keys`] decides at
    /// `keys.network_version`, then the classical DashPay pair when it was asked for and the
    /// network takes it. `keys.funding_minimum_credits` covers all of them.
    pub keys: NewIdentityKeys,
    /// Whether the classical DashPay pair is among the keys.
    pub includes_classical_dashpay_keys: bool,
    issuer: Weak<WalletGeneration>,
    reservation: SlotReservation,
}

/// A new identity of the wallet whose keys the host stored: the slot the wallet holds for it and
/// the keys to register there, without their private keys.
#[derive(Debug, Clone)]
pub struct ProvisionedIdentity {
    /// The identity index the keys were derived at.
    pub identity_index: u32,
    /// The keys, in key id order, as [`ProvisionedIdentityKeys::keys`] holds them.
    pub keys: Vec<PersistedNewIdentityKey>,
    /// The protocol version the keys were decided at: the network's.
    pub network_version: u32,
    /// The credits an asset lock funding an identity create with exactly these keys must hold,
    /// by the estimate at `network_version`.
    pub funding_minimum_credits: Credits,
    /// Whether the classical DashPay pair is among the keys.
    pub includes_classical_dashpay_keys: bool,
}

impl IdentityWallet {
    /// Provisions a new identity of this wallet: picks its slot and holds it, then derives the
    /// keys it registers there from the wallet's BIP39 `seed`.
    ///
    /// The slot is the lowest identity index that no identity the wallet stores, no registration
    /// asset lock it tracks and has not consumed, and no other provisioning holds, and at which
    /// Platform holds no identity (`look_up_seed_identity_index`, one proved lookup per MASTER key type;
    /// a slot with an identity stays held and the next is taken). It is picked and held under one
    /// lock, so a concurrent call gets another. The keys are [`new_identity_keys_now`]'s at that
    /// slot: the SDK's post-quantum set where the network admits it (with the two keys for key
    /// exchanges where it has the key exchange contract, protocol version 16 on), the classical
    /// secp256k1 set before. With `with_classical_dashpay_keys`, the classical DashPay pair follows
    /// them where the network takes it (it has no key exchange contract); where it has the
    /// contract, no pair is added, as every create refuses one there. A reclaim of an invitation
    /// passes `false`.
    ///
    /// The hold ends when this call fails or is cancelled, when the result is dropped before
    /// [`Self::persist_provisioned_identity_keys`] keeps it, when the flow that registers at the
    /// slot (`register_identity_with_funding`, `register_from_addresses`, `claim_invitation`,
    /// `shielded_identity_create_from_pool`) fails with nothing sent, or when the host gives it
    /// back ([`Self::release_provisioned_identity_slot`]); otherwise it lasts until the process
    /// ends. A seed of another wallet is refused before any slot is held
    /// ([`PlatformWalletError::SeedMismatch`]), and a lookup Platform does not answer refuses the
    /// call. Every error is marked as made before anything was dispatched.
    pub async fn provision_new_identity_keys(
        &self,
        seed: &[u8; 64],
        with_classical_dashpay_keys: bool,
    ) -> WalletResult<ProvisionedIdentityKeys> {
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let reservation = loop {
            let reservation = self.reserve_next_identity_slot().await?;
            // A failure or a cancellation drops the reservation, which gives the slot back.
            if self
                .slot_is_free_on_platform(seed, reservation.identity_index)
                .await?
            {
                break reservation;
            }
            // Registered on Platform already: the slot stays held, and the next is taken.
            reservation.keep();
        };
        let identity_index = reservation.identity_index;
        let (keys, includes_classical_dashpay_keys) = self
            .provisioned_keys_at(seed, identity_index, with_classical_dashpay_keys)
            .await?;
        Ok(ProvisionedIdentityKeys {
            identity_index,
            keys,
            includes_classical_dashpay_keys,
            issuer: Arc::downgrade(self.core.generation()),
            reservation,
        })
    }

    /// Whether Platform holds no identity registered at `identity_index` of the wallet whose
    /// BIP39 seed is `seed`, by the rule identity discovery finds identities by: one proved
    /// lookup for each MASTER key type an identity registered there may carry
    /// (`look_up_seed_identity_index`). Refused, as made before anything was dispatched, when a lookup
    /// went unanswered and none found an identity: the slot is then not known to be free.
    async fn slot_is_free_on_platform(
        &self,
        seed: &[u8; 64],
        identity_index: u32,
    ) -> WalletResult<bool> {
        let lookup = look_up_by_seed(&self.core.sdk, seed, self.core.sdk.network, identity_index)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let registered = lookup
            .found
            .first()
            .map(|found| found.identity.id())
            .or(lookup.unverified.first().copied());
        if let Some(identity_id) = registered {
            tracing::info!(
                identity_index,
                %identity_id,
                "an identity is registered at the slot the wallet would provision; another slot \
                 is taken"
            );
            return Ok(false);
        }
        if lookup.too_many_holders {
            // Not known to be free, and asking again would not tell
            tracing::info!(
                identity_index,
                "too many identities hold a key of the slot the wallet would provision; another \
                 slot is taken"
            );
            return Ok(false);
        }
        match lookup.unanswered.into_iter().next() {
            None => Ok(true),
            Some((_, error)) => Err(PlatformWalletError::Sdk(error).before_dispatch()),
        }
    }

    async fn provisioned_keys_at(
        &self,
        seed: &[u8; 64],
        identity_index: u32,
        with_classical_dashpay_keys: bool,
    ) -> WalletResult<(NewIdentityKeys, bool)> {
        let network = self.core.sdk.network;
        let keys = new_identity_keys_now(&self.core.sdk, seed, network, identity_index).await?;
        if !with_classical_dashpay_keys {
            return Ok((keys, false));
        }
        append_classical_dashpay_keys(seed, network, identity_index, keys)
    }

    /// Hands each key of `provisioned`, in order, to `persist`, the host's store for a key's
    /// private key, while this handle's wallet is still the one the wallet manager holds
    /// ([`Self::persist_new_identity_keys`], whose rules apply), and returns the provisioned
    /// identity without the private keys, which are wiped as each `persist` returns. Once every
    /// key is stored the slot stays held for the flow that registers there.
    ///
    /// `provisioned` must come from this wallet's [`Self::provision_new_identity_keys`]; keys of
    /// another wallet are refused before any is handed over
    /// ([`PlatformWalletError::KeyDerivation`]), and that wallet's hold ends. A refusal or a
    /// failure `persist` returns ends the slot's hold: nothing was registered at it, and keys
    /// stored before stay where `persist` put them, to be overwritten by the same keys when the
    /// slot is provisioned again.
    pub async fn persist_provisioned_identity_keys(
        &self,
        provisioned: ProvisionedIdentityKeys,
        persist: impl FnMut(&NewIdentityKey) -> Result<(), PlatformWalletError>,
    ) -> WalletResult<ProvisionedIdentity> {
        if !Weak::ptr_eq(&provisioned.issuer, &Arc::downgrade(self.core.generation())) {
            // Dropping `provisioned` gives the slot back to the wallet that holds it.
            return Err(PlatformWalletError::KeyDerivation(format!(
                "the keys of identity index {} were provisioned by another wallet: only the \
                 wallet that provisioned them stores them",
                provisioned.identity_index
            ))
            .before_dispatch());
        }
        let ProvisionedIdentityKeys {
            identity_index,
            keys:
                NewIdentityKeys {
                    keys,
                    network_version,
                    funding_minimum_credits,
                },
            includes_classical_dashpay_keys,
            reservation,
            ..
        } = provisioned;
        // A failure, or a cancellation, drops the reservation, which gives the slot back.
        let keys = self.persist_new_identity_keys(keys, persist).await?;
        reservation.keep();
        Ok(ProvisionedIdentity {
            identity_index,
            keys,
            network_version,
            funding_minimum_credits,
            includes_classical_dashpay_keys,
        })
    }

    /// Gives up the hold [`Self::provision_new_identity_keys`] keeps on `identity_index`, for a
    /// host that provisioned a new identity there and will register nothing at it: the user
    /// cancelled, or a check of the host's own refused the attempt before any registration was
    /// asked for. The next provisioning may then take the slot again, and its identity fills the
    /// gap; the release alone fills nothing (see the module documentation).
    ///
    /// Only the in-memory hold ends: a stored identity or a tracked registration lock at the
    /// slot keeps it by itself, and Platform is asked again before the slot is provisioned. The
    /// host must not call it while a registration, claim or creation from the shielded pool at
    /// the slot may still run, nor after one returned (that flow ends the hold itself when
    /// nothing was sent), nor for a slot it was not given. Returns whether a hold was ended.
    pub fn release_provisioned_identity_slot(&self, identity_index: u32) -> bool {
        self.operations.identity_slots.release(identity_index)
    }

    /// Reserves the lowest free identity slot of this wallet (see
    /// [`Self::provision_new_identity_keys`]) without asking Platform: the slots the wallet's
    /// stored identities and unconsumed registration locks take are read first, then the slot is
    /// picked and held under the holds' lock, so no concurrent call picks it too. A slot a
    /// provisioning holds stays held until it is released, so a stored identity or a tracked lock
    /// that appears between the two steps is at a slot already held.
    pub(crate) async fn reserve_next_identity_slot(&self) -> WalletResult<SlotReservation> {
        let used: BTreeSet<u32> = {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            let stored = info
                .identity_manager
                .wallet_identities
                .get(&self.core.wallet_id)
                .into_iter()
                .flat_map(|by_index| by_index.keys().copied());
            let funded = info
                .tracked_asset_locks
                .values()
                .filter(|lock| {
                    lock.funding_type == AssetLockFundingType::IdentityRegistration
                        && !lock.status.is_consumed()
                })
                .map(|lock| lock.identity_index);
            stored.chain(funded).collect()
        };
        self.operations.identity_slots.reserve(&used)
    }

    /// Ends the hold a provisioning keeps on `identity_index` when `result`, the outcome of the
    /// flow that registered at it, is a failure with nothing sent: the slot holds nothing, and the
    /// next provisioning may take it again. A success keeps it (the wallet stores the identity
    /// there), and so does a failure that may have sent something (an identity may exist there)
    /// or that holds the asset lock (which keeps the slot by itself). A flow at a slot this wallet
    /// did not provision ends no hold of its own, but one at the slot a concurrent provisioning
    /// holds ends that hold.
    pub(crate) fn settle_identity_slot<T>(&self, identity_index: u32, result: &WalletResult<T>) {
        if let Err(error) = result {
            if error.payment_delivery() == PaymentDelivery::NotSent {
                self.operations.identity_slots.release(identity_index);
            }
        }
    }

    /// The slots this wallet's provisioning holds now, lowest first.
    #[cfg(test)]
    pub(crate) fn held_identity_slots(&self) -> Vec<u32> {
        self.operations
            .identity_slots
            .lock()
            .held
            .keys()
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests;
