//! Construction and lifecycle mutations for [`IdentityManager`].

use std::collections::BTreeSet;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::prelude::Identifier;

use super::{IdentityLocation, IdentityManager};
use crate::changeset::{IdentityChangeSet, IdentityEntry, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::takes_a_derivation_breadcrumb;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

/// Origin of a newly registered identity's keys, deciding which keys take derivation breadcrumbs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NewIdentityKeyOrigin {
    DerivedAtKeyId { seed_verified: BTreeSet<KeyID> },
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

    fn takes_a_breadcrumb(&self, key: &IdentityPublicKey) -> bool {
        self.seed_verified().contains(&key.id())
            || matches!(self, Self::DerivedAtKeyId { .. })
                && takes_a_derivation_breadcrumb(key.key_type())
    }
}

impl IdentityManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a wallet-owned identity at `identity_index` and persist its snapshot and public keys.
    pub fn add_identity(
        &mut self,
        identity: Identity,
        identity_index: u32,
        wallet_id: WalletId,
        persister: &WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        let identity_id = identity.id();
        self.add_identity_unstored(identity, identity_index, wallet_id)?;
        let managed = self
            .managed_identity_mut(&identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;

        let keys_cs = managed.keys_snapshot_changeset();
        let mut id_cs = IdentityChangeSet::default();
        id_cs
            .identities
            .insert(identity_id, IdentityEntry::from_managed(managed));

        let cs = PlatformWalletChangeSet {
            identities: Some(id_cs),
            identity_keys: (!keys_cs.upserts.is_empty()).then_some(keys_cs),
            ..Default::default()
        };
        if let Err(e) = persister.store(cs) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
        Ok(())
    }

    /// Best-effort local recording of a Platform-accepted identity and its per-key breadcrumbs.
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

    /// Add a wallet-owned identity in memory only; caller persists identity + keys together.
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

        let mut managed = ManagedIdentity::new(identity, identity_index);
        managed.wallet_id = Some(wallet_id);
        if self.retained_private_payment_markers.remove(&identity_id) {
            managed.hold_for_retained_private_payment_marker();
        }

        self.wallet_identities
            .entry(wallet_id)
            .or_default()
            .insert(identity_index, managed);
        self.location_index_insert(
            identity_id,
            IdentityLocation::InWallet {
                wallet_id,
                registration_index: identity_index,
            },
        );
        Ok(())
    }

    /// Hold identities whose persisted private-contact scan state kept an unresolved marker.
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

    /// Add an observed (read-only) out-of-wallet identity; no-op if already present.
    pub fn add_out_of_wallet_identity(
        &mut self,
        identity: Identity,
        persister: &WalletPersister,
    ) -> Result<(), PlatformWalletError> {
        let identity_id = identity.id();
        if self.identity(&identity_id).is_some() {
            return Ok(());
        }

        let managed = ManagedIdentity::new_out_of_wallet(identity);
        let entry = IdentityEntry::from_managed(&managed);
        self.out_of_wallet_identities.insert(identity_id, managed);
        self.location_index_insert(identity_id, IdentityLocation::OutOfWallet);

        let mut id_cs = IdentityChangeSet::default();
        id_cs.identities.insert(identity_id, entry);
        if let Err(e) = persister.store(id_cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
        Ok(())
    }

    /// Return the BIP-9 HD identity index for a wallet-owned identity, or `None` if absent/observed.
    pub fn identity_index(&self, identity_id: &Identifier) -> Option<u32> {
        match self.location_index().get(identity_id).copied()? {
            IdentityLocation::InWallet {
                registration_index, ..
            } => Some(registration_index),
            IdentityLocation::OutOfWallet => None,
        }
    }

    /// Remove an identity from whichever bucket holds it and persist the tombstone.
    pub fn remove_identity(
        &mut self,
        identity_id: &Identifier,
        persister: &WalletPersister,
    ) -> Result<Identity, PlatformWalletError> {
        self.check_removable(identity_id, persister)?;
        let location = self
            .location_index_remove(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;

        let removed = match location {
            IdentityLocation::OutOfWallet => {
                self.out_of_wallet_identities
                    .remove(identity_id)
                    .expect("location_index agrees with out_of_wallet_identities")
                    .identity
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

        let mut cs = IdentityChangeSet::default();
        cs.removed.insert(*identity_id);
        if let Err(e) = persister.store(cs.into()) {
            tracing::error!("Failed to persist changeset: {}", e);
        }
        Ok(removed)
    }

    /// Check whether `identity_id` can be removed without breaking active contact-request holds.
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
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;

    use super::*;
    use crate::changeset::{IdentityKeyDerivationIndices, PersistenceErrorKind};
    use crate::test_support::persisters::RecordingPersister;

    const WALLET_ID: WalletId = [9u8; 32];
    const IDENTITY_INDEX: u32 = 3;

    fn persister() -> (Arc<RecordingPersister>, WalletPersister) {
        let backend = Arc::new(RecordingPersister::new());
        let p = WalletPersister::new(WALLET_ID, backend.clone());
        (backend, p)
    }

    fn identity_with_keys(id: [u8; 32], key_ids: &[KeyID]) -> Identity {
        let public_keys = key_ids
            .iter()
            .map(|&kid| {
                (
                    kid,
                    IdentityPublicKey::V0(IdentityPublicKeyV0 {
                        id: kid,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::HIGH,
                        contract_bounds: None,
                        key_type: KeyType::ECDSA_SECP256K1,
                        read_only: false,
                        data: BinaryData::new(vec![0x02; 33]),
                        disabled_at: None,
                    }),
                )
            })
            .collect::<BTreeMap<_, _>>();
        Identity::V0(IdentityV0 {
            id: Identifier::from(id),
            public_keys,
            balance: 0,
            revision: 0,
        })
    }

    fn identity_with_pq_key(id: [u8; 32], key_ids: &[KeyID]) -> Identity {
        let mut identity = identity_with_keys(id, key_ids);
        identity.public_keys_mut().insert(
            2,
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: 2,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type: KeyType::ML_DSA_65,
                read_only: false,
                data: BinaryData::new(vec![0x05; KeyType::ML_DSA_65.default_size()]),
                disabled_at: None,
            }),
        );
        identity
    }

    fn assert_breadcrumbs_stored(
        stores: &[PlatformWalletChangeSet],
        identity_id: Identifier,
        key_ids: &[KeyID],
    ) {
        for &key_id in key_ids {
            let entry = stores
                .iter()
                .rev()
                .find_map(|cs| {
                    cs.identity_keys
                        .as_ref()?
                        .upserts
                        .get(&(identity_id, key_id))
                })
                .expect("key row stored");
            assert_eq!(entry.wallet_id, Some(WALLET_ID));
            assert_eq!(
                entry.derivation_indices,
                Some(IdentityKeyDerivationIndices {
                    identity_index: IDENTITY_INDEX,
                    key_index: key_id,
                })
            );
        }
    }

    #[test]
    fn should_keep_an_accepted_identity_in_memory_when_stores_fail() {
        let mut manager = IdentityManager::new();
        let (backend, p) = persister();
        for _ in 0..3 {
            backend.fail_next_store(PersistenceErrorKind::Fatal);
        }
        let identity = identity_with_keys([1u8; 32], &[0, 1]);
        let id = identity.id();

        manager.record_new_identity(
            identity,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test_flow",
            &p,
        );
        let managed = manager.identity(&id).expect("held in memory");
        assert_eq!(
            (managed.wallet_id, managed.identity_index),
            (Some(WALLET_ID), Some(IDENTITY_INDEX))
        );
        assert_eq!(managed.identity.public_keys().len(), 2);
        assert_eq!(manager.identity_index(&id), Some(IDENTITY_INDEX));
    }

    #[test]
    fn record_new_identity_breadcrumbs_by_origin_and_seed_verification() {
        // DerivedAtKeyId stores identity + each key with ECDSA breadcrumbs.
        let mut mgr = IdentityManager::new();
        let (backend, p) = persister();
        let id_obj = identity_with_keys([2u8; 32], &[0, 1]);
        let id = id_obj.id();
        mgr.record_new_identity(
            id_obj,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test",
            &p,
        );
        let stores = backend.buffered(&WALLET_ID);
        assert_eq!(stores.len(), 3);
        assert!(stores
            .iter()
            .all(|s| s.identities.as_ref().unwrap().identities.contains_key(&id)));
        assert_breadcrumbs_stored(&stores, id, &[0, 1]);

        // Unchecked PQ key gets no breadcrumb; checked PQ key gets one.
        let mut mgr = IdentityManager::new();
        let (backend, p) = persister();
        let pq_id = identity_with_pq_key([9u8; 32], &[0, 1]);
        let id = pq_id.id();
        mgr.record_new_identity(
            pq_id,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test",
            &p,
        );
        let stores = backend.buffered(&WALLET_ID);
        assert_eq!(stores.len(), 4);
        assert_breadcrumbs_stored(&stores, id, &[0, 1]);
        let pq_rows: Vec<_> = stores
            .iter()
            .filter_map(|s| s.identity_keys.as_ref()?.upserts.get(&(id, 2)))
            .collect();
        assert_eq!(pq_rows.len(), 2);
        assert!(pq_rows.iter().all(|r| r.derivation_indices.is_none()));

        let mut mgr = IdentityManager::new();
        let (backend, p) = persister();
        let pq_id = identity_with_pq_key([10u8; 32], &[0, 1]);
        let id = pq_id.id();
        mgr.record_new_identity(
            pq_id,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::DerivedAtKeyId {
                seed_verified: BTreeSet::from([2]),
            },
            "test",
            &p,
        );
        let stores = backend.buffered(&WALLET_ID);
        assert_eq!(stores.len(), 4);
        assert_breadcrumbs_stored(&stores, id, &[0, 1, 2]);

        // Unrecorded origin: only seed-verified keys get breadcrumbs.
        let mut mgr = IdentityManager::new();
        let (backend, p) = persister();
        let pq_id = identity_with_pq_key([11u8; 32], &[0]);
        let id = pq_id.id();
        mgr.record_new_identity(
            pq_id,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::Unrecorded {
                seed_verified: BTreeSet::from([2]),
            },
            "test",
            &p,
        );
        let stores = backend.buffered(&WALLET_ID);
        assert_eq!(stores.len(), 2);
        assert_breadcrumbs_stored(&stores, id, &[2]);
        let ecdsa = stores
            .iter()
            .rev()
            .find_map(|s| s.identity_keys.as_ref()?.upserts.get(&(id, 0)))
            .unwrap();
        assert_eq!(ecdsa.derivation_indices, None);

        // Unrecorded with empty seed_verified: single snapshot store, no breadcrumb.
        let mut mgr = IdentityManager::new();
        let (backend, p) = persister();
        let unrec = identity_with_keys([3u8; 32], &[0]);
        let id = unrec.id();
        mgr.record_new_identity(
            unrec,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::unrecorded(),
            "test",
            &p,
        );
        let stores = backend.buffered(&WALLET_ID);
        assert_eq!(stores.len(), 1);
        let entry = &stores[0].identity_keys.as_ref().unwrap().upserts[&(id, 0)];
        assert_eq!((entry.wallet_id, entry.derivation_indices), (None, None));
    }

    #[test]
    fn record_new_identity_recovers_after_single_store_failure() {
        // First store (snapshot) fails -> subsequent key stores carry snapshot + breadcrumbs.
        let mut mgr = IdentityManager::new();
        let (backend, p) = persister();
        backend.fail_next_store(PersistenceErrorKind::Fatal);
        let id_obj = identity_with_keys([5u8; 32], &[0, 1]);
        let id = id_obj.id();
        mgr.record_new_identity(
            id_obj,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test",
            &p,
        );
        let stores = backend.buffered(&WALLET_ID);
        assert!(stores.iter().any(|s| s
            .identities
            .as_ref()
            .is_some_and(|cs| cs.identities.contains_key(&id))));
        assert_breadcrumbs_stored(&stores, id, &[0, 1]);

        // Second store (first key) fails -> later key still stored with breadcrumb.
        let mut mgr = IdentityManager::new();
        let backend = Arc::new_cyclic(|weak: &std::sync::Weak<RecordingPersister>| {
            let count = std::sync::atomic::AtomicUsize::new(0);
            let weak = weak.clone();
            RecordingPersister::new().on_store(move |_, _| {
                if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                    if let Some(p) = weak.upgrade() {
                        p.fail_next_store(PersistenceErrorKind::Fatal);
                    }
                }
            })
        });
        let p = WalletPersister::new(WALLET_ID, backend.clone());
        let id_obj = identity_with_keys([6u8; 32], &[0, 1]);
        let id = id_obj.id();
        mgr.record_new_identity(
            id_obj,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test",
            &p,
        );
        let stores = backend.buffered(&WALLET_ID);
        assert_eq!(stores.len(), 2);
        assert_eq!(
            stores[0].identity_keys.as_ref().unwrap().upserts[&(id, 0)].derivation_indices,
            None
        );
        assert_breadcrumbs_stored(&stores, id, &[1]);
    }

    #[test]
    fn should_refuse_duplicate_id_or_occupied_wallet_index() {
        let mut mgr = IdentityManager::new();
        let (backend, p) = persister();
        let existing = identity_with_keys([4u8; 32], &[0]);
        let existing_id = existing.id();
        mgr.add_out_of_wallet_identity(existing.clone(), &p)
            .unwrap();
        let before = backend.buffered(&WALLET_ID).len();
        mgr.record_new_identity(
            existing,
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test",
            &p,
        );
        assert_eq!(mgr.identity(&existing_id).unwrap().wallet_id, None);
        assert_eq!(mgr.identity_index(&existing_id), None);
        assert_eq!(backend.buffered(&WALLET_ID).len(), before);

        let holder = identity_with_keys([5u8; 32], &[0]);
        let other = identity_with_keys([6u8; 32], &[0]);
        mgr.add_identity(holder.clone(), IDENTITY_INDEX, WALLET_ID, &p)
            .unwrap();
        let before = backend.buffered(&WALLET_ID).len();

        assert!(matches!(
            mgr.add_identity(other.clone(), IDENTITY_INDEX, WALLET_ID, &p),
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));
        mgr.record_new_identity(
            other.clone(),
            IDENTITY_INDEX,
            WALLET_ID,
            NewIdentityKeyOrigin::derived_at_key_id(),
            "test",
            &p,
        );
        assert_eq!(
            mgr.identity_id_at_index(&WALLET_ID, IDENTITY_INDEX),
            Some(holder.id())
        );
        assert_eq!(
            mgr.identity(&holder.id()).unwrap().identity.id(),
            holder.id()
        );
        assert!(mgr.identity(&other.id()).is_none());
        assert_eq!(backend.buffered(&WALLET_ID).len(), before);

        mgr.add_identity(other, IDENTITY_INDEX + 1, WALLET_ID, &p)
            .unwrap();
        mgr.add_identity(
            identity_with_keys([7u8; 32], &[0]),
            IDENTITY_INDEX,
            [8u8; 32],
            &p,
        )
        .unwrap();
    }
}
