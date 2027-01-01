use super::*;
use crate::{
    changeset::Merge,
    test_support::{prelude::*, RecordingPersister},
    wallet::identity::PaymentEntry,
};
use dpp::identity::{identity_public_key::v1::IdentityPublicKeyV1, KeyID};

/// A backend whose every `store` fails, to pin that a failed persist is surfaced and not
/// swallowed.
fn refusing_every_store() -> Arc<dyn PlatformWalletPersistence> {
    let backend = RecordingPersister::new();
    backend.refuse_stores(Some(PersistenceErrorKind::Fatal));
    Arc::new(backend)
}

fn key(id: KeyID) -> IdentityPublicKey {
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(vec![0x02; 33]),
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
            id: identifier(1u8),
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance,
            revision,
        })
    }
    let cache = at(6, 10, vec![limited(3, 100, Some(9))]);
    let older = at(5, 20, vec![limited(3, 50, None), limited(4, 1, None)]);
    let mut managed = ManagedIdentity::new(cache.clone(), 0);
    managed.last_updated_balance_block_time = Some(block(9));
    for height in [8, 9] {
        assert!(!managed.take_fetched_identity(&older, block(height)));
        assert_eq!(managed.identity, cache);
    }
    assert!(!managed.take_fetched_identity(&older, block(10)));
    assert_eq!(managed.identity, at(6, 20, vec![limited(3, 100, Some(9))]));
    assert_eq!(managed.last_updated_balance_block_time, Some(block(10)));

    let mut live = ManagedIdentity::new(at(6, 10, vec![limited(3, 100, None)]), 0);
    live.last_updated_balance_block_time = Some(block(9));
    let disabling = at(5, 20, vec![limited(3, 500, Some(4))]);
    assert!(!live.take_fetched_identity(&disabling, block(9)));
    assert_eq!(live.identity, at(6, 10, vec![limited(3, 500, Some(4))]));
    let mut stamped = ManagedIdentity::new(at(6, 10, vec![limited(3, 100, Some(99))]), 0);
    for _ in 0..2 {
        assert!(
            !stamped.take_fetched_identity(&at(5, 10, vec![limited(3, 100, Some(4))]), block(9))
        );
        assert_eq!(stamped.identity, at(6, 10, vec![limited(3, 100, Some(99))]));
    }

    let same = at(6, 30, vec![limited(3, 600, Some(7)), limited(4, 1, None)]);
    assert!(managed.take_fetched_identity(&same, block(11)));
    assert_eq!(managed.identity, same);
    assert_eq!(managed.last_updated_balance_block_time, Some(block(11)));
    let newer = at(7, 40, vec![limited(3, 600, Some(7))]);
    assert!(managed.take_fetched_identity(&newer, block(12)));
    assert_eq!(managed.identity, newer);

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
            id: identifier(1u8),
            public_keys: BTreeMap::from([(3, disabled.clone())]),
            balance: 0,
            revision: 6,
        }),
        0,
    );
    let fetched = |revision| {
        Identity::V0(IdentityV0 {
            id: identifier(1u8),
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
            id: identifier(1u8),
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
    let id = identifier(1u8);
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
    let persister = Arc::new(RecordingPersister::default());
    let p = fixtures::writer(wallet_id, &persister);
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
        let stores = persister.stored_changesets();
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

    persister.clear_stored();
    managed
        .store_fetched_identity(&identity(6, vec![key(1), key(2)]), block(2), &p)
        .unwrap();
    let stores = persister.stored_changesets();
    assert_eq!(stores.len(), 1);
    assert!(stores[0].identity_keys.as_ref().unwrap().upserts.is_empty());
    assert_eq!(managed.identity.revision(), 7);
    assert_eq!(managed.identity.public_keys()[&2], disabled);
}

#[test]
fn merge_dpns_names_persists_one_complete_snapshot() {
    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 0);
    let persister = Arc::new(RecordingPersister::default());
    let p = fixtures::writer([0xAB; 32], &persister);
    let name = |label: &str| DpnsNameInfo {
        label: label.to_string(),
        acquired_at: None,
    };

    managed.add_dpns_name(name("alice"), &p);
    let added = managed.merge_dpns_names([name("alice"), name("bob"), name("carol")], &p);

    assert_eq!(added, 2);
    let stores = persister.stored_changesets();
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
    assert_eq!(persister.stored_changesets().len(), 2);
}

fn dpns_test_identity() -> (ManagedIdentity, Arc<RecordingPersister>, WalletPersister) {
    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let persister = Arc::new(RecordingPersister::default());
    let p = fixtures::writer([0xAB; 32], &persister);
    (ManagedIdentity::new(identity, 0), persister, p)
}

fn dpns_name(label: &str, acquired_at: Option<u64>) -> DpnsNameInfo {
    DpnsNameInfo {
        label: label.to_string(),
        acquired_at,
    }
}

fn dpns_store_count(persister: &RecordingPersister) -> usize {
    persister.stored_changesets().len()
}

/// The owned and contested labels of the last identity snapshot stored.
fn stored_dpns_lists(persister: &RecordingPersister) -> (Vec<String>, Vec<String>) {
    let entry = persister
        .stored_changesets()
        .into_iter()
        .rev()
        .find_map(|changeset| changeset.identities?.identities.pop_first())
        .expect("an identity snapshot is stored")
        .1;
    (
        entry
            .dpns_names
            .into_iter()
            .map(|name| name.label)
            .collect(),
        entry.contested_dpns_names,
    )
}

/// A name an earlier wallet stored as owned when it registered it, while the identity only
/// contends for it, leaves the owned list once its contest is synced (Swift restores the
/// stored owned names into the wallet on launch, so the label would otherwise come back).
#[test]
fn should_drop_an_owned_name_whose_contest_the_identity_contends_in() {
    let (mut managed, persister, p) = dpns_test_identity();
    managed.wallet_id = Some([0xAB; 32]);
    managed.set_dpns_names(
        vec![dpns_name("Bob", Some(10)), dpns_name("Keeper7", Some(20))],
        &p,
    );
    let before = dpns_store_count(&persister);

    managed.set_contested_dpns_names(vec!["b0b".to_string()], &p);

    assert_eq!(managed.dpns_names, vec![dpns_name("Keeper7", Some(20))]);
    assert_eq!(managed.contested_dpns_names, vec!["b0b".to_string()]);
    assert_eq!(dpns_store_count(&persister), before + 1);
    assert_eq!(
        stored_dpns_lists(&persister),
        (vec!["Keeper7".to_string()], vec!["b0b".to_string()])
    );
}

#[test]
fn should_drop_a_stale_owned_name_when_its_contest_is_added() {
    let (mut managed, persister, p) = dpns_test_identity();
    managed.set_dpns_names(vec![dpns_name("Bob", Some(10))], &p);
    managed.add_contested_dpns_name("b0b".to_string(), &p);
    let after_first = dpns_store_count(&persister);
    assert_eq!(
        stored_dpns_lists(&persister),
        (Vec::new(), vec!["b0b".to_string()])
    );

    // The label is listed already and no owned name is in its contest: nothing to store
    managed.add_contested_dpns_name("b0b".to_string(), &p);
    assert_eq!(dpns_store_count(&persister), after_first);

    // A stale owned name restored after the contest was listed still leaves
    managed.dpns_names.push(dpns_name("BOB", None));
    managed.add_contested_dpns_name("b0b".to_string(), &p);
    assert!(managed.dpns_names.is_empty());
    assert_eq!(managed.contested_dpns_names, vec!["b0b".to_string()]);
    assert_eq!(dpns_store_count(&persister), after_first + 1);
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
    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 0);
    let wallet_id: WalletId = [0xAB; 32];
    let persister = Arc::new(RecordingPersister::default());
    let p = fixtures::writer(wallet_id, &persister);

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

    assert_eq!(managed.identity.public_keys().len(), 2);

    let stores = persister.stored_changesets();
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

    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 7);
    let wallet_id: WalletId = [0xAB; 32];
    managed.wallet_id = Some(wallet_id);
    let persister = Arc::new(RecordingPersister::default());
    let p = fixtures::writer(wallet_id, &persister);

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

    let stores = persister.stored_changesets();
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
    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 0);
    let persister = Arc::new(RecordingPersister::default());
    let p = fixtures::writer([0xAB; 32], &persister);
    managed.add_keys(Vec::new(), &p).unwrap();
    assert!(persister.stored_changesets().is_empty());
}

