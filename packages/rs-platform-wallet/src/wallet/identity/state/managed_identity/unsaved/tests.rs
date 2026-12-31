use std::collections::{BTreeMap, BTreeSet};

use dpp::identity::KeyID;

use super::*;
use crate::changeset::IdentityKeyDerivationIndices;
use crate::test_support::{fixtures, prelude::*, RecordingPersister};
use crate::wallet::identity::state::manager::IdentityManager;
use crate::wallet::identity::{DashPayProfile, DpnsNameInfo, IdentityStatus, PaymentEntry};
use crate::BlockTime;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;

const WALLET: WalletId = [9; 32];

fn store() -> (Arc<RecordingPersister>, WalletPersister) {
    let recorder = Arc::new(RecordingPersister::new());
    let writer = fixtures::writer(WALLET, &recorder);
    (recorder, writer)
}

fn owner() -> Identifier {
    identifier(1)
}

fn managed() -> ManagedIdentity {
    ManagedIdentity::new(fixtures::identity(owner(), BTreeMap::new()), 0)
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

fn name(label: &str) -> DpnsNameInfo {
    DpnsNameInfo {
        label: label.to_string(),
        acquired_at: None,
    }
}

fn last_committed(recorder: &RecordingPersister) -> PlatformWalletChangeSet {
    recorder
        .committed(&WALLET)
        .pop()
        .expect("the store took a changeset")
}

fn stored_entry(changeset: &PlatformWalletChangeSet) -> &crate::changeset::IdentityEntry {
    changeset
        .identities
        .as_ref()
        .and_then(|identities| identities.identities.get(&owner()))
        .expect("the changeset carries the identity's snapshot")
}

#[test]
fn should_keep_a_refused_change_and_store_it_with_the_next_save() {
    let (recorder, writer) = store();
    let mut managed = managed();

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed.set_status(IdentityStatus::Active, &writer);

    assert_eq!(managed.status, IdentityStatus::Active);
    assert!(managed.has_unsaved_changes());
    assert!(recorder.committed(&WALLET).is_empty());

    managed.add_contested_dpns_name("alice".to_string(), &writer);

    assert!(!managed.has_unsaved_changes());
    let stored = last_committed(&recorder);
    let entry = stored_entry(&stored);
    assert_eq!(entry.status, IdentityStatus::Active);
    assert_eq!(entry.contested_dpns_names, vec!["alice".to_string()]);
}

#[test]
fn should_store_a_refused_change_again_when_asked_and_only_then() {
    let (recorder, writer) = store();
    let mut managed = managed();
    managed
        .save_owed(&writer)
        .expect("nothing is owed, so nothing is stored");
    assert!(recorder.stored().is_empty());

    recorder.fail_next_store(PersistenceErrorKind::Transient);
    managed.set_dpns_names(vec![name("alice")], &writer);
    assert!(managed.has_unsaved_changes());

    managed.save_owed(&writer).expect("the store takes it now");

    assert!(!managed.has_unsaved_changes());
    assert_eq!(
        stored_entry(&last_committed(&recorder)).dpns_names,
        vec![name("alice")]
    );
    let stores = recorder.stored().len();
    managed
        .save_owed(&writer)
        .expect("nothing is owed any more");
    assert_eq!(recorder.stored().len(), stores);
}

#[test]
fn should_store_the_identity_as_it_is_when_the_retry_runs() {
    let (recorder, writer) = store();
    let mut managed = managed();

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed.set_dpns_names(vec![name("alice")], &writer);
    managed.dpns_names.push(name("bob"));
    managed.save_owed(&writer).expect("the store takes it now");

    assert_eq!(
        stored_entry(&last_committed(&recorder)).dpns_names,
        vec![name("alice"), name("bob")]
    );
}

/// A snapshot without a profile does not say that one was removed, so a refused removal has to be
/// named again, also after the snapshot alone was stored.
#[test]
fn should_name_a_refused_change_of_the_profile_until_the_store_took_it() {
    let (recorder, writer) = store();
    let mut managed = managed();
    let profile = DashPayProfile {
        display_name: Some("Alice".to_string()),
        ..Default::default()
    };
    managed.take_synced_dashpay_profile(Some(profile), 10, &writer);

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed.take_synced_dashpay_profile(None, 11, &writer);
    assert!(managed.has_unsaved_changes());

    managed
        .persist_refreshed_balance(500, BlockTime::new(10, 10, 10), &writer)
        .expect("the store takes the balance");
    assert_eq!(last_committed(&recorder).dashpay_profiles, None);
    assert!(managed.has_unsaved_changes());

    // The next sync finds what the wallet already holds, so only the debt stores it.
    managed.take_synced_dashpay_profile(None, 12, &writer);
    assert!(managed.has_unsaved_changes());
    managed.save_owed(&writer).expect("the store takes it now");

    let stored = last_committed(&recorder);
    assert_eq!(stored_entry(&stored).dashpay_profile, None);
    assert_eq!(
        stored.dashpay_profiles,
        Some(BTreeMap::from([(owner(), None)]))
    );
    assert!(!managed.has_unsaved_changes());

    managed.set_status(IdentityStatus::Active, &writer);
    assert_eq!(last_committed(&recorder).dashpay_profiles, None);
}

#[test]
fn should_keep_the_breadcrumb_of_a_key_row_the_store_refused() {
    let (recorder, writer) = store();
    let mut managed = managed();
    let breadcrumb = (WALLET, 4, 1);

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed
        .add_key(key(1), Some(breadcrumb), &writer)
        .expect_err("the refusal is reported");
    assert!(managed.identity.public_keys().contains_key(&1));
    assert!(managed.has_unsaved_changes());

    managed.disable_keys(&[1], 99, &writer);

    assert!(!managed.has_unsaved_changes());
    let stored = last_committed(&recorder);
    let row = stored
        .identity_keys
        .as_ref()
        .and_then(|keys| keys.upserts.get(&(owner(), 1)))
        .expect("the key's row is stored");
    assert_eq!(row.wallet_id, Some(WALLET));
    assert_eq!(
        row.derivation_indices,
        Some(IdentityKeyDerivationIndices {
            identity_index: 4,
            key_index: 1,
        })
    );
    assert_eq!(row.public_key.disabled_at(), Some(99));
}

#[test]
fn should_store_an_owed_key_row_with_the_key_as_the_identity_holds_it() {
    let (recorder, writer) = store();
    let mut managed = managed();

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed
        .add_key(key(1), None, &writer)
        .expect_err("the refusal is reported");
    let mut keys = managed.identity.public_keys().clone();
    keys.get_mut(&1).unwrap().set_disabled_at(7);
    {
        use dpp::identity::accessors::IdentitySettersV0;
        managed.identity.set_public_keys(keys);
    }
    managed.save_owed(&writer).expect("the store takes it now");

    let stored = last_committed(&recorder);
    let row = &stored.identity_keys.as_ref().unwrap().upserts[&(owner(), 1)];
    assert_eq!(row.public_key.disabled_at(), Some(7));
}

#[test]
fn should_send_no_key_rows_with_a_snapshot_when_none_are_owed() {
    let (recorder, writer) = store();
    let mut managed = managed();

    managed.set_status(IdentityStatus::Active, &writer);
    assert!(last_committed(&recorder).identity_keys.is_none());

    managed
        .store_keys_with_snapshot(Vec::new(), &writer)
        .expect("the store takes it");
    assert!(last_committed(&recorder)
        .identity_keys
        .is_some_and(|keys| keys.upserts.is_empty()));
}

#[test]
fn should_keep_a_new_identity_the_store_refused_and_store_it_later() {
    let (recorder, writer) = store();
    let mut manager = IdentityManager::new();
    let with_key = fixtures::identity(owner(), BTreeMap::from([(1, key(1))]));

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    manager
        .add_identity(with_key, 0, WALLET, &writer)
        .expect("the identity is added");

    assert!(manager.managed_identity(&owner()).is_some());
    assert!(manager.owes_the_store());
    assert!(recorder.committed(&WALLET).is_empty());

    assert_eq!(manager.save_owed(&writer), 0);

    assert!(!manager.owes_the_store());
    let stored = last_committed(&recorder);
    assert!(stored_entry(&stored).id == owner());
    assert!(stored
        .identity_keys
        .is_some_and(|keys| keys.upserts.contains_key(&(owner(), 1))));
}

#[test]
fn should_store_a_refused_removal_again() {
    let (recorder, writer) = store();
    let mut manager = IdentityManager::new();
    manager
        .add_identity(
            fixtures::identity(owner(), BTreeMap::new()),
            0,
            WALLET,
            &writer,
        )
        .unwrap();

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    manager
        .remove_identity(&owner(), &writer)
        .expect("the identity is removed");

    assert!(manager.managed_identity(&owner()).is_none());
    assert!(manager.owes_the_store());

    assert_eq!(manager.save_owed(&writer), 0);

    assert!(!manager.owes_the_store());
    assert!(last_committed(&recorder)
        .identities
        .is_some_and(|identities| identities.removed.contains(&owner())));
}

#[test]
fn should_drop_an_owed_removal_when_the_identity_is_added_back() {
    let (recorder, writer) = store();
    let mut manager = IdentityManager::new();
    let identity = || fixtures::identity(owner(), BTreeMap::new());
    manager
        .add_identity(identity(), 0, WALLET, &writer)
        .unwrap();
    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    manager.remove_identity(&owner(), &writer).unwrap();

    manager
        .add_identity(identity(), 0, WALLET, &writer)
        .unwrap();

    assert!(!manager.owes_the_store());
    let stores = recorder.stored().len();
    assert_eq!(manager.save_owed(&writer), 0);
    assert_eq!(recorder.stored().len(), stores);
    assert!(recorder.committed(&WALLET).iter().all(|changeset| changeset
        .identities
        .as_ref()
        .is_none_or(|identities| identities.removed.is_empty())));
}

#[test]
fn should_count_what_the_store_keeps_refusing() {
    let (recorder, writer) = store();
    recorder.refuse_stores(Some(PersistenceErrorKind::Fatal));
    let mut manager = IdentityManager::new();
    manager
        .add_identity(
            fixtures::identity(owner(), BTreeMap::new()),
            0,
            WALLET,
            &writer,
        )
        .unwrap();
    manager
        .add_out_of_wallet_identity(fixtures::identity(identifier(2), BTreeMap::new()), &writer)
        .unwrap();
    manager.remove_identity(&identifier(2), &writer).unwrap();

    assert_eq!(manager.save_owed(&writer), 2);
    assert!(manager.owes_the_store());
}

#[test]
fn should_reach_the_store_with_an_identitys_snapshot_only_where_it_is_accounted_for() {
    let module = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/wallet");
    let mut callers = BTreeMap::new();
    let mut pending = vec![module.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let name = path
                .strip_prefix(&module)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if !name.ends_with(".rs") || name.ends_with("tests.rs") {
                continue;
            }
            let text: String = std::fs::read_to_string(&path)
                .unwrap()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let calls = text.matches(".snapshot_changeset()").count();
            if calls > 0 {
                callers.insert(name, calls);
            }
        }
    }
    let state = "identity/state/managed_identity";
    assert_eq!(
        callers,
        BTreeMap::from([
            // A name update takes its labels back when the store refuses it for good.
            ("identity/network/dpns_marketplace.rs".to_string(), 2),
            // A give-up takes its label back when the store refuses it.
            (
                "identity/network/dpns_marketplace/give_up.rs".to_string(),
                1
            ),
            // A payment history stored again for a host, which hears of a refusal and asks again.
            ("identity/network/payments.rs".to_string(), 1),
            // The contact-profile sweep keeps its own debt.
            ("identity/network/profile.rs".to_string(), 1),
            // A payment entry is taken back when its store fails, so the sweep records it again.
            // An identity adopted from an asset lock is stored again while the lock is unconsumed.
            (format!("{state}/identity_ops.rs"), 2),
            // The balance refresh keeps its own debt.
            (format!("{state}/sync.rs"), 1),
            (format!("{state}/unsaved.rs"), 1),
        ])
    );
}

