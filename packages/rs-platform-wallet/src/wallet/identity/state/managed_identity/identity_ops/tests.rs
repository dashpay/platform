use super::*;
use crate::changeset::{PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence};
use crate::test_support::noop_persistence;
use crate::wallet::identity::PaymentEntry;
use crate::wallet::platform_wallet::WalletId;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Persister that records every store so a test can inspect the exact
/// changeset `add_keys` emits.
#[derive(Default)]
struct CapturingPersister {
    stores: Mutex<Vec<PlatformWalletChangeSet>>,
}
impl PlatformWalletPersistence for CapturingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stores.lock().unwrap().push(changeset);
        Ok(())
    }
    noop_persistence!(flush, load);
}

/// Persister whose every `store` fails — pins that a key-persist failure
/// is surfaced, not swallowed.
struct FailingPersister;
impl PlatformWalletPersistence for FailingPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("add_keys store armed to fail"))
    }
    noop_persistence!(flush, load);
}

fn key(id: KeyID) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: dpp::platform_value::BinaryData::new(vec![0x02; 33]),
        disabled_at: None,
    })
}

#[test]
fn should_take_a_fetched_identity_whole_only_when_it_is_not_older() {
    fn limited(id: KeyID, budget: u64, disabled_at: Option<u64>) -> IdentityPublicKey {
        IdentityPublicKey::V1(IdentityPublicKeyV1 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![id as u8; 33]),
            disabled_at,
            total_budget: Some(budget),
            expires_at: None,
        })
    }
    fn block(height: u64) -> BlockTime {
        BlockTime::new(height, 1, height)
    }
    fn at(revision: u64, balance: u64, keys: Vec<IdentityPublicKey>) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from([1u8; 32]),
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance,
            revision,
        })
    }
    // The cache took an update at 6 that disabled key 3, and holds a
    // balance proved at block 9; the fetch at 5 still shows key 3 live,
    // a lower budget and key 4, which the cache never saw. Budgets only
    // rise, so the lower one is older, and the fetch's balance is no
    // newer than the cache's proof.
    let cache = at(6, 10, vec![limited(3, 100, Some(9))]);
    let older = at(5, 20, vec![limited(3, 50, None), limited(4, 1, None)]);
    let mut managed = ManagedIdentity::new(cache.clone(), 0);
    managed.last_updated_balance_block_time = Some(block(9));
    for height in [8, 9] {
        assert!(!managed.take_fetched_identity(&older, block(height)));
        assert_eq!(managed.identity, cache);
    }
    // A balance proved at a later block is taken whatever the revision.
    assert!(!managed.take_fetched_identity(&older, block(10)));
    assert_eq!(managed.identity, at(6, 20, vec![limited(3, 100, Some(9))]));
    assert_eq!(managed.last_updated_balance_block_time, Some(block(10)));

    // An identity update's disable is permanent: one the older fetch
    // shows sticks even when the cache's copy is live. A higher budget
    // it shows is a raise the cache missed (a limits update claims no
    // revision).
    let mut live = ManagedIdentity::new(at(6, 10, vec![limited(3, 100, None)]), 0);
    live.last_updated_balance_block_time = Some(block(9));
    let disabling = at(5, 20, vec![limited(3, 500, Some(4))]);
    assert!(!live.take_fetched_identity(&disabling, block(9)));
    assert_eq!(live.identity, at(6, 10, vec![limited(3, 500, Some(4))]));
    // Both disabled: the cache's timestamp is at least as new (a later
    // update may have disabled the key again), so an older answer, or a
    // second one like it, never rewrites it.
    let mut stamped = ManagedIdentity::new(at(6, 10, vec![limited(3, 100, Some(99))]), 0);
    for _ in 0..2 {
        assert!(
            !stamped.take_fetched_identity(&at(5, 10, vec![limited(3, 100, Some(4))]), block(9))
        );
        assert_eq!(stamped.identity, at(6, 10, vec![limited(3, 100, Some(99))]));
    }

    // An answer at the cache's revision or above is taken whole...
    let same = at(6, 30, vec![limited(3, 600, Some(7)), limited(4, 1, None)]);
    assert!(managed.take_fetched_identity(&same, block(11)));
    assert_eq!(managed.identity, same);
    assert_eq!(managed.last_updated_balance_block_time, Some(block(11)));
    let newer = at(7, 40, vec![limited(3, 600, Some(7))]);
    assert!(managed.take_fetched_identity(&newer, block(12)));
    assert_eq!(managed.identity, newer);

    // ...key states included (Core re-enables a masternode identity's
    // key at revision 0), except for a balance its proof does not order
    // after the cache's and a budget the cache holds higher: a delayed
    // answer cannot take a raise back.
    let delayed = at(7, 35, vec![limited(3, 550, None)]);
    for height in [11, 12] {
        assert!(managed.take_fetched_identity(&delayed, block(height)));
        assert_eq!(managed.identity, at(7, 40, vec![limited(3, 600, None)]));
        assert_eq!(managed.last_updated_balance_block_time, Some(block(12)));
    }
}

