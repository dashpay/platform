//! A payment the wallet receives after its first completed scan is dated by
//! the time a sync first saw it, one row per payment.
//!
//! Drives the real coordinator over a mock Platform in two sessions on one
//! store file, as the app does across a relaunch: the first session's scan
//! finds one receipt (restored history: no date), the second session's pass
//! finds two more receipts in one fetch batch. Each new receipt must be its
//! own `Received` row dated at that pass, and the restored row must stay
//! undated.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::activity::{FirstSeen, ShieldedActivityEntry, ShieldedActivityKind};
use super::cancelled_scan_tests::{
    activity, chunked_pool_at, coordinator_at, owned_note, tree_path, viewing_keys,
    RecordingPersistence, WALLET,
};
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
    let seen = |from_position: u64, at_ms: u64| FirstSeen {
        from_position,
        at_ms,
    };

    // A pass whose derivation did not run keeps its sighting for the next.
    assert_eq!(
        coordinator.record_sightings(&pass(5, 1))[&sub],
        vec![seen(5, 1)]
    );
    assert_eq!(
        coordinator.record_sightings(&pass(7, 2))[&sub],
        vec![seen(5, 1), seen(7, 2)]
    );
    // A pass that starts where the last sighting did is the first to see
    // what lies past it.
    assert_eq!(
        coordinator.record_sightings(&pass(7, 3))[&sub],
        vec![seen(5, 1), seen(7, 3)]
    );
    // A first scan (watermark 0, e.g. after Clear) stays undated.
    // A pass that found nothing of the subwallet adds no sighting.
    let idle = MultiSyncNotesResult {
        start_watermarks: [(sub, 9)].into(),
        committed_at_ms: 9,
        ..Default::default()
    };
    assert_eq!(
        coordinator.record_sightings(&idle)[&sub],
        vec![seen(5, 1), seen(7, 3)]
    );
    // A pass the subwallet is not part of keeps its sightings.
    assert_eq!(
        coordinator.record_sightings(&MultiSyncNotesResult::default())[&sub],
        vec![seen(5, 1), seen(7, 3)]
    );
    // A first scan (watermark 0, e.g. after Clear) stays undated.
    assert!(!coordinator.record_sightings(&pass(0, 4)).contains_key(&sub));
}

#[tokio::test]
async fn should_date_a_payment_by_the_pass_that_saw_it_when_its_derivation_failed() {
    let keys = viewing_keys();
    let restored = owned_note(&keys, RESTORED_VALUE);
    let new_payment = owned_note(&keys, FIRST_NEW_VALUE);
    let path = tree_path();
    let host = Arc::new(RecordingPersistence::default());
    let sub = SubwalletId::new(WALLET, 0);

    {
        let (sdk, _) = chunked_pool_at(&[vec![restored.clone()]], 100).await;
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        assert_eq!(
            coordinator
                .sync(true, &CancellationToken::new())
                .await
                .success_count(),
            1
        );
    }
    let first_watermark = host.start_state().per_subwallet[&sub].last_synced_index;

    let (sdk, _) = chunked_pool_at(&[vec![restored, new_payment]], 110).await;
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .expect("restore");

    // The pass sees the payment, then its activity derivation fails.
    coordinator
        .fail_next_derivation
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let before = ShieldedActivityEntry::now_ms();
    coordinator.sync(true, &CancellationToken::new()).await;
    let after = ShieldedActivityEntry::now_ms();
    assert_eq!(activity(&coordinator).await.len(), 1, "no row derived yet");
    assert_eq!(
        host.start_state().per_subwallet[&sub].last_synced_index,
        first_watermark,
        "the host keeps its watermark, so a relaunch sees the payment again"
    );

    // The next pass derives the row, dated by the pass that saw it.
    coordinator.sync(true, &CancellationToken::new()).await;
    let entries = activity(&coordinator).await;
    assert_eq!(entries.len(), 2, "{entries:?}");
    let row = row_of(&entries, FIRST_NEW_VALUE);
    assert!(
        (before..=after).contains(&row.created_at_ms),
        "dated by the pass that first saw it: {row:?}"
    );
    assert_eq!(row_of(&entries, RESTORED_VALUE).created_at_ms, 0);
}