#[tokio::test]
async fn should_store_what_is_owed_when_the_wallet_runs_its_periodic_pass() {
    let recorder = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) =
        crate::test_support::test_platform_wallet_manager_with(Arc::clone(&recorder)).await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    {
        let mut info = wallet.ledger().write().await.unwrap();
        recorder.fail_next_store(PersistenceErrorKind::Fatal);
        info.identity_manager
            .add_identity(
                fixtures::identity(owner(), BTreeMap::new()),
                0,
                wallet_id,
                wallet.persister(),
            )
            .unwrap();
        assert!(info.identity_manager.owes_the_store());
    }
    let holds_the_identity = |recorder: &RecordingPersister| {
        recorder.committed(&wallet_id).iter().any(|changeset| {
            changeset
                .identities
                .as_ref()
                .is_some_and(|identities| identities.identities.contains_key(&owner()))
        })
    };
    assert!(!holds_the_identity(&recorder));

    wallet.identity().save_owed_identity_records().await;

    assert!(holds_the_identity(&recorder));
    let info = wallet.ledger().read().await.unwrap();
    assert!(!info.identity_manager.owes_the_store());
    drop(info);
    let stores = recorder.stored().len();
    wallet.identity().save_owed_identity_records().await;
    assert_eq!(recorder.stored().len(), stores);
}