#[test]
fn should_keep_the_higher_of_each_key_limit() {
    let limited = |total_budget, expires_at| key(3).with_limits(total_budget, expires_at);
    assert_eq!(
        with_raised_limits(limited(Some(100), Some(10)), &limited(Some(50), Some(20))),
        limited(Some(100), Some(20))
    );
    assert_eq!(
        with_raised_limits(limited(Some(100), None), &limited(Some(50), Some(20))),
        limited(Some(100), Some(20))
    );
    assert_eq!(
        with_raised_limits(key(3), &limited(Some(50), Some(20))),
        limited(Some(50), Some(20))
    );
    assert_eq!(with_raised_limits(key(3), &key(3)), key(3));
}

#[test]
fn should_fold_an_older_fetch_s_key_decisions_into_the_cache_s_keys() {
    let mut disabled = key(3);
    disabled.set_disabled_at(9);
    let managed = ManagedIdentity::new(
        Identity::V0(IdentityV0 {
            id: Identifier::from([1u8; 32]),
            public_keys: BTreeMap::from([(3, disabled.clone())]),
            balance: 0,
            revision: 6,
        }),
        0,
    );
    let fetched = |revision| {
        Identity::V0(IdentityV0 {
            id: Identifier::from([1u8; 32]),
            public_keys: BTreeMap::from([(3, key(3)), (4, key(4))]),
            balance: 0,
            revision,
        })
    };
    let decisions = || {
        vec![
            KeyWithBreadcrumb {
                key: key(3),
                breadcrumb: None,
            },
            KeyWithBreadcrumb {
                key: key(4),
                breadcrumb: None,
            },
        ]
    };
    let folded = managed.key_decisions_for_fetch(&fetched(5), decisions());
    assert_eq!(folded.len(), 1);
    assert_eq!(folded[0].key, disabled);
    assert_eq!(
        managed
            .key_decisions_for_fetch(&fetched(6), decisions())
            .len(),
        2
    );
}

#[test]
fn should_keep_a_raised_limit_in_a_fetch_s_key_decisions() {
    let identity = |revision, budget| {
        Identity::V0(IdentityV0 {
            id: Identifier::from([1u8; 32]),
            public_keys: BTreeMap::from([(3, key(3).with_limits(Some(budget), None))]),
            balance: 0,
            revision,
        })
    };
    let managed = ManagedIdentity::new(identity(6, 500), 0);
    for revision in [5, 6, 7] {
        let decisions = vec![KeyWithBreadcrumb {
            key: key(3).with_limits(Some(100), None),
            breadcrumb: None,
        }];
        let folded = managed.key_decisions_for_fetch(&identity(revision, 100), decisions);
        assert_eq!(folded[0].key.total_budget(), Some(500), "at {revision}");
    }
}

