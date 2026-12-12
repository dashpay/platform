use super::*;
use crate::wallet::shielded::activity::{
    ShieldedActivityEntry, ShieldedActivityKind, ShieldedDirection,
};
use crate::wallet::shielded::store::InMemoryShieldedStore;

fn sub() -> SubwalletId {
    SubwalletId::new([0xCC; 32], 0)
}

/// The Pending entry a live recorder captures before broadcast.
fn captured_pending() -> ShieldedActivityEntry {
    ShieldedActivityEntry {
        id: [0xAA; 32],
        kind: ShieldedActivityKind::Shield,
        direction: ShieldedDirection::In,
        amount: 1_000,
        fee: Some(10),
        counterparty: None,
        memo: None,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: 1,
        min_note_position: None,
        note_cmxs: vec![[0x01; 32]],
        spent_nullifiers: vec![],
    }
}

/// A scan pass that confirmed the row at a real height between the
/// broadcast and the result-wait must win over the post-wait flip:
/// the stale captured entry must not overwrite the stored
/// `Confirmed`-with-height row (neither downgrading it to `Failed`
/// nor erasing the scan-learned height).
#[tokio::test]
async fn flip_does_not_clobber_scan_confirmed_row() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = sub();
    let pending = captured_pending();
    let scan_confirmed = with_status(&pending, ShieldedActivityStatus::Confirmed, Some(777));
    store
        .write()
        .await
        .save_activity(id, &scan_confirmed)
        .unwrap();

    record_activity_status(
        &store,
        None,
        id.wallet_id,
        id,
        &Some(pending),
        ShieldedActivityStatus::Failed,
        None,
    )
    .await;

    let stored = store
        .read()
        .await
        .get_activity_by_entry_id(id, &[0xAA; 32])
        .unwrap()
        .expect("row must still exist");
    assert_eq!(stored.status, ShieldedActivityStatus::Confirmed);
    assert_eq!(stored.block_height, Some(777));
}

/// No concurrent scan: the flip applies to the stored Pending row
/// (and falls back to the captured entry when the store has none),
/// writing the new status into the in-memory store.
#[tokio::test]
async fn flip_applies_when_row_is_still_pending() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = sub();
    let pending = captured_pending();
    store.write().await.save_activity(id, &pending).unwrap();

    record_activity_status(
        &store,
        None,
        id.wallet_id,
        id,
        &Some(pending),
        ShieldedActivityStatus::Confirmed,
        Some(900),
    )
    .await;

    let stored = store
        .read()
        .await
        .get_activity_by_entry_id(id, &[0xAA; 32])
        .unwrap()
        .expect("row must exist");
    assert_eq!(stored.status, ShieldedActivityStatus::Confirmed);
    assert_eq!(stored.block_height, Some(900));
}

/// The by-id flip the sync reconcile uses: it knows only the
/// reservation's stored `activity_id`, so it looks the row up and flips
/// it — a released stranded spend moves Pending → Failed.
#[tokio::test]
async fn status_flip_by_id_flips_pending_to_failed() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = sub();
    let pending = captured_pending();
    store.write().await.save_activity(id, &pending).unwrap();

    record_activity_status_by_id(
        &store,
        None,
        id.wallet_id,
        id,
        &pending.id,
        ShieldedActivityStatus::Failed,
    )
    .await;

    let stored = store
        .read()
        .await
        .get_activity_by_entry_id(id, &pending.id)
        .unwrap()
        .expect("row must exist");
    assert_eq!(stored.status, ShieldedActivityStatus::Failed);
}

/// A by-id flip for an entry that doesn't exist is a silent no-op
/// (nothing to flip), never a panic.
#[tokio::test]
async fn status_flip_by_id_missing_entry_is_noop() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let id = sub();
    record_activity_status_by_id(
        &store,
        None,
        id.wallet_id,
        id,
        &[0xDE; 32],
        ShieldedActivityStatus::Failed,
    )
    .await;
    assert!(store
        .read()
        .await
        .get_activity_by_entry_id(id, &[0xDE; 32])
        .unwrap()
        .is_none());
}
