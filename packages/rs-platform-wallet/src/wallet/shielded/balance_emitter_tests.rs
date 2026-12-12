//! Balance emitter tests: push-on-change, coalescing, monotonic revisions, panic isolation,
//! unregistered-first ordering, and clean shutdown join semantics.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use dash_async::WorkerStatus;
use dash_sdk::Sdk;
use drive_proof_verifier::types::{ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, Instant};
use tokio_util::sync::CancellationToken;

use super::balance::{ShieldedBalanceUpdate as Upd, ShieldedLocalBalanceState as Bal};
use super::balance_emitter::spawn_balance_emitter;
use super::balance_tests::{
    bal_note, clear_failing_at_the_purge, coordinator_with, open_coord, register, save_note,
    sync_ok,
};
use super::cancelled_scan_tests::{chunked_pool, coordinator_over, note_to, opaque_note, WALLET};
use super::operations::mark_notes_pending;
use super::test_kit::{mock_testnet_sdk, test_keys};
use super::{NetworkShieldedCoordinator as Coord, ShieldedStore, SubwalletId};
use crate::events::{EventHandler, PlatformEventHandler, PlatformEventManager};
use crate::manager::{PlatformWalletManager, WalletWorker};
use crate::util::lock_unpoisoned;
use crate::wallet::persister::NoPlatformPersistence;
use crate::wallet::platform_wallet::WalletId;

const DELIVERY: Duration = Duration::from_secs(60);
const QUIET: Duration = Duration::from_millis(300);
type Mgr = PlatformWalletManager<NoPlatformPersistence>;

fn sub(w: WalletId) -> SubwalletId {
    SubwalletId::new(w, 0)
}
async fn timed<T>(f: impl Future<Output = T>) -> T {
    timeout(DELIVERY, f).await.unwrap()
}
async fn reg_hyd(c: &Coord, w: WalletId) {
    register(c, w, &[0]).await;
    c.mark_hydrated(w, true).await;
}

struct Emitter {
    updates: mpsc::UnboundedReceiver<Upd>,
    cancel: CancellationToken,
    join: JoinHandle<()>,
}

impl Emitter {
    fn start(c: &Arc<Coord>) -> Self {
        Self::start_with(c, |_| {})
    }
    fn start_with(c: &Arc<Coord>, before: impl Fn(&Upd) + Send + Sync + 'static) -> Self {
        let (tx, updates) = mpsc::unbounded_channel();
        let cb = Arc::new(move |u: &Upd| {
            before(u);
            let _ = tx.send(u.clone());
        });
        Self::from_cb(c, cb, updates)
    }
    fn from_cb(
        c: &Arc<Coord>,
        cb: Arc<dyn Fn(&Upd) + Send + Sync>,
        updates: mpsc::UnboundedReceiver<Upd>,
    ) -> Self {
        let cancel = CancellationToken::new();
        let join = spawn_balance_emitter(Arc::clone(c), cb, cancel.clone());
        Self {
            updates,
            cancel,
            join,
        }
    }
    async fn next(&mut self) -> Upd {
        timed(self.updates.recv()).await.unwrap()
    }
    async fn next_credits(&mut self) -> u64 {
        credits(&self.next().await)
    }
    async fn rev_credits(&mut self, rev: u64, amt: u64) {
        let u = self.next().await;
        assert_eq!((u.revision, credits(&u)), (rev, amt));
    }
    async fn rev_state(&mut self, rev: u64, state: Bal) {
        let u = self.next().await;
        assert_eq!((u.revision, u.state), (rev, state));
    }
    async fn assert_quiet(&mut self) {
        if let Ok(u) = timeout(QUIET, self.updates.recv()).await {
            panic!("no update expected, got {u:?}");
        }
    }
    async fn stop(self) {
        self.cancel.cancel();
        timed(self.join).await.unwrap();
    }
}

struct Pause {
    state: Mutex<(bool, bool, bool)>,
    wake: Condvar,
}