#[test]
fn should_store_the_keys_a_refresh_adds_or_changes() {
    let id = Identifier::from([1u8; 32]);
    let wallet_id: WalletId = [0xAB; 32];
    let identity = |revision, keys: Vec<IdentityPublicKey>| {
        Identity::V0(IdentityV0 {
            id,
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance: 0,
            revision,
        })
    };
    let block = |height| BlockTime::new(height, 1, height);
    let persister = std::sync::Arc::new(CapturingPersister::default());
    let p = WalletPersister::new(wallet_id, std::sync::Arc::clone(&persister) as _);
    let mut managed = ManagedIdentity::new(identity(6, vec![key(1), key(2)]), 0);
    managed.wallet_id = Some(wallet_id);

    let mut disabled = key(2);
    disabled.set_disabled_at(5);
    managed
        .store_fetched_identity(
            &identity(7, vec![key(1), disabled.clone(), key(4)]),
            block(1),
            &p,
        )
        .unwrap();
    {
        let stores = persister.stores.lock().unwrap();
        assert_eq!(stores.len(), 1);
        let snapshot = stores[0].identities.as_ref().unwrap();
        assert_eq!(snapshot.identities[&id].revision, 7);
        let rows = &stores[0].identity_keys.as_ref().unwrap().upserts;
        assert_eq!(
            rows.keys().map(|(_, key_id)| *key_id).collect::<Vec<_>>(),
            vec![2, 4]
        );
        assert_eq!(rows[&(id, 2)].public_key, disabled);
        assert!(rows
            .values()
            .all(|row| row.derivation_indices.is_none() && row.wallet_id.is_none()));
    }

    // An answer from before the cache's revision changes no key.
    persister.stores.lock().unwrap().clear();
    managed
        .store_fetched_identity(&identity(6, vec![key(1), key(2)]), block(2), &p)
        .unwrap();
    let stores = persister.stores.lock().unwrap();
    assert_eq!(stores.len(), 1);
    assert!(stores[0].identity_keys.as_ref().unwrap().upserts.is_empty());
    assert_eq!(managed.identity.revision(), 7);
    assert_eq!(managed.identity.public_keys()[&2], disabled);
}

#[test]
fn merge_dpns_names_persists_one_complete_snapshot() {
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 0);
    let persister = std::sync::Arc::new(CapturingPersister::default());
    let p = WalletPersister::new([0xAB; 32], std::sync::Arc::clone(&persister) as _);
    let name = |label: &str| DpnsNameInfo {
        label: label.to_string(),
        acquired_at: None,
    };

    managed.add_dpns_name(name("alice"), &p);
    let added = managed.merge_dpns_names([name("alice"), name("bob"), name("carol")], &p);

    assert_eq!(added, 2);
    let stores = persister.stores.lock().unwrap();
    assert_eq!(stores.len(), 2);
    let labels: Vec<_> = stores[1]
        .identities
        .as_ref()
        .unwrap()
        .identities
        .values()
        .next()
        .unwrap()
        .dpns_names
        .iter()
        .map(|n| n.label.as_str())
        .collect();
    assert_eq!(labels, ["alice", "bob", "carol"]);
    drop(stores);

    assert_eq!(managed.merge_dpns_names([name("bob")], &p), 0);
    assert_eq!(persister.stores.lock().unwrap().len(), 2);
}

fn dpns_test_identity() -> (
    ManagedIdentity,
    std::sync::Arc<CapturingPersister>,
    WalletPersister,
) {
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let persister = std::sync::Arc::new(CapturingPersister::default());
    let p = WalletPersister::new([0xAB; 32], std::sync::Arc::clone(&persister) as _);
    (ManagedIdentity::new(identity, 0), persister, p)
}

fn dpns_name(label: &str, acquired_at: Option<u64>) -> DpnsNameInfo {
    DpnsNameInfo {
        label: label.to_string(),
        acquired_at,
    }
}

fn dpns_store_count(persister: &CapturingPersister) -> usize {
    persister.stores.lock().unwrap().len()
}

