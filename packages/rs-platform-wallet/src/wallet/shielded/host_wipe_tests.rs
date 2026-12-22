//! The host half of a shielded Clear: the wipe of the host's shielded rows
//! that Clear runs under its exclusive admission, the durable mark that
//! refuses shielded work until that wipe succeeded, the identity accounts
//! kept through it, and the writes a funding or a kept handle may no longer
//! make once a Clear or a removal went past them.

use crate::test_support::{prelude::*, NoopTestEventHandler as NoopEventHandler};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Mutex, Weak,
};

use super::{
    activity::compute_activity_id,
    keys::OrchardKeySet,
    note_selection::{ShieldedSpendAmount, ShieldedSpendKind},
    shielded_identity_account_index,
    store::ShieldedStore,
    tip_payment_tests::output_to,
    NetworkShieldedCoordinator, SubwalletId,
};

const SEED: [u8; 64] = [0x42; 64];

/// A host that keeps the shielded viewing keys it is given, as a Swift or
/// Kotlin store does, hands them back from `load` and deletes them in
/// `wipe_shielded_state`.
struct WipingHost {
    capabilities: PersistenceCapabilities,
    viewing_keys: Mutex<BTreeMap<SubwalletId, Vec<u8>>>,
    activity_rows: AtomicUsize,
    wipes: AtomicUsize,
    fail_wipe: AtomicBool,
    /// Fails the next load with this kind.
    fail_next_load: Mutex<Option<PersistenceErrorKind>>,
    /// Set once the manager is configured, so a wipe can tell whether it
    /// runs inside the Clear's admission.
    coordinator: Mutex<Option<Weak<NetworkShieldedCoordinator>>>,
    wiped_inside_clear: AtomicBool,
}

impl WipingHost {
    fn new() -> Arc<Self> {
        Self::attesting(
            PersistenceCapabilities::SHIELDED_FVK_RESTART
                .union(PersistenceCapabilities::SHIELDED_STATE_WIPE),
        )
    }

    fn attesting(capabilities: PersistenceCapabilities) -> Arc<Self> {
        Arc::new(Self {
            capabilities,
            viewing_keys: Mutex::default(),
            activity_rows: AtomicUsize::new(0),
            wipes: AtomicUsize::new(0),
            fail_wipe: AtomicBool::new(false),
            fail_next_load: Mutex::default(),
            coordinator: Mutex::default(),
            wiped_inside_clear: AtomicBool::new(false),
        })
    }

    fn wipe_count(&self) -> usize {
        self.wipes.load(Ordering::SeqCst)
    }

    fn viewing_key_accounts(&self) -> BTreeSet<u32> {
        self.viewing_keys
            .lock()
            .unwrap()
            .keys()
            .map(|id| id.account_index)
            .collect()
    }
}

impl PlatformWalletPersistence for WipingHost {
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.capabilities
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(shielded) = changeset.shielded {
            self.activity_rows.fetch_add(
                shielded.activity_entries.values().map(Vec::len).sum(),
                Ordering::SeqCst,
            );
            self.viewing_keys
                .lock()
                .unwrap()
                .extend(shielded.viewing_keys);
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if let Some(kind) = self.fail_next_load.lock().unwrap().take() {
            return Err(PersistenceError::backend_with_kind(
                kind,
                "injected load failure",
            ));
        }
        let mut start = ClientStartState::default();
        start.shielded.viewing_keys = self.viewing_keys.lock().unwrap().clone();
        Ok(start)
    }

    fn wipe_shielded_state(&self, _network: Network) -> Result<(), PersistenceError> {
        self.wipes.fetch_add(1, Ordering::SeqCst);
        let coordinator = self
            .coordinator
            .lock()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(coordinator) = coordinator {
            self.wiped_inside_clear
                .store(coordinator.clear_in_progress(), Ordering::SeqCst);
        }
        if self.fail_wipe.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("injected host wipe failure"));
        }
        self.viewing_keys.lock().unwrap().clear();
        Ok(())
    }
}

