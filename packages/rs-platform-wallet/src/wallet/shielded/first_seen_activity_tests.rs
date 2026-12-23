//! A payment the wallet receives after its first completed scan is dated by
//! the time a sync first saw it, one row per payment.
//!
//! Drives the real coordinator over a mock Platform in two sessions on one
//! store file, as the app does across a relaunch: the first session's scan
//! finds one receipt (restored history: no date), the second session's pass
//! finds two more receipts in one fetch batch. Each new receipt must be its
//! own `Received` row dated at that pass, and the restored row must stay
//! undated.

use crate::test_support::prelude::*;
use std::collections::BTreeSet;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::activity::{FirstSeen, ShieldedActivityEntry, ShieldedActivityKind};
use super::cancelled_scan_tests::{
    activity, chunked_pool_at, coordinator_at, owned_note, tree_path, viewing_keys,
    RecordingPersistence, WALLET,
};
use super::coordinator::MAX_UNDATED_SIGHTINGS;
use super::keys::AccountViewingKeys;
use super::sync::MultiSyncNotesResult;
use super::SubwalletId;

const RESTORED_VALUE: u64 = 100;
const FIRST_NEW_VALUE: u64 = 200;
const SECOND_NEW_VALUE: u64 = 300;

fn row_of(entries: &[ShieldedActivityEntry], amount: u64) -> &ShieldedActivityEntry {
    entries
        .iter()
        .find(|entry| entry.amount == amount)
        .unwrap_or_else(|| panic!("no row of {amount} in {entries:?}"))
}

#[tokio::test]
async fn should_date_each_payment_received_after_the_first_scan_by_when_it_was_seen() {
    let keys = viewing_keys();
    let restored = owned_note(&keys, RESTORED_VALUE);
    let first_new = owned_note(&keys, FIRST_NEW_VALUE);
    let second_new = owned_note(&keys, SECOND_NEW_VALUE);
    let path = tree_path();
    let host = Arc::new(RecordingPersistence::default());

    // Session 1: the first scan finds the restored receipt.
    {
        let (sdk, _) = chunked_pool_at(&[vec![restored.clone()]], 100).await;
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        let summary = coordinator.sync(true, &CancellationToken::new()).await;
        assert_eq!(summary.success_count(), 1);
        let entries = activity(&coordinator).await;
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(
            entries[0].created_at_ms, 0,
            "history the first scan finds has no date"
        );
    }

    // Session 2: relaunch on the same store; two payments arrived meanwhile
    // and are proven in one batch at a later height.
    let (sdk, _) = chunked_pool_at(
        &[vec![restored, first_new.clone(), second_new.clone()]],
        110,
    )
    .await;
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .expect("restore");
    let before = ShieldedActivityEntry::now_ms();
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    let after = ShieldedActivityEntry::now_ms();
    assert_eq!(summary.success_count(), 1);

    let entries = activity(&coordinator).await;
    assert_eq!(
        entries.len(),
        3,
        "one row per payment, the restored one kept: {entries:?}"
    );
    assert_eq!(row_of(&entries, RESTORED_VALUE).created_at_ms, 0);
    for value in [FIRST_NEW_VALUE, SECOND_NEW_VALUE] {
        let row = row_of(&entries, value);
        assert_eq!(row.kind, ShieldedActivityKind::Received);
        assert_eq!(row.note_cmxs.len(), 1);
        assert!(
            (before..=after).contains(&row.created_at_ms),
            "a new payment is dated when the pass saw it: {row:?}"
        );
    }

    // The next pass meets the same batch again: no new rows, the dates
    // stay, and the dated rows take the batch's height as live rows do,
    // which keeps them in order among confirmed rows.
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1);
    let again = activity(&coordinator).await;
    assert_eq!(again.len(), 3, "{again:?}");
    assert_eq!(
        row_of(&again, RESTORED_VALUE),
        row_of(&entries, RESTORED_VALUE)
    );
    for value in [FIRST_NEW_VALUE, SECOND_NEW_VALUE] {
        let row = row_of(&again, value);
        assert_eq!(row.created_at_ms, row_of(&entries, value).created_at_ms);
        assert_eq!(row.block_height, Some(110));
    }
}

