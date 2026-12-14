use super::*;
use crate::changeset::{
    ClientStartState, IdentityKeyDerivationIndices, PersistenceError, PlatformWalletPersistence,
};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const WALLET_ID: WalletId = [9u8; 32];
const IDENTITY_INDEX: u32 = 3;

/// Records every changeset stored, and fails every store when armed.
#[derive(Default)]
struct RecordingPersister {
    fail: bool,
    /// Stores to accept before the failures begin.
    successes_before_failures: AtomicUsize,
    /// Stores still to fail before the rest succeed.
    failures_left: AtomicUsize,
    stores: Mutex<Vec<PlatformWalletChangeSet>>,
}

impl PlatformWalletPersistence for RecordingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if self.fail {
            return Err(PersistenceError::backend("store armed to fail"));
        }
        let accept_first = self
            .successes_before_failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok();
        let fail = !accept_first
            && self
                .failures_left
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
        if fail {
            return Err(PersistenceError::backend("store failed once"));
        }
        self.stores.lock().unwrap().push(changeset);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

fn persister(fail: bool) -> (Arc<RecordingPersister>, WalletPersister) {
    let backend = Arc::new(RecordingPersister {
        fail,
        ..Default::default()
    });
    let persister = WalletPersister::new(WALLET_ID, backend.clone());
    (backend, persister)
}

fn identity_with_keys(id: [u8; 32], key_ids: &[KeyID]) -> Identity {
    let public_keys: BTreeMap<KeyID, IdentityPublicKey> = key_ids
        .iter()
        .map(|key_id| {
            let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: *key_id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(vec![0x02; 33]),
                disabled_at: None,
            });
            (*key_id, key)
        })
        .collect();
    Identity::V0(IdentityV0 {
        id: Identifier::from(id),
        public_keys,
        balance: 0,
        revision: 0,
    })
}

/// The registration flows call this after Platform accepted the identity
/// and still owe work after it (the asset-lock flow consumes its lock).
/// The method returns nothing, so a store that fails cannot turn the
/// accepted registration into an error or skip that work; the identity
/// stays usable in memory for the rest of the session.
#[test]
fn should_keep_an_accepted_identity_in_memory_when_its_keys_cannot_be_stored() {
    let mut manager = IdentityManager::new();
    let (_, failing) = persister(true);
    let identity = identity_with_keys([1u8; 32], &[0, 1]);
    let identity_id = identity.id();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::derived_at_key_id(),
        "test_flow",
        &failing,
    );

    let managed = manager.identity(&identity_id).expect("held in memory");
    assert_eq!(managed.wallet_id, Some(WALLET_ID));
    assert_eq!(managed.identity_index, Some(IDENTITY_INDEX));
    assert_eq!(managed.identity.public_keys().len(), 2);
    assert_eq!(manager.identity_index(&identity_id), Some(IDENTITY_INDEX));
}

/// Every key store carries the identity snapshot with it, so each
/// breadcrumb reaches the store next to the identity it belongs to.
#[test]
fn should_store_a_new_identity_and_a_breadcrumb_for_each_of_its_keys() {
    let mut manager = IdentityManager::new();
    let (backend, recording) = persister(false);
    let identity = identity_with_keys([2u8; 32], &[0, 1]);
    let identity_id = identity.id();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::derived_at_key_id(),
        "test_flow",
        &recording,
    );

    let stores = backend.stores.lock().unwrap();
    assert_eq!(stores.len(), 3, "the identity, then one store per key");
    for store in stores.iter() {
        let identities = store.identities.as_ref().expect("identity entry");
        assert!(identities.identities.contains_key(&identity_id));
    }
    assert_breadcrumbs_stored(&stores, identity_id, &[0, 1]);
}

/// `identity_with_keys` plus an `ML_DSA_65` key at key id 2.
fn identity_with_a_post_quantum_key(id: [u8; 32], key_ids: &[KeyID]) -> Identity {
    let mut identity = identity_with_keys(id, key_ids);
    let post_quantum = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 2,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ML_DSA_65,
        read_only: false,
        data: BinaryData::new(vec![0x05; KeyType::ML_DSA_65.default_size()]),
        disabled_at: None,
    });
    identity.public_keys_mut().insert(2, post_quantum);
    identity
}