#[test]
fn should_not_bring_back_a_key_removed_while_its_row_was_owed() {
    use dpp::identity::accessors::IdentitySettersV0;

    let (recorder, writer) = store();
    let mut managed = managed();

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed
        .add_key(key(1), Some((WALLET, 4, 1)), &writer)
        .expect_err("the refusal is reported");
    managed.identity.set_public_keys(BTreeMap::new());
    managed.save_owed(&writer).expect("the store takes it now");

    assert!(!managed.has_unsaved_changes());
    assert!(last_committed(&recorder)
        .identity_keys
        .is_none_or(|keys| keys.upserts.is_empty()));
}

#[test]
fn should_store_a_key_removal_and_owe_it_when_refused() {
    let (recorder, writer) = store();
    let mut managed = managed();
    let removal = || IdentityKeysChangeSet {
        removed: BTreeSet::from([(owner(), 3)]),
        ..Default::default()
    };

    managed
        .save(Some(removal()), &writer)
        .expect("the store takes it");
    assert_eq!(
        last_committed(&recorder).identity_keys.unwrap().removed,
        BTreeSet::from([(owner(), 3)])
    );

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed
        .save(Some(removal()), &writer)
        .expect_err("the refusal is reported");
    assert!(managed.has_unsaved_changes());
    managed.save_owed(&writer).expect("the store takes it now");

    assert_eq!(
        last_committed(&recorder).identity_keys.unwrap().removed,
        BTreeSet::from([(owner(), 3)])
    );
    assert!(!managed.has_unsaved_changes());
}

