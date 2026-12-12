//! Spend admission guards (`PlatformWallet::admit_shielded_spend`): lifecycle gate, coordinator
//! operation admission, single-flight `shield_guard` queueing, and Clear exclusion.

use std::fmt::Debug;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use dashcore::{Address, Network};
use dpp::address_funds::PlatformAddress;
use dpp::prelude::Identifier;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use simple_signer::signer::SimpleSigner;
use tempfile::TempDir;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, Instant};

use super::test_kit::{mock_testnet_sdk, NoopEventHandler, UnreachableProver, TEST_SEED};
use super::viewing_key_bind_tests::{coordinator_at, CapturingPersistence};
use super::{NetworkShieldedCoordinator as Coord, OrchardKeySet};
use crate::error::PlatformWalletError as E;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::PlatformWalletManager;

const REACHED: Duration = Duration::from_secs(5);
const SETTLE: Duration = Duration::from_millis(150);

macro_rules! assert_err {
    ($r:expr, $p:pat $(if $g:expr)?) => {
        assert!(matches!($r, Err($p) $(if $g)?))
    };
}

#[derive(Clone, Copy, Debug)]
enum Spend {
    Transfer,
    Unshield,
    IdentityTopUp,
    Withdraw,
    IdentityCreate,
    ShieldFromAccount,
    ShieldFromIdentity,
}

const ALL: [Spend; 7] = [
    Spend::Transfer,
    Spend::Unshield,
    Spend::IdentityTopUp,
    Spend::Withdraw,
    Spend::IdentityCreate,
    Spend::ShieldFromAccount,
    Spend::ShieldFromIdentity,
];
const SHIELD: [Spend; 3] = [
    Spend::IdentityTopUp,
    Spend::ShieldFromAccount,
    Spend::ShieldFromIdentity,
];

type Manager = PlatformWalletManager<CapturingPersistence>;

struct AdFx {
    _dir: TempDir,
    c: Arc<Coord>,
    mgr: Arc<Manager>,
    w: Arc<PlatformWallet>,
}

impl AdFx {
    async fn bound() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let c = coordinator_at(dir.path());
        let sdk = Arc::new(mock_testnet_sdk());
        let p = Arc::new(CapturingPersistence::default());
        let mgr = Arc::new(PlatformWalletManager::new(
            sdk,
            p,
            Arc::new(NoopEventHandler),
        ));
        let w = add_wallet(&mgr).await;
        w.bind_shielded(&TEST_SEED, &[0], &c).await.unwrap();
        Self {
            _dir: dir,
            c,
            mgr,
            w,
        }
    }
    fn spawn(&self, spend: Spend) -> JoinHandle<Result<(), E>> {
        let (w, c) = (Arc::clone(&self.w), Arc::clone(&self.c));
        tokio::spawn(async move { run_spend(spend, &w, &c).await })
    }
    async fn run(&self, spend: Spend) -> Result<(), E> {
        run_spend(spend, &self.w, &self.c).await
    }
    async fn wait_admitted(&self, what: impl Debug) {
        let deadline = Instant::now() + REACHED;
        while !self.c.has_admitted_operation() {
            assert!(Instant::now() < deadline, "{what:?}: never admitted");
            sleep(Duration::from_millis(5)).await;
        }
    }
    async fn assert_released(&self) {
        assert!(!self.c.has_admitted_operation() && !removal_waits(&self.w).await);
    }
}

async fn timed<T>(f: impl Future<Output = T>) -> T {
    timeout(REACHED, f).await.unwrap()
}

async fn add_wallet(mgr: &Manager) -> Arc<PlatformWallet> {
    let o = WalletAccountCreationOptions::Default;
    mgr.create_wallet_from_seed_bytes(Network::Testnet, &TEST_SEED, o, Some(0))
        .await
        .unwrap()
}

