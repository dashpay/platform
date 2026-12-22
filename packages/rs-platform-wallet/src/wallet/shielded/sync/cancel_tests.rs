//! Cancellation of a note-sync pass (dashpay/platform#5200), and the
//! height a completed pass covers.

use crate::test_support::prelude::*;

use dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use futures::{Stream, StreamExt};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::{sync_notes_from_stream, MultiSyncNotesResult, NoteSyncOutcome, StoreEpoch};
use crate::error::PlatformWalletError;
use crate::wallet::shielded::{
    balance::ShieldedBalanceSource,
    file_store::FileBackedShieldedStore,
    keys::AccountViewingKeys,
    store::{InMemoryShieldedStore, ShieldedStore, SubwalletId},
};

type BatchItem = Result<ShieldedChunkBatch, dash_sdk::Error>;

fn temp_tree_path(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("shielded_sync_cancel_{tag}_{nanos}.sqlite"))
}

fn subwallet(account: u32) -> (SubwalletId, AccountViewingKeys) {
    let views = fixtures::orchard_keys(&[0x42u8; 64], account).viewing_keys();
    (SubwalletId::new([0x11; 32], account), views)
}

fn one_subwallet() -> Vec<(SubwalletId, AccountViewingKeys)> {
    vec![subwallet(0)]
}

fn batch(start_index: u64, len: u64, total_count: u64) -> ShieldedChunkBatch {
    let notes = (0..len)
        .map(|i| {
            let mut cmx = [0u8; 32];
            let pos = start_index + i;
            cmx[0] = (pos as u8) + 1;
            cmx[1] = (pos >> 8) as u8;
            ShieldedEncryptedNote {
                cmx: cmx.to_vec(),
                nullifier: vec![0xAA; 32],
                cv_net: vec![],
                encrypted_note: vec![],
            }
        })
        .collect();
    ShieldedChunkBatch {
        start_index,
        notes,
        decrypted: vec![],
        block_height: 1_000 + start_index,
        is_partial: false,
        total_count,
    }
}

fn batches_then_cancel(
    batches: Vec<ShieldedChunkBatch>,
    cancel: CancellationToken,
) -> impl Stream<Item = BatchItem> {
    futures::stream::iter(batches.into_iter().map(Ok)).chain(futures::stream::once(async move {
        cancel.cancel();
        futures::future::pending::<BatchItem>().await
    }))
}

async fn run(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    cancel: &CancellationToken,
    stream: impl Stream<Item = BatchItem>,
) -> NoteSyncOutcome {
    let epoch = StoreEpoch::default();
    tokio::time::timeout(
        Duration::from_secs(5),
        sync_notes_from_stream(
            store,
            &epoch.watch(),
            subwallets,
            None,
            cancel,
            move |_, _| stream,
        ),
    )
    .await
    .expect("a cancelled pass must return promptly")
    .unwrap()
}

fn assert_cancelled(outcome: NoteSyncOutcome) {
    assert_matches!(outcome, NoteSyncOutcome::Cancelled);
}

fn expect_completed(outcome: NoteSyncOutcome) -> MultiSyncNotesResult {
    match outcome {
        NoteSyncOutcome::Completed(result) => result,
        other => panic!("pass should have completed, got {other:?}"),
    }
}