#[test]
fn add_keys_surfaces_persist_failure() {
    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 0);
    let wallet_id: WalletId = [0xAB; 32];
    let p = WalletPersister::new(wallet_id, refusing_every_store());

    let result = managed.add_keys(
        vec![crate::changeset::KeyWithBreadcrumb {
            key: key(0),
            breadcrumb: Some((wallet_id, 7, 0)),
        }],
        &p,
    );
    assert!(result.is_err());
}

/// A snapshot without a profile reads the same for a profile that was removed and for one never
/// read, so every change of the profile is named in `dashpay_profiles` too. That includes one of an
/// observed identity: its stored profile would come back once the wallet has taken it in.
#[test]
fn should_name_a_set_and_a_removed_profile() {
    let owner = identifier(1u8);
    let mut owned = ManagedIdentity::new(fixtures::identity(owner, BTreeMap::new()), 0);
    owned.wallet_id = Some([0xAB; 32]);
    let observed = ManagedIdentity::new_out_of_wallet(fixtures::identity(owner, BTreeMap::new()));
    for managed in [owned, observed] {
        names_a_set_and_a_removed_profile(managed);
    }
}

fn names_a_set_and_a_removed_profile(mut managed: ManagedIdentity) {
    let owner = managed.id();
    let capturing = Arc::new(RecordingPersister::default());
    let persister = WalletPersister::new([0xAB; 32], capturing.clone() as _);
    let profile = crate::wallet::identity::DashPayProfile {
        display_name: Some("Alice".into()),
        ..Default::default()
    };

    managed.set_dashpay_profile(Some(profile.clone()), &persister);
    managed.set_dashpay_profile(None, &persister);

    let mut stores = capturing.stored_changesets().to_vec();
    assert_eq!(stores.len(), 2);
    let named = |store: &PlatformWalletChangeSet| store.dashpay_profiles.clone();
    assert_eq!(
        named(&stores[0]),
        Some([(owner, Some(profile.clone()))].into())
    );
    assert_eq!(named(&stores[1]), Some([(owner, None)].into()));

    // Merged into one round, the later change stands, in either order.
    let (set, removed) = (stores.remove(0), stores.remove(0));
    let mut round = set.clone();
    round.merge(removed.clone());
    assert_eq!(named(&round), Some([(owner, None)].into()));
    let mut round = removed;
    round.merge(set);
    assert_eq!(named(&round), Some([(owner, Some(profile))].into()));
}

