//! Construction & lifecycle for [`IdentityManager`].
//!
//! Adds, removes, and looks up the HD index for managed identities.
//! Every mutation here persists a corresponding
//! [`IdentityChangeSet`](crate::changeset::IdentityChangeSet) via
//! the supplied [`WalletPersister`], except
//! [`IdentityManager::add_identity_unstored`], whose caller stores.

use std::collections::BTreeSet;

use super::{IdentityLocation, IdentityManager};
use crate::changeset::{IdentityChangeSet, IdentityEntry, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::takes_a_derivation_breadcrumb;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::prelude::Identifier;

/// Where the keys of a newly registered identity came from, which decides
/// the derivation breadcrumb [`IdentityManager::record_new_identity`] stores
/// with each of them.
///
/// `seed_verified` holds the ids of the keys the flow derived from the wallet
/// seed at `(identity_index, key_id)`, by the key's type, and found equal to
/// the registered key (`seed_verified_key_ids`). Each of them takes the
/// breadcrumb `(wallet_id, identity_index, key_id)` whatever the variant. A
/// flow with no seed to check against leaves it empty, and a key of a type not
/// stamped by type alone (`ML_DSA_65` among them) then takes no breadcrumb: it
/// signs from the copy the host stored at registration until a load by index
/// or a discovery scan finds the identity by its post-quantum master key and
/// checks its keys against the seed, which gives them their breadcrumbs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NewIdentityKeyOrigin {
    /// Each key was derived from the wallet seed at the identity's own index
    /// with the key's id as the key index. A key of a type stamped by type
    /// alone (`takes_a_derivation_breadcrumb`, the secp256k1 family) is stored
    /// with the breadcrumb `(wallet_id, identity_index, key_id)`, as is each key
    /// in `seed_verified`.
    DerivedAtKeyId { seed_verified: BTreeSet<KeyID> },
    /// The flow does not record where the keys came from: they are stored
    /// without a breadcrumb, as [`IdentityManager::add_identity`] stores
    /// them, except each key in `seed_verified`.
    Unrecorded { seed_verified: BTreeSet<KeyID> },
}

impl NewIdentityKeyOrigin {
    /// Keys derived at their key id, none of them checked against the seed.
    pub(crate) fn derived_at_key_id() -> Self {
        Self::DerivedAtKeyId {
            seed_verified: BTreeSet::new(),
        }
    }

    /// Keys of an unrecorded origin, none of them checked against the seed.
    pub(crate) fn unrecorded() -> Self {
        Self::Unrecorded {
            seed_verified: BTreeSet::new(),
        }
    }

    /// The keys checked against the seed.
    fn seed_verified(&self) -> &BTreeSet<KeyID> {
        match self {
            Self::DerivedAtKeyId { seed_verified } | Self::Unrecorded { seed_verified } => {
                seed_verified
            }
        }
    }