#[test]
fn should_keep_an_owed_key_row_when_a_balance_refresh_stores_the_snapshot() {
    let (recorder, writer) = store();
    let mut managed = managed();
    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed
        .add_key(key(1), Some((WALLET, 4, 1)), &writer)
        .expect_err("the refusal is reported");

    managed
        .persist_refreshed_balance(500, BlockTime::new(10, 10, 10), &writer)
        .expect("the store takes the balance");

    assert!(!managed.unsaved.record);
    assert!(managed.has_unsaved_changes());
    managed.save_owed(&writer).expect("the store takes it now");
    let stored = last_committed(&recorder);
    let row = &stored.identity_keys.as_ref().unwrap().upserts[&(owner(), 1)];
    assert_eq!(row.public_key, key(1));
    assert_eq!(row.wallet_id, Some(WALLET));
    assert!(row.derivation_indices.is_some());
    assert!(!managed.has_unsaved_changes());
}

#[test]
fn should_owe_no_snapshot_once_a_recorded_payment_stored_it() {
    let (recorder, writer) = store();
    let mut managed = managed();
    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed.set_status(IdentityStatus::Active, &writer);
    assert!(managed.has_unsaved_changes());

    let payment = || PaymentEntry::new_sent(identifier(2), 1_000, None);
    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed
        .record_dashpay_payment("tx".to_string(), payment(), &writer)
        .expect_err("the refusal is reported");
    assert!(managed.has_unsaved_changes());

    managed
        .record_dashpay_payment("tx".to_string(), payment(), &writer)
        .expect("the store takes it now");

    assert!(!managed.has_unsaved_changes());
    assert_eq!(
        stored_entry(&last_committed(&recorder)).status,
        IdentityStatus::Active
    );
}

