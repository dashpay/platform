//! Store-lock non-blocking and epoch-supersession invariants for streaming sync passes.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dash_sdk::platform::shielded::notes_sync::types::{DecryptedNote, ShieldedChunkBatch};
use drive_proof_verifier::types::ShieldedEncryptedNote;
use futures::channel::mpsc;
use futures::StreamExt;
use grovedb_commitment_tree::ExtractedNoteCommitment;
use tempfile::TempDir;
use tokio::sync::{RwLock, RwLockWriteGuard};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::super::cancelled_scan_tests::encrypted_note_parts;
use super::super::coordinator::ShieldedTreeProgressCallback;
use super::super::file_store::FileBackedShieldedStore as FileStore;
use super::super::store::{ShieldedNote, ShieldedStore, SubwalletId};
use super::super::test_kit::{open_file_store, test_keys};
use super::{serialize_note, sync_notes_from_stream, NoteSyncOutcome as Out, StoreEpoch};
use crate::error::PlatformWalletError;

const STREAM_STALL: Duration = Duration::from_millis(1500);
const LOCK_WAIT_BOUND: Duration = Duration::from_millis(250);
const MID_PASS_BOUND: Duration = Duration::from_secs(5);
const WALLET: [u8; 32] = [0x5A; 32];

type Store = Arc<RwLock<FileStore>>;
type BatchTx = mpsc::UnboundedSender<Result<ShieldedChunkBatch, dash_sdk::Error>>;
type ProgressRx = mpsc::UnboundedReceiver<u64>;
type PassHandle = JoinHandle<Result<Out, PlatformWalletError>>;
type Ep = Arc<StoreEpoch>;
type Pass2048 = (Store, Ep, BatchTx, ProgressRx, PassHandle, TempDir);