async fn run_spend(s: Spend, w: &PlatformWallet, c: &Arc<Coord>) -> Result<(), E> {
    let (net, seed, p) = (w.network(), &TEST_SEED, UnreachableProver);
    let sig = SimpleSigner::default();
    let id = Identifier::from([0xA1; 32]);
    let pa = PlatformAddress::P2pkh([0x11; 20]);
    match s {
        Spend::Transfer => {
            let ks = OrchardKeySet::from_seed(&[0x43; 64], net, 0).unwrap();
            let dst = ks.default_address.to_raw_address_bytes();
            w.shielded_transfer_to(c, seed, 0, &dst, 1_000, [0; 36], p)
                .await
        }
        Spend::Unshield => {
            let dst = pa.to_bech32m_string(net);
            w.shielded_unshield_to(c, seed, 0, &dst, 1_000, p).await
        }
        Spend::IdentityTopUp => {
            let r = w
                .shielded_identity_top_up_from_pool(c, seed, 0, &id, 1_000, p)
                .await;
            r.map(|_| ())
        }
        Spend::Withdraw => {
            let dst = Address::dummy(net, 1).to_string();
            w.shielded_withdraw_to(c, seed, 0, &dst, 1_000, 1, p).await
        }
        Spend::IdentityCreate => {
            let r = w
                .shielded_identity_create_from_pool(c, seed, 0, 0, vec![], 1_000, pa, &sig, p)
                .await;
            r.map(|_| ())
        }
        Spend::ShieldFromAccount => {
            w.shielded_shield_from_account(c, 0, 0, 1_000, &sig, p)
                .await
        }
        Spend::ShieldFromIdentity => {
            let r = w
                .shielded_shield_from_identity(c, 0, &id, 1_000, &sig, p)
                .await;
            r.map(|_| ())
        }
    }
}

fn assert_passed(res: &Result<(), E>, what: impl Debug) {
    assert!(
        !matches!(
            res,
            Err(E::WalletRemovedBeforeSend(_) | E::ShieldedNotBound)
        ),
        "{what:?}: {res:?}"
    );
}

async fn removal_waits(w: &PlatformWallet) -> bool {
    let g = w.generation().teardown_guard();
    timeout(Duration::from_millis(100), g).await.is_err()
}

#[tokio::test]
async fn should_refuse_spends_when_removed_or_after_clear_until_rebound() {
    let fx = AdFx::bound().await;
    let wid = fx.w.wallet_id();
    fx.mgr.remove_wallet(&wid).await.unwrap();
    for s in ALL {
        assert_err!(fx.run(s).await, E::WalletRemovedBeforeSend(id) if id == hex::encode(wid));
    }

    let rec = add_wallet(&fx.mgr).await;
    assert_eq!(rec.wallet_id(), wid);
    for s in ALL {
        assert_err!(fx.run(s).await, E::WalletRemovedBeforeSend(_));
        assert_err!(run_spend(s, &rec, &fx.c).await, E::ShieldedNotBound);
    }
    assert!(!fx.c.has_admitted_operation());

    rec.bind_shielded(&TEST_SEED, &[0], &fx.c).await.unwrap();
    fx.c.clear().await.unwrap();
    assert!(rec.is_shielded_bound().await);
    for s in ALL {
        assert_err!(run_spend(s, &rec, &fx.c).await, E::ShieldedNotBound);
    }
    rec.bind_shielded(&TEST_SEED, &[0], &fx.c).await.unwrap();
    for s in ALL {
        assert_passed(&run_spend(s, &rec, &fx.c).await, s);
    }
}

