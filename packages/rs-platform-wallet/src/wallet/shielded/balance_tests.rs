use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use dash_sdk::Sdk;
use dashcore::Network;
use rusqlite::Connection;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::balance::{
    ShieldedBalanceSource as Src, ShieldedLocalAccountBalance, ShieldedLocalBalanceSnapshot,
    ShieldedLocalBalanceState as Bal, ShieldedOrdinaryBalance,
};
use super::cancelled_scan_tests::chunked_pool;
use super::test_kit::{open_file_store, redrive, test_keys};
use super::{
    shielded_identity_account_index, NetworkShieldedCoordinator as Coord, ShieldedNote,
    ShieldedStore, SubwalletId,
};
use crate::changeset::{ShieldedSubwalletStartState, ShieldedSyncStartState};
use crate::error::PlatformWalletError as E;
use crate::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome as Out};
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use crate::wallet::platform_wallet::WalletId;

fn sub(w: WalletId, a: u32) -> SubwalletId {
    SubwalletId::new(w, a)
}

fn ob(spendable_credits: u64, established: bool) -> ShieldedOrdinaryBalance {
    ShieldedOrdinaryBalance {
        spendable_credits,
        established,
    }
}

/// Force `coordinator.clear()` to reset the commitment tree and then fail during purge.
pub(super) async fn clear_failing_at_the_purge(c: &Coord, db_path: &Path) {
    let conn = Connection::open(db_path).expect("open db");
    let brk = "ALTER TABLE shielded_pending_spends RENAME TO unavailable_pending_spends;";
    let fix = "ALTER TABLE unavailable_pending_spends RENAME TO shielded_pending_spends;";
    conn.execute_batch(brk).unwrap();
    let res = c.clear().await;
    conn.execute_batch(fix).unwrap();
    assert!(
        matches!(res, Err(E::ShieldedStoreError(ref m)) if m.contains("purge_all_subwallets failed"))
    );
}

pub(super) fn coordinator_with(sdk: Sdk, dir: &Path) -> Arc<Coord> {
    coord_arc(Arc::new(sdk), dir)
}

fn coord_arc(sdk: Arc<Sdk>, dir: &Path) -> Arc<Coord> {
    let (store, tree) = (open_file_store(dir), dir.join("tree.sqlite"));
    Arc::new(Coord::new(sdk, Network::Testnet, tree, store))
}

pub(super) fn open_coord() -> (Arc<Coord>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (coordinator_with(Sdk::new_mock(), dir.path()), dir)
}

async fn open_empty() -> (Arc<Coord>, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (sdk, _) = chunked_pool(&[vec![]]).await;
    (coord_arc(sdk, dir.path()), dir)
}

pub(super) async fn register(c: &Coord, wid: WalletId, accounts: &[u32]) {
    let views = accounts
        .iter()
        .map(|&a| (a, test_keys(42, a).viewing_keys()))
        .collect();
    let p = WalletPersister::new(wid, Arc::new(NoPlatformPersistence));
    c.register_wallet(wid, views, p).await.unwrap();
}

pub(super) fn bal_note(n: u8, value: u64, is_spent: bool) -> ShieldedNote {
    ShieldedNote {
        position: u64::from(n),
        cmx: [n; 32],
        nullifier: [n; 32],
        block_height: 1,
        is_spent,
        value,
        note_data: vec![n; 115],
    }
}

pub(super) async fn save_note(c: &Coord, id: SubwalletId, n: u8, val: u64) {
    let mut s = c.store().write().await;
    s.save_note(id, &bal_note(n, val, false)).unwrap();
}

async fn set_sync(c: &Coord, id: SubwalletId, idx: u64) {
    let mut s = c.store().write().await;
    s.set_last_synced_note_index(id, idx).unwrap();
}

async fn assert_snap(c: &Coord, w: WalletId, exp: Bal) {
    assert_eq!(c.local_balance_snapshot(w).await.unwrap(), exp);
}