#[tokio::test]
async fn should_not_date_notes_a_restart_scan_reads_again_as_new() {
    let keys = viewing_keys();
    let restored = owned_note(&keys, RESTORED_VALUE);
    let seen = owned_note(&keys, FIRST_NEW_VALUE);
    let path = tree_path();
    let host = Arc::new(RecordingPersistence::default());

    {
        let (sdk, _) = chunked_pool_at(&[vec![restored.clone()]], 100).await;
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        coordinator.sync(true, &CancellationToken::new()).await;
    }
    let (sdk, _) = chunked_pool_at(&[vec![restored.clone(), seen.clone()]], 110).await;
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .expect("restore");
    coordinator.sync(true, &CancellationToken::new()).await;
    let before = activity(&coordinator).await;
    assert_eq!(before.len(), 2, "{before:?}");

    // The restart rewinds the watermark to the first note: the pass reads both notes
    // again, and neither is new, so no row changes its date and none is added.
    coordinator.restart_scan().await.expect("restart");
    let summary = coordinator.sync(true, &CancellationToken::new()).await;
    assert_eq!(summary.success_count(), 1);
    let after = activity(&coordinator).await;
    assert_eq!(after.len(), 2, "{after:?}");
    for value in [RESTORED_VALUE, FIRST_NEW_VALUE] {
        assert_eq!(
            row_of(&after, value).created_at_ms,
            row_of(&before, value).created_at_ms
        );
    }
    assert_eq!(row_of(&after, RESTORED_VALUE).created_at_ms, 0);

    // A payment that arrives before the pass that reads the held notes again is new
    // and is still dated by its sighting; the held rows keep theirs.
    drop(coordinator);
    let arrived = owned_note(&keys, SECOND_NEW_VALUE);
    let (sdk, _) = chunked_pool_at(&[vec![restored, seen, arrived]], 120).await;
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .expect("restore");
    coordinator.restart_scan().await.expect("restart");
    let started = ShieldedActivityEntry::now_ms();
    coordinator.sync(true, &CancellationToken::new()).await;
    let last = activity(&coordinator).await;
    assert_eq!(last.len(), 3, "{last:?}");
    assert!(row_of(&last, SECOND_NEW_VALUE).created_at_ms >= started);
    assert_eq!(row_of(&last, SECOND_NEW_VALUE).block_height, Some(120));
    for value in [RESTORED_VALUE, FIRST_NEW_VALUE] {
        assert_eq!(
            row_of(&last, value).created_at_ms,
            row_of(&before, value).created_at_ms
        );
    }
}

#[tokio::test]
async fn should_keep_a_pass_sighting_until_its_notes_get_rows() {
    let keys = viewing_keys();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let coordinator = coordinator_at(
        sdk,
        &tree_path(),
        &keys,
        Arc::new(RecordingPersistence::default()),
    )
    .await;
    let sub = SubwalletId::new(WALLET, 0);
    let pass = |from: u64, at_ms: u64| MultiSyncNotesResult {
        start_watermarks: [(sub, from)].into(),
        per_subwallet_new_notes: [(sub, 1)].into(),
        committed_at_ms: at_ms,
        ..Default::default()
    };
    let scanned: BTreeSet<SubwalletId> = [sub].into();
    let seen = |from_position: u64, at_ms: u64| FirstSeen {
        from_position,
        at_ms,
    };

    // A pass whose derivation did not run keeps its sighting for the next.
    assert_eq!(
        coordinator.record_sightings(&pass(5, 1), &scanned, &coordinator.watch_store_epoch())[&sub],
        vec![seen(5, 1)]
    );
    assert_eq!(
        coordinator.record_sightings(&pass(7, 2), &scanned, &coordinator.watch_store_epoch())[&sub],
        vec![seen(5, 1), seen(7, 2)]
    );
    // A pass that starts where the last sighting did is the first to see
    // what lies past it.
    assert_eq!(
        coordinator.record_sightings(&pass(7, 3), &scanned, &coordinator.watch_store_epoch())[&sub],
        vec![seen(5, 1), seen(7, 3)]
    );
    // A pass that found nothing of the subwallet adds no sighting.
    let idle = MultiSyncNotesResult {
        start_watermarks: [(sub, 9)].into(),
        committed_at_ms: 9,
        ..Default::default()
    };
    assert_eq!(
        coordinator.record_sightings(&idle, &scanned, &coordinator.watch_store_epoch())[&sub],
        vec![seen(5, 1), seen(7, 3)]
    );
    // A pass the subwallet is not part of keeps its sightings.
    assert_eq!(
        coordinator.record_sightings(
            &MultiSyncNotesResult::default(),
            &scanned,
            &coordinator.watch_store_epoch()
        )[&sub],
        vec![seen(5, 1), seen(7, 3)]
    );
    // A first scan (no completed scan before, e.g. after Clear) stays
    // undated.
    assert!(!coordinator
        .record_sightings(
            &pass(0, 4),
            &BTreeSet::new(),
            &coordinator.watch_store_epoch()
        )
        .contains_key(&sub));
    // A completed scan of an empty pool leaves the watermark at 0: what
    // the next pass finds is seen then.
    assert_eq!(
        coordinator.record_sightings(&pass(0, 5), &scanned, &coordinator.watch_store_epoch())[&sub],
        vec![seen(0, 5)]
    );
    coordinator.record_sightings(
        &pass(0, 6),
        &BTreeSet::new(),
        &coordinator.watch_store_epoch(),
    );
    // Nor does an idle pass give a subwallet without sightings an entry.
    assert!(!coordinator
        .record_sightings(&idle, &scanned, &coordinator.watch_store_epoch())
        .contains_key(&sub));

    // While derivation keeps leaving entries unsaved the list stays
    // bounded: past the cap, the newest notes share the last sighting.
    for from in 1..=MAX_UNDATED_SIGHTINGS as u64 {
        coordinator.record_sightings(
            &pass(from, from),
            &scanned,
            &coordinator.watch_store_epoch(),
        );
    }
    let capped = coordinator.record_sightings(
        &pass(1_000, 1_000),
        &scanned,
        &coordinator.watch_store_epoch(),
    )[&sub]
        .clone();
    assert_eq!(capped.len(), MAX_UNDATED_SIGHTINGS);
    assert_eq!(
        capped.last(),
        Some(&seen(MAX_UNDATED_SIGHTINGS as u64, 1_000))
    );
}