impl Pause {
    fn new(armed: bool) -> (Arc<Self>, PauseRelease) {
        let p = Arc::new(Self {
            state: Mutex::new((armed, false, false)),
            wake: Condvar::new(),
        });
        let rel = PauseRelease(Arc::clone(&p));
        (p, rel)
    }
    fn hold(&self) {
        let mut s = lock_unpoisoned(&self.state);
        if !s.0 {
            return;
        }
        (s.0, s.1) = (false, true);
        self.wake.notify_all();
        while !s.2 {
            s = self.wake.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
    }
    async fn wait(&self) {
        let deadline = Instant::now() + DELIVERY;
        while !lock_unpoisoned(&self.state).1 {
            assert!(Instant::now() < deadline, "pause reached");
            sleep(Duration::from_millis(5)).await;
        }
    }
    fn release(&self) {
        lock_unpoisoned(&self.state).2 = true;
        self.wake.notify_all();
    }
}

struct PauseRelease(Arc<Pause>);
impl Drop for PauseRelease {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn credits(u: &Upd) -> u64 {
    match &u.state {
        Bal::Ready(s) => s.ordinary_balance().unwrap().spendable_credits,
        other => panic!("expected Ready, got {other:?}"),
    }
}

async fn pool_failing_after_one_chunk() -> Sdk {
    let mut sdk = Sdk::new_mock();
    let sq = &sdk.version().drive_abci.query.shielded_queries;
    let count = 2048 * u64::from(sq.max_query_chunks);
    let q = ShieldedEncryptedNotesQuery {
        start_index: 0,
        count: count as u32,
    };
    let notes = (0..count).map(opaque_note).collect();
    let r = ShieldedEncryptedNotes {
        notes,
        total_count: count * 2,
    };
    sdk.mock().expect_fetch(q, Some(r)).await.unwrap();
    sdk
}

async fn mgr_with(handler: Arc<dyn PlatformEventHandler>) -> (Mgr, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let sdk = Arc::new(mock_testnet_sdk());
    let mgr = PlatformWalletManager::new(sdk, Arc::new(NoPlatformPersistence), handler);
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();
    (mgr, dir)
}

async fn shutdown_status(mgr: &Mgr) -> Option<WorkerStatus> {
    let pw = mgr.shutdown().await.per_worker;
    pw.get(&WalletWorker::ShieldedBalanceEmitter).cloned()
}

struct FnHandler<F>(F);
impl<F: Send + Sync + 'static> EventHandler for FnHandler<F> {}
impl<F: Fn(&Upd) + Send + Sync + 'static> PlatformEventHandler for FnHandler<F> {
    fn on_shielded_balance_changed(&self, u: &Upd) {
        (self.0)(u);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_emit_register_hydrate_scan_dedup_and_per_wallet_revisions() {
    let (c, _d) = open_coord();
    let mut em = Emitter::start(&c);
    em.assert_quiet().await;
    let (w, id) = ([1; 32], sub([1; 32]));
    register(&c, w, &[0]).await;
    let u = em.next().await;
    assert!(u.wallet_id == w && u.revision == 1 && u.state == Bal::RestoreIncomplete);
    c.mark_hydrated(w, true).await;
    em.rev_credits(2, 0).await;
    save_note(&c, id, 1, 100).await;
    assert_eq!(em.next_credits().await, 100);
    save_note(&c, id, 1, 100).await;
    c.mark_hydrated(w, true).await;
    register(&c, w, &[0]).await;
    em.assert_quiet().await;
    em.stop().await;

    let keys = test_keys(42, 0).viewing_keys();
    let (sdk, _) = chunked_pool(&[vec![note_to(keys.default_address, 500)]]).await;
    let (c, _host, _d) = coordinator_over(sdk, &keys).await;
    let c = Arc::new(c);
    let mut em = Emitter::start(&c);
    let u = em.next().await;
    assert_eq!((u.wallet_id, u.state), (WALLET, Bal::RestoreIncomplete));
    assert_eq!(sync_ok(&c).await, 1);
    let scanned = loop {
        let u = em.next().await;
        if matches!(u.state, Bal::Ready(_)) {
            break u;
        }
    };
    assert!(credits(&scanned) == 500 && scanned.revision >= 2);
    em.stop().await;

    let (c, _d) = open_coord();
    let (first, second) = ([8; 32], [9; 32]);
    let mut em = Emitter::start(&c);
    reg_hyd(&c, first).await;
    register(&c, second, &[0]).await;
    for v in [10u64, 20, 30] {
        save_note(&c, sub(first), v as u8, v).await;
    }
    c.mark_hydrated(second, true).await;
    save_note(&c, sub(second), 99, 7).await;
    let mut last: BTreeMap<WalletId, (u64, u64)> = BTreeMap::new();
    while last.get(&first).map(|x| x.1) != Some(60) || last.get(&second).map(|x| x.1) != Some(7) {
        let u = em.next().await;
        assert_eq!(u.revision, last.get(&u.wallet_id).map_or(1, |(r, _)| r + 1));
        let bal = match &u.state {
            Bal::Ready(s) => s.ordinary_balance().unwrap().spendable_credits,
            _ => 0,
        };
        last.insert(u.wallet_id, (u.revision, bal));
    }
    em.assert_quiet().await;
    em.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn should_emit_on_store_release_unregistered_first_and_survive_panicking_handler() {
    let dir = tempfile::tempdir().unwrap();
    let c = coordinator_with(pool_failing_after_one_chunk().await, dir.path());
    let w = [2; 32];
    register(&c, w, &[0]).await;
    let mut em = Emitter::start(&c);
    assert_eq!(em.next().await.state, Bal::RestoreIncomplete);
    let (pause, _rel) = Pause::new(true);
    let p = Arc::clone(&pause);
    c.install_tree_progress_handler(Some(Arc::new(move |_, _| p.hold())));
    let cc = Arc::clone(&c);
    let scan = tokio::spawn(async move { cc.sync(true, &CancellationToken::new()).await });
    pause.wait().await;
    let held = c.store().try_write().expect("store free");
    c.mark_hydrated(w, true).await;
    em.assert_quiet().await;
    drop(held);
    em.rev_credits(2, 0).await;
    pause.release();
    let out = timed(scan).await.unwrap();
    assert_eq!((out.success_count(), out.error_count()), (0, 1));
    em.assert_quiet().await;
    save_note(&c, sub(w), 1, 50).await;
    em.rev_credits(3, 50).await;
    em.stop().await;

    let (c, _d) = open_coord();
    let (first, unreg, last) = ([0x11; 32], [0x12; 32], [0x13; 32]);
    for w in [first, unreg, last] {
        reg_hyd(&c, w).await;
    }
    let (pause, _rel) = Pause::new(false);
    let p = Arc::clone(&pause);
    let mut em = Emitter::start_with(&c, move |u| {
        if u.wallet_id == last {
            p.hold();
        }
    });
    let mut seen = BTreeSet::new();
    while seen.len() < 3 {
        let u = em.next().await;
        if matches!(u.state, Bal::Ready(_)) {
            seen.insert(u.wallet_id);
        }
    }
    lock_unpoisoned(&pause.state).0 = true;
    save_note(&c, sub(last), 1, 10).await;
    pause.wait().await;
    c.unregister_wallet(unreg).await;
    let held = c.store().write().await;
    pause.release();
    assert_eq!(em.next_credits().await, 10);
    let u = em.next().await;
    assert_eq!((u.wallet_id, u.state, u.revision), (unreg, Bal::Unbound, 2));
    em.assert_quiet().await;
    drop(held);
    em.stop().await;

    let (c, _d) = open_coord();
    let (tx, rx) = mpsc::unbounded_channel();
    let h1 = Arc::new(FnHandler(|_: &Upd| panic!("host handler failed")));
    let h2 = Arc::new(FnHandler(move |u: &Upd| {
        let _ = tx.send(u.clone());
    }));
    let ev = Arc::new(PlatformEventManager::new(vec![h1, h2]));
    let mut em = Emitter::from_cb(&c, Arc::new(move |u| ev.on_shielded_balance_changed(u)), rx);
    let w = [0x21; 32];
    register(&c, w, &[0]).await;
    assert_eq!(em.next().await.revision, 1);
    c.mark_hydrated(w, true).await;
    em.rev_credits(2, 0).await;
    em.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_emit_on_reservations_unregister_clear_failed_clear_and_unreadable_ledger() {
    let (c, _d) = open_coord();
    let (w, id) = ([3; 32], sub([3; 32]));
    reg_hyd(&c, w).await;
    save_note(&c, id, 1, 100).await;
    let mut em = Emitter::start(&c);
    assert_eq!(em.next_credits().await, 100);
    let (store, n1) = (c.store(), [bal_note(1, 100, false)]);
    let reserve =
        || async { mark_notes_pending(&mut *store.write().await, store, id, &n1).unwrap() };

    for cancel in [true, false] {
        let res = reserve().await;
        assert_eq!(em.next_credits().await, 0);
        if cancel {
            res.cancel().await;
        } else {
            drop(res);
        }
        assert_eq!(em.next_credits().await, 100);
    }

    let res = reserve().await;
    let r = em.next().await;
    assert_eq!(credits(&r), 0);
    let held = store.write().await;
    drop(res);
    em.assert_quiet().await;
    drop(held);
    let rev = r.revision;
    em.rev_credits(rev + 1, 100).await;

    c.unregister_wallet(w).await;
    em.rev_state(rev + 2, Bal::Unbound).await;
    em.assert_quiet().await;
    register(&c, w, &[0]).await;
    em.rev_state(rev + 3, Bal::RestoreIncomplete).await;
    c.clear().await.unwrap();
    assert_eq!(em.next().await.state, Bal::Unbound);
    em.assert_quiet().await;
    em.stop().await;

    for hydrated in [true, false] {
        let (c, dir) = open_coord();
        let w = [if hydrated { 6 } else { 13 }; 32];
        let id = sub(w);
        register(&c, w, &[0]).await;
        save_note(&c, id, 1, 900).await;
        if hydrated {
            c.mark_hydrated(w, true).await;
        } else {
            let mut s = c.store().write().await;
            s.set_last_synced_note_index(id, 1).unwrap();
        }
        let mut em = Emitter::start(&c);
        assert_eq!(em.next_credits().await, 900);
        clear_failing_at_the_purge(&c, &dir.path().join("tree.sqlite")).await;
        em.rev_state(2, Bal::RestoreIncomplete).await;
        em.assert_quiet().await;
        em.stop().await;
    }

    let (c, _d) = open_coord();
    let (w, id) = ([0x41; 32], sub([0x41; 32]));
    reg_hyd(&c, w).await;
    save_note(&c, id, 1, 50).await;
    let mut em = Emitter::start(&c);
    assert_eq!(em.next_credits().await, 50);
    save_note(&c, id, 2, u64::MAX).await;
    assert!(c.local_balance_snapshot(w).await.is_err());
    em.rev_state(2, Bal::RestoreIncomplete).await;
    em.assert_quiet().await;
    c.store().write().await.mark_pending(id, &[2; 32]).unwrap();
    em.rev_credits(3, 50).await;
    em.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_stop_cleanly_on_shutdown_and_resume_join_if_first_shutdown_dropped() {
    let rec = Arc::new(Mutex::new(Vec::<Upd>::new()));
    let r = Arc::clone(&rec);
    let h = Arc::new(FnHandler(move |u: &Upd| {
        lock_unpoisoned(&r).push(u.clone())
    }));
    let (mgr, _d1) = mgr_with(h).await;
    let c = mgr.shielded_coordinator().await.unwrap();
    let w = [10; 32];
    register(&c, w, &[0]).await;
    let deadline = Instant::now() + DELIVERY;
    while lock_unpoisoned(&rec).is_empty() {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(lock_unpoisoned(&rec)[0].state, Bal::RestoreIncomplete);
    assert_eq!(shutdown_status(&mgr).await, Some(WorkerStatus::Ok));
    let n = lock_unpoisoned(&rec).len();
    c.mark_hydrated(w, true).await;
    save_note(&c, sub(w), 1, 100).await;
    c.unregister_wallet(w).await;
    sleep(QUIET).await;
    assert_eq!(lock_unpoisoned(&rec).len(), n);
    assert_eq!(shutdown_status(&mgr).await, Some(WorkerStatus::NotRunning));

    let (pause, _rel) = Pause::new(true);
    let p = Arc::clone(&pause);
    let (mgr, _d2) = mgr_with(Arc::new(FnHandler(move |_: &Upd| p.hold()))).await;
    let c = mgr.shielded_coordinator().await.unwrap();
    register(&c, [0x31; 32], &[0]).await;
    pause.wait().await;
    {
        let shutdown = mgr.shutdown();
        tokio::pin!(shutdown);
        tokio::select! {
            _ = &mut shutdown => panic!("shutdown returned during callback"),
            _ = mgr.shielded_balance_emitter_join_reached.notified() => {}
        }
        tokio::select! {
            _ = &mut shutdown => panic!("shutdown returned during callback"),
            _ = sleep(QUIET) => {}
        }
    }
    pause.release();
    assert_eq!(shutdown_status(&mgr).await, Some(WorkerStatus::Ok));
}
