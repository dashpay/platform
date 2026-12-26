//! Construction & lifecycle for [`IdentityManager`].

use crate::WalletResult;
use std::collections::BTreeSet;

use super::{IdentityLocation, IdentityManager};
use crate::changeset::{IdentityChangeSet, PersistenceError, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::takes_a_derivation_breadcrumb;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::prelude::Identifier;

/// Where the keys of a newly registered identity came from, which decides the derivation breadcrumb
/// [`IdentityManager::record_new_identity`] stores with each of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NewIdentityKeyOrigin {
    /// Each key was derived from the wallet seed at the identity's own index
    /// with the key's id as the key index.
    DerivedAtKeyId { seed_verified: BTreeSet<KeyID> },
    /// The flow does not record where the keys came from: they are stored without a breadcrumb, as
    /// [`IdentityManager::add_identity`] stores them, except each key in `seed_verified`.
    Unrecorded { seed_verified: BTreeSet<KeyID> },
}

impl NewIdentityKeyOrigin {
    pub(crate) fn derived_at_key_id() -> Self {
        Self::DerivedAtKeyId {
            seed_verified: BTreeSet::new(),
        }
    }

    pub(crate) fn unrecorded() -> Self {
        Self::Unrecorded {
            seed_verified: BTreeSet::new(),
        }
    }

    fn seed_verified(&self) -> &BTreeSet<KeyID> {
        match self {
            Self::DerivedAtKeyId { seed_verified } | Self::Unrecorded { seed_verified } => {
                seed_verified
            }
        }
    }

    pub(crate) fn takes_a_breadcrumb(&self, key: &IdentityPublicKey) -> bool {
        self.seed_verified().contains(&key.id())
            || matches!(self, Self::DerivedAtKeyId { .. })
                && takes_a_derivation_breadcrumb(key.key_type())
    }
}