async fn ready(c: &Coord, w: WalletId) -> ShieldedLocalBalanceSnapshot {
    match c.local_balance_snapshot(w).await.unwrap() {
        Bal::Ready(s) => s,
        other => panic!("expected Ready, got {other:?}"),
    }
}

pub(super) async fn sync_ok(c: &Coord) -> usize {
    c.sync(true, &CancellationToken::new())
        .await
        .success_count()
}

fn assert_acct(b: ShieldedLocalAccountBalance, credits: u64, idx: Option<u64>, src: Src) {
    assert_eq!(
        (b.spendable_credits, b.last_scanned_index, b.source),
        (credits, idx, src)
    );
}

fn hook_tree<F, Fut>(c: &Arc<Coord>, on_batch: F) -> Arc<AtomicUsize>
where
    F: Fn(Arc<Coord>, usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send,
{
    let calls = Arc::new(AtomicUsize::new(0));
    let (weak, ctr) = (Arc::downgrade(c), Arc::clone(&calls));
    c.install_tree_progress_handler(Some(Arc::new(move |_, _| {
        let call = ctr.fetch_add(1, Ordering::SeqCst);
        if let Some(coord) = weak.upgrade() {
            let f = tokio::time::timeout(Duration::from_secs(10), on_batch(coord, call));
            let u = tokio::task::unconstrained(f);
            tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(u).unwrap());
        }
    })));
    calls
}

fn start_state(
    entries: impl IntoIterator<Item = (SubwalletId, ShieldedSubwalletStartState)>,
) -> ShieldedSyncStartState {
    ShieldedSyncStartState {
        per_subwallet: entries.into_iter().collect(),
        ..Default::default()
    }
}

fn sub_start(notes: Vec<ShieldedNote>, synced: Option<u64>) -> ShieldedSubwalletStartState {
    ShieldedSubwalletStartState {
        notes,
        has_sync_state: synced.is_some(),
        last_synced_index: synced.unwrap_or(0),
        ..Default::default()
    }
}

async fn run_sup<F, Fut>(
    ws: &[WalletId],
    on_batch: F,
) -> (Arc<Coord>, ShieldedSyncPassSummary, usize, usize, TempDir)
where
    F: Fn(Arc<Coord>, usize) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send,
{
    let (c, dir) = open_empty().await;
    register(&c, [0x30; 32], &[0]).await;
    let probe = hook_tree(&c, |_, _| async {});
    assert_eq!(sync_ok(&c).await, 1);
    let bpp = probe.load(Ordering::SeqCst);
    assert!(bpp > 0);
    c.unregister_wallet([0x30; 32]).await;
    for &w in ws {
        register(&c, w, &[0]).await;
    }
    let calls = hook_tree(&c, on_batch);
    let out = c.sync(true, &CancellationToken::new()).await;
    (c, out, calls.load(Ordering::SeqCst), bpp, dir)
}

#[tokio::test]
async fn local_balance_availability_restore_and_clear_transitions() {
    let (c, _d) = open_coord();
    let w = [1; 32];
    assert_snap(&c, w, Bal::Unbound).await;
    register(&c, w, &[0, 1, 2]).await;
    assert_snap(&c, w, Bal::RestoreIncomplete).await;
    c.mark_hydrated(w, true).await;
    let fresh = ready(&c, w).await;
    assert_eq!(fresh.accounts.len(), 3);
    fresh
        .accounts
        .values()
        .for_each(|b| assert_acct(*b, 0, None, Src::NoHistory));

    let snap = start_state([
        (sub(w, 0), sub_start(vec![], Some(0))),
        (sub(w, 1), sub_start(vec![bal_note(1, 70, true)], None)),
    ]);
    c.restore_for_wallet(w, &snap).await.unwrap();
    let r = ready(&c, w).await;
    assert_acct(r.accounts[&0], 0, Some(0), Src::Restored);
    assert_acct(r.accounts[&1], 0, None, Src::Restored);
    assert_eq!(r.accounts[&2].source, Src::NoHistory);

    set_sync(&c, sub(w, 2), 0).await;
    let a2 = ready(&c, w).await.accounts[&2];
    assert_acct(a2, 0, Some(0), Src::ScannedThisSession);
    c.clear().await.unwrap();
    assert_snap(&c, w, Bal::Unbound).await;
}

