//! A new identity of the wallet, provisioned by the wallet: the identity index (slot) it takes,
//! held for the attempt, and the keys it registers there, handed to the host's store. A
//! registration, an invitation claim or a creation from the shielded pool then registers the
//! rows unchanged at that slot.
//!
//! The slot is one past the highest the wallet knows to be used: an identity it stores, a
//! registration asset lock it tracks and has not consumed (a funded registration that did not
//! finish, which only that slot can resume), and a slot an earlier provisioning of this process
//! still holds. It is picked and held under one lock, so two flows provisioning at the same
//! moment never get the same slot. Before its keys are derived the slot is looked up on Platform
//! the way identity discovery looks an index up: a slot an identity is registered at (by another
//! device of the same seed, or by an attempt of an earlier run whose outcome this wallet never
//! learned) stays held and the next one is taken. The hold lives in memory only: a stored lease
//! that survives a restart is not kept.
//!
//! A hold ends when the flow that registers at its slot fails with nothing sent, or when the host
//! gives the slot up without registering ([`IdentityWallet::release_provisioned_identity_slot`]):
//! an abandoned attempt must not leave a gap past the gap limit a seed's identities are searched
//! with. It stays, for the rest of the process, when the flow succeeds or may have sent
//! something.

use std::collections::BTreeSet;
use std::sync::{Arc, Weak};

use dash_sdk::platform::identity_keys::look_up_identity_index;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use tokio::sync::Mutex;

use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::{PaymentDelivery, WalletResult};

use super::identity_handle::IdentityWallet;
use super::master_key_lookup::seed_master_key_hashes;
use super::new_identity_keys::{
    append_classical_dashpay_keys, new_identity_keys_now, NewIdentityKey, NewIdentityKeys,
    PersistedNewIdentityKey,
};

/// The highest identity index the wallet derives keys at: a hardened child index is below 2^31.
const LAST_IDENTITY_INDEX: u32 = (1 << 31) - 1;

/// The identity slots this wallet's provisioning handed out in this process and that no flow has
/// given up yet ([`IdentityWallet::provision_new_identity_keys`]).
#[derive(Debug, Default)]
pub(crate) struct IdentitySlotHolds {
    held: Mutex<BTreeSet<u32>>,
}

impl IdentitySlotHolds {
    /// Ends the hold on `identity_index`, if there is one.
    async fn release(&self, identity_index: u32) {
        self.held.lock().await.remove(&identity_index);
    }
}