#[test]
fn complete_dpns_fetch_replaces_the_list_in_one_store() {
    let (mut managed, persister, p) = dpns_test_identity();
    managed.set_dpns_names(
        vec![dpns_name("alice", Some(10)), dpns_name("bob", Some(20))],
        &p,
    );
    let before = dpns_store_count(&persister);

    let added = managed.apply_fetched_dpns_names(
        vec![dpns_name("bob", Some(99)), dpns_name("carol", Some(99))],
        DpnsFetch::Complete,
        &p,
    );

    assert_eq!(added, 1);
    assert_eq!(
        managed.dpns_names,
        vec![dpns_name("bob", Some(20)), dpns_name("carol", Some(99))]
    );
    assert_eq!(dpns_store_count(&persister), before + 1);
}

#[test]
fn empty_complete_dpns_fetch_clears_the_list() {
    let (mut managed, persister, p) = dpns_test_identity();
    managed.set_dpns_names(vec![dpns_name("alice", Some(10))], &p);
    let before = dpns_store_count(&persister);

    assert_eq!(
        managed.apply_fetched_dpns_names(Vec::new(), DpnsFetch::Complete, &p),
        0
    );

    assert!(managed.dpns_names.is_empty());
    assert_eq!(dpns_store_count(&persister), before + 1);
}

#[test]
fn partial_dpns_fetch_only_adds() {
    let (mut managed, _persister, p) = dpns_test_identity();
    managed.set_dpns_names(vec![dpns_name("alice", Some(10))], &p);

    let added =
        managed.apply_fetched_dpns_names(vec![dpns_name("bob", None)], DpnsFetch::Partial, &p);

    assert_eq!(added, 1);
    assert_eq!(
        managed.dpns_names,
        vec![dpns_name("alice", Some(10)), dpns_name("bob", None)]
    );
}

#[test]
fn complete_dpns_fetch_on_a_wallet_identity_only_adds() {
    let (mut managed, _persister, p) = dpns_test_identity();
    managed.wallet_id = Some([0xAB; 32]);
    managed.set_dpns_names(
        vec![dpns_name("alice", Some(10)), dpns_name("bob", Some(20))],
        &p,
    );

    let added =
        managed.apply_fetched_dpns_names(vec![dpns_name("carol", None)], DpnsFetch::Complete, &p);
    assert_eq!(added, 1);
    let labels: Vec<&str> = managed
        .dpns_names
        .iter()
        .map(|n| n.label.as_str())
        .collect();
    assert_eq!(labels, ["alice", "bob", "carol"]);

    assert_eq!(
        managed.apply_fetched_dpns_names(Vec::new(), DpnsFetch::Complete, &p),
        0
    );
    assert_eq!(managed.dpns_names.len(), 3);
}

#[test]
fn unchanged_complete_dpns_fetch_stores_nothing() {
    let (mut managed, persister, p) = dpns_test_identity();
    managed.set_dpns_names(
        vec![dpns_name("alice", Some(10)), dpns_name("bob", Some(20))],
        &p,
    );
    let before = dpns_store_count(&persister);

    let added = managed.apply_fetched_dpns_names(
        vec![dpns_name("bob", Some(99)), dpns_name("alice", Some(99))],
        DpnsFetch::Complete,
        &p,
    );

    assert_eq!(added, 0);
    assert_eq!(dpns_store_count(&persister), before);
    assert_eq!(managed.dpns_names[0], dpns_name("alice", Some(10)));
}