#[tokio::test]
async fn should_keep_tree_progress_and_publish_nothing_when_cancelled_mid_stream() {
    let path = temp_tree_path("prefix");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();
    let sub = subwallets[0].0;
    let cancel = CancellationToken::new();

    let outcome = run(
        &store,
        &subwallets,
        &cancel,
        batches_then_cancel(vec![batch(0, 4, 12), batch(4, 4, 12)], cancel.clone()),
    )
    .await;

    assert_cancelled(outcome);
    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 8);
    assert!(store.witness(7).unwrap().is_some());
    assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);
    let balance = store.local_account_balance(sub).unwrap();
    assert_eq!(balance.last_scanned_index, None);
    assert_eq!(balance.source, ShieldedBalanceSource::NoHistory);

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_return_empty_without_touching_store_when_cancelled_before_scan() {
    let path = temp_tree_path("before");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();
    let sub = subwallets[0].0;
    let cancel = CancellationToken::new();
    cancel.cancel();

    let outcome = sync_notes_from_stream(
        &store,
        &StoreEpoch::default().watch(),
        &subwallets,
        None,
        &cancel,
        |_, _| -> futures::stream::Pending<BatchItem> {
            panic!("a pass cancelled before the scan must not build the stream")
        },
    )
    .await
    .unwrap();

    assert_cancelled(outcome);
    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 0);
    assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_rewalk_the_appended_prefix_without_reappending_on_next_pass() {
    let path = temp_tree_path("resume");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();
    let sub = subwallets[0].0;

    let cancel = CancellationToken::new();
    assert_cancelled(
        run(
            &store,
            &subwallets,
            &cancel,
            batches_then_cancel(vec![batch(0, 4, 12), batch(4, 4, 12)], cancel.clone()),
        )
        .await,
    );
    assert_eq!(store.read().await.last_synced_note_index(sub).unwrap(), 0);
    assert_eq!(store.read().await.tree_size().unwrap(), 8);

    let cancel = CancellationToken::new();
    let result = expect_completed(
        run(
            &store,
            &subwallets,
            &cancel,
            futures::stream::iter(
                vec![batch(0, 4, 12), batch(4, 4, 12), batch(8, 4, 12)]
                    .into_iter()
                    .map(Ok),
            ),
        )
        .await,
    );

    assert_eq!(result.total_scanned, 12);
    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 12);
    assert_eq!(store.last_synced_note_index(sub).unwrap(), 12);
    assert!(store.witness(11).unwrap().is_some());
    assert!(store.witness(7).unwrap().is_some());
    let balance = store.local_account_balance(sub).unwrap();
    assert_eq!(balance.last_scanned_index, Some(12));
    assert_eq!(balance.source, ShieldedBalanceSource::ScannedThisSession);

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_leave_every_watermark_alone_when_cancelled() {
    let path = temp_tree_path("no_rewind");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = vec![subwallet(0), subwallet(1)];
    let (lagging, advanced) = (subwallets[0].0, subwallets[1].0);
    store
        .write()
        .await
        .set_last_synced_note_index(advanced, 12)
        .unwrap();
    let cancel = CancellationToken::new();

    let outcome = run(
        &store,
        &subwallets,
        &cancel,
        batches_then_cancel(vec![batch(0, 4, 12), batch(4, 4, 12)], cancel.clone()),
    )
    .await;

    assert_cancelled(outcome);
    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 8);
    assert_eq!(store.last_synced_note_index(lagging).unwrap(), 0);
    assert_eq!(store.last_synced_note_index(advanced).unwrap(), 12);

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_leave_store_and_changeset_empty_when_cancelled_before_first_batch() {
    let path = temp_tree_path("first_batch");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();
    let sub = subwallets[0].0;
    store
        .write()
        .await
        .set_last_synced_note_index(sub, 4)
        .unwrap();
    let cancel = CancellationToken::new();

    let outcome = run(
        &store,
        &subwallets,
        &cancel,
        batches_then_cancel(vec![], cancel.clone()),
    )
    .await;

    assert_cancelled(outcome);
    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 0);
    assert_eq!(store.last_synced_note_index(sub).unwrap(), 4);

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_return_while_waiting_for_the_store_lock_when_cancelled() {
    let path = temp_tree_path("lock_wait");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();
    let sub = subwallets[0].0;
    let cancel = CancellationToken::new();

    let held = store.write().await;
    let epoch = StoreEpoch::default();
    let watch = epoch.watch();
    let pass = sync_notes_from_stream(&store, &watch, &subwallets, None, &cancel, |_, _| {
        futures::stream::iter(vec![batch(0, 4, 4)].into_iter().map(Ok))
    });
    futures::pin_mut!(pass);
    assert!(futures::poll!(pass.as_mut()).is_pending());

    cancel.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(2), pass.as_mut())
        .await
        .unwrap()
        .unwrap();
    assert_cancelled(outcome);

    drop(held);
    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 0);
    assert_eq!(store.last_synced_note_index(sub).unwrap(), 0);

    let _ = std::fs::remove_file(&path);
}

fn proved_batch(
    start_index: u64,
    len: u64,
    total_count: u64,
    block_height: u64,
) -> ShieldedChunkBatch {
    ShieldedChunkBatch {
        block_height,
        ..batch(start_index, len, total_count)
    }
}