/// The slot after the highest of `used`, `0` when none is used. Refused, as made before anything
/// was dispatched, once the highest is the last index the wallet derives keys at.
fn next_free_identity_slot(used: impl IntoIterator<Item = u32>) -> WalletResult<u32> {
    match used.into_iter().max() {
        None => Ok(0),
        Some(highest) if highest < LAST_IDENTITY_INDEX => Ok(highest + 1),
        Some(highest) => Err(PlatformWalletError::KeyDerivation(format!(
            "no identity slot is left after identity index {highest}: the wallet derives \
             identity keys below 2^31"
        ))
        .before_dispatch()),
    }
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
    /// The slot is the one after the highest identity index of an identity the wallet stores,
    /// of a registration asset lock it tracks and has not consumed, and of a slot an earlier call
    /// holds, `0` when there is none; it is picked and held under one lock, so a concurrent call
    /// gets another. The keys are [`new_identity_keys_now`]'s at that slot: the SDK's
    /// post-quantum set where the network admits it (with the two keys for key exchanges where
    /// it has the key exchange contract, protocol version 16 on), the classical secp256k1 set
    /// before. With `with_classical_dashpay_keys`, the classical DashPay pair follows them where
    /// the network takes it (it has no key exchange contract); where it has the contract, no
    /// pair is added, as every create refuses one there. A reclaim of an invitation passes
    /// `false`.
    ///
    /// The hold lasts until the flow that registers at the slot (`register_identity_with_funding`,
    /// `register_from_addresses`, `claim_invitation`, `shielded_identity_create_from_pool`) fails
    /// with nothing sent, or until the process ends; a failure of this call or of
    /// [`Self::persist_provisioned_identity_keys`] ends it too. A seed of another wallet is
    /// refused before any slot is held ([`PlatformWalletError::SeedMismatch`]). Every error is
    /// marked as made before anything was dispatched.
    pub async fn provision_new_identity_keys(
        &self,
        seed: &[u8; 64],
        with_classical_dashpay_keys: bool,
    ) -> WalletResult<ProvisionedIdentityKeys> {
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let identity_index = loop {
            let identity_index = self.hold_next_identity_slot().await?;
            match self.slot_is_free_on_platform(seed, identity_index).await {
                Ok(true) => break identity_index,
                // Registered on Platform already: the slot stays held, and the next is taken.
                Ok(false) => continue,
                Err(error) => {
                    self.operations.identity_slots.release(identity_index).await;
                    return Err(error);
                }
            }
        };
        match self
            .provisioned_keys_at(seed, identity_index, with_classical_dashpay_keys)
            .await
        {
            Ok((keys, includes_classical_dashpay_keys)) => Ok(ProvisionedIdentityKeys {
                identity_index,
                keys,
                includes_classical_dashpay_keys,
                issuer: Arc::downgrade(self.core.generation()),
            }),
            Err(error) => {
                self.operations.identity_slots.release(identity_index).await;
                Err(error)
            }
        }
    }

    /// Whether Platform holds no identity registered at `identity_index` of the wallet whose
    /// BIP39 seed is `seed`, by the rule identity discovery finds identities by: one proved
    /// lookup for each MASTER key type an identity registered there may carry
    /// (`look_up_identity_index`). Refused, as made before anything was dispatched, when a lookup
    /// went unanswered and none found an identity: the slot is then not known to be free.
    async fn slot_is_free_on_platform(
        &self,
        seed: &[u8; 64],
        identity_index: u32,
    ) -> WalletResult<bool> {
        let hashes = seed_master_key_hashes(seed, self.core.sdk.network, identity_index)
            .map_err(PlatformWalletError::before_dispatch)?;
        let lookup = look_up_identity_index(&self.core.sdk, &hashes).await;
        if let Some(found) = lookup.found.first() {
            tracing::info!(
                identity_index,
                identity_id = %found.identity.id(),
                "an identity is registered at the slot the wallet would provision; the next slot \
                 is taken"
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
    /// identity without the private keys, which are wiped as each `persist` returns.
    ///
    /// `provisioned` must come from this wallet's [`Self::provision_new_identity_keys`]; keys of
    /// another wallet are refused before any is handed over
    /// ([`PlatformWalletError::KeyDerivation`]). A refusal or a failure `persist` returns ends
    /// the slot's hold: nothing was registered at it, and keys stored before stay where `persist`
    /// put them, to be overwritten by the same keys when the slot is provisioned again.
    pub async fn persist_provisioned_identity_keys(
        &self,
        provisioned: ProvisionedIdentityKeys,
        persist: impl FnMut(&NewIdentityKey) -> Result<(), PlatformWalletError>,
    ) -> WalletResult<ProvisionedIdentity> {
        if !Weak::ptr_eq(&provisioned.issuer, &Arc::downgrade(self.core.generation())) {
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
            ..
        } = provisioned;
        match self.persist_new_identity_keys(keys, persist).await {
            Ok(keys) => Ok(ProvisionedIdentity {
                identity_index,
                keys,
                network_version,
                funding_minimum_credits,
                includes_classical_dashpay_keys,
            }),
            Err(error) => {
                self.operations.identity_slots.release(identity_index).await;
                Err(error)
            }
        }
    }

    /// Gives up the hold [`Self::provision_new_identity_keys`] keeps on `identity_index`, for a
    /// host that provisioned a new identity there and will register nothing at it: the user
    /// cancelled, or a check of the host's own refused the attempt before any registration was
    /// asked for. The next provisioning may then take the slot again, so a run of abandoned
    /// attempts leaves no gap past the gap limit a seed's identities are searched with.
    ///
    /// Only the in-memory hold ends: a stored identity or a tracked registration lock at the
    /// slot keeps it by itself, and Platform is asked again before the slot is provisioned. The
    /// host must not call it while a registration, claim or creation from the shielded pool at
    /// the slot may still run, nor after one returned (that flow ends the hold itself when
    /// nothing was sent). Returns whether a hold was ended.
    pub async fn release_provisioned_identity_slot(&self, identity_index: u32) -> bool {
        self.operations
            .identity_slots
            .held
            .lock()
            .await
            .remove(&identity_index)
    }

    /// Picks the next free identity slot of this wallet and holds it, under the holds' lock, so
    /// no concurrent call picks it too.
    pub(crate) async fn hold_next_identity_slot(&self) -> WalletResult<u32> {
        let mut held = self.operations.identity_slots.held.lock().await;
        let identity_index = {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            let stored = info
                .identity_manager
                .highest_registration_index(&self.core.wallet_id);
            let funded = info
                .tracked_asset_locks
                .values()
                .filter(|lock| {
                    lock.funding_type == AssetLockFundingType::IdentityRegistration
                        && !lock.status.is_consumed()
                })
                .map(|lock| lock.identity_index);
            next_free_identity_slot(stored.into_iter().chain(funded).chain(held.iter().copied()))?
        };
        held.insert(identity_index);
        Ok(identity_index)
    }

    /// Ends the hold [`Self::provision_new_identity_keys`] keeps on `identity_index` when
    /// `result`, the outcome of the flow that registered at it, is a failure with nothing sent:
    /// the slot holds nothing, and the next provisioning may take it again. A success keeps it
    /// (the wallet stores the identity there), and so does a failure that may have sent
    /// something (an identity may exist there) or that holds the asset lock (which keeps the
    /// slot by itself). A flow at a slot this wallet did not provision ends no hold of its own,
    /// but one at the slot a concurrent provisioning holds ends that hold.
    pub(crate) async fn settle_identity_slot<T>(
        &self,
        identity_index: u32,
        result: &WalletResult<T>,
    ) {
        if let Err(error) = result {
            if error.payment_delivery() == PaymentDelivery::NotSent {
                self.operations.identity_slots.release(identity_index).await;
            }
        }
    }

    /// The slots this wallet's provisioning holds now, lowest first.
    #[cfg(test)]
    pub(crate) async fn held_identity_slots(&self) -> Vec<u32> {
        self.operations
            .identity_slots
            .held
            .lock()
            .await
            .iter()
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests;