#[tokio::test]
async fn should_date_a_payment_after_a_relaunch_when_the_pass_that_saw_it_saved_no_row() {
    let keys = viewing_keys();
    let restored = owned_note(&keys, RESTORED_VALUE);
    let new_payment = owned_note(&keys, FIRST_NEW_VALUE);
    let path = tree_path();
    let host = Arc::new(RecordingPersistence::default());
    let sub = SubwalletId::new(WALLET, 0);
    let fail_next_derivation = |coordinator: &super::NetworkShieldedCoordinator| {
        coordinator
            .fail_next_derivation
            .store(true, std::sync::atomic::Ordering::SeqCst)
    };

    // A first scan has nothing to date: it hands its watermark over even
    // when its derivation fails.
    {
        let (sdk, _) = chunked_pool_at(&[vec![restored.clone()]], 100).await;
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        fail_next_derivation(&coordinator);
        coordinator.sync(true, &CancellationToken::new()).await;
    }
    let first_watermark = host.start_state().per_subwallet[&sub].last_synced_index;
    assert!(first_watermark > 0);

    // The pass that sees the payment saves no row for it.
    let (sdk, _) = chunked_pool_at(&[vec![restored.clone(), new_payment.clone()]], 110).await;
    {
        let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
        coordinator
            .restore_for_wallet(WALLET, &host.start_state())
            .await
            .expect("restore");
        fail_next_derivation(&coordinator);
        coordinator.sync(true, &CancellationToken::new()).await;
    }
    assert_eq!(
        host.start_state().per_subwallet[&sub].last_synced_index,
        first_watermark
    );

    // After a relaunch a pass sees it again and dates it.
    let (sdk, _) = chunked_pool_at(&[vec![restored, new_payment]], 120).await;
    let coordinator = coordinator_at(sdk, &path, &keys, Arc::clone(&host)).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .expect("restore");
    let before = ShieldedActivityEntry::now_ms();
    coordinator.sync(true, &CancellationToken::new()).await;
    let after = ShieldedActivityEntry::now_ms();
    let entries = activity(&coordinator).await;
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert!((before..=after).contains(&row_of(&entries, FIRST_NEW_VALUE).created_at_ms));
    assert_eq!(row_of(&entries, RESTORED_VALUE).created_at_ms, 0);
    assert!(host.start_state().per_subwallet[&sub].last_synced_index > first_watermark);
}

#[tokio::test]
async fn should_hold_back_only_the_subwallet_whose_derivation_failed() {
    use super::{FileBackedShieldedStore, NetworkShieldedCoordinator, OrchardKeySet};
    use crate::wallet::persister::WalletPersister;

    let first = viewing_keys();
    let second = OrchardKeySet::from_seed(&[42; 64], dashcore::Network::Testnet, 1)
        .expect("second account")
        .viewing_keys();
    let (sub_first, sub_second) = (SubwalletId::new(WALLET, 0), SubwalletId::new(WALLET, 1));
    let path = tree_path();
    let host = Arc::new(RecordingPersistence::default());
    let open = |sdk| {
        let (first, second, host, path) = (
            first.clone(),
            second.clone(),
            Arc::clone(&host),
            path.clone(),
        );
        async move {
            let coordinator = NetworkShieldedCoordinator::new(
                sdk,
                dashcore::Network::Testnet,
                path.clone(),
                FileBackedShieldedStore::open_path(&path, 100).expect("open test store"),
            );
            coordinator
                .register_wallet(
                    WALLET,
                    [(0, first), (1, second)].into_iter().collect(),
                    WalletPersister::new(WALLET, host),
                )
                .await
                .expect("register");
            coordinator
        }
    };
    let old = vec![owned_note(&first, 1), owned_note(&second, 2)];

    {
        let (sdk, _) = chunked_pool_at(std::slice::from_ref(&old), 100).await;
        open(sdk).await.sync(true, &CancellationToken::new()).await;
    }
    let watermark = |sub| host.start_state().per_subwallet[&sub].last_synced_index;
    let first_watermark = watermark(sub_first);
    assert_eq!(watermark(sub_second), first_watermark);

    let mut pool = old;
    pool.extend([
        owned_note(&first, FIRST_NEW_VALUE),
        owned_note(&second, SECOND_NEW_VALUE),
    ]);
    let (sdk, _) = chunked_pool_at(&[pool], 110).await;
    let coordinator = open(sdk).await;
    coordinator
        .restore_for_wallet(WALLET, &host.start_state())
        .await
        .expect("restore");
    // The first subwallet's derivation fails; the second still runs.
    coordinator
        .fail_next_derivation
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let before = ShieldedActivityEntry::now_ms();
    coordinator.sync(true, &CancellationToken::new()).await;
    let after = ShieldedActivityEntry::now_ms();
    assert_eq!(watermark(sub_first), first_watermark, "held back");
    assert!(watermark(sub_second) > first_watermark, "handed over");
    let second_rows = rows_of(&coordinator, sub_second).await;
    let paid = row_of(&second_rows, SECOND_NEW_VALUE);
    assert!((before..=after).contains(&paid.created_at_ms));
    assert!(rows_of(&coordinator, sub_first)
        .await
        .iter()
        .all(|row| row.amount != FIRST_NEW_VALUE));

    // The next pass dates the first subwallet's payment by the pass that
    // saw it, and hands its watermark over.
    coordinator.sync(true, &CancellationToken::new()).await;
    let first_rows = rows_of(&coordinator, sub_first).await;
    assert!((before..=after).contains(&row_of(&first_rows, FIRST_NEW_VALUE).created_at_ms));
    assert!(watermark(sub_first) > first_watermark);
    assert_eq!(
        rows_of(&coordinator, sub_second).await.len(),
        second_rows.len()
    );
}

async fn rows_of(
    coordinator: &super::NetworkShieldedCoordinator,
    sub: SubwalletId,
) -> Vec<ShieldedActivityEntry> {
    use super::ShieldedStore;
    coordinator
        .store()
        .read()
        .await
        .get_activity(sub, 0, usize::MAX)
        .expect("read activity")
}
