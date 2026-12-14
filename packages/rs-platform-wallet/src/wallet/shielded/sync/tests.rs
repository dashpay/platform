use super::{apply_scanned_nullifier_spends, balances_across, ShieldedSyncSummary};
use crate::changeset::ShieldedChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::shielded::keys::OrchardKeySet;
use crate::wallet::shielded::shielded_identity_account_index;
use crate::wallet::shielded::store::{
    InMemoryShieldedStore, ShieldedNote, ShieldedStore, SubwalletId,
};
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
    assert!(matches!(summary.balance_total(),
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("wallet-wide shielded balance exceeds u64")));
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
    // The identity account's balance does not count toward the overflow.
    assert_eq!(summary.ordinary_balance_total().unwrap(), u64::MAX - 1);
    summary.balances.insert(1, 2);
    assert!(matches!(summary.ordinary_balance_total(),
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("wallet-wide shielded balance exceeds u64")));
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
    let keys = OrchardKeySet::from_seed(&[0x42; 64], dashcore::Network::Testnet, 0)
        .unwrap()
        .viewing_keys();
    assert!(matches!(balances_across(&store, &[(sub(0), keys)]).await,
        Err(PlatformWalletError::ShieldedStoreError(message))
            if message.contains("exceeds u64")));
}

fn sub(account: u32) -> SubwalletId {
    SubwalletId::new([0xCC; 32], account)
}

/// Build a received (unspent) note carrying `nullifier` at `position`.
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

/// THE core Part-A guarantee: a note that was RECEIVED (persisted to
/// the store) and is later SPENT — its nullifier surfacing on a
/// scanned action in a *subsequent* chunk/pass — is marked
/// `is_spent` purely through the note-scan spend-detection path
/// (`apply_scanned_nullifier_spends`). No nullifier-sync, no SDK
/// call, no checkpoint: just the persisted note's nullifier matched
/// against the scanned-action nullifier set.
#[test]
fn received_then_later_spent_note_is_marked_spent_via_scan() {
    let mut store = InMemoryShieldedStore::new();
    let id = sub(0);
    let owned_nf = [0xAB; 32];

    // Earlier chunk/pass: the note is received and persisted. (In the
    // real loop this is the `save_note` of a trial-decrypted note,
    // which must run before any nullifier replay.)
    store.save_note(id, &received_note(owned_nf, 5)).unwrap();
    assert_eq!(store.get_unspent_notes(id).unwrap().len(), 1);

    // A LATER scanned chunk surfaces a batch of action nullifiers.
    // One of them is `owned_nf` (this note's spend); the rest belong
    // to dummy/padding actions or other wallets and must be no-ops.
    let scanned_nullifiers = [[0x01; 32], owned_nf, [0x02; 32]];
    let mut changeset = ShieldedChangeSet::default();

    let newly_spent = apply_scanned_nullifier_spends(
        &mut store,
        &[id],
        scanned_nullifiers.iter(),
        &mut changeset,
    )
    .expect("scan-based spend detection should not error");

    // The note is now spent — detected entirely via the scan path.
    assert_eq!(newly_spent.get(&id).copied(), Some(1));
    assert!(
        store.get_unspent_notes(id).unwrap().is_empty(),
        "received-then-spent note must no longer be unspent"
    );
    let all = store.get_all_notes(id).unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].is_spent, "note must be flagged is_spent");

    // The spend is recorded on the changeset for the persister, and
    // ONLY the owned nullifier (the dummies did not match).
    let recorded = changeset.nullifiers_spent.get(&id).expect("spend recorded");
    assert_eq!(recorded.as_slice(), &[owned_nf]);

    // A re-scan that surfaces the same nullifier again is idempotent:
    // `mark_spent` returns false for the already-spent note, so no new
    // spend is reported.
    let mut changeset2 = ShieldedChangeSet::default();
    let again = apply_scanned_nullifier_spends(
        &mut store,
        &[id],
        scanned_nullifiers.iter(),
        &mut changeset2,
    )
    .unwrap();
    assert!(
        again.is_empty(),
        "re-detecting an already-spent note must be a no-op"
    );
    assert!(changeset2.nullifiers_spent.is_empty());
}

/// Same-scan case: a note received earlier in the SAME pass (already
/// persisted by the time the nullifier replay runs) and spent by an
/// action in that same scan is still caught — the replay looks the
/// nullifier up in the persisted store, not just this pass's
/// freshly-decrypted set.
#[test]
fn note_received_and_spent_in_same_scan_is_marked_spent() {
    let mut store = InMemoryShieldedStore::new();
    let id = sub(0);
    let owned_nf = [0xCD; 32];

    // Receipt persisted first (mirrors the save-loop running before
    // the replay within one `sync_notes_across` pass).
    store.save_note(id, &received_note(owned_nf, 0)).unwrap();

    // The same pass's scanned actions include this note's spend.
    let scanned = [owned_nf];
    let mut changeset = ShieldedChangeSet::default();
    let newly_spent =
        apply_scanned_nullifier_spends(&mut store, &[id], scanned.iter(), &mut changeset).unwrap();

    assert_eq!(newly_spent.get(&id).copied(), Some(1));
    assert!(store.get_unspent_notes(id).unwrap().is_empty());
}

/// Scanned nullifiers the wallet does not own (every action belongs to
/// other wallets / dummies) never touch this subwallet's notes.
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
    assert_eq!(
        store.get_unspent_notes(id).unwrap().len(),
        1,
        "an unowned scanned nullifier must not spend our note"
    );
    assert!(changeset.nullifiers_spent.is_empty());
}

/// Spend detection is scoped per subwallet: two subwallets each own a
/// note, and only the one whose nullifier appears in the scan is
/// marked spent.
#[test]
fn scan_spend_detection_is_per_subwallet() {
    let mut store = InMemoryShieldedStore::new();
    let a = sub(0);
    let b = sub(1);
    let nf_a = [0xA0; 32];
    let nf_b = [0xB0; 32];
    store.save_note(a, &received_note(nf_a, 0)).unwrap();
    store.save_note(b, &received_note(nf_b, 1)).unwrap();

    // Only subwallet A's nullifier is on-chain this scan.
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
