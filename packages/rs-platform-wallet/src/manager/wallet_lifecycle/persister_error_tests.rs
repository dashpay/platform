//! Registration and discovery persistence: caller-owned retry policy,
//! typed error propagation, and log-level policy.

use crate::test_support::noop_persistence;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use key_wallet::mnemonic::Mnemonic;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;
use tracing::Level;
use zeroize::Zeroizing;

use crate::changeset::{
    ClientStartState, PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::error::PlatformWalletError;
use crate::events::PlatformEventHandler;
use crate::test_support::NoopTestEventHandler;
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

// Canonical all-`abandon` BIP-39 test vector.
const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

fn transient() -> PersistenceError {
    PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "simulated SQLITE_BUSY")
}

fn fatal() -> PersistenceError {
    PersistenceError::backend_with_kind(PersistenceErrorKind::Fatal, "simulated corruption")
}

use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};

/// Persister with scripted `store` / `flush` / `load` outcomes.
/// Registration and explicit discovery writes are counted separately.
#[derive(Default)]
struct FaultyPersister {
    /// Stores of the registration changeset.
    registration_store_calls: AtomicUsize,
    /// Stores of the verdict published by explicit identity discovery.
    scan_verdict_store_calls: AtomicUsize,
    /// Never scripted to fail: a `store` failure is never retried through
    /// it, so every assertion expects 0.
    flush_calls: AtomicUsize,
    load_calls: AtomicUsize,
    store_transient: bool,
    store_fatal: bool,
    /// Leading scan-verdict `store` calls that fail transiently.
    scan_verdict_store_transient_failures: usize,
    scan_verdict_store_fatal: bool,
    /// Leading `load` calls that fail transiently.
    load_transient_failures: usize,
    load_fatal: bool,
    /// Model a buffering backend that keeps the failed changeset for its
    /// own later retry, so re-issuing it would merge it twice.
    retains_failed_changeset: bool,
}

impl PlatformWalletPersistence for FaultyPersister {
    fn store_transient_is_reissuable(&self) -> bool {
        !self.retains_failed_changeset
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        // `merge` can fold a registration write and a scan verdict into
        // one round, so both counters increment; letting the first match
        // win would reintroduce the batching dependency.
        let registration = changeset
            .wallet_metadata
            .is_some()
            .then(|| self.registration_store_calls.fetch_add(1, Ordering::SeqCst));
        let verdict = changeset
            .identity_scan_state
            .is_some()
            .then(|| self.scan_verdict_store_calls.fetch_add(1, Ordering::SeqCst));

        // Registration faults take precedence in a combined changeset.
        if registration.is_some() {
            if self.store_fatal {
                return Err(fatal());
            }
            if self.store_transient {
                return Err(transient());
            }
        }
        if let Some(n) = verdict {
            if self.scan_verdict_store_fatal {
                return Err(fatal());
            }
            if n < self.scan_verdict_store_transient_failures {
                return Err(transient());
            }
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.flush_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let n = self.load_calls.fetch_add(1, Ordering::SeqCst);
        if self.load_fatal {
            return Err(fatal());
        }
        if n < self.load_transient_failures {
            return Err(transient());
        }
        Ok(ClientStartState::default())
    }
}

fn make_manager(persister: Arc<FaultyPersister>) -> Arc<PlatformWalletManager<FaultyPersister>> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    Arc::new(PlatformWalletManager::new(sdk, persister, event_handler))
}

fn seed_bytes() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("")
}

/// `Some(0)` skips the SPV-tip birth-height lookup.
async fn register(
    manager: &PlatformWalletManager<FaultyPersister>,
) -> Result<(), PlatformWalletError> {
    manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes(),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .map(|_| ())
}