#[tokio::test]
async fn should_report_the_height_a_completed_scan_covers() {
    let cases: [(&str, Vec<ShieldedChunkBatch>, Option<u64>); 4] = [
        (
            "the last batch ends the tree",
            vec![proved_batch(0, 4, 6, 1_000), proved_batch(4, 2, 6, 1_004)],
            Some(1_004),
        ),
        (
            "a proof of a longer tree than the run reached",
            vec![proved_batch(0, 4, 9, 1_000), proved_batch(4, 2, 9, 1_004)],
            None,
        ),
        (
            "an empty chunk past a full one, at a later height",
            vec![proved_batch(0, 4, 4, 1_000), proved_batch(4, 0, 4, 1_005)],
            Some(1_005),
        ),
        (
            "a batch past a gap in the run",
            vec![proved_batch(0, 4, 4, 1_000), proved_batch(8, 0, 4, 1_009)],
            Some(1_000),
        ),
    ];
    for (case, batches, covered) in cases {
        let path = temp_tree_path("covered");
        let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
        let result = expect_completed(
            run(
                &store,
                &one_subwallet(),
                &CancellationToken::new(),
                futures::stream::iter(batches.into_iter().map(Ok)),
            )
            .await,
        );
        assert_eq!(result.covered_height, covered, "{case}");
        let _ = std::fs::remove_file(&path);
    }
}

#[tokio::test]
async fn should_report_an_inconsistent_tree_proved_by_a_cancelled_prefix() {
    let path = temp_tree_path("inconsistent");
    let mut seeded = FileBackedShieldedStore::open_path(&path, 100).expect("open store");
    // Five local leaves recorded at the height the first batch is proved at.
    seeded.set_tree_sync_height(1_000).unwrap();
    for note in batch(0, 5, 5).notes {
        let cmx: [u8; 32] = note.cmx.as_slice().try_into().unwrap();
        seeded.append_commitment(&cmx, true).unwrap();
    }
    seeded.checkpoint_tree(5).unwrap();
    let store = Arc::new(RwLock::new(seeded));
    let subwallets = one_subwallet();
    let cancel = CancellationToken::new();

    let stream = batches_then_cancel(vec![batch(0, 4, 4)], cancel.clone());
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        sync_notes_from_stream(
            &store,
            &StoreEpoch::default().watch(),
            &subwallets,
            None,
            &cancel,
            move |_, _| stream,
        ),
    )
    .await
    .expect("a cancelled pass must return promptly");

    assert!(cancel.is_cancelled());
    assert!(
        matches!(
            result,
            Err(PlatformWalletError::ShieldedTreeInconsistent {
                local_leaf_count: 5,
                chain_leaf_count: 4,
            })
        ),
        "the consumed prefix proves excess leaves, got {result:?}"
    );
    let _ = std::fs::remove_file(&path);
}

/// A later pass may not report the tree, so a store failure must not replace the verdict.
#[tokio::test]
async fn should_report_an_inconsistent_tree_when_the_spend_scan_height_is_not_kept() {
    use crate::wallet::shielded::token_pool::TokenPoolConnection;

    let path = temp_tree_path("inconsistent_spend_floor_fails");
    let mut seeded = fixtures::open_store(&path);
    seeded.set_tree_sync_height(1_000).unwrap();
    for note in batch(0, 5, 5).notes {
        let cmx: [u8; 32] = note.cmx.as_slice().try_into().unwrap();
        seeded.append_commitment(&cmx, true).unwrap();
    }
    seeded
        .with_token_pool_conn(|conn| {
            conn.execute("DROP TABLE shielded_token_pool_sweep", [])
                .unwrap();
            Ok(())
        })
        .unwrap();
    let store = Arc::new(RwLock::new(seeded));

    let result = sync_notes_from_stream(
        &store,
        &StoreEpoch::default().watch(),
        &one_subwallet(),
        None,
        &CancellationToken::new(),
        |_, _| futures::stream::iter(vec![Ok(batch(0, 4, 4))]),
    )
    .await;

    assert!(
        matches!(
            result,
            Err(PlatformWalletError::ShieldedTreeInconsistent {
                local_leaf_count: 5,
                chain_leaf_count: 4,
            })
        ),
        "the store failure hid the verdict, got {result:?}"
    );
    let _ = std::fs::remove_file(&path);
}

/// Runs a pass over `batches` and then, before the stop lands, renames the
/// tree's shard table away, so every later tree-size read fails.
async fn cancel_after_breaking_the_tree(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    path: &std::path::Path,
    batches: Vec<ShieldedChunkBatch>,
) -> Result<NoteSyncOutcome, PlatformWalletError> {
    let cancel = CancellationToken::new();
    let stream = futures::stream::iter(batches.into_iter().map(Ok)).chain(futures::stream::once({
        let cancel = cancel.clone();
        let path = path.to_path_buf();
        async move {
            rusqlite::Connection::open(&path)
                .expect("second connection")
                .execute_batch("ALTER TABLE commitment_tree_shards RENAME TO shards_gone;")
                .expect("break the tree's shard table");
            cancel.cancel();
            futures::future::pending::<BatchItem>().await
        }
    }));
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        sync_notes_from_stream(
            store,
            &StoreEpoch::default().watch(),
            &one_subwallet(),
            None,
            &cancel,
            move |_, _| stream,
        ),
    )
    .await
    .expect("a cancelled pass must return promptly")
}