/// A new identity's post-quantum key takes no breadcrumb when the flow did not check it
/// against the seed: the caller supplied it, and nothing derived the key at its slot and
/// compared it; it signs from the copy the host stored. Its ECDSA keys take theirs
/// by type. Every key is stored again on its own, so a later store still puts the
/// post-quantum key on file when the first store failed.
#[test]
fn should_store_no_breadcrumb_for_a_new_identitys_post_quantum_key() {
    let mut manager = IdentityManager::new();
    let (backend, recording) = persister(false);
    let identity = identity_with_a_post_quantum_key([9u8; 32], &[0, 1]);
    let identity_id = identity.id();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::derived_at_key_id(),
        "test_flow",
        &recording,
    );

    let stores = backend.stores.lock().unwrap();
    assert_eq!(stores.len(), 4, "the identity, then one store per key");
    assert_breadcrumbs_stored(&stores, identity_id, &[0, 1]);
    // Every write of the key, the identity snapshot's and the key's own
    // store after it, leaves it without a breadcrumb: the last one is what
    // registration leaves in persistence.
    let post_quantum_rows: Vec<_> = stores
        .iter()
        .filter_map(|store| store.identity_keys.as_ref()?.upserts.get(&(identity_id, 2)))
        .collect();
    assert_eq!(
        post_quantum_rows.len(),
        2,
        "the snapshot's write and the key's own store"
    );
    for row in post_quantum_rows {
        assert_eq!(row.derivation_indices, None);
    }
    let managed = manager.identity(&identity_id).expect("held in memory");
    assert_eq!(managed.identity.public_keys().len(), 3);
}

/// A post-quantum key the flow checked against the seed takes its slot's breadcrumb, next
/// to the ECDSA keys that take theirs by type.
#[test]
fn should_store_a_breadcrumb_for_a_post_quantum_key_checked_against_the_seed() {
    let mut manager = IdentityManager::new();
    let (backend, recording) = persister(false);
    let identity = identity_with_a_post_quantum_key([10u8; 32], &[0, 1]);
    let identity_id = identity.id();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::DerivedAtKeyId {
            seed_verified: BTreeSet::from([2]),
        },
        "test_flow",
        &recording,
    );

    let stores = backend.stores.lock().unwrap();
    assert_eq!(stores.len(), 4, "the identity, then one store per key");
    assert_breadcrumbs_stored(&stores, identity_id, &[0, 1, 2]);
}

/// Of an unrecorded origin, only a key checked against the seed takes a breadcrumb, and only
/// it is stored again: the ECDSA key takes none by type there.
#[test]
fn should_store_a_breadcrumb_only_for_checked_keys_of_unrecorded_origin() {
    let mut manager = IdentityManager::new();
    let (backend, recording) = persister(false);
    let identity = identity_with_a_post_quantum_key([11u8; 32], &[0]);
    let identity_id = identity.id();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::Unrecorded {
            seed_verified: BTreeSet::from([2]),
        },
        "test_flow",
        &recording,
    );

    let stores = backend.stores.lock().unwrap();
    assert_eq!(stores.len(), 2, "the identity, then the checked key");
    assert_breadcrumbs_stored(&stores, identity_id, &[2]);
    let ecdsa_row = stores
        .iter()
        .rev()
        .find_map(|store| store.identity_keys.as_ref()?.upserts.get(&(identity_id, 0)))
        .expect("the ECDSA key is stored with the identity");
    assert_eq!(ecdsa_row.derivation_indices, None);
}

/// A host whose store fails once and then recovers must not lose the
/// identity: a launch that finds an older identity on file runs no scan
/// to find it again. The key stores that follow the failed one each
/// carry the identity snapshot, whatever kind of failure the host
/// reported.
#[test]
fn should_store_a_new_identity_and_its_key_breadcrumbs_when_only_the_first_store_fails() {
    let mut manager = IdentityManager::new();
    let backend = Arc::new(RecordingPersister {
        failures_left: AtomicUsize::new(1),
        ..Default::default()
    });
    let failing_once = WalletPersister::new(WALLET_ID, backend.clone());
    let identity = identity_with_keys([5u8; 32], &[0, 1]);
    let identity_id = identity.id();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::derived_at_key_id(),
        "test_flow",
        &failing_once,
    );

    let stores = backend.stores.lock().unwrap();
    assert!(
        stores.iter().any(|store| store
            .identities
            .as_ref()
            .is_some_and(|cs| cs.identities.contains_key(&identity_id))),
        "the identity reaches the store after the failed attempt"
    );
    assert_breadcrumbs_stored(&stores, identity_id, &[0, 1]);
}

/// A failed key store is logged and the next key is still stored: the
/// asset-lock flow used to stop at the first one and return its error.
#[test]
fn should_store_the_breadcrumbs_of_later_keys_after_one_key_store_fails() {
    let mut manager = IdentityManager::new();
    let backend = Arc::new(RecordingPersister {
        successes_before_failures: AtomicUsize::new(1),
        failures_left: AtomicUsize::new(1),
        ..Default::default()
    });
    let failing_on_first_key = WalletPersister::new(WALLET_ID, backend.clone());
    let identity = identity_with_keys([6u8; 32], &[0, 1]);
    let identity_id = identity.id();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::derived_at_key_id(),
        "test_flow",
        &failing_on_first_key,
    );

    let stores = backend.stores.lock().unwrap();
    assert_eq!(stores.len(), 2, "the identity, then the second key");
    let first_key_row =
        &stores[0].identity_keys.as_ref().expect("key rows").upserts[&(identity_id, 0)];
    assert_eq!(first_key_row.derivation_indices, None);
    assert_breadcrumbs_stored(&stores, identity_id, &[1]);
}