#[tokio::test]
async fn transient_store_failure_surfaces_as_persister_store_without_retry() {
    let persister = Arc::new(FaultyPersister {
        store_transient: true,
        ..Default::default()
    });
    let manager = make_manager(Arc::clone(&persister));

    let err = register(&manager)
        .await
        .expect_err("a transient store failure must abort registration, not retry it");

    match err {
        PlatformWalletError::PersisterStore(pe) => assert!(pe.is_transient()),
        other => panic!("expected PersisterStore, got {other:?}"),
    }
    assert_eq!(persister.registration_store_calls.load(Ordering::SeqCst), 1);
    assert_eq!(persister.flush_calls.load(Ordering::SeqCst), 0);
    assert_eq!(persister.scan_verdict_store_calls.load(Ordering::SeqCst), 0);
    assert!(manager.wallet_ids().await.is_empty());
}

#[tokio::test]
async fn transient_store_failure_is_downgraded_without_a_reissue_attestation() {
    let persister = Arc::new(FaultyPersister {
        store_transient: true,
        retains_failed_changeset: true,
        ..Default::default()
    });
    let manager = make_manager(Arc::clone(&persister));

    let err = register(&manager)
        .await
        .expect_err("a transient store failure must abort registration");

    match err {
        PlatformWalletError::PersisterStore(pe) => assert!(!pe.is_transient()),
        other => panic!("expected PersisterStore, got {other:?}"),
    }
}