fn sub() -> SubwalletId {
    SubwalletId::new(WALLET, 0)
}
fn open_store() -> (Store, Ep, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(RwLock::new(open_file_store(dir.path())));
    (store, Arc::new(StoreEpoch::default()), dir)
}
async fn mid_write(s: &Store) -> RwLockWriteGuard<'_, FileStore> {
    tokio::time::timeout(MID_PASS_BOUND, s.write())
        .await
        .expect("lock held across stream")
}
fn cmx(pos: u64) -> [u8; 32] {
    let mut c = [0u8; 32];
    c[..8].copy_from_slice(&(pos + 1).to_le_bytes());
    c
}
fn batch(start: u64, len: u64) -> ShieldedChunkBatch {
    let notes = (start..start + len)
        .map(|p| {
            let mut nf = [0xEE; 32];
            nf[..8].copy_from_slice(&p.to_le_bytes());
            let (cmx, nullifier) = (cmx(p).to_vec(), nf.to_vec());
            ShieldedEncryptedNote {
                cmx,
                nullifier,
                cv_net: vec![],
                encrypted_note: vec![],
            }
        })
        .collect();
    ShieldedChunkBatch {
        start_index: start,
        notes,
        decrypted: vec![],
        block_height: 7,
        is_partial: false,
        total_count: start + len,
    }
}
fn start_pass(s: &Store, ep: &Ep, cancel: CancellationToken) -> (BatchTx, ProgressRx, PassHandle) {
    let subs = vec![(sub(), test_keys(0x42, 0).viewing_keys())];
    let ((tx, rx), (ptx, prx)) = (mpsc::unbounded(), mpsc::unbounded());
    let on_tree: ShieldedTreeProgressCallback = Arc::new(move |n, _| {
        let _ = ptx.unbounded_send(n);
    });
    let (s, ep) = (Arc::clone(s), Arc::clone(ep));
    let pass = tokio::spawn(async move {
        let w = ep.watch();
        sync_notes_from_stream(&s, &w, &subs, Some(&on_tree), &cancel, move |_, _| rx).await
    });
    (tx, prx, pass)
}
async fn send_and_wait(tx: &BatchTx, p: &mut ProgressRx, start: u64, len: u64) {
    tx.unbounded_send(Ok(batch(start, len))).unwrap();
    assert_eq!(p.next().await, Some(start + len));
}
async fn open_2048(cancel: CancellationToken) -> Pass2048 {
    let (store, ep, dir) = open_store();
    let (tx, mut p, pass) = start_pass(&store, &ep, cancel);
    send_and_wait(&tx, &mut p, 0, 2048).await;
    (store, ep, tx, p, pass, dir)
}
async fn join(pass: PassHandle) -> Out {
    pass.await.unwrap().unwrap()
}
fn has_wit(g: &FileStore, pos: u64, depth: usize) -> bool {
    g.witness_at_depth(pos, depth).unwrap().is_some()
}
fn root_at(g: &FileStore, pos: u64, depth: usize) -> [u8; 32] {
    let c = ExtractedNoteCommitment::from_bytes(&cmx(pos)).unwrap();
    let w = g.witness_at_depth(pos, depth).unwrap().unwrap();
    w.root(c).to_bytes()
}
async fn finish_batch(store: &Store, ep: &Ep, batches: &[(u64, u64)]) {
    let (tx, mut p, pass) = start_pass(store, ep, CancellationToken::new());
    for &(s, l) in batches {
        send_and_wait(&tx, &mut p, s, l).await;
    }
    drop(tx);
    join(pass).await.finished();
}
async fn mid_mut(
    send_more: bool,
    mutate: impl FnOnce(&mut RwLockWriteGuard<'_, FileStore>, &StoreEpoch),
) -> (Out, Store, Ep, TempDir) {
    let (store, ep, tx, _p, pass, dir) = open_2048(CancellationToken::new()).await;
    mutate(&mut mid_write(&store).await, &ep);
    if send_more {
        tx.unbounded_send(Ok(batch(2048, 100))).unwrap();
    }
    drop(tx);
    (join(pass).await, store, ep, dir)
}

struct StopOnDrop(Arc<AtomicBool>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[tokio::test]
async fn should_not_hold_store_lock_while_sync_waits_for_network() {
    let (store, _ep, tx, mut progress, pass, _d) = open_2048(CancellationToken::new()).await;
    let release = tokio::spawn(async move {
        tokio::time::sleep(STREAM_STALL).await;
        tx.unbounded_send(Ok(batch(2048, 100))).unwrap();
    });

    let t = Instant::now();
    store.write().await.mark_pending(sub(), &[1; 32]).unwrap();
    assert!(t.elapsed() < LOCK_WAIT_BOUND);
    let t = Instant::now();
    store.read().await.tree_size().unwrap();
    assert!(t.elapsed() < LOCK_WAIT_BOUND);

    release.await.unwrap();
    assert_eq!(progress.next().await, Some(2148));
    drop(progress);
    assert_eq!(join(pass).await.finished().total_scanned, 2148);
    let g = store.read().await;
    assert_eq!(g.tree_size().unwrap(), 2148);
    assert_eq!(g.last_synced_note_index(sub()).unwrap(), 2148);
    assert!(has_wit(&g, 2147, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_bound_store_lock_hold_while_appending_a_large_batch() {
    let (store, ep, _d) = open_store();
    let (tx, mut progress, pass) = start_pass(&store, &ep, CancellationToken::new());
    let done = StopOnDrop(Arc::new(AtomicBool::new(false)));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (s2, d2) = (Arc::clone(&store), Arc::clone(&done.0));
    let prober = std::thread::spawn(move || {
        let (mut ready, mut probes) = (Some(ready_tx), Vec::new());
        while !d2.load(Ordering::Acquire) {
            let t = Instant::now();
            let g = s2.blocking_write();
            probes.push((t.elapsed(), g.tree_size().unwrap()));
            drop(g);
            if let Some(r) = ready.take() {
                let _ = r.send(());
            }
        }
        probes
    });
    ready_rx.recv_timeout(MID_PASS_BOUND).unwrap();

    let started = Instant::now();
    send_and_wait(&tx, &mut progress, 0, 4 * 2048).await;
    let elapsed = started.elapsed();
    drop((done, tx));
    join(pass).await.finished();

    let probes = prober.join().unwrap();
    let mid: BTreeSet<u64> = probes
        .iter()
        .map(|(_, s)| *s)
        .filter(|s| (1..4 * 2048).contains(s))
        .collect();
    assert!(mid.len() >= 8, "mid-ingest sizes: {mid:?}");
    assert!(probes.iter().map(|(w, _)| *w).max().unwrap() < elapsed / 2);
}

#[tokio::test]
async fn should_keep_spend_witnesses_stable_while_a_pass_is_mid_download() {
    let (store, ep, _d) = open_store();
    {
        let mut g = store.write().await;
        (0..3).for_each(|p| g.append_commitment(&cmx(p), true).unwrap());
        g.checkpoint_tree(3).unwrap();
    }
    let root_before = root_at(&*store.read().await, 0, 0);

    let (tx, mut progress, pass) = start_pass(&store, &ep, CancellationToken::new());
    send_and_wait(&tx, &mut progress, 0, 2048).await;
    let mid = tokio::time::timeout(MID_PASS_BOUND, store.read())
        .await
        .expect("lock held");
    assert!(mid.tree_size().unwrap() == 2048 && root_at(&mid, 0, 0) == root_before);
    drop((mid, tx));
    join(pass).await.finished();
    let g = store.read().await;
    assert!(root_at(&g, 0, 0) != root_before && root_at(&g, 0, 1) == root_before);
}

#[tokio::test]
async fn should_supersede_on_wallet_purge_tree_reset_foreign_append_and_ignore_unrelated_wallet() {
    let (out, store, _, _d) = mid_mut(true, |g, ep| {
        ep.bump_wallet(g, WALLET);
        g.purge_wallet(WALLET).unwrap();
    })
    .await;
    assert!(matches!(out, Out::Superseded));
    let g = store.read().await;
    assert_eq!(g.tree_size().unwrap(), 2048);
    assert!(g.last_synced_note_index(sub()).unwrap() == 0 && !has_wit(&g, 0, 0));

    let (out, store, _, _d) = mid_mut(false, |g, ep| {
        ep.bump_all(g);
        g.reset_commitment_tree().unwrap();
        g.purge_all_subwallets().unwrap();
    })
    .await;
    assert!(matches!(out, Out::Superseded) && store.read().await.tree_size().unwrap() == 0);

    let (out, store, _, _d) =
        mid_mut(true, |g, _| g.append_commitment(&cmx(9_999), true).unwrap()).await;
    assert!(matches!(out, Out::Superseded) && store.read().await.tree_size().unwrap() == 2049);

    let (out, store, _, _d) = mid_mut(true, |g, ep| {
        ep.bump_wallet(g, [0x77; 32]);
        g.purge_wallet([0x77; 32]).unwrap();
    })
    .await;
    out.finished();
    let idx = store.read().await.last_synced_note_index(sub()).unwrap();
    assert_eq!(idx, 2148);
}

#[tokio::test]
async fn should_compact_generations_on_clear_and_checkpoint_superseded_leaves_on_retry() {
    let (store, ep, _d) = open_store();
    let subs = vec![(sub(), test_keys(0x42, 0).viewing_keys())];
    let before = ep.watch();
    {
        let mut g = store.write().await;
        ep.bump_wallet(&mut g, WALLET);
        ep.bump_purged(&mut g, [sub()]);
        ep.bump_all(&mut g);
    }
    assert!(ep.lock().wallets.is_empty() && ep.lock().purges.is_empty());
    assert!(!before.still_current(&subs) && !before.state_kept(&sub()));
    let after = ep.watch();
    assert!(after.still_current(&subs));
    ep.bump_wallet(&mut store.write().await, WALLET);
    assert!(!after.still_current(&subs) && !before.still_current(&subs));

    let (out, store, ep, _d) = mid_mut(false, |g, ep| ep.bump_wallet(g, WALLET)).await;
    assert!(matches!(out, Out::Superseded) && !has_wit(&*store.read().await, 0, 0));

    finish_batch(&store, &ep, &[(0, 2048)]).await;
    {
        let g = store.read().await;
        assert_eq!(g.tree_size().unwrap(), 2048);
        assert_eq!(g.last_synced_note_index(sub()).unwrap(), 2048);
        assert_eq!(root_at(&g, 0, 0), root_at(&g, 2047, 0));
    }
    finish_batch(&store, &ep, &[(0, 2048)]).await;
    assert!(!has_wit(&*store.read().await, 0, 1));
}

#[tokio::test]
async fn should_keep_mid_download_confirmed_spend_and_handle_cancel_under_contention_or_supersession(
) {
    let (store, ep, _d) = open_store();
    let keys = test_keys(0x42, 0);
    let (_, note) = encrypted_note_parts(keys.address_at(0), 1_000, None, [0; 36]);
    let nf = note.nullifier(&keys.full_viewing_key).to_bytes();
    let n_cmx = ExtractedNoteCommitment::from(note.commitment()).to_bytes();
    let sn = ShieldedNote {
        note_data: serialize_note(&note),
        position: 5,
        cmx: n_cmx,
        nullifier: nf,
        block_height: 7,
        is_spent: false,
        value: 1_000,
    };
    store.write().await.save_note(sub(), &sn).unwrap();

    let (tx, mut p, pass) = start_pass(&store, &ep, CancellationToken::new());
    let mut scanned = batch(0, 2048);
    let address = keys.address_at(0);
    scanned.decrypted.push(DecryptedNote {
        position: 5,
        note,
        address,
        nullifier: nf,
        cmx: n_cmx,
    });
    tx.unbounded_send(Ok(scanned)).unwrap();
    assert_eq!(p.next().await, Some(2048));
    {
        let mut g = mid_write(&store).await;
        g.mark_pending(sub(), &nf).unwrap();
        assert!(g.mark_spent(sub(), &nf).unwrap());
    }
    drop(tx);
    let res = join(pass).await.finished();
    {
        let g = store.read().await;
        assert!(g.get_all_notes(sub()).unwrap()[0].is_spent);
        assert!(g.get_unspent_notes(sub()).unwrap().is_empty());
        assert_eq!(g.spendable_balance(sub()).unwrap(), 0);
        assert!(res.changeset.notes_saved[&sub()]
            .iter()
            .all(|n| n.nullifier != nf || n.is_spent));
    }

    let cancel = CancellationToken::new();
    let (store, ep, tx, _p, pass, _d) = open_2048(cancel.clone()).await;
    let held = mid_write(&store).await;
    tx.unbounded_send(Ok(batch(2048, 100))).unwrap();
    tokio::task::yield_now().await;
    cancel.cancel();
    let out = tokio::time::timeout(MID_PASS_BOUND, join(pass))
        .await
        .unwrap();
    assert!(matches!(out, Out::Cancelled));
    drop(held);
    {
        let g = store.read().await;
        assert!(g.tree_size().unwrap() == 2048 && !has_wit(&g, 0, 0));
    }
    finish_batch(&store, &ep, &[(0, 2048), (2048, 100)]).await;
    let g = store.read().await;
    assert!(g.tree_size().unwrap() == 2148 && has_wit(&g, 0, 0));

    let cancel = CancellationToken::new();
    let (store, ep, tx, _p, pass, _d) = open_2048(cancel.clone()).await;
    ep.bump_wallet(&mut mid_write(&store).await, WALLET);
    cancel.cancel();
    assert!(matches!(join(pass).await, Out::Cancelled));
    drop(tx);
    let g = store.read().await;
    assert!(g.last_synced_note_index(sub()).unwrap() == 0 && !has_wit(&g, 0, 0));
}