/// The order in which a sync and the wallet's own write reach the cache does not matter: the
/// answer proved at the higher block stands, and a refused one stores nothing.
#[test]
fn should_keep_the_profile_proved_at_the_higher_block() {
    let named = |name: &str| {
        Some(crate::wallet::identity::DashPayProfile {
            display_name: Some(name.into()),
            ..Default::default()
        })
    };
    let owner = identifier(1u8);
    let mut managed = ManagedIdentity::new(fixtures::identity(owner, BTreeMap::new()), 0);
    let capturing = Arc::new(RecordingPersister::default());
    let persister = WalletPersister::new([0xAB; 32], capturing.clone() as _);
    let stored = || capturing.stored_changesets().len();

    // The first answer is stored also when there is no profile: a row may be left.
    managed.take_synced_dashpay_profile(None, 9, &persister);
    assert_eq!(
        capturing.stored_changesets()[0].dashpay_profiles,
        Some([(owner, None)].into())
    );
    managed.take_synced_dashpay_profile(None, 9, &persister);
    assert_eq!(stored(), 1);

    managed.take_written_dashpay_profile(named("Alice"), 11, &persister);
    assert_eq!(stored(), 2);
    // A sync that proved absence before the write returns after it.
    managed.take_synced_dashpay_profile(None, 10, &persister);
    assert_eq!(managed.dashpay().profile, named("Alice"));
    assert_eq!(stored(), 2);

    // Another device renamed it, and the sync read that before this write was recorded.
    managed.take_synced_dashpay_profile(named("Bobby"), 13, &persister);
    managed.take_written_dashpay_profile(named("Carol"), 12, &persister);
    assert_eq!(managed.dashpay().profile, named("Bobby"));

    managed.take_synced_dashpay_profile(None, 14, &persister);
    assert_eq!(managed.dashpay().profile, None);
    assert_eq!(stored(), 4);
}

#[test]
fn record_dashpay_payment_emits_single_row_overlay() {
    let owner_id = identifier(1u8);
    let identity = fixtures::identity(owner_id, BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 0);
    let capturing = Arc::new(RecordingPersister::default());
    let p = WalletPersister::new([0xAB; 32], capturing.clone() as _);
    let alice = identifier(0xAA);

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

    let stores = capturing.stored_changesets();
    assert_eq!(stores.len(), 2);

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

    let mut confirmed = PaymentEntry::new_sent(alice, 100, Some("rent".into()));
    confirmed.status = crate::wallet::identity::PaymentStatus::Confirmed;
    drop(stores);
    managed
        .record_dashpay_payment("tx1".into(), confirmed.clone(), &p)
        .unwrap();
    let stores = capturing.stored_changesets();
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
    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = WalletPersister::new([0xAB; 32], refusing_every_store());
    let alice = identifier(0xAA);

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
    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 0);
    let p = WalletPersister::new([0xAB; 32], refusing_every_store());
    let alice = identifier(0xAA);

    managed
        .dashpay
        .payments
        .insert("tx1".into(), PaymentEntry::new_sent(alice, 100, None));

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
    let identity = fixtures::identity(identifier(1u8), BTreeMap::new());
    let mut managed = ManagedIdentity::new(identity, 0);
    let alice = identifier(0xAA);
    let bob = identifier(0xBB);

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
    assert_eq!(managed.payments_for_contact(&identifier(0xCC)).len(), 0);
}