impl IdentityManager {
    /// Create a new identity manager
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a wallet-owned identity at the given BIP-9 HD identity index.
    ///
    /// The caller must already know which wallet owns this identity — pass `wallet_id` explicitly
    /// so we don't have to look it up out of some ambient state. The identity's `wallet_id` and
    /// `identity_index` fields are denormalized from the bucket keys onto the value at insert time.
    pub fn add_identity(
        &mut self,
        identity: Identity,
        identity_index: u32,
        wallet_id: WalletId,
        persister: &WalletPersister,
    ) -> WalletResult<()> {
        let identity_id = identity.id();
        self.add_identity_unstored(identity, identity_index, wallet_id)?;
        let managed_identity = self
            .managed_identity_mut(&identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;

        let keys_cs = managed_identity.keys_snapshot_changeset();
        let keys_cs = (!keys_cs.upserts.is_empty()).then_some(keys_cs);
        if let Err(error) = managed_identity.save(keys_cs, persister) {
            tracing::error!(
                identity = %identity_id,
                %error,
                "Failed to persist changeset; the identity is kept and stored again later"
            );
        }

        Ok(())
    }

    pub(crate) fn record_new_identity(
        &mut self,
        identity: Identity,
        identity_index: u32,
        wallet_id: WalletId,
        key_origin: NewIdentityKeyOrigin,
        flow: &str,
        persister: &WalletPersister,
    ) {
        let identity_id = identity.id();
        if let Err(e) = self.add_identity(identity, identity_index, wallet_id, persister) {
            tracing::warn!(
                flow,
                %identity_id,
                identity_index,
                error = %e,
                "identity accepted by Platform but not added to the local manager; \
                 what the manager already holds under this id or at this index is left \
                 as it is"
            );
            return;
        }
        let Some(managed) = self.managed_identity_mut(&identity_id) else {
            return;
        };
        let keys: Vec<IdentityPublicKey> =
            managed.identity.public_keys().values().cloned().collect();
        for key in keys {
            let key_id = key.id();
            let takes_a_breadcrumb = key_origin.takes_a_breadcrumb(&key);
            if !takes_a_breadcrumb && matches!(key_origin, NewIdentityKeyOrigin::Unrecorded { .. })
            {
                continue;
            }
            let breadcrumb = takes_a_breadcrumb.then_some((wallet_id, identity_index, key_id));
            if let Err(e) = managed.add_key(key, breadcrumb, persister) {
                tracing::warn!(
                    flow,
                    %identity_id,
                    identity_index,
                    key_id,
                    error = %e,
                    "identity accepted by Platform, but one of its keys (with its \
                     derivation breadcrumb, if it takes one) was not persisted"
                );
            }
        }
    }

    /// [`Self::add_identity`] in memory only: the caller stores the identity and its keys itself,
    /// as one changeset. Load and discovery use it, so the keys they verified against the seed
    /// reach the store with the identity, never after a breadcrumb-less snapshot of them that could
    /// commit on its own (a disk that fills between the two writes would otherwise leave every key
    /// row without its breadcrumb).
    pub(crate) fn add_identity_unstored(
        &mut self,
        identity: Identity,
        identity_index: u32,
        wallet_id: WalletId,
    ) -> WalletResult<()> {
        let identity_id = identity.id();

        if self.identity(&identity_id).is_some() {
            return Err(PlatformWalletError::IdentityAlreadyExists(identity_id));
        }
        self.refuse_a_held_index(&wallet_id, identity_index)?;

        self.unsaved_removals.remove(&identity_id);
        let mut managed_identity = ManagedIdentity::new(identity, identity_index);
        managed_identity.wallet_id = Some(wallet_id);
        if self.retained_private_payment_markers.remove(&identity_id) {
            managed_identity.hold_for_retained_private_payment_marker();
        }

        self.wallet_identities
            .entry(wallet_id)
            .or_default()
            .insert(identity_index, managed_identity);
        // Keep the side-index invariant in lockstep with the bucket
        // insert above.
        self.location_index_insert(
            identity_id,
            IdentityLocation::InWallet {
                wallet_id,
                registration_index: identity_index,
            },
        );

        Ok(())
    }

    /// Hold `identity` as `wallet_id`'s own at `identity_index`, in memory only: one the manager
    /// does not know is added, one it only observes is moved to that slot with all it holds, and
    /// one already there stays. An identity held elsewhere, or a slot that holds another one, is
    /// refused with nothing changed.
    pub(crate) fn take_into_wallet(
        &mut self,
        identity: &Identity,
        identity_index: u32,
        wallet_id: WalletId,
    ) -> WalletResult<()> {
        let identity_id = identity.id();
        let slot = IdentityLocation::InWallet {
            wallet_id,
            registration_index: identity_index,
        };
        match self.location_index().get(&identity_id).copied() {
            Some(held) if held == slot => Ok(()),
            Some(IdentityLocation::InWallet { .. }) => {
                Err(PlatformWalletError::IdentityAlreadyExists(identity_id))
            }
            None => self.add_identity_unstored(identity.clone(), identity_index, wallet_id),
            Some(IdentityLocation::OutOfWallet) => {
                self.take_observed_into_wallet(&identity_id, identity_index, wallet_id)
            }
        }
    }

    /// Move the observed identity `identity_id` to `wallet_id`'s slot `identity_index`, with all it
    /// holds. A slot that holds another identity is refused with nothing changed.
    pub(super) fn take_observed_into_wallet(
        &mut self,
        identity_id: &Identifier,
        identity_index: u32,
        wallet_id: WalletId,
    ) -> WalletResult<()> {
        self.refuse_a_held_index(&wallet_id, identity_index)?;
        let mut managed = self
            .out_of_wallet_identities
            .remove(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        managed.identity_index = Some(identity_index);
        managed.wallet_id = Some(wallet_id);
        self.wallet_identities
            .entry(wallet_id)
            .or_default()
            .insert(identity_index, managed);
        self.location_index_insert(
            *identity_id,
            IdentityLocation::InWallet {
                wallet_id,
                registration_index: identity_index,
            },
        );
        Ok(())
    }

    fn refuse_a_held_index(&self, wallet_id: &WalletId, identity_index: u32) -> WalletResult<()> {
        if self
            .identity_id_at_index(wallet_id, identity_index)
            .is_some()
        {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "identity index {identity_index} of this wallet already holds another \
                 identity; this one is not added over it"
            )));
        }
        Ok(())
    }

    pub(crate) fn retain_private_payment_markers(
        &mut self,
        owners: impl IntoIterator<Item = Identifier>,
    ) {
        for owner in owners {
            match self.managed_identity_mut(&owner) {
                Some(managed) => managed.hold_for_retained_private_payment_marker(),
                None => {
                    self.retained_private_payment_markers.insert(owner);
                }
            }
        }
    }

    /// Add an identity to the out-of-wallet (observed read-only) bucket.
    pub fn add_out_of_wallet_identity(
        &mut self,
        identity: Identity,
        persister: &WalletPersister,
    ) -> WalletResult<()> {
        let identity_id = identity.id();

        if self.identity(&identity_id).is_some() {
            return Ok(());
        }

        let mut managed = ManagedIdentity::new_out_of_wallet(identity);
        if let Err(error) = managed.save(None, persister) {
            tracing::error!(
                identity = %identity_id,
                %error,
                "Failed to persist changeset; the identity is kept and stored again later"
            );
        }
        self.unsaved_removals.remove(&identity_id);
        self.out_of_wallet_identities.insert(identity_id, managed);
        self.location_index_insert(identity_id, IdentityLocation::OutOfWallet);

        Ok(())
    }

    /// Get the BIP-9 HD identity index for a given identity ID.
    pub fn identity_index(&self, identity_id: &Identifier) -> Option<u32> {
        match self.location_index().get(identity_id).copied()? {
            IdentityLocation::InWallet {
                registration_index, ..
            } => Some(registration_index),
            IdentityLocation::OutOfWallet => None,
        }
    }

    /// Remove an identity from whichever bucket holds it.
    pub fn remove_identity(
        &mut self,
        identity_id: &Identifier,
        persister: &WalletPersister,
    ) -> WalletResult<Identity> {
        self.check_removable(identity_id, persister)?;
        let location = self
            .location_index_remove(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;

        let removed_identity = match location {
            IdentityLocation::OutOfWallet => {
                let managed = self
                    .out_of_wallet_identities
                    .remove(identity_id)
                    .expect("location_index agrees with out_of_wallet_identities");
                managed.identity
            }
            IdentityLocation::InWallet {
                wallet_id,
                registration_index,
            } => {
                let inner = self
                    .wallet_identities
                    .get_mut(&wallet_id)
                    .expect("location_index agrees with wallet_identities outer map");
                let managed = inner
                    .remove(&registration_index)
                    .expect("location_index agrees with wallet_identities inner map");
                if inner.is_empty() {
                    self.wallet_identities.remove(&wallet_id);
                }
                managed.identity
            }
        };

        self.persist_removal(*identity_id, persister);
        Ok(removed_identity)
    }

    /// The refusal [`remove_identity`](Self::remove_identity) would return for `identity_id`
    /// because its contact request channel is held, without removing anything. `Ok(())` for an
    /// identity this manager does not hold, so a caller removing one identity from several managers
    /// can check all of them before changing any.
    pub fn check_removable(
        &self,
        identity_id: &Identifier,
        persister: &WalletPersister,
    ) -> WalletResult<()> {
        let Some(managed) = self.managed_identity(identity_id) else {
            return Ok(());
        };
        let dashpay = managed.dashpay();
        if let Some(recipient) = dashpay
            .unconfirmed_public_request_recipients()
            .first()
            .copied()
        {
            return Err(PlatformWalletError::PublicContactRequestUnconfirmed(
                recipient,
            ));
        }
        if let Some(recipient) = dashpay
            .contact_request_in_flight()
            .or_else(|| persister.private_sender_journaled(identity_id))
        {
            return Err(PlatformWalletError::PrivateContactRequestPending(recipient));
        }
        if dashpay.private_payments_unrestored() {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
        }
        Ok(())
    }

    fn persist_removal(&mut self, identity_id: Identifier, persister: &WalletPersister) {
        self.unsaved_removals.insert(identity_id);
        if let Err(error) =
            self.store_removal(identity_id, |changeset| persister.store_or_owe(changeset))
        {
            tracing::error!(
                identity = %identity_id,
                %error,
                "Failed to persist changeset; the removal is kept and stored again later"
            );
        }
    }

    /// Store one owed removal, which is owed no longer once the store took it.
    fn store_removal(
        &mut self,
        identity_id: Identifier,
        store: impl FnOnce(PlatformWalletChangeSet) -> Result<(), PersistenceError>,
    ) -> Result<(), PersistenceError> {
        let changeset = IdentityChangeSet {
            removed: BTreeSet::from([identity_id]),
            ..Default::default()
        };
        store(changeset.into())?;
        self.unsaved_removals.remove(&identity_id);
        Ok(())
    }

    /// Whether the store holds less than the wallet does of any identity, or still holds one the
    /// wallet removed.
    pub(crate) fn owes_the_store(&self) -> bool {
        !self.unsaved_removals.is_empty()
            || self
                .managed_identities()
                .any(ManagedIdentity::has_unsaved_changes)
    }

    /// Store what earlier saves were refused: the record of each identity that has one owed
    /// ([`ManagedIdentity::save_owed`]) and the removals still owed. Each is tried on its own, so
    /// one the store keeps refusing does not hold back the rest. Answers how many are still owed.
    pub(crate) fn save_owed(&mut self, persister: &WalletPersister) -> usize {
        let mut still_owed = 0;
        for identity_id in self.unsaved_removals.clone() {
            if self
                .store_removal(identity_id, |changeset| persister.store(changeset))
                .is_err()
            {
                still_owed += 1;
            }
        }
        let managed = self.out_of_wallet_identities.values_mut().chain(
            self.wallet_identities
                .values_mut()
                .flat_map(|slots| slots.values_mut()),
        );
        for identity in managed {
            if identity.save_owed(persister).is_err() {
                still_owed += 1;
            }
        }
        still_owed
    }
}

#[cfg(test)]
mod tests;