/// A stop must not turn into a failed sync: a store read error while the
/// cancelled prefix is checked is treated like a busy store, and the pass
/// ends as `Cancelled` for the next pass to recheck.
#[tokio::test]
async fn should_end_a_cancelled_pass_as_cancelled_when_the_tree_read_fails() {
    let path = temp_tree_path("tree_read_fails");
    let mut seeded = FileBackedShieldedStore::open_path(&path, 100).expect("open store");
    seeded.set_tree_sync_height(1_000).unwrap();
    for note in batch(0, 4, 4).notes {
        let cmx: [u8; 32] = note.cmx.as_slice().try_into().unwrap();
        seeded.append_commitment(&cmx, true).unwrap();
    }
    seeded.checkpoint_tree(4).unwrap();
    let store = Arc::new(RwLock::new(seeded));

    let result = cancel_after_breaking_the_tree(&store, &path, vec![batch(0, 4, 4)]).await;

    assert!(
        matches!(result, Ok(NoteSyncOutcome::Cancelled)),
        "a read error during a requested stop must end the pass as cancelled, got {result:?}"
    );
    drop(store);
    let _ = std::fs::remove_file(&path);
}

/// The same stop after the pass appended leaves: the best-effort checkpoint
/// of those leaves cannot read the tree either, and leaves them for the next
/// pass instead of failing the stop.
#[tokio::test]
async fn should_end_a_cancelled_pass_that_appended_leaves_as_cancelled_when_the_tree_read_fails() {
    let path = temp_tree_path("appended_tree_read_fails");
    let store = Arc::new(RwLock::new(
        FileBackedShieldedStore::open_path(&path, 100).expect("open store"),
    ));

    let result = cancel_after_breaking_the_tree(&store, &path, vec![batch(0, 4, 4)]).await;

    assert!(
        matches!(result, Ok(NoteSyncOutcome::Cancelled)),
        "a read error while checkpointing a stopped pass's leaves must end it as cancelled, got {result:?}"
    );
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_keep_the_highest_batch_height_before_a_spend_drops_its_record() {
    use crate::wallet::shielded::store::{PendingRedrive, ShieldedNote};
    use crate::wallet::shielded::token_pool::{raise_sweep_height, TokenPoolConnection};

    let path = temp_tree_path("spend_floor");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();
    let sub = subwallets[0].0;
    let fee_nf = [0xAA; 32];
    {
        let mut store = store.write().await;
        store
            .save_note(
                sub,
                &ShieldedNote {
                    block_height: 10,
                    ..fixtures::note([0x11; 32], fee_nf, 1_000, vec![0u8; 115])
                },
            )
            .unwrap();
        store
            .arm_redrive(
                sub,
                PendingRedrive {
                    anchor_height: Some(1),
                    ..fixtures::redrive([0xA1; 32], [0xA2; 32], vec![fee_nf], vec![0])
                },
            )
            .unwrap();
    }
    let mut first = batch(0, 4, 8);
    first.block_height = 1_011;
    let mut last = batch(4, 4, 8);
    last.block_height = 1_010;
    let cancel = CancellationToken::new();
    run(
        &store,
        &subwallets,
        &cancel,
        futures::stream::iter(vec![Ok(first), Ok(last)]),
    )
    .await;

    let floor = |store: &FileBackedShieldedStore| {
        store
            .with_token_pool_conn(|conn| raise_sweep_height(conn, 0))
            .unwrap()
    };
    {
        let store = store.read().await;
        assert!(store.pending_redrives(sub).unwrap().is_empty());
        assert_eq!(floor(&store), 1_011);
    }
    drop(store);
    let reopened = fixtures::open_store(&path);
    assert_eq!(floor(&reopened), 1_011);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_mark_nothing_spent_when_the_spend_scan_height_is_not_kept() {
    use crate::wallet::shielded::store::{PendingRedrive, ShieldedNote};
    use crate::wallet::shielded::token_pool::TokenPoolConnection;

    let path = temp_tree_path("spend_floor_fails");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();
    let sub = subwallets[0].0;
    let fee_nf = [0xAA; 32];
    {
        let mut store = store.write().await;
        store
            .save_note(
                sub,
                &ShieldedNote {
                    block_height: 10,
                    ..fixtures::note([0x11; 32], fee_nf, 1_000, vec![0u8; 115])
                },
            )
            .unwrap();
        store
            .arm_redrive(
                sub,
                PendingRedrive {
                    anchor_height: Some(1),
                    ..fixtures::redrive([0xA1; 32], [0xA2; 32], vec![fee_nf], vec![0])
                },
            )
            .unwrap();
        store
            .with_token_pool_conn(|conn| {
                conn.execute("DROP TABLE shielded_token_pool_sweep", [])
                    .unwrap();
                Ok(())
            })
            .unwrap();
    }
    let cancel = CancellationToken::new();
    let epoch = StoreEpoch::default();
    let pass = sync_notes_from_stream(
        &store,
        &epoch.watch(),
        &subwallets,
        None,
        &cancel,
        |_, _| futures::stream::iter(vec![Ok(batch(0, 4, 4))]),
    )
    .await;
    assert!(pass.is_err());

    let store = store.read().await;
    assert!(store
        .get_unspent_notes(sub)
        .unwrap()
        .iter()
        .any(|note| note.nullifier == fee_nf));
    assert_eq!(
        store
            .pending_redrives(sub)
            .unwrap()
            .into_iter()
            .map(|record| record.activity_id)
            .collect::<Vec<_>>(),
        vec![[0xA1; 32]]
    );
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_checkpoint_leaves_a_failed_pass_appended_on_the_next_pass() {
    let path = temp_tree_path("failed_then_resume");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();

    let cancel = CancellationToken::new();
    run(
        &store,
        &subwallets,
        &cancel,
        futures::stream::iter(vec![batch(0, 4, 4)].into_iter().map(Ok)),
    )
    .await
    .finished();
    let failed = sync_notes_from_stream(
        &store,
        &StoreEpoch::default().watch(),
        &subwallets,
        None,
        &cancel,
        |_, _| {
            futures::stream::iter(vec![
                Ok(batch(0, 4, 12)),
                Ok(batch(4, 4, 12)),
                Err(dash_sdk::Error::Generic("transport failed".to_string())),
            ])
        },
    )
    .await;
    assert!(failed.is_err());
    {
        let store = store.read().await;
        assert_eq!(store.tree_size().unwrap(), 8);
        assert_matches!(store.witness(7), Ok(None));
    }

    drop(store);
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    run(
        &store,
        &subwallets,
        &cancel,
        futures::stream::iter(vec![batch(0, 4, 8), batch(4, 4, 8)].into_iter().map(Ok)),
    )
    .await
    .finished();

    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 8);
    assert_matches!(store.witness(7), Ok(Some(_)));

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_keep_the_checkpoints_when_nothing_is_past_the_latest() {
    let path = temp_tree_path("no_new_leaves");
    let store = Arc::new(RwLock::new(fixtures::open_store(&path)));
    let subwallets = one_subwallet();
    let cancel = CancellationToken::new();
    for stream in [vec![batch(0, 4, 4)], vec![batch(0, 4, 8), batch(4, 4, 8)]] {
        run(
            &store,
            &subwallets,
            &cancel,
            futures::stream::iter(stream.into_iter().map(Ok)),
        )
        .await
        .finished();
    }
    let before = {
        let store = store.read().await;
        (
            store
                .witness_at_depth(3, 0)
                .unwrap()
                .map(|p| format!("{p:?}")),
            store
                .witness_at_depth(3, 1)
                .unwrap()
                .map(|p| format!("{p:?}")),
        )
    };

    run(
        &store,
        &subwallets,
        &cancel,
        futures::stream::iter(vec![batch(0, 4, 8), batch(4, 4, 8)].into_iter().map(Ok)),
    )
    .await
    .finished();

    let store = store.read().await;
    let after = (
        store
            .witness_at_depth(3, 0)
            .unwrap()
            .map(|p| format!("{p:?}")),
        store
            .witness_at_depth(3, 1)
            .unwrap()
            .map(|p| format!("{p:?}")),
    );
    assert!(before.0.is_some() && before.1.is_some());
    assert_eq!(before, after);

    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn should_add_no_checkpoint_on_an_idle_pass_over_the_in_memory_store() {
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let subwallets = one_subwallet();
    let cancel = CancellationToken::new();
    for _ in 0..2 {
        tokio::time::timeout(
            Duration::from_secs(5),
            sync_notes_from_stream(
                &store,
                &StoreEpoch::default().watch(),
                &subwallets,
                None,
                &cancel,
                |_, _| futures::stream::iter(vec![batch(0, 4, 4)].into_iter().map(Ok)),
            ),
        )
        .await
        .unwrap()
        .unwrap()
        .finished();
    }

    let store = store.read().await;
    assert_eq!(store.tree_size().unwrap(), 4);
    assert_eq!(store.checkpoint_ids(), &[4]);
}
