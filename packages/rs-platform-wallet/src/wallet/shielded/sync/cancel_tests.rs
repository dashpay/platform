//! Cancellation, covered-height tracking, spend-scan floor durability, and checkpoint recovery.

use std::sync::Arc;
use std::time::Duration;

use dash_sdk::platform::shielded::notes_sync::types::ShieldedChunkBatch;
use drive_proof_verifier::types::ShieldedEncryptedNote;
use futures::{Stream, StreamExt};
use tempfile::TempDir;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::super::balance::ShieldedBalanceSource as Src;
use super::super::file_store::FileBackedShieldedStore;
use super::super::keys::AccountViewingKeys;
use super::super::store::{InMemoryShieldedStore, ShieldedStore, SubwalletId};
use super::super::test_kit::{note, open_file_store, redrive, test_keys};
use super::super::token_pool::{raise_sweep_height, TokenPoolConnection};
use super::{sync_notes_from_stream, MultiSyncNotesResult, NoteSyncOutcome, StoreEpoch};
use crate::error::PlatformWalletError;

type BatchItem = Result<ShieldedChunkBatch, dash_sdk::Error>;
type Store = Arc<RwLock<FileBackedShieldedStore>>;

fn open() -> (Store, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (Arc::new(RwLock::new(open_file_store(dir.path()))), dir)
}

fn subwallet(acct: u32) -> (SubwalletId, AccountViewingKeys) {
    (
        SubwalletId::new([0x11; 32], acct),
        test_keys(0x42, acct).viewing_keys(),
    )
}

fn batch(start: u64, len: u64, total: u64) -> ShieldedChunkBatch {
    let notes = (0..len)
        .map(|i| {
            let (mut cmx, pos) = ([0u8; 32], start + i);
            (cmx[0], cmx[1]) = ((pos as u8) + 1, (pos >> 8) as u8);
            ShieldedEncryptedNote {
                cmx: cmx.to_vec(),
                nullifier: vec![0xAA; 32],
                cv_net: vec![],
                encrypted_note: vec![],
            }
        })
        .collect();
    ShieldedChunkBatch {
        start_index: start,
        notes,
        decrypted: vec![],
        block_height: 1_000 + start,
        is_partial: false,
        total_count: total,
    }
}

fn proved(start: u64, len: u64, total: u64, height: u64) -> ShieldedChunkBatch {
    ShieldedChunkBatch {
        block_height: height,
        ..batch(start, len, total)
    }
}

fn batches_then_cancel(
    batches: Vec<ShieldedChunkBatch>,
    cancel: CancellationToken,
) -> impl Stream<Item = BatchItem> {
    let tail = futures::stream::once(async move {
        cancel.cancel();
        futures::future::pending::<BatchItem>().await
    });
    futures::stream::iter(batches.into_iter().map(Ok)).chain(tail)
}

async fn run_res<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    subs: &[(SubwalletId, AccountViewingKeys)],
    cancel: &CancellationToken,
    stream: impl Stream<Item = BatchItem>,
) -> Result<NoteSyncOutcome, PlatformWalletError> {
    let ep = StoreEpoch::default();
    let watch = ep.watch();
    let fut = sync_notes_from_stream(store, &watch, subs, None, cancel, move |_, _| stream);
    tokio::time::timeout(Duration::from_secs(5), fut)
        .await
        .unwrap()
}

async fn run<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    subs: &[(SubwalletId, AccountViewingKeys)],
    cancel: &CancellationToken,
    stream: impl Stream<Item = BatchItem>,
) -> NoteSyncOutcome {
    run_res(store, subs, cancel, stream).await.unwrap()
}

async fn run_ok<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    subs: &[(SubwalletId, AccountViewingKeys)],
    batches: Vec<ShieldedChunkBatch>,
) -> MultiSyncNotesResult {
    let stream = futures::stream::iter(batches.into_iter().map(Ok));
    run(store, subs, &CancellationToken::new(), stream)
        .await
        .finished()
}

fn seed_fee_note_and_redrive(s: &mut FileBackedShieldedStore, sub: SubwalletId, fee_nf: [u8; 32]) {
    let mut n = note(0, 1_000, 0x11);
    (n.cmx, n.nullifier, n.block_height) = ([0x11; 32], fee_nf, 10);
    s.save_note(sub, &n).unwrap();
    let mut r = redrive([0xA1; 32], [0xA2; 32], vec![fee_nf], vec![0]);
    r.anchor_height = Some(1);
    s.arm_redrive(sub, r).unwrap();
}