#[tokio::test]
async fn fatal_store_failure_fails_fast_without_retry() {
    let persister = Arc::new(FaultyPersister {
        store_fatal: true,
        ..Default::default()
    });
    let manager = make_manager(Arc::clone(&persister));

    let err = register(&manager)
        .await
        .expect_err("a fatal store must abort registration");

    match err {
        PlatformWalletError::PersisterStore(pe) => assert!(!pe.is_transient()),
        other => panic!("expected PersisterStore, got {other:?}"),
    }
    assert_eq!(persister.registration_store_calls.load(Ordering::SeqCst), 1);
    assert_eq!(persister.flush_calls.load(Ordering::SeqCst), 0);
    assert_eq!(persister.scan_verdict_store_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn transient_load_failure_surfaces_without_retry() {
    let persister = Arc::new(FaultyPersister {
        load_transient_failures: 1,
        ..Default::default()
    });
    let manager = make_manager(Arc::clone(&persister));

    let err = register(&manager)
        .await
        .expect_err("a transient load failure must reach the caller");

    match err {
        PlatformWalletError::PersisterLoad(source) => assert!(source.is_transient()),
        other => panic!("expected transient PersisterLoad, got {other:?}"),
    }
    assert_eq!(persister.registration_store_calls.load(Ordering::SeqCst), 0);
    assert_eq!(persister.flush_calls.load(Ordering::SeqCst), 0);
    assert_eq!(persister.load_calls.load(Ordering::SeqCst), 1);
    assert_eq!(persister.scan_verdict_store_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn fatal_load_failure_surfaces_as_persister_load() {
    let persister = Arc::new(FaultyPersister {
        load_fatal: true,
        ..Default::default()
    });
    let manager = make_manager(Arc::clone(&persister));

    let err = register(&manager)
        .await
        .expect_err("a fatal load must abort registration");

    match err {
        PlatformWalletError::PersisterLoad(pe) => assert!(!pe.is_transient()),
        other => panic!("expected PersisterLoad, got {other:?}"),
    }
    assert_eq!(persister.load_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registration_read_precedes_any_wallet_the_event_producer_can_see() {
    use std::sync::atomic::AtomicBool;
    use std::sync::{OnceLock, Weak};
    use tokio::sync::RwLock;

    use crate::wallet::platform_wallet::PlatformWalletInfo;
    use key_wallet_manager::{WalletInterface, WalletManager};

    /// Fails every `load` transiently, and while doing so acts as the SPV
    /// filter loop: any wallet already visible in the manager gets a
    /// watermark advance, which reaches the persister through the live
    /// wallet-event adapter.
    struct SpvRacingPersister {
        wallet_manager: OnceLock<Weak<RwLock<WalletManager<PlatformWalletInfo>>>>,
        store_calls: AtomicUsize,
        wallet_visible_during_load: AtomicBool,
        /// Flipped for the second phase: the backend recovers and the
        /// caller's retry must go through.
        healthy: AtomicBool,
    }

    impl PlatformWalletPersistence for SpvRacingPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.store_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        noop_persistence!(flush);

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            let manager = self
                .wallet_manager
                .get()
                .and_then(Weak::upgrade)
                .expect("the probe is wired to the manager before any registration");
            // On the blocking pool, and no caller holds this lock across
            // the call, so blocking on it here cannot deadlock.
            let emitted = {
                let mut wallet_manager = manager.blocking_write();
                match wallet_manager.get_all_wallet_infos().keys().next().copied() {
                    Some(wallet_id) => {
                        self.wallet_visible_during_load
                            .store(true, Ordering::SeqCst);
                        // What a committed filter batch does to a wallet
                        // that was behind the chain.
                        wallet_manager.update_wallet_synced_height(&wallet_id, 1_000);
                        true
                    }
                    None => false,
                }
            };

            // Guard released above: give the write this read provoked time
            // to actually land, so the assertions below observe a
            // committed store rather than a lost race.
            if emitted {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while self.store_calls.load(Ordering::SeqCst) == 0
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }

            if self.healthy.load(Ordering::SeqCst) {
                Ok(ClientStartState::default())
            } else {
                Err(transient())
            }
        }
    }

    let persister = Arc::new(SpvRacingPersister {
        wallet_manager: OnceLock::new(),
        store_calls: AtomicUsize::new(0),
        wallet_visible_during_load: AtomicBool::new(false),
        healthy: AtomicBool::new(false),
    });
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    let manager = PlatformWalletManager::new(sdk, Arc::clone(&persister), event_handler);
    let _ = persister
        .wallet_manager
        .set(Arc::downgrade(&manager.wallet_manager));

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let err = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            // `Some(0)` skips the SPV-tip lookup: the birth height is not
            // what puts the wallet behind the chain here, the probe is.
            Some(0),
        )
        .await
        .expect_err("a transient load failure must abort registration");
    match err {
        PlatformWalletError::PersisterLoad(pe) => assert!(pe.is_transient()),
        other => panic!("expected PersisterLoad, got {other:?}"),
    }

    assert_eq!(persister.store_calls.load(Ordering::SeqCst), 0);
    assert!(!persister.wallet_visible_during_load.load(Ordering::SeqCst));

    // The caller takes the retry the error invited. It can only succeed if
    // the aborted attempt left no wallet behind — a registration that
    // returned before publishing one has nothing to collide with.
    persister.healthy.store(true, Ordering::SeqCst);
    manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("the retry a transient read invites must succeed");
    assert!(!persister.wallet_visible_during_load.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_transient_load_failure_leaves_the_registration_unwritten() {
    let persister = Arc::new(FaultyPersister {
        load_transient_failures: 1,
        ..Default::default()
    });
    let manager = make_manager(Arc::clone(&persister));

    let err = register(&manager)
        .await
        .expect_err("a transient load failure must abort registration");
    match err {
        PlatformWalletError::PersisterLoad(pe) => assert!(pe.is_transient()),
        other => panic!("expected PersisterLoad, got {other:?}"),
    }
    assert_eq!(persister.load_calls.load(Ordering::SeqCst), 1);
    assert_eq!(persister.registration_store_calls.load(Ordering::SeqCst), 0);

    // The caller takes that invitation.
    register(&manager)
        .await
        .expect("the retry a transient load failure invites must succeed");
    assert_eq!(persister.registration_store_calls.load(Ordering::SeqCst), 1);
}

/// A seedless scan fails locally, publishes its verdict, and never queries Platform.
async fn discover_without_resident_seed(manager: &PlatformWalletManager<FaultyPersister>) {
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes(),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("registration succeeds without running discovery");
    assert!(!wallet.state().await.wallet().has_seed());
    assert_eq!(
        manager
            .persister
            .scan_verdict_store_calls
            .load(Ordering::SeqCst),
        0
    );

    let error = wallet
        .identity()
        .discover(crate::wallet::identity::network::IdentityDiscoveryOptions {
            start_index: Some(0),
            gap_limit: 1,
        })
        .await
        .expect_err("discovery requires resident key material");
    std::assert_matches!(
        error,
        PlatformWalletError::InvalidIdentityData(_),
        "the verdict store failure must not mask the discovery failure: {error:?}"
    );

    let wm = manager.wallet_manager.read().await;
    let wallet_id = wallet.wallet_id();
    let verdict = wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .identity_scan_state(&wallet_id)
        .expect("failed persistence must not discard the in-memory verdict");
    assert!(!verdict.complete);
    assert_eq!(verdict.failed_indices, vec![0]);
}

#[tokio::test]
async fn transient_scan_verdict_store_failure_is_logged_not_retried() {
    let persister = Arc::new(FaultyPersister {
        scan_verdict_store_transient_failures: 1,
        ..Default::default()
    });
    let manager = make_manager(Arc::clone(&persister));

    let recorder = RecordedEvents::default();
    let _guard = RecordingGuard::install(recorder.clone());

    discover_without_resident_seed(&manager).await;

    assert_eq!(persister.scan_verdict_store_calls.load(Ordering::SeqCst), 1);
    assert_eq!(persister.flush_calls.load(Ordering::SeqCst), 0);
    let events = recorder.entries();
    assert!(
        events.iter().any(|(level, msg)| *level == Level::WARN
            && msg.contains("identity-scan verdict could not be persisted")),
        "an unpersisted scan verdict must be logged at warn: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|(level, msg)| *level == Level::ERROR && msg.contains("identity-scan verdict")),
        "a scan-verdict store failure must not log at error: {events:?}"
    );
}

#[tokio::test]
async fn fatal_scan_verdict_store_failure_does_not_mask_discovery_failure() {
    let persister = Arc::new(FaultyPersister {
        scan_verdict_store_fatal: true,
        ..Default::default()
    });
    let manager = make_manager(Arc::clone(&persister));

    discover_without_resident_seed(&manager).await;

    assert_eq!(persister.scan_verdict_store_calls.load(Ordering::SeqCst), 1);
    assert_eq!(persister.flush_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn typed_variants_preserve_classification_matching_and_source() {
    use std::error::Error;

    let attesting = FaultyPersister {
        retains_failed_changeset: false,
        ..Default::default()
    };
    let store_err = PlatformWalletError::from_store_failure(&attesting, transient());
    match &store_err {
        PlatformWalletError::PersisterStore(pe) => assert!(pe.is_transient()),
        other => panic!("expected PersisterStore, got {other:?}"),
    }
    assert!(store_err.source().is_some());

    // The narrowing keeps the chain: a caller that downcasts for detail
    // still gets it, it is only told not to re-issue.
    let retaining = FaultyPersister {
        retains_failed_changeset: true,
        ..Default::default()
    };
    let narrowed = PlatformWalletError::from_store_failure(&retaining, transient());
    match &narrowed {
        PlatformWalletError::PersisterStore(pe) => assert!(!pe.is_transient()),
        other => panic!("expected PersisterStore, got {other:?}"),
    }
    assert!(narrowed.source().is_some());

    let load_err = PlatformWalletError::from_load_failure(fatal());
    match &load_err {
        PlatformWalletError::PersisterLoad(pe) => assert!(!pe.is_transient()),
        other => panic!("expected PersisterLoad, got {other:?}"),
    }
    assert!(load_err.source().is_some());

    // Structural matching must recover the concrete inner variant.
    let restore_err = PlatformWalletError::from_restore_failure(PlatformWalletError::WalletLocked);
    assert!(restore_err.source().is_some());
    match restore_err {
        PlatformWalletError::PersisterRestore(inner) => {
            std::assert_matches!(*inner, PlatformWalletError::WalletLocked);
        }
        other => panic!("expected PersisterRestore, got {other:?}"),
    }

    // Both take the SAME input type, so only the call site distinguishes
    // them and a mix-up is silent.
    std::assert_matches!(
        PlatformWalletError::from_store_failure(&attesting, fatal()),
        PlatformWalletError::PersisterStore(_)
    );
    std::assert_matches!(
        PlatformWalletError::from_load_failure(fatal()),
        PlatformWalletError::PersisterLoad(_)
    );
}
