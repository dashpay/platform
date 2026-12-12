use super::{apply_scanned_nullifier_spends, balances_across, ShieldedSyncSummary};
use crate::changeset::ShieldedChangeSet;
use crate::error::PlatformWalletError;
use crate::test_support::fixtures;
use crate::wallet::shielded::shielded_identity_account_index;
use crate::wallet::shielded::store::{
    InMemoryShieldedStore, ShieldedNote, ShieldedStore, SubwalletId,
};
use std::assert_matches;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::RwLock;

#[test]
fn should_check_wallet_wide_balance_overflow() {
    let mut summary = ShieldedSyncSummary::default();
    assert_eq!(summary.balance_total().unwrap(), 0);
    summary.balances = BTreeMap::from([(0, u64::MAX - 1), (1, 1)]);
    assert_eq!(summary.balance_total().unwrap(), u64::MAX);
    summary.balances.insert(2, 1);
    assert_matches!(summary.balance_total(),
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("wallet-wide shielded balance exceeds u64"));
}

#[test]
fn should_leave_identity_accounts_out_of_the_ordinary_balance() {
    let identity_account = shielded_identity_account_index(0).unwrap();
    let summary = ShieldedSyncSummary {
        balances: BTreeMap::from([(0, 100), (1, 50), (identity_account, 900)]),
        ..ShieldedSyncSummary::default()
    };
    assert_eq!(summary.ordinary_balance_total().unwrap(), 150);
    assert_eq!(summary.balance_total().unwrap(), 1_050);
}

#[test]
fn should_report_zero_ordinary_balance_for_an_empty_summary() {
    let summary = ShieldedSyncSummary::default();
    assert_eq!(summary.ordinary_balance_total().unwrap(), 0);
}

#[test]
fn should_check_ordinary_balance_overflow() {
    let identity_account = shielded_identity_account_index(0).unwrap();
    let mut summary = ShieldedSyncSummary {
        balances: BTreeMap::from([(0, u64::MAX - 1), (identity_account, u64::MAX)]),
        ..ShieldedSyncSummary::default()
    };
    assert_eq!(summary.ordinary_balance_total().unwrap(), u64::MAX - 1);
    summary.balances.insert(1, 2);
    assert_matches!(summary.ordinary_balance_total(),
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("wallet-wide shielded balance exceeds u64"));
}

#[tokio::test]
async fn should_propagate_account_balance_overflow_from_sync_read() {
    let mut store = InMemoryShieldedStore::new();
    let mut note = received_note([1; 32], 0);
    note.value = u64::MAX;
    store.save_note(sub(0), &note).unwrap();
    note.nullifier = [2; 32];
    note.position = 1;
    note.value = 1;
    store.save_note(sub(0), &note).unwrap();
    let store = Arc::new(RwLock::new(store));
    let keys = fixtures::orchard_keys(&[0x42; 64], 0).viewing_keys();
    assert_matches!(balances_across(&store, &[(sub(0), keys)]).await,
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("exceeds u64"));
}

fn sub(account: u32) -> SubwalletId {
    SubwalletId::new([0xCC; 32], account)
}

fn received_note(nullifier: [u8; 32], position: u64) -> ShieldedNote {
    ShieldedNote {
        position,
        cmx: [0x11; 32],
        nullifier,
        block_height: 10,
        is_spent: false,
        value: 1_000,
        note_data: vec![0u8; 115],
    }
}

#[test]
fn received_then_later_spent_note_is_marked_spent_via_scan() {
    let mut store = InMemoryShieldedStore::new();
    let id = sub(0);
    let owned_nf = [0xAB; 32];

    store.save_note(id, &received_note(owned_nf, 5)).unwrap();
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);

    let scanned_nullifiers = [[0x01; 32], owned_nf, [0x02; 32]];
    let mut changeset = ShieldedChangeSet::default();

    let newly_spent = apply_scanned_nullifier_spends(
        &mut store,
        &[id],
        scanned_nullifiers.iter(),
        &mut changeset,
    )
    .expect("scan-based spend detection should not error");

    assert_eq!(newly_spent.get(&id).copied(), Some(1));
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
    let all = store.get_all_notes(id).unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].is_spent);

    let recorded = changeset.nullifiers_spent.get(&id).unwrap();
    assert_eq!(recorded.as_slice(), &[owned_nf]);

    let mut changeset2 = ShieldedChangeSet::default();
    let again = apply_scanned_nullifier_spends(
        &mut store,
        &[id],
        scanned_nullifiers.iter(),
        &mut changeset2,
    )
    .unwrap();
    assert!(again.is_empty());
    assert!(changeset2.nullifiers_spent.is_empty());
}

#[test]
fn note_received_and_spent_in_same_scan_is_marked_spent() {
    let mut store = InMemoryShieldedStore::new();
    let id = sub(0);
    let owned_nf = [0xCD; 32];

    store.save_note(id, &received_note(owned_nf, 0)).unwrap();

    let scanned = [owned_nf];
    let mut changeset = ShieldedChangeSet::default();
    let newly_spent =
        apply_scanned_nullifier_spends(&mut store, &[id], scanned.iter(), &mut changeset).unwrap();

    assert_eq!(newly_spent.get(&id).copied(), Some(1));
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
}

#[test]
fn unowned_scanned_nullifiers_are_noops() {
    let mut store = InMemoryShieldedStore::new();
    let id = sub(0);
    store.save_note(id, &received_note([0x55; 32], 0)).unwrap();

    let scanned = [[0x01; 32], [0x02; 32], [0x03; 32]];
    let mut changeset = ShieldedChangeSet::default();
    let newly_spent =
        apply_scanned_nullifier_spends(&mut store, &[id], scanned.iter(), &mut changeset).unwrap();

    assert!(newly_spent.is_empty());
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);
    assert!(changeset.nullifiers_spent.is_empty());
}

#[test]
fn scan_spend_detection_is_per_subwallet() {
    let mut store = InMemoryShieldedStore::new();
    let a = sub(0);
    let b = sub(1);
    let nf_a = [0xA0; 32];
    let nf_b = [0xB0; 32];
    store.save_note(a, &received_note(nf_a, 0)).unwrap();
    store.save_note(b, &received_note(nf_b, 1)).unwrap();

    let scanned = [nf_a];
    let mut changeset = ShieldedChangeSet::default();
    let newly_spent =
        apply_scanned_nullifier_spends(&mut store, &[a, b], scanned.iter(), &mut changeset)
            .unwrap();

    assert_eq!(newly_spent.get(&a).copied(), Some(1));
    assert!(!newly_spent.contains_key(&b));
    assert!(store.get_unspent_notes(a).unwrap().is_empty());
    assert_eq!(store.get_unspent_notes(b).unwrap().len(), 1);
}