#[test]
fn add_keys_emits_breadcrumbs_per_key() {
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 0);
    let wallet_id: WalletId = [0xAB; 32];
    let persister = std::sync::Arc::new(CapturingPersister::default());
    let p = WalletPersister::new(wallet_id, std::sync::Arc::clone(&persister) as _);

    // Key 0 is re-derivable (breadcrumb), key 1 is watch-only (None).
    managed
        .add_keys(
            vec![
                crate::changeset::KeyWithBreadcrumb {
                    key: key(0),
                    breadcrumb: Some((wallet_id, 7, 0)),
                },
                crate::changeset::KeyWithBreadcrumb {
                    key: key(1),
                    breadcrumb: None,
                },
            ],
            &p,
        )
        .unwrap();

    // Both keys landed in the DPP identity.
    assert_eq!(managed.identity.public_keys().len(), 2);

    let stores = persister.stores.lock().unwrap();
    let upserts = &stores
        .last()
        .unwrap()
        .identity_keys
        .as_ref()
        .unwrap()
        .upserts;
    let id = managed.id();
    assert_eq!(
        upserts[&(id, 0)].derivation_indices,
        Some(crate::changeset::IdentityKeyDerivationIndices {
            identity_index: 7,
            key_index: 0,
        })
    );
    assert_eq!(upserts[&(id, 0)].wallet_id, Some(wallet_id));
    assert_eq!(upserts[&(id, 1)].derivation_indices, None);
    assert_eq!(upserts[&(id, 1)].wallet_id, None);
}

#[test]
fn replace_key_carries_no_breadcrumb() {
    use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;

    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 7);
    let wallet_id: WalletId = [0xAB; 32];
    managed.wallet_id = Some(wallet_id);
    let persister = std::sync::Arc::new(CapturingPersister::default());
    let p = WalletPersister::new(wallet_id, std::sync::Arc::clone(&persister) as _);

    // Key 1 came from outside the wallet: no breadcrumb.
    managed
        .add_keys(
            vec![crate::changeset::KeyWithBreadcrumb {
                key: key(1),
                breadcrumb: None,
            }],
            &p,
        )
        .unwrap();

    managed
        .replace_key(key(1).with_limits(Some(1_000), None), &p)
        .unwrap();

    let stores = persister.stores.lock().unwrap();
    let cs = stores.last().unwrap();
    let id = managed.id();
    let entry = &cs.identity_keys.as_ref().unwrap().upserts[&(id, 1)];
    assert_eq!(entry.public_key.total_budget(), Some(1_000));
    assert_eq!(entry.derivation_indices, None);
    assert_eq!(entry.wallet_id, None);
    assert!(cs.identities.is_some());
    assert_eq!(
        managed.identity.public_keys()[&1].total_budget(),
        Some(1_000)
    );
}

#[test]
fn add_keys_empty_is_noop() {
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 0);
    let persister = std::sync::Arc::new(CapturingPersister::default());
    let p = WalletPersister::new([0xAB; 32], std::sync::Arc::clone(&persister) as _);
    managed.add_keys(Vec::new(), &p).unwrap();
    assert!(persister.stores.lock().unwrap().is_empty());
}

#[test]
fn add_keys_surfaces_persist_failure() {
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 0);
    let wallet_id: WalletId = [0xAB; 32];
    let p = WalletPersister::new(wallet_id, std::sync::Arc::new(FailingPersister) as _);

    let result = managed.add_keys(
        vec![crate::changeset::KeyWithBreadcrumb {
            key: key(0),
            breadcrumb: Some((wallet_id, 7, 0)),
        }],
        &p,
    );
    assert!(result.is_err());
}