#[tokio::test]
async fn should_hold_removal_and_clear_admission_while_spends_and_shields_run() {
    for &spend in &ALL[..5] {
        let fx = AdFx::bound().await;
        let keys = fx.w.shielded_keys.write().await;
        let running = fx.spawn(spend);
        fx.wait_admitted(spend).await;
        let cfg_free = fx.w.shielded_config_lock.try_lock().is_ok();
        assert!(removal_waits(&fx.w).await && !running.is_finished() && cfg_free);
        drop(keys);
        assert_passed(&running.await.unwrap(), spend);
        fx.assert_released().await;
    }

    for &spend in &ALL[5..] {
        let fx = AdFx::bound().await;
        let config = fx.w.shielded_config_lock.lock().await;
        let running = fx.spawn(spend);
        fx.wait_admitted(spend).await;
        let wm = fx.w.wallet_manager.write().await;
        drop(config);
        let deadline = Instant::now() + REACHED;
        while fx.w.shield_guard.try_lock().is_ok() {
            assert!(Instant::now() < deadline);
            sleep(Duration::from_millis(5)).await;
        }
        assert!(
            !running.is_finished() && fx.c.has_admitted_operation() && removal_waits(&fx.w).await
        );
        drop(wm);
        assert_passed(&timed(running).await.unwrap(), spend);
        fx.assert_released().await;
    }

    let fx = AdFx::bound().await;
    let wid = fx.w.wallet_id();
    let store = fx.c.store().write().await;
    let transfer = fx.spawn(Spend::Transfer);
    fx.wait_admitted("transfer").await;
    drop(timed(fx.w.shielded_keys.write()).await);
    assert_err!(timed(fx.c.clear()).await, E::ShieldedOperationInProgress);
    let m = Arc::clone(&fx.mgr);
    let removal = tokio::spawn(async move { m.remove_wallet(&wid).await.map(|_| ()) });
    sleep(SETTLE).await;
    assert!(!transfer.is_finished() && !removal.is_finished() && fx.c.has_admitted_operation());
    drop(store);
    assert_passed(&timed(transfer).await.unwrap(), "transfer");
    removal.await.unwrap().unwrap();
    assert!(!fx.w.core().is_current_generation().await);
    fx.c.clear().await.unwrap();
}

#[tokio::test]
async fn should_queue_shield_class_spends_without_holding_admission_and_recheck_on_turn() {
    for remove in [false, true] {
        for spend in SHIELD {
            let fx = AdFx::bound().await;
            let wid = fx.w.wallet_id();
            let in_flight = fx.w.shield_guard.lock().await;
            let queued = fx.spawn(spend);
            sleep(SETTLE).await;
            assert!(!queued.is_finished());
            if remove {
                timed(fx.mgr.remove_wallet(&wid)).await.unwrap();
                drop(in_flight);
                let res = timed(queued).await.unwrap();
                assert_err!(res, E::WalletRemovedBeforeSend(id) if id == hex::encode(wid));
            } else {
                assert!(!fx.c.has_admitted_operation() && !removal_waits(&fx.w).await);
                drop(in_flight);
                assert_passed(&timed(queued).await.unwrap(), spend);
                assert!(!fx.c.has_admitted_operation());
            }
        }
    }

    let fx = AdFx::bound().await;
    let in_flight = fx.w.shield_guard.lock().await;
    let batch = [
        Spend::IdentityTopUp,
        Spend::IdentityTopUp,
        Spend::ShieldFromAccount,
        Spend::ShieldFromIdentity,
    ];
    let mut queued: Vec<_> = batch.into_iter().map(|s| Box::pin(fx.run(s))).collect();
    for s in &mut queued {
        assert!(futures::poll!(s.as_mut()).is_pending());
    }
    assert!(!fx.c.has_admitted_operation());
    drop(in_flight);
    for (i, res) in timed(futures::future::join_all(queued))
        .await
        .into_iter()
        .enumerate()
    {
        assert_passed(&res, i);
    }
    assert!(!fx.c.has_admitted_operation());

    let fx = AdFx::bound().await;
    let in_flight = fx.w.shield_guard.lock().await;
    let mut waiting = Box::pin(fx.run(Spend::IdentityTopUp));
    assert!(futures::poll!(waiting.as_mut()).is_pending());
    fx.c.clear().await.unwrap();
    assert_err!(
        timed(fx.run(Spend::IdentityTopUp)).await,
        E::ShieldedNotBound
    );
    drop(in_flight);
    assert_err!(timed(waiting).await, E::ShieldedNotBound);
}