#[tokio::test]
async fn should_forget_the_sightings_of_a_purged_store() {
    let keys = viewing_keys();
    let path = tree_path();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let coordinator =
        coordinator_at(sdk, &path, &keys, Arc::new(RecordingPersistence::default())).await;
    let sub = SubwalletId::new(WALLET, 0);
    let other = SubwalletId::new([0xEE; 32], 0);
    let pass = MultiSyncNotesResult {
        start_watermarks: [(sub, 5), (other, 5)].into(),
        per_subwallet_new_notes: [(sub, 1), (other, 1)].into(),
        committed_at_ms: 1,
        ..Default::default()
    };
    coordinator.record_sightings(
        &pass,
        &[sub, other].into(),
        &coordinator.watch_store_epoch(),
    );
    let held = || {
        coordinator.record_sightings(
            &MultiSyncNotesResult::default(),
            &BTreeSet::new(),
            &coordinator.watch_store_epoch(),
        )
    };

    // Unregistering a wallet purges its store state, and its sightings
    // with it; another wallet's stay.
    coordinator.unregister_wallet(WALLET).await;
    let after_unregister = held();
    assert!(!after_unregister.contains_key(&sub));
    assert!(after_unregister.contains_key(&other));
}

#[tokio::test]
async fn should_keep_the_sightings_of_a_wallet_whose_unregister_purge_fails() {
    let keys = viewing_keys();
    let path = tree_path();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let coordinator =
        coordinator_at(sdk, &path, &keys, Arc::new(RecordingPersistence::default())).await;
    let sub = SubwalletId::new(WALLET, 0);
    let pass = MultiSyncNotesResult {
        start_watermarks: [(sub, 5)].into(),
        per_subwallet_new_notes: [(sub, 1)].into(),
        committed_at_ms: 1,
        ..Default::default()
    };
    coordinator.record_sightings(&pass, &[sub].into(), &coordinator.watch_store_epoch());

    // The purge fails, so the store state the sightings date stays, and
    // they stay with it.
    let db = rusqlite::Connection::open(&path).expect("open the store file");
    db.execute_batch("ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends")
        .expect("break the purge");
    coordinator.unregister_wallet(WALLET).await;
    db.execute_batch("ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends")
        .expect("repair");
    assert!(coordinator
        .record_sightings(
            &MultiSyncNotesResult::default(),
            &BTreeSet::new(),
            &coordinator.watch_store_epoch()
        )
        .contains_key(&sub));
}

fn sighting_pass(subs: &[SubwalletId], at_ms: u64) -> MultiSyncNotesResult {
    MultiSyncNotesResult {
        start_watermarks: subs.iter().map(|sub| (*sub, at_ms)).collect(),
        per_subwallet_new_notes: subs.iter().map(|sub| (*sub, 1)).collect(),
        committed_at_ms: at_ms,
        ..Default::default()
    }
}