type Manager = PlatformWalletManager<WipingHost>;

/// A manager over `host` with one wallet of [`SEED`], its shielded store
/// under `dir`.
async fn configured(
    host: &Arc<WipingHost>,
    dir: &tempfile::TempDir,
) -> (
    Arc<Manager>,
    Arc<PlatformWallet>,
    Arc<NetworkShieldedCoordinator>,
) {
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(mock_testnet()),
        Arc::clone(host),
        Arc::new(NoopEventHandler),
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &SEED).await;
    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();
    let coordinator = manager.shielded_coordinator().await.unwrap();
    *host.coordinator.lock().unwrap() = Some(Arc::downgrade(&coordinator));
    (manager, wallet, coordinator)
}

fn refused_for_pending_wipe<T: std::fmt::Debug>(result: WalletResult<T>) {
    assert_matches!(result, Err(PlatformWalletError::ShieldedClearIncomplete));
}

/// Every shielded entry point a pending host wipe refuses.
async fn assert_refused_while_the_wipe_is_pending(
    manager: &Manager,
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
) {
    refused_for_pending_wipe(wallet.bind_shielded(&SEED, &[0], coordinator).await);
    refused_for_pending_wipe(wallet.bind_shielded_from_persisted(&[0], coordinator).await);
    refused_for_pending_wipe(wallet.shielded_balances(coordinator).await);
    refused_for_pending_wipe(
        manager
            .shielded_sync()
            .sync_wallet(&wallet.wallet_id(), true)
            .await,
    );
    refused_for_pending_wipe(manager.shielded_sync().ensure_host_wiped().await);
    let pass = coordinator
        .sync(true, &tokio_util::sync::CancellationToken::new())
        .await;
    assert!(pass.is_empty(), "no pass runs");
    refused_for_pending_wipe(coordinator.local_balance_snapshot(wallet.wallet_id()).await);
    refused_for_pending_wipe(
        coordinator
            .restore_for_wallet(wallet.wallet_id(), &Default::default())
            .await,
    );
    refused_for_pending_wipe(
        wallet
            .abandon_shielded_identity_debit(coordinator, 0, [0x33; 32], true)
            .await,
    );
    refused_for_pending_wipe(
        wallet
            .shielded_plan_spend(
                coordinator,
                0,
                ShieldedSpendKind::Transfer,
                ShieldedSpendAmount::Exact(1),
            )
            .await,
    );
    refused_for_pending_wipe(
        wallet
            .shielded_plan_withdrawal(
                coordinator,
                0,
                "not an address",
                ShieldedSpendAmount::Exact(1),
                1,
            )
            .await,
    );
    assert!(coordinator.registered_subwallets().await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_wipe_the_host_once_inside_the_clear_admission() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    assert_eq!(host.viewing_key_accounts(), BTreeSet::from([0]));
    let generation = coordinator.clear_generation();

    manager.clear_shielded().await.unwrap();

    assert_eq!(host.wipe_count(), 1);
    assert!(host.wiped_inside_clear.load(Ordering::SeqCst));
    assert!(host.viewing_key_accounts().is_empty());
    assert!(!coordinator.clear_in_progress(), "released on return");
    assert_eq!(coordinator.clear_generation(), generation + 1);
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_refuse_clear_with_nothing_reset_without_the_wipe_capability() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::attesting(PersistenceCapabilities::SHIELDED_FVK_RESTART);
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    let generation = coordinator.clear_generation();

    let refused = manager.clear_shielded().await;

    assert_matches!(
        &refused,
        Err(PlatformWalletError::Persistence(message)) if message.contains("nothing was reset")
    );
    assert_eq!(host.wipe_count(), 0);
    assert_eq!(host.viewing_key_accounts(), BTreeSet::from([0]));
    assert_eq!(coordinator.clear_generation(), generation);
    assert_eq!(
        coordinator.registered_subwallets().await,
        vec![SubwalletId::new(wallet.wallet_id(), 0)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_refuse_shielded_work_until_a_failed_host_wipe_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();

    host.fail_wipe.store(true, Ordering::SeqCst);
    let failed = manager.clear_shielded().await;
    assert_matches!(&failed, Err(PlatformWalletError::Persistence(message)) if message.contains("retry Clear"));
    assert_eq!(host.viewing_key_accounts(), BTreeSet::from([0]), "kept");

    assert_refused_while_the_wipe_is_pending(&manager, &wallet, &coordinator).await;
    refused_for_pending_wipe(wallet.shielded_add_account(&SEED, 1).await);

    host.fail_wipe.store(false, Ordering::SeqCst);
    manager.clear_shielded().await.unwrap();
    assert_eq!(host.wipe_count(), 2);
    assert!(host.viewing_key_accounts().is_empty());
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    let balances = wallet.shielded_balances(&coordinator).await.unwrap();
    assert!(
        balances.values().all(|&balance| balance == 0),
        "{balances:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_keep_a_failed_host_wipe_pending_across_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    {
        let (manager, wallet, coordinator) = configured(&host, &dir).await;
        wallet
            .bind_shielded(&SEED, &[0], &coordinator)
            .await
            .unwrap();
        host.fail_wipe.store(true, Ordering::SeqCst);
        manager.clear_shielded().await.unwrap_err();
        drop((wallet, coordinator));
        let _ = manager.shutdown().await;
    }
    host.fail_wipe.store(false, Ordering::SeqCst);
    assert_eq!(host.viewing_key_accounts(), BTreeSet::from([0]));

    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    assert_refused_while_the_wipe_is_pending(&manager, &wallet, &coordinator).await;

    manager.clear_shielded().await.unwrap();
    assert!(host.viewing_key_accounts().is_empty());
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
}

/// An identity account the host held a viewing key row for is bound again
/// after a Clear wiped that row, though nothing else on the device still
/// names the identity.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_bind_an_identity_account_again_after_a_clear_wiped_its_row() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    let identity_account = shielded_identity_account_index(0).unwrap();
    host.viewing_keys.lock().unwrap().insert(
        SubwalletId::new(wallet.wallet_id(), identity_account),
        OrchardKeySet::from_seed(&SEED, Network::Testnet, identity_account)
            .unwrap()
            .viewing_keys()
            .to_fvk_bytes()
            .to_vec(),
    );
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    assert_eq!(
        wallet.shielded_account_indices().await,
        vec![0, identity_account]
    );

    manager.clear_shielded().await.unwrap();
    assert!(host.viewing_key_accounts().is_empty());

    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    assert_eq!(
        wallet.shielded_account_indices().await,
        vec![0, identity_account]
    );
    assert_eq!(
        host.viewing_key_accounts(),
        BTreeSet::from([0, identity_account]),
        "the identity account's row is written again"
    );
}

/// The activity of a funding a Clear followed, or one that started between
/// the Clear and the rebind, is not written to the store or the host once
/// the wallet is bound again; one that started after the rebind is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_record_no_funding_activity_after_a_clear_that_followed_its_start() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    let keys = OrchardKeySet::from_seed(&SEED, Network::Testnet, 0).unwrap();
    let actions = [output_to(keys.default_address, None)];
    let funding = wallet.shield_funding_binding(&coordinator).await.unwrap();
    assert_eq!(funding, Some(coordinator.clear_generation()));

    manager.clear_shielded().await.unwrap();
    // A funding that starts after the Clear and before the rebind belongs to no binding.
    let unbound = wallet.shield_funding_binding(&coordinator).await.unwrap();
    assert_eq!(unbound, None);
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    for started in [funding, unbound] {
        wallet
            .record_shield_from_asset_lock_activity(&coordinator, &actions, 1_000, started)
            .await;
    }

    let store = coordinator.store().read().await;
    assert!(store.get_activity_ids(id).unwrap().is_empty());
    drop(store);
    assert_eq!(host.activity_rows.load(Ordering::SeqCst), 0);

    let rebound = wallet.shield_funding_binding(&coordinator).await.unwrap();
    wallet
        .record_shield_from_asset_lock_activity(&coordinator, &actions, 1_000, rebound)
        .await;
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .get_activity_ids(id)
            .unwrap(),
        BTreeSet::from([compute_activity_id(&[actions[0].cmx])])
    );
    assert_eq!(host.activity_rows.load(Ordering::SeqCst), 1);
}

