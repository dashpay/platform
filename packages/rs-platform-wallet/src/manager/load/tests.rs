use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use dash_async::WorkerStatus;

use super::*;
use crate::changeset::{PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet};
use crate::events::PlatformEventHandler;
use crate::manager::WalletWorker;
use crate::test_support::NoopTestEventHandler;
use key_wallet::bip32::ChildIndex;

/// Strong `Arc<P>` clones a freshly built [`PlatformWalletManager`] holds:
/// its `persister` field, the `DashPayPaymentHandler`, and the
/// `IdentitySyncManager` — the wallet-event adapter deliberately excluded.
const MANAGER_PERSISTER_HOLDERS: usize = 3;

/// Persister whose `load()` always fails.
struct FailingLoadPersister;

impl PlatformWalletPersistence for FailingLoadPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Err(PersistenceError::backend("simulated load failure"))
    }
}

struct TransientOnceLoadPersister {
    load_calls: AtomicUsize,
}

impl PlatformWalletPersistence for TransientOnceLoadPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if self.load_calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "simulated transient load failure",
            ));
        }
        Ok(ClientStartState::default())
    }
}

/// Fails `load()` permanently once, then succeeds.
#[derive(Default)]
struct FatalOnceLoadPersister {
    load_calls: AtomicUsize,
}

impl PlatformWalletPersistence for FatalOnceLoadPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if self.load_calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(PersistenceError::backend("simulated fatal load failure"));
        }
        Ok(ClientStartState::default())
    }
}

fn make_manager<P: PlatformWalletPersistence + 'static>(
    persister: Arc<P>,
) -> PlatformWalletManager<P> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    PlatformWalletManager::new(sdk, persister, handler)
}

#[tokio::test]
async fn transient_load_failure_during_startup_rehydration_surfaces_immediately() {
    let persister = Arc::new(TransientOnceLoadPersister {
        load_calls: AtomicUsize::new(0),
    });
    let probe = Arc::clone(&persister);
    let manager = make_manager(persister);

    let err = manager
        .load_from_persistor()
        .await
        .expect_err("transient startup load failure must reach the caller");

    match err {
        PlatformWalletError::PersisterLoad(source) => assert!(source.is_transient()),
        other => panic!("expected transient PersisterLoad, got {other:?}"),
    }
    assert_eq!(probe.load_calls.load(Ordering::SeqCst), 1);
}

/// Isolating by construction: the count is read on a live, idle manager
/// with nothing dropped or aborted, so no teardown path can stand in for
/// the weak-reference property.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adapter_holds_no_strong_persister_reference() {
    let persister = Arc::new(FailingLoadPersister);
    let probe = Arc::clone(&persister);
    let _manager = make_manager(persister);

    assert_eq!(
        Arc::strong_count(&probe),
        MANAGER_PERSISTER_HOLDERS + 1,
        "expected exactly {} strong persister references — the manager's \
             own `persister` field, the DashPayPaymentHandler on the event \
             fan-out, the IdentitySyncManager, and this test's probe. The idle \
             wallet-event adapter must not be among them: it holds a Weak<P> \
             and upgrades it per batch",
        MANAGER_PERSISTER_HOLDERS + 1
    );
}

/// Running the manager-wide, one-way `shutdown()` on this failure path
/// seals every coordinator's admission gate and joins the wallet-event
/// adapter, so the retry returns `Ok(())` onto a manager that can never
/// sync or persist again (#4133).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manager_stays_usable_after_a_failed_load() {
    let manager = make_manager(Arc::new(FatalOnceLoadPersister::default()));

    let err = manager
        .load_from_persistor()
        .await
        .expect_err("the first load must fail");
    assert!(
        matches!(err, PlatformWalletError::PersisterLoad(_)),
        "load failure must surface as the typed PersisterLoad variant, got {err:?}"
    );

    manager
        .load_from_persistor()
        .await
        .expect("a load retried after a failed one must succeed");

    assert!(
        !manager.identity_sync_manager.sync_admission_closed(),
        "a failed load must leave sync admission open — a sealed gate \
             makes every later `Ok(())` a lie"
    );

    // The adapter's receiver is taken exactly once, so a joined adapter
    // cannot be respawned: `Ok` means the reused manager still persists.
    let report = manager.shutdown().await;
    assert_eq!(
        report.per_worker.get(&WalletWorker::EventAdapter),
        Some(&WorkerStatus::Ok),
        "the wallet-event adapter must still have been running for \
             shutdown to join it: {report:?}"
    );
}

