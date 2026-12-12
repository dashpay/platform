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

use super::activity::{ShieldedActivityEntry, ShieldedActivityKind};
use super::cancelled_scan_tests::{
    activity, chunked_pool_at, coordinator_at, owned_note, tree_path, viewing_keys,
    RecordingPersistence, WALLET,
};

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
    // stay, and the dated rows take the batch's height as live rows do.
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