/// A handle kept past its wallet's removal records no funding activity and
/// abandons no identity debit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_refuse_shielded_writes_from_a_handle_kept_past_its_removal() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    let keys = OrchardKeySet::from_seed(&SEED, Network::Testnet, 0).unwrap();
    let actions = [output_to(keys.default_address, None)];
    let funding = wallet.shield_funding_binding(&coordinator).await.unwrap();

    manager.remove_wallet(&wallet.wallet_id()).await.unwrap();

    wallet
        .record_shield_from_asset_lock_activity(&coordinator, &actions, 1_000, funding)
        .await;
    assert_matches!(
        wallet.shield_funding_binding(&coordinator).await,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    assert_eq!(host.activity_rows.load(Ordering::SeqCst), 0);
    let refused = wallet
        .abandon_shielded_identity_debit(&coordinator, 0, [0x33; 32], true)
        .await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
}

/// A host that is busy when Clear reads its snapshot stops the Clear before
/// anything is reset: no pending mark, no generation bump, no wipe.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_reset_nothing_when_the_host_is_busy_before_the_wipe() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    let generation = coordinator.clear_generation();

    *host.fail_next_load.lock().unwrap() = Some(PersistenceErrorKind::Transient);
    let refused = manager.clear_shielded().await;

    assert_matches!(refused, Err(PlatformWalletError::PersisterLoad(_)));
    assert_eq!(host.wipe_count(), 0);
    assert_eq!(coordinator.clear_generation(), generation);
    assert!(coordinator.ensure_host_wiped().is_ok());
    assert_eq!(
        coordinator.registered_subwallets().await,
        vec![SubwalletId::new(wallet.wallet_id(), 0)]
    );
    manager.clear_shielded().await.unwrap();
    assert_eq!(host.wipe_count(), 1);
}