/// Dropping the manager after a failed load releases the persister — the
/// precondition for reconstructing on the same path without a spurious
/// `WalletStorageError::AlreadyOpen` masking the real error (#4133).
///
/// Isolates nothing: the count is the product of the whole teardown, so one
/// participant may regress while another still releases.
/// `adapter_holds_no_strong_persister_reference` pins the weak reference.
// TODO: cover the composed open -> failed load -> reopen from
// platform-wallet-storage; neither side asserts it today.
// Multi-thread: dropping the manager runs upstream's `Drop`, whose
// `ThreadRegistry::shutdown()` asserts a multi-thread runtime.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_load_releases_persister_for_reconstruct() {
    let persister = Arc::new(FailingLoadPersister);
    let probe = Arc::clone(&persister);
    let manager = make_manager(persister);

    let err = manager
        .load_from_persistor()
        .await
        .expect_err("load must fail");
    assert!(
        matches!(err, PlatformWalletError::PersisterLoad(_)),
        "load failure must surface as the typed PersisterLoad variant, got {err:?}"
    );
    assert_eq!(
        Arc::strong_count(&probe),
        MANAGER_PERSISTER_HOLDERS + 1,
        "a failed load tears nothing down, so the manager's own references \
             must be exactly as they were before the call"
    );

    drop(manager);
    assert_eq!(
        Arc::strong_count(&probe),
        1,
        "after a failed load and a drop nothing may still hold the persister"
    );
}

/// A dirty drop releases the persister **synchronously**, bounded only by a
/// batch commit in flight (see
/// `an_in_flight_commit_holds_a_strong_persister_reference` in
/// `changeset::core_bridge`); the adapter is idle here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_manager_releases_persister_synchronously_when_adapter_idle() {
    let persister = Arc::new(FailingLoadPersister);
    let probe = Arc::clone(&persister);
    let manager = make_manager(persister);
    assert_eq!(
        Arc::strong_count(&probe),
        MANAGER_PERSISTER_HOLDERS + 1,
        "the manager must hold its persister before the drop for this to \
             mean anything"
    );

    // Dirty drop: `shutdown` is never called, so nothing joins the adapter.
    drop(manager);

    assert_eq!(
        Arc::strong_count(&probe),
        1,
        "dropping the manager must release the persister immediately — an \
             idle adapter holds no strong reference to await"
    );
}

/// Restored-address validation catches a row another xpub derived. The
/// expected addresses come from key-wallet's own per-index derivation, so
/// the validator cannot drift from it unnoticed (dashpay/platform#4302
/// review). key-wallet refuses rows past the next index to derive, so a
/// restored pool holds no sparse rows.
#[test]
fn restored_address_validation_catches_a_row_another_xpub_derived() {
    use key_wallet::account::derivation::AccountDerivation;
    use key_wallet::account::AccountType;
    use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
    use key_wallet::managed_account::address_pool::AddressPoolType;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::ManagedCoreFundsAccount;

    let account = |seed: u8| key_wallet::Account {
        parent_wallet_id: None,
        account_type: AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: [0xAA; 32],
            friend_identity_id: [0x01; 32],
        },
        network: dashcore::Network::Testnet,
        account_xpub: ExtendedPubKey::from_priv(
            &ExtendedPrivKey::new_master(dashcore::Network::Testnet, &[seed; 32]).expect("master"),
        ),
        is_watch_only: true,
    };
    let (current, previous) = (account(1), account(2));
    let managed = ManagedCoreFundsAccount::from_account(&current).expect("managed account");
    let pool = managed.managed_account_type().address_pools()[0].clone();
    assert_eq!(pool.pool_type(), AddressPoolType::Absent);
    assert!(super::pool_derives_from(&pool, &current));

    let last = pool.highest_generated().expect("generated window");
    let with_last_row_from = |from: &key_wallet::Account| {
        let mut pool = pool.clone();
        let mut info = pool.addresses()[&last].clone();
        info.address = from
            .derive_address_at(AddressPoolType::Absent, last, None)
            .expect("key-wallet derives the row");
        pool.insert(info).expect("replace the last row");
        pool
    };

    assert!(super::pool_derives_from(
        &with_last_row_from(&current),
        &current
    ));
    assert!(
        !super::pool_derives_from(&with_last_row_from(&previous), &current),
        "a row the current account does not derive is caught"
    );
}