    /// Whether `key` is stored with its slot's breadcrumb.
    fn takes_a_breadcrumb(&self, key: &IdentityPublicKey) -> bool {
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
    /// The caller must already know which wallet owns this identity —
    /// pass `wallet_id` explicitly so we don't have to look it up out of
    /// some ambient state. The identity's `wallet_id` and
    /// `identity_index` fields are denormalized from the bucket keys
    /// onto the value at insert time.
    ///
    /// Errors if an identity with the same id already exists in either
    /// bucket, or if the wallet already holds another identity at
    /// `identity_index` (see [`Self::add_identity_unstored`]). Nothing is
    /// changed then.
    ///
    /// Persists the resulting changeset via `persister` and returns `()`.
    pub fn add_identity(
        &mut self,
        identity: Identity,
        identity_index: u32,
        wallet_id: WalletId,
        persister: &WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        let identity_id = identity.id();
        self.add_identity_unstored(identity, identity_index, wallet_id)?;
        let managed_identity = self
            .managed_identity_mut(&identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;

        let entry = IdentityEntry::from_managed(managed_identity);
        // No `key_storage` to snapshot here anymore — the field is
        // dropped from `ManagedIdentity`. Public keys still arrive
        // via the separate `IdentityKeysChangeSet` path.
        let keys_cs = managed_identity.keys_snapshot_changeset();

        let mut id_cs = IdentityChangeSet::default();
        id_cs.identities.insert(identity_id, entry);

        let cs = PlatformWalletChangeSet {
            identities: Some(id_cs),
            identity_keys: if keys_cs.upserts.is_empty() {
                None
            } else {
                Some(keys_cs)
            },
            ..Default::default()
        };

        if let Err(e) = persister.store(cs) {
            tracing::error!("Failed to persist changeset: {}", e);
        }

        Ok(())
    }

    /// Record an identity Platform has just accepted: add it at its HD slot
    /// and store it, then store each key with the derivation breadcrumb
    /// `key_origin` says it has.
    ///
    /// Best-effort, and the only owner of that rule: the identity exists on
    /// chain whatever happens here, so every failure (the id already held,
    /// the index held by another identity, a store) is logged under `flow`
    /// and none is returned. A returned
    /// error would make the calling flow report a failed registration and
    /// skip what it still owes after acceptance (consuming the asset lock,
    /// reconciling the funding addresses).
    ///
    /// The identity is stored first, with its keys and no breadcrumbs, as
    /// [`Self::add_identity`] stores it. Each key is then stored on its own, with
    /// its slot's breadcrumb when it takes one (see [`NewIdentityKeyOrigin`]),
    /// and that store carries the identity snapshot
    /// again, so the identity reaches the store when any one of these
    /// stores succeeds. An identity none of them stored stays in memory for
    /// this session only: an identity discovery scan finds it again, and a
    /// launch that already has another identity on file does not run one by
    /// itself. A key whose own store failed has no breadcrumb on file.
    /// [`NewIdentityKeyOrigin::Unrecorded`] stores again only the keys it
    /// checked against the seed, so with none the first store is the only one
    /// that can put its identity on file.
    ///
    /// A failed add records no keys either: `IdentityAlreadyExists` can mean
    /// an out-of-wallet entry, and stamping a wallet breadcrumb on its keys
    /// would contradict the manager's location index.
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
            // Keys derived at their key id are each stored again with the identity, so a
            // later store still puts the key on file when the first one failed; only a key
            // a host can re-derive from its slot takes the slot's breadcrumb. Keys of an
            // unrecorded origin are stored again only to take a breadcrumb.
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

    /// [`Self::add_identity`] in memory only: the caller stores the identity
    /// and its keys itself, as one changeset. Load and discovery use it, so
    /// the keys they verified against the seed reach the store with the
    /// identity, never after a breadcrumb-less snapshot of them that could
    /// commit on its own (a disk that fills between the two writes would
    /// otherwise leave every key row without its breadcrumb).
    ///
    /// A wallet holds one identity at an identity index: its keys are stored
    /// and derived by `(identity_index, key_id)`. An index that already holds
    /// an identity is refused, with nothing changed. Platform refuses a second
    /// registration with the same MASTER key, but from protocol version 16 an
    /// identity can be registered with a post-quantum MASTER key at an index
    /// where an older one carries a secp256k1 key. Inserting it would replace
    /// the older identity in its bucket while the index of locations still
    /// names it, so a lookup by its id would answer with the new identity.
    pub(crate) fn add_identity_unstored(
        &mut self,
        identity: Identity,
        identity_index: u32,
        wallet_id: WalletId,
    ) -> Result<(), PlatformWalletError> {
        let identity_id = identity.id();

        if self.identity(&identity_id).is_some() {
            return Err(PlatformWalletError::IdentityAlreadyExists(identity_id));
        }
        if self
            .identity_id_at_index(&wallet_id, identity_index)
            .is_some()
        {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "identity index {identity_index} of this wallet already holds another \
                 identity; this one is not added over it"
            )));
        }

        let mut managed_identity = ManagedIdentity::new(identity, identity_index);
        // Denormalize the bucket keys onto the value so callers that
        // iterate values know which wallet + slot they came from
        // without re-threading the keys.
        managed_identity.wallet_id = Some(wallet_id);
        // Held before anything can send or accept for it, when a persister
        // kept its record marked.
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