fn break_the_purge(path: &std::path::Path) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(path).expect("open the store file");
    db.execute_batch("ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends")
        .expect("break the purge");
    db
}

fn repair_the_purge(db: &rusqlite::Connection) {
    db.execute_batch("ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends")
        .expect("repair");
}

#[tokio::test]
async fn should_record_the_sightings_of_a_pass_in_flight_when_the_unregister_purge_fails() {
    let keys = viewing_keys();
    let path = tree_path();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let coordinator =
        coordinator_at(sdk, &path, &keys, Arc::new(RecordingPersistence::default())).await;
    let sub = SubwalletId::new(WALLET, 0);
    coordinator.record_sightings(
        &sighting_pass(&[sub], 5),
        &[sub].into(),
        &coordinator.watch_store_epoch(),
    );

    // A pass took its epoch, then an unregister whose purge fails: the
    // store state stays, so the pass records its sighting and keeps the
    // earlier one.
    let epoch = coordinator.watch_store_epoch();
    let db = break_the_purge(&path);
    coordinator.unregister_wallet(WALLET).await;
    repair_the_purge(&db);
    let held = coordinator.record_sightings(&sighting_pass(&[sub], 9), &[sub].into(), &epoch);
    assert_eq!(
        held.get(&sub)
            .map(|seen| seen.iter().map(|s| s.at_ms).collect::<Vec<_>>()),
        Some(vec![5, 9])
    );
}

#[tokio::test]
async fn should_forget_the_sightings_of_an_account_dropped_during_the_pass_only_when_purged() {
    let keys = viewing_keys();
    let path = tree_path();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let host = Arc::new(RecordingPersistence::default());
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    let second = SubwalletId::new(WALLET, 1);
    let second_keys = fixtures::orchard_keys(&[7; 64], 1).viewing_keys();
    let register = |accounts: Vec<(u32, AccountViewingKeys)>| {
        let coordinator = &coordinator;
        let host = Arc::clone(&host);
        async move {
            coordinator
                .register_wallet(
                    WALLET,
                    accounts.into_iter().collect(),
                    WalletPersister::new(WALLET, host),
                )
                .await
                .expect("register")
        }
    };
    let held = |pass_epoch: &_| {
        coordinator.record_sightings(&sighting_pass(&[second], 5), &[second].into(), pass_epoch)
    };

    // Dropped with a failed purge: its state stays, and so do its sightings.
    register(vec![(0, keys.clone()), (1, second_keys.clone())]).await;
    let epoch = coordinator.watch_store_epoch();
    let db = break_the_purge(&path);
    register(vec![(0, keys.clone())]).await;
    repair_the_purge(&db);
    assert!(held(&epoch).contains_key(&second));

    // Dropped with a working purge: gone, and not put back by the pass.
    register(vec![(0, keys.clone()), (1, second_keys)]).await;
    let epoch = coordinator.watch_store_epoch();
    register(vec![(0, keys.clone())]).await;
    assert!(!held(&epoch).contains_key(&second));
}

#[tokio::test]
async fn should_not_put_back_the_sightings_of_a_dropped_account_its_wallet_s_unregister_purged() {
    let keys = viewing_keys();
    let path = tree_path();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let host = Arc::new(RecordingPersistence::default());
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    let second = SubwalletId::new(WALLET, 1);
    let second_keys = fixtures::orchard_keys(&[7; 64], 1).viewing_keys();
    coordinator
        .register_wallet(
            WALLET,
            [(0, keys.clone()), (1, second_keys)].into_iter().collect(),
            WalletPersister::new(WALLET, host.clone()),
        )
        .await
        .expect("register");
    let epoch = coordinator.watch_store_epoch();
    // Account 1 dropped with a failed purge: its state stays, unregistered.
    let db = break_the_purge(&path);
    coordinator
        .register_wallet(
            WALLET,
            [(0, keys)].into_iter().collect(),
            WalletPersister::new(WALLET, host),
        )
        .await
        .expect("drop account 1");
    repair_the_purge(&db);
    // The wallet's unregister purges every account, account 1 included.
    coordinator.unregister_wallet(WALLET).await;
    assert!(!coordinator
        .record_sightings(&sighting_pass(&[second], 5), &[second].into(), &epoch)
        .contains_key(&second));
}