/// The last row stored for each key carries the wallet breadcrumb.
fn assert_breadcrumbs_stored(
    stores: &[PlatformWalletChangeSet],
    identity_id: Identifier,
    key_ids: &[KeyID],
) {
    for key_id in key_ids {
        let entry = stores
            .iter()
            .rev()
            .find_map(|store| {
                store
                    .identity_keys
                    .as_ref()?
                    .upserts
                    .get(&(identity_id, *key_id))
            })
            .expect("key row stored");
        assert_eq!(entry.wallet_id, Some(WALLET_ID));
        assert_eq!(
            entry.derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: IDENTITY_INDEX,
                key_index: *key_id,
            })
        );
    }
}

#[test]
fn should_store_no_breadcrumb_for_keys_of_unrecorded_origin() {
    let mut manager = IdentityManager::new();
    let (backend, recording) = persister(false);
    let identity = identity_with_keys([3u8; 32], &[0]);
    let identity_id = identity.id();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::unrecorded(),
        "test_flow",
        &recording,
    );

    let stores = backend.stores.lock().unwrap();
    assert_eq!(stores.len(), 1);
    let keys = stores[0].identity_keys.as_ref().expect("key entries");
    let entry = &keys.upserts[&(identity_id, 0)];
    assert_eq!(entry.wallet_id, None);
    assert_eq!(entry.derivation_indices, None);
}

/// An id the manager already holds may be an out-of-wallet entry: it is
/// left as it was, and no wallet breadcrumb is stored for its keys.
#[test]
fn should_leave_an_identity_already_held_untouched() {
    let mut manager = IdentityManager::new();
    let (backend, recording) = persister(false);
    let identity = identity_with_keys([4u8; 32], &[0]);
    let identity_id = identity.id();
    manager
        .add_out_of_wallet_identity(identity.clone(), &recording)
        .unwrap();
    let stores_before = backend.stores.lock().unwrap().len();

    manager.record_new_identity(
        identity,
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::derived_at_key_id(),
        "test_flow",
        &recording,
    );

    let managed = manager.identity(&identity_id).expect("still held");
    assert_eq!(managed.wallet_id, None);
    assert_eq!(manager.identity_index(&identity_id), None);
    assert_eq!(backend.stores.lock().unwrap().len(), stores_before);
}

/// A wallet holds one identity at an identity index. Adding another one there is
/// refused and changes nothing: the identity that holds the index is still found by its
/// id and at its index, and the other is not held. Before, the second identity replaced
/// the first in its bucket while the first's location still named the index, so a lookup
/// by the first's id answered with the second.
#[test]
fn should_refuse_a_second_identity_at_an_index_a_wallet_holds() {
    let mut manager = IdentityManager::new();
    let (backend, recording) = persister(false);
    let holder = identity_with_keys([5u8; 32], &[0]);
    let other = identity_with_keys([6u8; 32], &[0]);
    manager
        .add_identity(holder.clone(), IDENTITY_INDEX, WALLET_ID, &recording)
        .unwrap();
    let stores_before = backend.stores.lock().unwrap().len();

    let refused = manager.add_identity(other.clone(), IDENTITY_INDEX, WALLET_ID, &recording);
    assert!(
        matches!(refused, Err(PlatformWalletError::InvalidIdentityData(_))),
        "{refused:?}"
    );
    // A registration Platform accepted at that index is logged, not added.
    manager.record_new_identity(
        other.clone(),
        IDENTITY_INDEX,
        WALLET_ID,
        NewIdentityKeyOrigin::derived_at_key_id(),
        "test_flow",
        &recording,
    );

    assert_eq!(
        manager.identity_id_at_index(&WALLET_ID, IDENTITY_INDEX),
        Some(holder.id())
    );
    assert_eq!(
        manager
            .identity(&holder.id())
            .expect("still held")
            .identity
            .id(),
        holder.id()
    );
    assert!(manager.identity(&other.id()).is_none());
    assert_eq!(backend.stores.lock().unwrap().len(), stores_before);

    // Another index of the wallet, and the same index of another wallet, are free.
    manager
        .add_identity(other.clone(), IDENTITY_INDEX + 1, WALLET_ID, &recording)
        .unwrap();
    manager
        .add_identity(
            identity_with_keys([7u8; 32], &[0]),
            IDENTITY_INDEX,
            [8u8; 32],
            &recording,
        )
        .unwrap();
}