    /// Hold every identity in `owners`, whose private contact request scan
    /// state record a persister kept marked
    /// (`PrivateContactRequestsPosition::private_payments_unresolved`), as a
    /// load holds one loaded with its record marked
    /// (`DashPayState::private_payments_unrestored`): one this manager holds
    /// now at once, every other when it is added. Its private payment may
    /// still execute, while the identity, added afresh, holds no reservation
    /// or record of it. Only a restoration from the shielded store's journal
    /// releases the hold.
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
    ///
    /// There is no separate `WatchedIdentity` type; observed identities
    /// are just `ManagedIdentity` rows with `wallet_id == None` and
    /// `identity_index == None`, which is what forces signing and
    /// derivation callers to handle them explicitly. The `Identity` is
    /// stored exactly as supplied — an observed identity fetched from
    /// Platform keeps the public keys it came with. If an identity with
    /// the same id is already in either bucket this is a no-op.
    pub fn add_out_of_wallet_identity(
        &mut self,
        identity: Identity,
        persister: &WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        let identity_id = identity.id();

        if self.identity(&identity_id).is_some() {
            return Ok(());
        }

        // `identity_index` is meaningless for out-of-wallet identities
        // (there's no wallet to derive against). The dedicated constructor
        // sets it to `None` — the type then forces every signing /
        // derivation caller downstream to handle the absence explicitly.
        let managed = ManagedIdentity::new_out_of_wallet(identity);
        let entry = IdentityEntry::from_managed(&managed);
        self.out_of_wallet_identities.insert(identity_id, managed);
        // Side-index records the bucket discriminant — no placeholder
        // index, no ambiguity with the `0`-registered case.
        self.location_index_insert(identity_id, IdentityLocation::OutOfWallet);

        let mut id_cs = IdentityChangeSet::default();
        id_cs.identities.insert(identity_id, entry);

        if let Err(e) = persister.store(id_cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }

        Ok(())
    }

    /// Get the BIP-9 HD identity index for a given identity ID.
    ///
    /// Returns `None` if the identity is not managed or the lookup
    /// landed in the out-of-wallet bucket (where `identity_index` is
    /// meaningless). O(log n) via the side-index.
    pub fn identity_index(&self, identity_id: &Identifier) -> Option<u32> {
        // Only wallet-owned identities have a meaningful index — read
        // the bucket discriminant straight off the side-index and bail
        // out for the out-of-wallet case. Unknown ids miss cleanly.
        match self.location_index().get(identity_id).copied()? {
            IdentityLocation::InWallet {
                registration_index, ..
            } => Some(registration_index),
            IdentityLocation::OutOfWallet => None,
        }
    }

    /// Remove an identity from whichever bucket holds it.
    ///
    /// Persists the removal via `persister` and returns the removed
    /// [`Identity`]. O(log n) via the side-index.
    ///
    /// Removal is terminal in storage as well as in memory: the persister
    /// deletes the identity and every row it owns, so re-adding the same
    /// id later starts from a blank identity.
    ///
    /// Refused, with nothing removed, while the identity's private contact
    /// request channel is held: a contact request in flight, private or
    /// public, or a private payment that may still execute, whether its own
    /// state or the wallet's journal holds it
    /// ([`PlatformWalletError::PrivateContactRequestPending`]; a public one
    /// whose outcome is unconfirmed is
    /// [`PlatformWalletError::PublicContactRequestUnconfirmed`]), or one from an
    /// earlier process not restored yet
    /// ([`PlatformWalletError::PrivateContactPaymentsNotRestored`]). Removed
    /// and loaded again, the identity would start with none of those holds,
    /// and its persisted marker with it, so a public request could publish a
    /// pair a private payment still keeps off chain.
    pub fn remove_identity(
        &mut self,
        identity_id: &Identifier,
        persister: &WalletPersister,
    ) -> Result<Identity, PlatformWalletError> {
        self.check_removable(identity_id, persister)?;
        // Drop the side-index entry first; its value tells us which
        // bucket the identity lives in so we can avoid a second scan.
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
                // Drop the empty inner map entirely so `highest_registration_index`
                // returns `None` for an empty wallet bucket.
                if inner.is_empty() {
                    self.wallet_identities.remove(&wallet_id);
                }
                managed.identity
            }
        };

        self.persist_removal(*identity_id, persister);
        Ok(removed_identity)
    }

    /// The refusal [`remove_identity`](Self::remove_identity) would return for
    /// `identity_id` because its contact request channel is held, without
    /// removing anything. `Ok(())` for an identity this manager does not hold,
    /// so a caller removing one identity from several managers can check all
    /// of them before changing any.
    pub fn check_removable(
        &self,
        identity_id: &Identifier,
        persister: &WalletPersister,
    ) -> Result<(), PlatformWalletError> {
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

    fn persist_removal(&self, identity_id: Identifier, persister: &WalletPersister) {
        let mut cs = IdentityChangeSet::default();
        cs.removed.insert(identity_id);
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
    }
}

// `dpp::identity::accessors::IdentityGettersV0` is referenced via the
// `id()` calls above through the imports at the top.

#[cfg(test)]
mod tests;