#[tokio::test]
async fn local_balance_empty_scan_and_unhydrated_coverage_and_failed_clear() {
    for (hydrated, w) in [(true, [6; 32]), (false, [7; 32])] {
        let (c, _d) = open_empty().await;
        register(&c, w, &[0]).await;
        if hydrated {
            c.mark_hydrated(w, true).await;
            assert_eq!(ready(&c, w).await.ordinary_balance().unwrap(), ob(0, false));
        } else {
            assert_snap(&c, w, Bal::RestoreIncomplete).await;
        }
        assert_eq!(sync_ok(&c).await, 1);
        let r = ready(&c, w).await;
        assert_acct(r.accounts[&0], 0, Some(0), Src::ScannedThisSession);
        assert_eq!(r.ordinary_balance().unwrap(), ob(0, true));
        assert_eq!(c.is_hydrated(w).await, hydrated);
    }

    let (c, dir) = open_empty().await;
    let (w, id) = ([8; 32], sub([8; 32], 0));
    register(&c, w, &[0]).await;
    {
        let mut s = c.store().write().await;
        s.save_note(id, &bal_note(1, 900, false)).unwrap();
        s.append_commitment(&[7; 32], true).unwrap();
        s.set_last_synced_note_index(id, 1).unwrap();
    }
    assert_eq!(ready(&c, w).await.accounts[&0].spendable_credits, 900);

    clear_failing_at_the_purge(&c, &dir.path().join("tree.sqlite")).await;
    assert!(!c.is_hydrated(w).await && c.registered_subwallets().await == vec![id]);
    assert_snap(&c, w, Bal::RestoreIncomplete).await;
    {
        let s = c.store().read().await;
        assert!(s.tree_size().unwrap() == 0 && s.get_all_notes(id).unwrap().len() == 1);
        let b = s.local_account_balance(id).unwrap();
        assert_acct(b, 900, None, Src::NoHistory);
        assert!(!b.is_established());
    }
    assert_eq!(sync_ok(&c).await, 1);
    let r = ready(&c, w).await.accounts[&0];
    assert!(r.spendable_credits == 900 && r.source == Src::ScannedThisSession);

    let (c, _d) = open_coord();
    let w = [9; 32];
    register(&c, w, &[0]).await;
    set_sync(&c, sub(w, 0), 0).await;
    assert_eq!(ready(&c, w).await.accounts.len(), 1);
    register(&c, w, &[0, 1]).await;
    assert_snap(&c, w, Bal::RestoreIncomplete).await;
    set_sync(&c, sub(w, 1), 0).await;
    assert_eq!(ready(&c, w).await.accounts.len(), 2);
    c.clear().await.unwrap();
    register(&c, w, &[0, 1]).await;
    assert_snap(&c, w, Bal::RestoreIncomplete).await;
}