#[tokio::test]
async fn should_forget_the_sightings_of_a_re_keyed_account() {
    let keys = viewing_keys();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let host = Arc::new(RecordingPersistence::default());
    let coordinator = coordinator_at(sdk, &tree_path(), &keys, Arc::clone(&host)).await;
    let sub = SubwalletId::new(WALLET, 0);
    let pass = MultiSyncNotesResult {
        start_watermarks: [(sub, 5)].into(),
        per_subwallet_new_notes: [(sub, 1)].into(),
        committed_at_ms: 1,
        ..Default::default()
    };
    coordinator.record_sightings(&pass, &[sub].into(), &coordinator.watch_store_epoch());

    // Account 0 re-bound under another key: its store state is the old
    // key's and is purged, and so are its sightings.
    let rekeyed = fixtures::orchard_keys(&[7; 64], 0).viewing_keys();
    coordinator
        .register_wallet(
            WALLET,
            [(0, rekeyed)].into_iter().collect(),
            WalletPersister::new(WALLET, host),
        )
        .await
        .expect("re-register");
    assert!(!coordinator
        .record_sightings(
            &MultiSyncNotesResult::default(),
            &BTreeSet::new(),
            &coordinator.watch_store_epoch()
        )
        .contains_key(&sub));
}

#[tokio::test]
async fn should_not_record_the_sightings_of_a_subwallet_purged_during_the_pass() {
    let keys = viewing_keys();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let coordinator = coordinator_at(
        sdk,
        &tree_path(),
        &keys,
        Arc::new(RecordingPersistence::default()),
    )
    .await;
    let sub = SubwalletId::new(WALLET, 0);
    let pass = MultiSyncNotesResult {
        start_watermarks: [(sub, 5)].into(),
        per_subwallet_new_notes: [(sub, 1)].into(),
        committed_at_ms: 1,
        ..Default::default()
    };
    // The pass took the store generations before an unregister purged
    // the wallet: it records nothing for it afterwards.
    let epoch = coordinator.watch_store_epoch();
    coordinator.unregister_wallet(WALLET).await;
    assert!(!coordinator
        .record_sightings(&pass, &[sub].into(), &epoch)
        .contains_key(&sub));
}

#[tokio::test]
async fn should_date_the_first_payment_after_a_completed_scan_of_an_empty_pool() {
    let keys = viewing_keys();
    let path = tree_path();
    let host = Arc::new(RecordingPersistence::default());
    {
        let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        assert_eq!(
            coordinator
                .sync(true, &CancellationToken::new())
                .await
                .success_count(),
            1
        );
    }

    let (sdk, _) = chunked_pool_at(&[vec![owned_note(&keys, FIRST_NEW_VALUE)]], 110).await;
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .expect("restore");
    let before = ShieldedActivityEntry::now_ms();
    coordinator.sync(true, &CancellationToken::new()).await;
    let after = ShieldedActivityEntry::now_ms();
    let entries = activity(&coordinator).await;
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(
        (before..=after).contains(&entries[0].created_at_ms),
        "{entries:?}"
    );
}

#[tokio::test]
async fn should_keep_the_scan_evidence_of_a_subwallet_after_a_restart_scan() {
    let keys = viewing_keys();
    let path = tree_path();
    let (sdk, _) = chunked_pool_at(&[vec![owned_note(&keys, RESTORED_VALUE)]], 100).await;
    let coordinator =
        coordinator_at(sdk, &path, &keys, Arc::new(RecordingPersistence::default())).await;
    let sub = SubwalletId::new(WALLET, 0);
    assert!(!coordinator.store().read().await.has_completed_a_scan(sub));
    coordinator.sync(true, &CancellationToken::new()).await;
    assert!(coordinator.store().read().await.has_completed_a_scan(sub));

    // The restart rewinds the watermark to the first note but keeps the
    // notes and their rows, so a payment found after it is still dated.
    coordinator.restart_scan().await.expect("restart");
    assert!(coordinator.store().read().await.has_completed_a_scan(sub));
}

#[tokio::test]
async fn should_keep_an_empty_pool_scan_s_evidence_after_a_restart_scan() {
    let keys = viewing_keys();
    let path = tree_path();
    let (sdk, _) = chunked_pool_at(&[vec![]], 100).await;
    let coordinator =
        coordinator_at(sdk, &path, &keys, Arc::new(RecordingPersistence::default())).await;
    let sub = SubwalletId::new(WALLET, 0);
    coordinator.sync(true, &CancellationToken::new()).await;
    coordinator.restart_scan().await.expect("restart");
    assert!(coordinator.store().read().await.has_completed_a_scan(sub));
}