#[tokio::test]
async fn should_keep_tree_progress_publish_nothing_on_cancel_and_resume_without_reappending() {
    let (store, _d) = open();
    let subs = vec![subwallet(0)];
    let sub = subs[0].0;

    let cancel = CancellationToken::new();
    let stream = batches_then_cancel(vec![batch(0, 4, 12), batch(4, 4, 12)], cancel.clone());
    assert!(matches!(
        run(&store, &subs, &cancel, stream).await,
        NoteSyncOutcome::Cancelled
    ));
    {
        let g = store.read().await;
        let bal = g.local_account_balance(sub).unwrap();
        assert_eq!(
            (
                g.tree_size().unwrap(),
                g.last_synced_note_index(sub).unwrap()
            ),
            (8, 0)
        );
        assert!(g.witness(7).unwrap().is_some());
        assert_eq!((bal.last_scanned_index, bal.source), (None, Src::NoHistory));
    }

    let batches = vec![batch(0, 4, 12), batch(4, 4, 12), batch(8, 4, 12)];
    assert_eq!(run_ok(&store, &subs, batches).await.total_scanned, 12);
    let g = store.read().await;
    let bal = g.local_account_balance(sub).unwrap();
    assert_eq!(
        (
            g.tree_size().unwrap(),
            g.last_synced_note_index(sub).unwrap()
        ),
        (12, 12)
    );
    assert!(g.witness(11).unwrap().is_some() && g.witness(7).unwrap().is_some());
    assert_eq!(
        (bal.last_scanned_index, bal.source),
        (Some(12), Src::ScannedThisSession)
    );
}

#[tokio::test]
async fn should_handle_pre_scan_pre_batch_lock_wait_and_multi_subwallet_cancellations() {
    let (store, _d) = open();
    let subs = vec![subwallet(0)];
    let sub = subs[0].0;

    let cancel = CancellationToken::new();
    cancel.cancel();
    let ep = StoreEpoch::default();
    let out = sync_notes_from_stream(
        &store,
        &ep.watch(),
        &subs,
        None,
        &cancel,
        |_, _| -> futures::stream::Pending<BatchItem> { panic!("must not build stream") },
    )
    .await
    .unwrap();
    assert!(
        matches!(out, NoteSyncOutcome::Cancelled) && store.read().await.tree_size().unwrap() == 0
    );

    store
        .write()
        .await
        .set_last_synced_note_index(sub, 4)
        .unwrap();
    let cancel = CancellationToken::new();
    let out = run(
        &store,
        &subs,
        &cancel,
        batches_then_cancel(vec![], cancel.clone()),
    )
    .await;
    assert!(matches!(out, NoteSyncOutcome::Cancelled));
    assert_eq!(store.read().await.tree_size().unwrap(), 0);
    assert_eq!(store.read().await.last_synced_note_index(sub).unwrap(), 4);

    let (store, _d) = open();
    let cancel = CancellationToken::new();
    let held = store.write().await;
    let ep = StoreEpoch::default();
    let watch = ep.watch();
    let pass = sync_notes_from_stream(&store, &watch, &subs, None, &cancel, |_, _| {
        futures::stream::iter([Ok(batch(0, 4, 4))])
    });
    futures::pin_mut!(pass);
    assert!(futures::poll!(pass.as_mut()).is_pending());
    cancel.cancel();
    let res = tokio::time::timeout(Duration::from_secs(2), pass.as_mut())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(res, NoteSyncOutcome::Cancelled));
    drop(held);
    assert_eq!(store.read().await.tree_size().unwrap(), 0);

    let (store, _d) = open();
    let two = vec![subwallet(0), subwallet(1)];
    let (lagging, advanced) = (two[0].0, two[1].0);
    store
        .write()
        .await
        .set_last_synced_note_index(advanced, 12)
        .unwrap();
    let cancel = CancellationToken::new();
    let stream = batches_then_cancel(vec![batch(0, 4, 12), batch(4, 4, 12)], cancel.clone());
    assert!(matches!(
        run(&store, &two, &cancel, stream).await,
        NoteSyncOutcome::Cancelled
    ));
    let g = store.read().await;
    assert_eq!(g.tree_size().unwrap(), 8);
    assert_eq!(
        (
            g.last_synced_note_index(lagging).unwrap(),
            g.last_synced_note_index(advanced).unwrap()
        ),
        (0, 12)
    );
}