#[tokio::test]
async fn local_balance_restores_offline_reservations_locking_and_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let (w, other) = ([2; 32], [3; 32]);
    let id = sub(w, 0);
    let rd = redrive([9; 32], [8; 32], vec![[2; 32]], vec![7; 32]);
    open_file_store(dir.path()).arm_redrive(id, rd).unwrap();
    let c = coordinator_with(Sdk::new_mock(), dir.path());
    register(&c, w, &[0, 1]).await;
    register(&c, other, &[0]).await;
    let n0 = vec![
        bal_note(1, 100, false),
        bal_note(2, 200, false),
        bal_note(3, 300, true),
    ];
    let n1 = sub_start(vec![bal_note(4, 40, false)], None);
    let no = sub_start(vec![bal_note(5, 500, false)], None);
    let start = start_state([
        (id, sub_start(n0, Some(50))),
        (sub(w, 1), n1),
        (sub(other, 0), no),
    ]);
    c.restore_for_wallet(w, &start).await.unwrap();
    c.mark_hydrated(w, true).await;
    let r = ready(&c, w).await;
    assert_acct(r.accounts[&0], 100, Some(50), Src::Restored);
    assert_acct(r.accounts[&1], 40, None, Src::Restored);
    {
        let s = c.store().read().await;
        assert_eq!(s.spendable_balance(id).unwrap(), 100);
        assert!(s.get_all_notes(sub(other, 0)).unwrap().is_empty());
    }
    c.unregister_wallet(w).await;
    assert_snap(&c, w, Bal::Unbound).await;

    let (c, _d) = open_coord();
    let (w, other) = ([14; 32], [15; 32]);
    register(&c, w, &[0]).await;
    register(&c, other, &[0]).await;
    c.mark_hydrated(w, true).await;
    let mut store = c.store().write().await;
    let mut read = Box::pin(c.local_balance_snapshot(w));
    assert!(matches!(futures::poll!(&mut read), Poll::Pending));
    assert!(futures::poll!(&mut Box::pin(register(&c, other, &[0]))).is_ready());
    assert!(futures::poll!(&mut Box::pin(register(&c, w, &[0, 1]))).is_ready());
    let (b1, b2) = (bal_note(1, 100, false), bal_note(2, 200, false));
    store.save_note(sub(w, 0), &b1).unwrap();
    store.save_note(sub(w, 1), &b2).unwrap();
    store.set_last_synced_note_index(sub(w, 0), 1).unwrap();
    drop(store);
    assert_eq!(read.await.unwrap(), Bal::RestoreIncomplete);
    c.mark_hydrated(w, true).await;
    let s = ready(&c, w).await;
    assert!(s.accounts[&0].spendable_credits == 100 && s.accounts[&1].spendable_credits == 200);

    let (c, _d) = open_coord();
    let (w, id) = ([4; 32], sub([4; 32], 0));
    register(&c, w, &[0]).await;
    c.mark_hydrated(w, true).await;
    let mut store = c.store().write().await;
    store.save_note(id, &bal_note(1, 100, false)).unwrap();
    let mut read = Box::pin(c.local_balance_snapshot(w));
    assert!(matches!(futures::poll!(&mut read), Poll::Pending));
    store.mark_pending(id, &[1; 32]).unwrap();
    store.set_last_synced_note_index(id, 42).unwrap();
    drop(store);
    let Bal::Ready(s) = read.await.unwrap() else {
        panic!("ready")
    };
    assert_acct(s.accounts[&0], 0, Some(42), Src::ScannedThisSession);
    let install = c.begin_install(w).await;
    let mut read = Box::pin(c.local_balance_snapshot(w));
    assert!(matches!(futures::poll!(&mut read), Poll::Pending) && c.store().try_write().is_ok());
    install.mark_hydrated(false).await;
    drop(install);
    assert_eq!(read.await.unwrap(), Bal::Ready(s));

    let (c, _d) = open_coord();
    let (w, id) = ([7; 32], sub([7; 32], 0));
    register(&c, w, &[0]).await;
    let notes = vec![bal_note(1, u64::MAX, false), bal_note(2, 1, false)];
    let st = start_state([(id, sub_start(notes, None))]);
    c.restore_for_wallet(w, &st).await.unwrap();
    c.mark_hydrated(w, true).await;
    let err = c.local_balance_snapshot(w).await;
    assert!(
        matches!(err, Err(E::ShieldedStoreError(m)) if m == "spendable shielded balance exceeds u64")
    );
    c.store().write().await.mark_pending(id, &[2; 32]).unwrap();
    assert_eq!(ready(&c, w).await.accounts[&0].spendable_credits, u64::MAX);
    {
        let mut s = c.store().write().await;
        s.clear_pending(id, &[2; 32]).unwrap();
        s.mark_spent(id, &[2; 32]).unwrap();
    }
    assert_eq!(ready(&c, w).await.accounts[&0].spendable_credits, u64::MAX);
}