#[test]
fn record_dashpay_payment_emits_single_row_overlay() {
    let owner_id = Identifier::from([1u8; 32]);
    let identity = Identity::V0(IdentityV0 {
        id: owner_id,
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 0);
    let capturing = std::sync::Arc::new(CapturingPersister::default());
    let p = WalletPersister::new([0xAB; 32], capturing.clone() as _);
    let alice = Identifier::from([0xAA; 32]);

    managed
        .record_dashpay_payment(
            "tx1".into(),
            PaymentEntry::new_sent(alice, 100, Some("rent".into())),
            &p,
        )
        .unwrap();
    managed
        .record_dashpay_payment(
            "tx2".into(),
            PaymentEntry::new_received(alice, 250, None),
            &p,
        )
        .unwrap();

    let stores = capturing.stores.lock().unwrap();
    assert_eq!(stores.len(), 2);

    // Second store: the snapshot map has both rows, the overlay only
    // the newly recorded one.
    let cs = &stores[1];
    let snapshot = cs
        .identities
        .as_ref()
        .unwrap()
        .identities
        .get(&owner_id)
        .unwrap();
    assert_eq!(snapshot.dashpay_payments.len(), 2);
    let overlay = cs
        .dashpay_payments_overlay
        .as_ref()
        .unwrap()
        .get(&owner_id)
        .unwrap();
    assert_eq!(overlay.len(), 1);
    let row = overlay.get("tx2").unwrap();
    assert_eq!(row.amount_duffs, 250);

    // A status flip re-emits the same single (owner, txid) row.
    let mut confirmed = PaymentEntry::new_sent(alice, 100, Some("rent".into()));
    confirmed.status = crate::wallet::identity::PaymentStatus::Confirmed;
    drop(stores);
    managed
        .record_dashpay_payment("tx1".into(), confirmed.clone(), &p)
        .unwrap();
    let stores = capturing.stores.lock().unwrap();
    let overlay = stores[2]
        .dashpay_payments_overlay
        .as_ref()
        .unwrap()
        .get(&owner_id)
        .unwrap();
    assert_eq!(overlay.len(), 1);
    assert_eq!(overlay.get("tx1"), Some(&confirmed));
}

#[test]
fn record_dashpay_payment_rolls_back_fresh_on_persist_failure() {
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = WalletPersister::new([0xAB; 32], std::sync::Arc::new(FailingPersister) as _);
    let alice = Identifier::from([0xAA; 32]);

    let result = managed.record_dashpay_payment(
        "tx1".into(),
        PaymentEntry::new_sent(alice, 100, Some("rent".into())),
        &p,
    );
    assert!(result.is_err());
    assert!(!managed.dashpay.payments.contains_key("tx1"));
}

#[test]
fn record_dashpay_payment_restores_previous_on_failed_overwrite() {
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = WalletPersister::new([0xAB; 32], std::sync::Arc::new(FailingPersister) as _);
    let alice = Identifier::from([0xAA; 32]);

    // Pre-existing (persisted) entry.
    managed
        .dashpay
        .payments
        .insert("tx1".into(), PaymentEntry::new_sent(alice, 100, None));

    // Overwrite attempt fails to persist → previous must survive intact.
    let result = managed.record_dashpay_payment(
        "tx1".into(),
        PaymentEntry::new_sent(alice, 999, Some("changed".into())),
        &p,
    );
    assert!(result.is_err());
    let kept = managed.dashpay.payments.get("tx1").unwrap();
    assert_eq!(kept.amount_duffs, 100);
}

#[test]
fn payments_for_contact_filters_by_counterparty() {
    let identity = Identity::V0(IdentityV0 {
        id: Identifier::from([1u8; 32]),
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    });
    let mut managed = ManagedIdentity::new(identity, 0);
    let alice = Identifier::from([0xAA; 32]);
    let bob = Identifier::from([0xBB; 32]);

    managed
        .dashpay
        .payments
        .insert("t1".into(), PaymentEntry::new_sent(alice, 100, None));
    managed
        .dashpay
        .payments
        .insert("t2".into(), PaymentEntry::new_received(bob, 200, None));
    managed
        .dashpay
        .payments
        .insert("t3".into(), PaymentEntry::new_sent(alice, 300, None));

    let for_alice = managed.payments_for_contact(&alice);
    assert_eq!(for_alice.len(), 2);
    assert!(for_alice.iter().all(|(_, p)| p.counterparty_id == alice));
    assert_eq!(managed.payments_for_contact(&bob).len(), 1);
    assert_eq!(
        managed
            .payments_for_contact(&Identifier::from([0xCC; 32]))
            .len(),
        0
    );
}