/// A host snapshot that cannot be read for good does not stop the Clear:
/// Clear is how a host recovers from rows it cannot read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_clear_when_the_host_snapshot_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();

    *host.fail_next_load.lock().unwrap() = Some(PersistenceErrorKind::Fatal);
    manager.clear_shielded().await.unwrap();

    assert_eq!(host.wipe_count(), 1);
    assert!(host.viewing_key_accounts().is_empty());
}

/// The host rows of a wallet removed in this process are not read back
/// into kept identity accounts by a later Clear.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_keep_no_identity_account_of_a_wallet_removed_before_the_clear() {
    let dir = tempfile::tempdir().unwrap();
    let host = WipingHost::new();
    let (manager, wallet, coordinator) = configured(&host, &dir).await;
    let identity_account = shielded_identity_account_index(0).unwrap();
    host.viewing_keys.lock().unwrap().insert(
        SubwalletId::new(wallet.wallet_id(), identity_account),
        OrchardKeySet::from_seed(&SEED, Network::Testnet, identity_account)
            .unwrap()
            .viewing_keys()
            .to_fvk_bytes()
            .to_vec(),
    );
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    assert_eq!(
        coordinator.kept_identity_accounts(wallet.wallet_id()).await,
        BTreeSet::from([identity_account])
    );

    manager.remove_wallet(&wallet.wallet_id()).await.unwrap();
    assert!(coordinator
        .kept_identity_accounts(wallet.wallet_id())
        .await
        .is_empty());
    manager.clear_shielded().await.unwrap();

    assert!(coordinator
        .kept_identity_accounts(wallet.wallet_id())
        .await
        .is_empty());
    assert!(!coordinator
        .store()
        .read()
        .await
        .kept_identity_accounts()
        .contains_key(&wallet.wallet_id()));
}