#[test]
fn should_not_give_an_owed_breadcrumb_to_another_key_under_the_same_id() {
    let (recorder, writer) = store();
    let mut managed = managed();
    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed
        .add_key(key(1), Some((WALLET, 4, 1)), &writer)
        .expect_err("the refusal is reported");
    let mut other = key(1);
    other.set_data(BinaryData::new(vec![0x03; 33]));

    managed
        .add_key(other.clone(), None, &writer)
        .expect("the store takes it");

    let stored = last_committed(&recorder);
    let row = &stored.identity_keys.as_ref().unwrap().upserts[&(owner(), 1)];
    assert_eq!(row.public_key, other);
    assert_eq!(row.derivation_indices, None);
}

#[test]
fn should_not_queue_another_copy_when_the_store_refuses_a_retry_too() {
    let (recorder, writer) = store();
    let mut managed = managed();

    recorder.refuse_stores(Some(PersistenceErrorKind::Transient));
    managed.set_status(IdentityStatus::Active, &writer);
    for _ in 0..3 {
        managed.save_owed(&writer).expect_err("still refused");
    }
    recorder.refuse_stores(None);
    managed.save_owed(&writer).expect("the store takes it now");

    assert!(!managed.has_unsaved_changes());
    assert_eq!(recorder.committed(&WALLET).len(), 2);
}

#[test]
fn should_store_a_change_again_that_the_queue_dropped() {
    let (recorder, writer) = store();
    let mut managed = managed();

    recorder.fail_next_store(PersistenceErrorKind::Transient);
    managed
        .add_key(key(1), Some((WALLET, 4, 1)), &writer)
        .expect_err("the refusal is reported");
    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed.save_owed(&writer).expect("the store takes it now");

    assert!(!managed.has_unsaved_changes());
    assert_eq!(recorder.committed(&WALLET).len(), 1);
    let stored = last_committed(&recorder);
    let row = &stored.identity_keys.as_ref().unwrap().upserts[&(owner(), 1)];
    assert_eq!(row.wallet_id, Some(WALLET));
    assert!(row.derivation_indices.is_some());
}

#[test]
fn should_owe_the_snapshot_until_a_sent_payment_is_stored() {
    let (recorder, writer) = store();
    let mut managed = managed();
    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    managed.set_status(IdentityStatus::Active, &writer);

    let payment = || PaymentEntry::new_sent(identifier(2), 1_000, None);
    recorder.fail_next_store(PersistenceErrorKind::Transient);
    managed
        .record_sent_dashpay_payment("queued".to_string(), payment(), &writer)
        .expect("the payment is kept");
    assert!(recorder.committed(&WALLET).is_empty());
    assert!(managed.has_unsaved_changes());

    managed
        .record_sent_dashpay_payment("stored".to_string(), payment(), &writer)
        .expect("the store takes it");
    assert!(!managed.has_unsaved_changes());
    assert_eq!(
        stored_entry(&last_committed(&recorder)).status,
        IdentityStatus::Active
    );
}

#[test]
fn should_not_hold_back_a_removal_for_another_the_store_refused() {
    let (recorder, writer) = store();
    let mut manager = IdentityManager::new();
    for id in [1, 2] {
        manager
            .add_out_of_wallet_identity(
                fixtures::identity(identifier(id), BTreeMap::new()),
                &writer,
            )
            .unwrap();
    }

    recorder.fail_next_store(PersistenceErrorKind::Fatal);
    manager.remove_identity(&identifier(1), &writer).unwrap();
    manager.remove_identity(&identifier(2), &writer).unwrap();

    let removed = |recorder: &RecordingPersister| {
        last_committed(recorder)
            .identities
            .map(|identities| identities.removed)
    };
    assert_eq!(removed(&recorder), Some(BTreeSet::from([identifier(2)])));
    assert!(manager.owes_the_store());

    assert_eq!(manager.save_owed(&writer), 0);
    assert_eq!(removed(&recorder), Some(BTreeSet::from([identifier(1)])));
    assert!(!manager.owes_the_store());
}