#[test]
fn ordinary_balance_excludes_identity_accounts_checks_establishment_and_overflow() {
    let ord = |a: &[(u32, u64, Src)]| {
        let accounts = a
            .iter()
            .map(|&(k, c, s)| {
                (
                    k,
                    ShieldedLocalAccountBalance {
                        spendable_credits: c,
                        source: s,
                        ..Default::default()
                    },
                )
            })
            .collect();
        ShieldedLocalBalanceSnapshot { accounts }.ordinary_balance()
    };
    let id0 = shielded_identity_account_index(0).unwrap();
    let id7 = shielded_identity_account_index(7).unwrap();
    let (r, nh, sc) = (Src::Restored, Src::NoHistory, Src::ScannedThisSession);
    type AccountFixture = (u32, u64, Src);

    let cases: &[(&[AccountFixture], ShieldedOrdinaryBalance)] = &[
        (&[(0, 100, r), (1, 50, r), (id0, 900, r)], ob(150, true)),
        (&[], ob(0, true)),
        (&[(id7, 900, nh)], ob(0, true)),
        (&[(0, 100, sc), (1, 0, nh), (id0, 900, sc)], ob(100, false)),
        (
            &[(0, u64::MAX - 1, r), (id0, u64::MAX, r)],
            ob(u64::MAX - 1, true),
        ),
    ];
    for (accts, exp) in cases {
        assert_eq!(ord(accts).unwrap(), *exp);
    }
    let over = ord(&[(0, u64::MAX - 1, r), (1, 2, r), (id0, u64::MAX, r)]);
    assert!(
        matches!(over, Err(E::ShieldedStoreError(m)) if m == "wallet-wide shielded balance exceeds u64")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_supersession_retries_caps_and_ignores_unrelated_wallet_bind() {
    let synced = |w| start_state([(sub(w, 0), sub_start(vec![], Some(0)))]);

    let (kept, removed) = ([0x31; 32], [0x32; 32]);
    let (c, out, calls, bpp, _d1) = run_sup(&[kept, removed], move |c, n| async move {
        if n == 0 {
            c.unregister_wallet(removed).await;
        }
    })
    .await;
    assert_eq!((out.success_count(), calls), (1, 2 * bpp));
    assert!(out.wallet_results.contains_key(&kept) && !out.wallet_results.contains_key(&removed));
    let g = c.store().read().await;
    let s1 = g.local_account_balance(sub(kept, 0)).unwrap().source;
    let s2 = g.local_account_balance(sub(removed, 0)).unwrap().source;
    assert_eq!((s1, s2), (Src::ScannedThisSession, Src::NoHistory));
    drop(g);

    let w = [0x33; 32];
    let (_, out, calls, bpp, _d2) = run_sup(&[w], move |c, _| async move {
        c.restore_for_wallet(w, &synced(w)).await.unwrap();
    })
    .await;
    assert_eq!((out.success_count(), calls), (0, 3 * bpp));
    assert!(matches!(&out.wallet_results[&w], Out::Err(m) if m.contains("superseded")));

    let (scanning, late) = ([0x34; 32], [0x35; 32]);
    let (_, out, calls, bpp, _d3) = run_sup(&[scanning], move |c, n| async move {
        if n == 0 {
            register(&c, late, &[0]).await;
            c.restore_for_wallet(late, &synced(late)).await.unwrap();
        }
    })
    .await;
    assert_eq!((out.success_count(), calls), (1, bpp));
    assert!(out.wallet_results.contains_key(&scanning));
}