#[tokio::test]
async fn should_report_the_height_a_completed_scan_covers() {
    for (batches, covered) in [
        (
            vec![proved(0, 4, 6, 1_000), proved(4, 2, 6, 1_004)],
            Some(1_004),
        ),
        (vec![proved(0, 4, 9, 1_000), proved(4, 2, 9, 1_004)], None),
        (
            vec![proved(0, 4, 4, 1_000), proved(4, 0, 4, 1_005)],
            Some(1_005),
        ),
        (
            vec![proved(0, 4, 4, 1_000), proved(8, 0, 4, 1_009)],
            Some(1_000),
        ),
    ] {
        let (store, _d) = open();
        assert_eq!(
            run_ok(&store, &[subwallet(0)], batches)
                .await
                .covered_height,
            covered
        );
    }
}

#[tokio::test]
async fn should_persist_highest_batch_height_before_marking_spent_and_fail_atomically_if_unwritten()
{
    let fee_nf = [0xAA; 32];
    let subs = vec![subwallet(0)];
    let sub = subs[0].0;

    let (store, dir) = open();
    seed_fee_note_and_redrive(&mut *store.write().await, sub, fee_nf);
    run_ok(
        &store,
        &subs,
        vec![proved(0, 4, 8, 1_011), proved(4, 4, 8, 1_010)],
    )
    .await;
    let floor = |s: &FileBackedShieldedStore| {
        s.with_token_pool_conn(|c| raise_sweep_height(c, 0))
            .unwrap()
    };
    {
        let g = store.read().await;
        assert!(g.pending_redrives(sub).unwrap().is_empty() && floor(&g) == 1_011);
    }
    drop(store);
    assert_eq!(floor(&open_file_store(dir.path())), 1_011);

    let (store, _d) = open();
    {
        let mut g = store.write().await;
        seed_fee_note_and_redrive(&mut g, sub, fee_nf);
        g.with_token_pool_conn(|c| {
            c.execute("DROP TABLE shielded_token_pool_sweep", [])
                .unwrap();
            Ok(())
        })
        .unwrap();
    }
    let stream = futures::stream::iter([Ok(batch(0, 4, 4))]);
    assert!(run_res(&store, &subs, &CancellationToken::new(), stream)
        .await
        .is_err());
    let g = store.read().await;
    assert!(g
        .get_unspent_notes(sub)
        .unwrap()
        .iter()
        .any(|n| n.nullifier == fee_nf));
    let ids: Vec<_> = g
        .pending_redrives(sub)
        .unwrap()
        .into_iter()
        .map(|r| r.activity_id)
        .collect();
    assert_eq!(ids, vec![[0xA1; 32]]);
}

#[tokio::test]
async fn should_checkpoint_uncheckpointed_leaves_after_failure_and_keep_idle_checkpoints_stable() {
    let subs = vec![subwallet(0)];
    let (store, dir) = open();
    run_ok(&store, &subs, vec![batch(0, 4, 4)]).await;
    let failing = futures::stream::iter([
        Ok(batch(0, 4, 12)),
        Ok(batch(4, 4, 12)),
        Err(dash_sdk::Error::Generic("transport failed".into())),
    ]);
    assert!(run_res(&store, &subs, &CancellationToken::new(), failing)
        .await
        .is_err());
    {
        let g = store.read().await;
        assert_eq!(g.tree_size().unwrap(), 8);
        assert!(matches!(g.witness(7), Ok(None)));
    }
    drop(store);

    let store = Arc::new(RwLock::new(open_file_store(dir.path())));
    run_ok(&store, &subs, vec![batch(0, 4, 8), batch(4, 4, 8)]).await;
    {
        let g = store.read().await;
        assert_eq!(g.tree_size().unwrap(), 8);
        assert!(matches!(g.witness(7), Ok(Some(_))));
    }

    let witnesses = |g: &FileBackedShieldedStore| {
        (
            g.witness_at_depth(3, 0).unwrap().map(|p| format!("{p:?}")),
            g.witness_at_depth(3, 1).unwrap().map(|p| format!("{p:?}")),
        )
    };
    let before = witnesses(&*store.read().await);
    run_ok(&store, &subs, vec![batch(0, 4, 8), batch(4, 4, 8)]).await;
    assert!(before.0.is_some() && before.1.is_some() && witnesses(&*store.read().await) == before);

    let mem = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    for _ in 0..2 {
        run_ok(&mem, &subs, vec![batch(0, 4, 4)]).await;
    }
    let g = mem.read().await;
    assert_eq!((g.tree_size().unwrap(), g.checkpoint_ids()), (4, &[4][..]));
}
