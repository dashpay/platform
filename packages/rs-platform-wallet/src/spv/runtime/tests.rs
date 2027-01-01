use crate::test_support::prelude::*;
use dash_sdk::error::ContextProviderError;
use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus;
use dashcore::sml::quorum_validation_error::QuorumValidationError;
use std::{
    error::Error,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Mutex,
};

use dash_spv::error::{NetworkError, SpvError};
use dashcore::{
    bls_sig_utils::BLSPublicKey,
    sml::{
        masternode_list::MasternodeList,
        masternode_list_entry::{EntryMasternodeType, MasternodeListEntry, MasternodeNetInfo},
    },
    BlockHash, ProTxHash, PubkeyHash,
};
use tokio::sync::RwLock;

use super::{classify_spv_send_error, platform_quorum_key_window, quorum_lookup_key, SpvRuntime};
use crate::{
    broadcaster::BroadcastError,
    events::{EventHandler, PlatformEventManager},
    masternode::{
        live_provider_key_candidates_blocking, LocateOptions, MasternodeLocateError,
        MasternodeStatus,
    },
    test_support::{sync_test_platform_wallet, test_platform_wallet_manager},
    wallet::{asset_lock::sync::locate::HeaderLookup, provider_key_at_index::ProviderKeyKind},
};
use dash_spv::{ClientConfig, MasternodeListNotCurrentError, ProgressPercentage, SyncProgress};

fn unstarted_runtime() -> SpvRuntime {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])))
}

async fn wait_until(what: &str, ready: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

#[tokio::test]
async fn should_refuse_a_start_while_a_parked_run_loop_is_live() {
    let runtime = unstarted_runtime();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let parked = tokio::spawn(async move {
        let _ = release_rx.await;
    });
    *runtime.task.lock().unwrap() = Some(parked);

    let result = runtime.start(ClientConfig::testnet()).await;

    assert!(
        is_retryable(&result),
        "a start over a live parked run loop must ask for a stop, got {result:?}"
    );
    assert!(!runtime.is_started());
    assert!(runtime.task.lock().unwrap().is_some());
    let _ = release_tx.send(());
}

#[tokio::test]
async fn should_refuse_a_start_while_a_stop_is_joining_the_run_loop() {
    let runtime = Arc::new(unstarted_runtime());
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let run_loop = tokio::spawn(async move {
        let _ = release_rx.await;
    });
    *runtime.task.lock().unwrap() = Some(run_loop);

    let stopping = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime.task.lock().unwrap().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let result = runtime.start(ClientConfig::testnet()).await;

    assert_matches!(result, Err(PlatformWalletError::SpvError(_)));
    assert!(!runtime.is_started());

    release_tx
        .send(())
        .expect("the run loop is still waiting to be released");
    stopping.await.unwrap().unwrap();
    assert!(runtime.ensure_no_live_run_loop().is_ok());
}

#[tokio::test]
async fn should_not_finish_a_second_stop_while_the_first_is_joining() {
    let runtime = Arc::new(unstarted_runtime());
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let run_loop = tokio::spawn(async move {
        let _ = release_rx.await;
    });
    *runtime.task.lock().unwrap() = Some(run_loop);

    let first = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime.task.lock().unwrap().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let second = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(!second.is_finished());

    release_tx
        .send(())
        .expect("the run loop is still waiting to be released");
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
}

#[tokio::test]
async fn should_join_a_completed_startup_before_allowing_restart() {
    let runtime = unstarted_runtime();
    let exited = tokio::spawn(async {});
    tokio::time::timeout(Duration::from_secs(5), async {
        while !exited.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    *runtime.task.lock().unwrap() = Some(exited);

    assert!(runtime.ensure_no_live_run_loop().is_err());
    runtime.stop().await.unwrap();
    assert!(runtime.ensure_no_live_run_loop().is_ok());
    assert!(runtime.task.lock().unwrap().is_none());
}

#[tokio::test]
async fn should_retain_client_after_successful_startup() {
    let (runtime, _storage) = offline_runtime().await;
    runtime.finish_startup(Ok(())).await.unwrap();
    *runtime.task.lock().unwrap() = Some(tokio::spawn(async {}));
    assert_matches!(
        runtime.start(ClientConfig::testnet()).await,
        Err(PlatformWalletError::SpvAlreadyRunning)
    );
    let retained = runtime.is_started();
    let progress = runtime.sync_progress().await;
    let broadcast = runtime
        .broadcast_transaction_and_wait(&dummy_tx(), None)
        .await;
    assert_matches!(broadcast, Err(BroadcastError::Rejected { reason }) if reason.contains("no connected peers"));
    runtime.stop().await.unwrap();
    assert!(retained);
    assert!(progress.is_some());
}

#[tokio::test]
async fn should_track_shutdown_after_stop_caller_is_cancelled() {
    let runtime = Arc::new(unstarted_runtime());
    let (release, pending) = tokio::sync::oneshot::channel();
    *runtime.task.lock().unwrap() = Some(tokio::spawn(async move {
        let _ = pending.await;
    }));
    let stopping = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    wait_until("stop to take the startup task", || {
        runtime.task.lock().unwrap().is_none()
    })
    .await;
    stopping.abort();
    let _ = stopping.await;
    let blocked = runtime.ensure_no_live_run_loop().is_err();
    let retry = tokio::time::timeout(Duration::from_millis(10), runtime.stop()).await;
    let _ = release.send(());
    runtime.stop().await.unwrap();
    assert!(blocked);
    assert!(retry.is_err());
}

fn is_retryable(result: &WalletResult<()>) -> bool {
    matches!(result, Err(PlatformWalletError::ShutdownIncomplete(_)))
}

fn needs_restart(result: &WalletResult<()>) -> bool {
    matches!(
        result,
        Err(PlatformWalletError::SpvProcessRestartRequired(_))
    )
}

async fn offline_runtime() -> (Arc<SpvRuntime>, tempfile::TempDir) {
    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    runtime
        .start(
            ClientConfig::testnet()
                .with_storage_path(storage.path())
                .with_restrict_to_configured_peers(true),
        )
        .await
        .unwrap();
    (runtime, storage)
}

async fn assert_no_storage_writer_survives(storage: &tempfile::TempDir) {
    std::fs::remove_dir_all(storage.path()).unwrap();
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert!(!storage.path().exists());
}

#[tokio::test(start_paused = true)]
async fn should_leave_no_storage_writer_after_clearing_a_client_that_never_ran() {
    let (runtime, storage) = offline_runtime().await;
    runtime.clear_storage().await.unwrap();
    assert_no_storage_writer_survives(&storage).await;
}

const QUORUM_FIXTURE_PLATFORM_HASH: [u8; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31,
];

const QUORUM_FIXTURE_HEIGHT: u32 = 1_000;

async fn hold_quorum(
    runtime: &SpvRuntime,
    status: dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus,
) {
    use dashcore::bls_sig_utils::{BLSPublicKey, BLSSignature};
    use dashcore::hash_types::QuorumVVecHash;
    use dashcore::sml::llmq_type::LLMQType;
    use dashcore::sml::quorum_entry::qualified_quorum_entry::QualifiedQuorumEntry;
    use dashcore::transaction::special_transaction::quorum_commitment::QuorumEntry;
    use dashcore::{BlockHash, QuorumHash};

    let engine = {
        let client = runtime.client.read().await;
        dash_spv::test_utils::masternode_list_engine(client.as_ref().unwrap()).unwrap()
    };
    let mut quorum_hash = QUORUM_FIXTURE_PLATFORM_HASH;
    quorum_hash.reverse();
    let quorum_hash = QuorumHash::from_byte_array(quorum_hash);
    let mut quorum: QualifiedQuorumEntry = QuorumEntry {
        version: 2,
        llmq_type: LLMQType::Llmqtype25_67,
        quorum_hash,
        quorum_index: None,
        signers: vec![true; 4],
        valid_members: vec![true; 4],
        quorum_public_key: BLSPublicKey::from([9; 48]),
        quorum_vvec_hash: QuorumVVecHash::all_zeros(),
        threshold_sig: BLSSignature::from([1; 96]),
        all_commitment_aggregated_signature: BLSSignature::from([1; 96]),
    }
    .into();
    quorum.verified = status;
    let quorums = BTreeMap::from([(
        LLMQType::Llmqtype25_67,
        BTreeMap::from([(quorum_hash, Arc::new(quorum))]),
    )]);
    let list = MasternodeList::build(
        BTreeMap::new(),
        quorums,
        BlockHash::from_byte_array([3; 32]),
        QUORUM_FIXTURE_HEIGHT,
    )
    .build();
    engine
        .write()
        .await
        .masternode_lists
        .insert(QUORUM_FIXTURE_HEIGHT, list);
}

#[tokio::test]
async fn should_return_the_quorum_status_with_its_key() {
    use dashcore::sml::llmq_entry_verification::{
        LLMQEntryVerificationSkipStatus, LLMQEntryVerificationStatus,
    };

    let (runtime, _storage) = offline_runtime().await;
    for status in [
        LLMQEntryVerificationStatus::Unknown,
        LLMQEntryVerificationStatus::Skipped(
            LLMQEntryVerificationSkipStatus::NotMarkedForVerification,
        ),
        LLMQEntryVerificationStatus::Skipped(LLMQEntryVerificationSkipStatus::MissedList(992)),
        LLMQEntryVerificationStatus::Verified,
    ] {
        hold_quorum(&runtime, status.clone()).await;
        let quorum = runtime
            .get_quorum_public_key_with_status(
                6,
                QUORUM_FIXTURE_PLATFORM_HASH,
                QUORUM_FIXTURE_HEIGHT,
            )
            .await
            .unwrap();
        assert_eq!(quorum.public_key, [9; 48]);
        assert_eq!(quorum.status, status);
    }

    hold_quorum(
        &runtime,
        LLMQEntryVerificationStatus::Invalid(QuorumValidationError::InvalidQuorumPublicKey),
    )
    .await;
    assert!(runtime
        .get_quorum_public_key_with_status(6, QUORUM_FIXTURE_PLATFORM_HASH, QUORUM_FIXTURE_HEIGHT)
        .await
        .is_err());
}

#[tokio::test]
async fn should_reject_an_unverified_quorum_key_for_proof_verification() {
    use dashcore::sml::llmq_entry_verification::{
        LLMQEntryVerificationSkipStatus, LLMQEntryVerificationStatus,
    };

    let (runtime, _storage) = offline_runtime().await;
    for status in [
        LLMQEntryVerificationStatus::Unknown,
        LLMQEntryVerificationStatus::Skipped(
            LLMQEntryVerificationSkipStatus::NotMarkedForVerification,
        ),
        LLMQEntryVerificationStatus::Skipped(LLMQEntryVerificationSkipStatus::MissedList(992)),
    ] {
        hold_quorum(&runtime, status.clone()).await;
        match runtime
            .get_quorum_public_key(6, QUORUM_FIXTURE_PLATFORM_HASH, QUORUM_FIXTURE_HEIGHT)
            .await
        {
            Err(PlatformWalletError::QuorumNotVerified {
                quorum_type,
                quorum_hash,
                status: reported,
            }) => {
                assert_eq!(quorum_type, 6);
                assert_eq!(quorum_hash, QUORUM_FIXTURE_PLATFORM_HASH);
                assert_eq!(reported, status);
            }
            other => panic!("expected QuorumNotVerified for {status}, got {other:?}"),
        }
    }

    hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;
    assert_eq!(
        runtime
            .get_quorum_public_key(6, QUORUM_FIXTURE_PLATFORM_HASH, QUORUM_FIXTURE_HEIGHT)
            .await
            .unwrap(),
        [9; 48]
    );

    let unknown_hash = [0xee; 32];
    let missing = runtime
        .get_quorum_public_key(6, unknown_hash, QUORUM_FIXTURE_HEIGHT)
        .await;
    assert_matches!(
        missing,
        Err(PlatformWalletError::QuorumHistoryNotCovered(
            QUORUM_FIXTURE_HEIGHT
        ))
    );

    hold_quorum(
        &runtime,
        LLMQEntryVerificationStatus::Invalid(QuorumValidationError::InvalidQuorumPublicKey),
    )
    .await;
    let invalid = runtime
        .get_quorum_public_key(6, QUORUM_FIXTURE_PLATFORM_HASH, QUORUM_FIXTURE_HEIGHT)
        .await;
    assert_matches!(
        invalid,
        Err(PlatformWalletError::QuorumHistoryNotCovered(
            QUORUM_FIXTURE_HEIGHT
        ))
    );
}

/// The number dash-spv pins for its own window on mainnet.
#[test]
fn should_reach_five_active_windows_of_platform_quorums_below_the_newest_list() {
    assert_eq!(platform_quorum_key_window(Network::Mainnet), 2_880);
}

#[tokio::test]
async fn should_give_no_masternode_list_height_while_the_list_is_not_current() {
    let (runtime, _storage) = offline_runtime().await;
    hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;

    assert_eq!(runtime.current_masternode_list_height().await, None);
}

#[tokio::test]
async fn should_keep_uncovered_quorum_history_typed() {
    let (runtime, _storage) = offline_runtime().await;
    hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;
    let error = runtime
        .get_quorum_public_key(6, [0xee; 32], QUORUM_FIXTURE_HEIGHT)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::QuorumHistoryNotCovered(1_000));
    assert_matches!(
        error.quorum_lookup_context_error(),
        ContextProviderError::QuorumHistoryNotCovered(1_000)
    );
}

#[cfg(feature = "spv-context")]
mod checked_quorum {
    use std::cell::Cell;
    use std::pin::pin;

    use dash_spv::MasternodeListNotCurrentError::{
        BehindTip, Disabled, NotRunning, Syncing, TipStale,
    };
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(5);
    const HASH: [u8; 32] = QUORUM_FIXTURE_PLATFORM_HASH;
    const HEIGHT: u32 = QUORUM_FIXTURE_HEIGHT;

    async fn queue_stop(runtime: &Arc<SpvRuntime>) -> JoinHandle<WalletResult<()>> {
        let stopping = Arc::clone(runtime);
        let stop = tokio::spawn(async move { stopping.stop().await });
        // A queued writer blocks new readers while the check holds its guard.
        wait_until("stop to queue", || runtime.client.try_read().is_err()).await;
        assert!(!stop.is_finished());
        stop
    }

    #[tokio::test]
    async fn should_read_the_key_from_the_client_it_checked_while_a_stop_waits() {
        let (runtime, _storage) = offline_runtime().await;
        hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;
        let mut stop = None;
        let read = runtime.checked_quorum_public_key_with(6, HASH, HEIGHT, async |_| {
            stop = Some(queue_stop(&runtime).await);
            Ok(())
        });
        let answer = timeout(LIMIT, read).await.unwrap().unwrap();
        assert_eq!(answer.key.unwrap(), [9; 48]);
        stop.unwrap().await.unwrap().unwrap();
        assert!(!runtime.is_started());
        assert_matches!(
            timeout(LIMIT, runtime.checked_quorum_public_key(6, HASH, HEIGHT))
                .await
                .unwrap(),
            Err(NotRunning)
        );
    }

    #[tokio::test]
    async fn should_hold_the_client_until_the_key_is_read() {
        let (runtime, _storage) = offline_runtime().await;
        hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;
        let engine = {
            let client = runtime.client.read().await;
            dash_spv::test_utils::masternode_list_engine(client.as_ref().unwrap()).unwrap()
        };
        let writer = engine.write().await;
        let checked = Cell::new(false);
        let read = runtime.checked_quorum_public_key_with(6, HASH, HEIGHT, async |_| {
            checked.set(true);
            Ok(())
        });
        let mut read = pin!(timeout(LIMIT, read));
        assert!(futures::poll!(&mut read).is_pending());
        assert!(checked.get());
        // A cloned client would still see the same engine after losing its guard.
        assert!(runtime.client.try_write().is_err());
        drop(writer);
        assert_eq!(read.await.unwrap().unwrap().key.unwrap(), [9; 48]);
    }

    #[tokio::test]
    async fn should_read_no_key_when_the_list_check_refuses() {
        let (runtime, _storage) = offline_runtime().await;
        hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;
        let engine = {
            let client = runtime.client.read().await;
            dash_spv::test_utils::masternode_list_engine(client.as_ref().unwrap()).unwrap()
        };
        let writer = engine.write().await;
        for reason in [
            NotRunning,
            Disabled,
            Syncing,
            BehindTip {
                list_height: 1,
                header_tip: 5,
            },
        ] {
            let read =
                runtime.checked_quorum_public_key_with(6, HASH, HEIGHT, async |_| Err(reason));
            assert_eq!(timeout(LIMIT, read).await.unwrap().unwrap_err(), reason);
        }
        drop(writer);
        for (check, stale) in [(Err(TipStale { tip_time: 1 }), true), (Ok(()), false)] {
            let read = runtime.checked_quorum_public_key_with(6, HASH, HEIGHT, async |_| check);
            let answer = timeout(LIMIT, read).await.unwrap().unwrap();
            assert_eq!(answer.tip_is_stale, stale);
            assert_eq!(answer.key.unwrap(), [9; 48]);
        }
    }

    #[tokio::test]
    async fn should_judge_a_miss_by_the_client_that_was_read() {
        let (runtime, _storage) = offline_runtime().await;
        hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;
        let missing = [0xee; 32];
        let read = runtime.checked_quorum_public_key_with(6, missing, HEIGHT, async |_| Ok(()));
        let error = timeout(LIMIT, read)
            .await
            .unwrap()
            .unwrap()
            .key
            .unwrap_err();
        assert_matches!(
            error,
            PlatformWalletError::MasternodeListUnavailable(NotRunning)
        );
        assert_matches!(
            error.quorum_lookup_context_error(),
            ContextProviderError::QuorumSourceUnavailable(_)
        );

        run_offline(&runtime).await;
        for queue in [false, true] {
            let mut stop = None;
            let read = runtime.checked_quorum_public_key_with(6, missing, HEIGHT, async |_| {
                if queue {
                    stop = Some(queue_stop(&runtime).await);
                }
                Ok(())
            });
            let answer = timeout(LIMIT, read).await.unwrap().unwrap();
            assert_matches!(
                answer.key,
                Err(PlatformWalletError::QuorumHistoryNotCovered(HEIGHT))
            );
            if let Some(stop) = stop {
                stop.await.unwrap().unwrap();
            }
        }
    }

    #[tokio::test]
    async fn should_refuse_a_checked_read_without_a_synced_client() {
        let runtime = unstarted_runtime();
        assert_matches!(
            timeout(LIMIT, runtime.checked_quorum_public_key(6, HASH, HEIGHT))
                .await
                .unwrap(),
            Err(NotRunning)
        );
        let (runtime, _storage) = offline_runtime().await;
        run_offline(&runtime).await;
        assert_matches!(
            timeout(LIMIT, runtime.checked_quorum_public_key(6, HASH, HEIGHT))
                .await
                .unwrap(),
            Err(Syncing)
        );
        runtime.stop().await.unwrap();
    }
}

#[tokio::test]
async fn should_reject_a_quorum_type_above_one_byte() {
    use dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus;

    let (runtime, _storage) = offline_runtime().await;
    hold_quorum(&runtime, LLMQEntryVerificationStatus::Verified).await;

    for quorum_type in [0, 7, 255, 6 + 256, u32::MAX] {
        let with_status = runtime
            .get_quorum_public_key_with_status(
                quorum_type,
                QUORUM_FIXTURE_PLATFORM_HASH,
                QUORUM_FIXTURE_HEIGHT,
            )
            .await;
        assert_matches!(
            with_status,
            Err(PlatformWalletError::InvalidParameter(_)),
            "quorum type {quorum_type} must be rejected, got {with_status:?}"
        );

        let verified = runtime
            .get_quorum_public_key(
                quorum_type,
                QUORUM_FIXTURE_PLATFORM_HASH,
                QUORUM_FIXTURE_HEIGHT,
            )
            .await;
        assert_matches!(
            verified,
            Err(PlatformWalletError::InvalidParameter(_)),
            "quorum type {quorum_type} must be rejected, got {verified:?}"
        );
    }
}

async fn run_offline(runtime: &Arc<SpvRuntime>) {
    runtime.spawn_run_loop();
    wait_until("the startup task to finish", || {
        runtime
            .task
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|task| task.is_finished())
    })
    .await;
}

fn offline_config(storage: &tempfile::TempDir) -> ClientConfig {
    ClientConfig::testnet()
        .with_storage_path(storage.path())
        .with_restrict_to_configured_peers(true)
}

#[tokio::test]
async fn should_publish_the_run_loop_before_a_concurrent_stop_can_run() {
    type StopFuture = std::pin::Pin<Box<dyn std::future::Future<Output = WalletResult<()>> + Send>>;

    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<StopFuture>();
    let stopper = Arc::clone(&runtime);

    let published = runtime
        .start_and_spawn(offline_config(&storage), move || {
            let mut racing: StopFuture = Box::pin(async move { stopper.stop().await });
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(racing.as_mut().poll(&mut cx).is_pending());
            stop_tx.send(racing).unwrap();
            true
        })
        .await
        .unwrap();
    assert!(published);

    let racing = stop_rx.try_recv().unwrap();
    racing.await.unwrap();
    assert!(!runtime.is_started());

    runtime.start(offline_config(&storage)).await.unwrap();
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_refuse_to_start_a_client_for_another_network_than_its_wallets() {
    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    let mainnet = ClientConfig::mainnet()
        .with_storage_path(storage.path())
        .with_restrict_to_configured_peers(true);

    let refused = runtime.start(mainnet.clone()).await;
    assert_matches!(refused, Err(PlatformWalletError::InvalidParameter(_)));
    let refused = runtime
        .start_and_spawn(mainnet, || {
            panic!("publish must not run for a client that was never built")
        })
        .await;
    assert_matches!(refused, Err(PlatformWalletError::InvalidParameter(_)));

    assert!(!runtime.is_started());
    assert_eq!(std::fs::read_dir(storage.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn should_refuse_a_restricted_start_whose_peers_all_have_port_zero() {
    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    let mut config = ClientConfig::testnet()
        .with_storage_path(storage.path())
        .with_restrict_to_configured_peers(true);
    config.peers = vec![
        "192.0.2.1:0".parse().unwrap(),
        "[2001:db8::1]:0".parse().unwrap(),
    ];

    let refused = runtime.start(config.clone()).await;
    assert_matches!(&refused, Err(PlatformWalletError::InvalidParameter(m)) if m.contains("port 0"));
    let refused = runtime
        .start_and_spawn(config.clone(), || {
            panic!("publish must not run for a client that was never built")
        })
        .await;
    assert_matches!(&refused, Err(PlatformWalletError::InvalidParameter(m)) if m.contains("port 0"));
    assert!(!runtime.is_started());
    assert_eq!(std::fs::read_dir(storage.path()).unwrap().count(), 0);

    config.restrict_to_configured_peers = false;
    assert!(runtime.ensure_startable(&config).await.is_ok());
    config.restrict_to_configured_peers = true;
    config.peers.push("192.0.2.2:19999".parse().unwrap());
    assert!(runtime.ensure_startable(&config).await.is_ok());
}

#[tokio::test]
async fn should_refuse_a_start_on_a_running_client_before_reading_the_wallet_manager() {
    let (runtime, _storage) = offline_runtime().await;
    let held = runtime.wallet_manager.write().await;

    let refused = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.start(ClientConfig::mainnet()),
    )
    .await;
    drop(held);
    assert_matches!(refused, Ok(Err(PlatformWalletError::SpvAlreadyRunning)));
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_not_open_the_store_when_its_owner_is_gone_before_the_lock() {
    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    runtime.release_owner();

    let published = runtime
        .start_and_spawn(offline_config(&storage), || {
            panic!("publish must not run for a start that never built a client")
        })
        .await
        .unwrap();

    assert!(!published);
    assert!(!runtime.is_started());
    assert_eq!(std::fs::read_dir(storage.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn should_stop_the_built_client_when_its_owner_is_gone_at_publication() {
    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    assert!(!runtime.owner_released());

    let owner = Arc::clone(&runtime);
    let published = runtime
        .start_and_spawn(offline_config(&storage), move || {
            owner.release_owner();
            !owner.owner_released()
        })
        .await
        .unwrap();

    assert!(!published);
    assert!(!runtime.is_started());
    runtime.start(offline_config(&storage)).await.unwrap();
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_run_the_real_startup_and_stop_a_running_client() {
    let (runtime, storage) = offline_runtime().await;
    assert!(!runtime.is_running());

    run_offline(&runtime).await;
    assert!(runtime.is_started());
    assert!(runtime.is_running());
    assert!(runtime.sync_progress().await.is_some());

    runtime.stop().await.unwrap();
    assert!(!runtime.is_started());
    assert!(!runtime.is_running());
    runtime.start(offline_config(&storage)).await.unwrap();
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_not_report_running_after_upstream_background_sync_fails() {
    /// Reports the error and what a host callback sees when it queries
    /// the running state from inside the callback.
    struct ErrorObserver {
        runtime: std::sync::Weak<SpvRuntime>,
        report: Mutex<Option<tokio::sync::oneshot::Sender<(String, bool)>>>,
    }

    impl EventHandler for ErrorObserver {
        fn on_error(&self, error: &str) {
            if let Some(report) = self.report.lock().unwrap().take() {
                let running = self.runtime.upgrade().is_some_and(|spv| spv.is_running());
                let _ = report.send((error.to_owned(), running));
            }
        }
    }

    impl PlatformEventHandler for ErrorObserver {}

    let (runtime, storage) = offline_runtime().await;
    let (sender, error) = tokio::sync::oneshot::channel();
    runtime.event_manager.add_handler(Arc::new(ErrorObserver {
        runtime: Arc::downgrade(&runtime),
        report: Mutex::new(Some(sender)),
    }));
    run_offline(&runtime).await;
    assert!(runtime.is_running());

    *runtime.wallet_manager.write().await = WalletManager::new(Network::Testnet);
    let (error, running_in_callback) = tokio::time::timeout(Duration::from_secs(5), error)
        .await
        .unwrap()
        .unwrap();
    assert!(!running_in_callback);
    assert!(
        error.contains("WalletEvent monitor channel closed unexpectedly"),
        "expected a wallet event monitor failure, got {error}"
    );

    assert!(runtime.is_started());
    for _ in 0..1000 {
        assert!(!runtime.is_running());
        tokio::task::yield_now().await;
    }
    runtime.stop().await.unwrap();
    assert!(!runtime.is_started());
    assert!(!runtime.is_running());
    runtime.start(offline_config(&storage)).await.unwrap();
    run_offline(&runtime).await;
    assert!(runtime.is_running());
    runtime.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn should_keep_timed_out_upstream_stop_alive_until_retry_joins_it() {
    let (runtime, storage) = offline_runtime().await;
    let (release, pending) = tokio::sync::oneshot::channel();
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let completed = Arc::clone(&stopped);
    let result = runtime
        .stop_with(move |client| async move {
            let _ = pending.await;
            client.stop().await;
            completed.store(true, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
    assert!(
        is_retryable(&result),
        "an incomplete upstream stop must time out as retryable, got {result:?}"
    );
    assert!(is_retryable(&runtime.start(ClientConfig::testnet()).await));
    assert!(is_retryable(&runtime.clear_storage().await));
    assert!(is_retryable(&runtime.stop().await));
    release
        .send(())
        .expect("timed out stop must still own its future");
    runtime.stop().await.unwrap();
    assert!(stopped.load(std::sync::atomic::Ordering::SeqCst));
    runtime
        .start(
            ClientConfig::testnet()
                .with_storage_path(storage.path())
                .with_restrict_to_configured_peers(true),
        )
        .await
        .unwrap();
    runtime.stop().await.unwrap();
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_keep_upstream_stop_alive_when_its_caller_is_cancelled() {
    let (runtime, _storage) = offline_runtime().await;
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, pending) = tokio::sync::oneshot::channel();
    let stopping = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .stop_with(move |client| async move {
                    entered.send(()).unwrap();
                    let _ = pending.await;
                    client.stop().await;
                })
                .await
        })
    };
    started.await.unwrap();
    stopping.abort();
    let _ = stopping.await;
    assert!(is_retryable(&runtime.start(ClientConfig::testnet()).await));
    assert!(
        tokio::time::timeout(Duration::from_millis(10), runtime.stop())
            .await
            .is_err()
    );
    release.send(()).unwrap();
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_leave_spv_stopped_and_restartable_after_clearing_a_running_client() {
    let (runtime, storage) = offline_runtime().await;
    runtime.finish_startup(Ok(())).await.unwrap();
    *runtime.task.lock().unwrap() = Some(tokio::spawn(async {}));

    runtime.clear_storage().await.unwrap();

    assert!(!runtime.is_started());
    runtime
        .start(
            ClientConfig::testnet()
                .with_storage_path(storage.path())
                .with_restrict_to_configured_peers(true),
        )
        .await
        .unwrap();
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_drop_the_persisted_chain_when_clearing_a_running_client() {
    let storage = tempfile::tempdir().unwrap();
    let starting_at = |height| {
        let mut config = offline_config(&storage);
        config.start_from_height = Some(height);
        config
    };
    let genesis = dashcore::blockdata::constants::genesis_block(Network::Testnet).header;

    let runtime = Arc::new(unstarted_runtime());
    runtime.start(starting_at(u32::MAX)).await.unwrap();
    run_offline(&runtime).await;
    let checkpoint_time = runtime.tip_block_time().await;
    assert!(
        checkpoint_time.is_some_and(|time| time > genesis.time),
        "the first run must anchor at a checkpoint, got tip time {checkpoint_time:?}"
    );
    assert_eq!(runtime.header_hash_at(0).await, HeaderLookup::Absent);
    runtime.stop().await.unwrap();

    runtime.start(starting_at(0)).await.unwrap();
    assert_eq!(runtime.tip_block_time().await, checkpoint_time);
    run_offline(&runtime).await;
    assert!(runtime.is_running());
    runtime.clear_storage().await.unwrap();
    assert!(!runtime.is_started());
    assert!(!runtime.is_running());

    runtime.start(starting_at(0)).await.unwrap();
    assert_eq!(runtime.tip_block_time().await, Some(genesis.time));
    assert_eq!(
        runtime.header_hash_at(0).await,
        HeaderLookup::Found(genesis.block_hash())
    );
    assert_eq!(runtime.header_hash_at(1).await, HeaderLookup::Absent);
    runtime.stop().await.unwrap();
}

/// The order the hosts use: stop SPV, clear the stopped client's store, start
/// again with no start height (the FFI start's `0`). The new chain is anchored
/// at the lowest birth height of the manager's wallets, genesis here as there
/// are none, and the header progress a host reads starts there, not at the
/// height the cleared store had reached.
#[tokio::test]
async fn should_restart_the_header_progress_after_clearing_a_stopped_client() {
    let storage = tempfile::tempdir().unwrap();
    let mut at_checkpoint = offline_config(&storage);
    at_checkpoint.start_from_height = Some(u32::MAX);
    let genesis = dashcore::blockdata::constants::genesis_block(Network::Testnet).header;
    let header_height = |progress: Option<SyncProgress>| {
        progress.and_then(|progress| progress.headers().ok().map(|h| h.current_height()))
    };

    let runtime = Arc::new(unstarted_runtime());
    runtime.start(at_checkpoint).await.unwrap();
    run_offline(&runtime).await;
    let reached = header_height(runtime.sync_progress().await);
    assert!(
        reached.is_some_and(|height| height > 0),
        "the first run must anchor at a checkpoint, got header height {reached:?}"
    );
    runtime.stop().await.unwrap();

    runtime.clear_storage().await.unwrap();
    assert!(!runtime.is_started());

    runtime.start(offline_config(&storage)).await.unwrap();
    assert_eq!(header_height(runtime.sync_progress().await), Some(0));
    assert_eq!(runtime.tip_block_time().await, Some(genesis.time));
    assert_eq!(runtime.header_hash_at(1).await, HeaderLookup::Absent);
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_keep_teardown_tracked_when_a_clear_storage_caller_is_cancelled() {
    let (runtime, storage) = offline_runtime().await;
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, pending) = tokio::sync::oneshot::channel();
    let clearing = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .clear_storage_with(move |client| async move {
                    entered.send(()).unwrap();
                    let _ = pending.await;
                    client.stop().await;
                })
                .await
        })
    };
    started.await.unwrap();
    clearing.abort();
    let _ = clearing.await;
    assert!(is_retryable(&runtime.start(ClientConfig::testnet()).await));
    assert!(
        tokio::time::timeout(Duration::from_millis(10), runtime.clear_storage())
            .await
            .is_err()
    );
    release.send(()).unwrap();
    runtime.clear_storage().await.unwrap();
    runtime
        .start(
            ClientConfig::testnet()
                .with_storage_path(storage.path())
                .with_restrict_to_configured_peers(true),
        )
        .await
        .unwrap();
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_wait_for_startup_before_stopping_its_client() {
    let (runtime, _storage) = offline_runtime().await;
    let (release, pending) = tokio::sync::oneshot::channel();
    let startup_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let completed = Arc::clone(&startup_done);
    *runtime.task.lock().unwrap() = Some(tokio::spawn(async move {
        let _ = pending.await;
        completed.store(true, std::sync::atomic::Ordering::SeqCst);
    }));
    assert!(runtime.is_running());
    let stopping = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .stop_with(move |client| async move {
                    assert!(startup_done.load(std::sync::atomic::Ordering::SeqCst));
                    client.stop().await;
                })
                .await
        })
    };
    wait_until("stop to take the startup task", || {
        runtime.task.lock().unwrap().is_none()
    })
    .await;
    assert!(!stopping.is_finished());
    runtime.spawn_run_loop();
    assert!(runtime.task.lock().unwrap().is_none());
    release.send(()).unwrap();
    stopping.await.unwrap().unwrap();
}

#[tokio::test]
async fn should_clean_up_failed_startup_and_allow_restart_after_stop() {
    let (runtime, storage) = offline_runtime().await;
    let config = || {
        ClientConfig::testnet()
            .with_storage_path(storage.path())
            .with_restrict_to_configured_peers(true)
    };
    let startup = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            let failure = PlatformWalletError::SpvError("mock startup failure".into());
            assert!(runtime.finish_startup(Err(failure)).await.is_err());
        })
    };
    *runtime.task.lock().unwrap() = Some(startup);
    wait_until("the failed startup to finish its cleanup", || {
        runtime
            .task
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|task| task.is_finished())
    })
    .await;

    assert!(!runtime.is_started());
    assert!(is_retryable(&runtime.start(config()).await));
    runtime.stop().await.unwrap();
    runtime.start(config()).await.unwrap();
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_never_report_clean_after_a_startup_task_panics() {
    let runtime = Arc::new(unstarted_runtime());
    *runtime.task.lock().unwrap() = Some(tokio::spawn(async { panic!("mock startup panic") }));
    assert!(needs_restart(&runtime.stop().await));
    assert!(needs_restart(&runtime.stop().await));
    assert!(needs_restart(&runtime.start(ClientConfig::testnet()).await));
    assert!(needs_restart(&runtime.clear_storage().await));
    runtime.spawn_run_loop();
    assert!(runtime.task.lock().unwrap().is_none());
}

#[tokio::test]
async fn should_preserve_ownership_when_cancelled_while_waiting_for_client_access() {
    let (runtime, _storage) = offline_runtime().await;
    let guard = runtime.client.read().await;
    let stopping = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    wait_until("stop to take the shutdown lock", || {
        runtime.shutdown.try_lock().is_err()
    })
    .await;
    stopping.abort();
    let _ = stopping.await;
    assert!(guard.is_some());
    drop(guard);
    runtime.stop().await.unwrap();
    assert!(!runtime.is_started());
}

#[tokio::test]
async fn should_keep_teardown_panics_non_clean_on_every_retry() {
    let (runtime, _storage) = offline_runtime().await;
    let failed = runtime
        .stop_with(|_client| async { panic!("mock teardown panic") })
        .await;
    assert!(needs_restart(&failed));
    assert!(needs_restart(&runtime.stop().await));
    assert!(needs_restart(&runtime.start(ClientConfig::testnet()).await));
    assert!(needs_restart(&runtime.clear_storage().await));
}

#[tokio::test]
async fn should_keep_lifecycle_usable_after_the_task_mutex_is_poisoned() {
    let runtime = Arc::new(unstarted_runtime());
    let poisoner = Arc::clone(&runtime);
    let _ = std::thread::spawn(move || {
        let _guard = poisoner.task.lock().unwrap();
        panic!("mock panic while holding the task mutex");
    })
    .join();
    assert!(runtime.task.is_poisoned());

    runtime.spawn_run_loop();
    runtime.stop().await.unwrap();
    assert!(runtime.ensure_no_live_run_loop().is_ok());
}

fn dummy_tx() -> dashcore::Transaction {
    fixtures::transaction(2, vec![], vec![])
}

#[tokio::test]
async fn broadcast_and_wait_on_unstarted_client_is_never_sent() {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));

    let result = runtime
        .broadcast_transaction_and_wait(&dummy_tx(), None)
        .await;
    assert_matches!(result, Err(BroadcastError::Rejected { .. }));
}

#[tokio::test]
async fn should_report_not_running_when_reading_current_masternode_entries() {
    let runtime = unstarted_runtime();
    assert_matches!(
        runtime.current_masternode_list_entries().await,
        Err(PlatformWalletError::MasternodeListUnavailable(
            MasternodeListNotCurrentError::NotRunning
        ))
    );
}

#[test]
fn should_report_why_the_masternode_list_is_unavailable() {
    let rt = blocking_test_runtime();
    let check = |runtime: &SpvRuntime, reason| {
        assert_eq!(rt.block_on(runtime.check_masternode_list()), Err(reason));
        assert_matches!(rt.block_on(runtime.current_masternode_list()), Err(PlatformWalletError::MasternodeListUnavailable(actual)) if actual == reason);
        assert_matches!(runtime.current_masternode_list_summaries_blocking(), Err(PlatformWalletError::MasternodeListUnavailable(actual)) if actual == reason);
        assert_eq!(runtime.masternode_validity_snapshot_blocking(), None);
        assert_matches!(
            runtime.masternodes_by_voting_key_blocking(&PubkeyHash::from_byte_array([7; 20])),
            Err(PlatformWalletError::MasternodeListUnavailable(actual)) if actual == reason
        );
    };
    check(
        &unstarted_runtime(),
        MasternodeListNotCurrentError::NotRunning,
    );
    let (runtime, _storage) = rt.block_on(offline_runtime());
    rt.block_on(run_offline(&runtime));
    check(&runtime, MasternodeListNotCurrentError::Syncing);
    rt.block_on(runtime.stop()).unwrap();

    let storage = tempfile::tempdir().unwrap();
    let runtime = unstarted_runtime();
    rt.block_on(runtime.start(offline_config(&storage).without_masternodes()))
        .unwrap();
    check(&runtime, MasternodeListNotCurrentError::Disabled);
    rt.block_on(runtime.stop()).unwrap();
}

async fn hold_restored_list(runtime: &SpvRuntime) -> [u8; 32] {
    const RESTORED_HEIGHT: u32 = 1_000;

    let pro_tx_hash = ProTxHash::from_byte_array([7; 32]);
    let entry = MasternodeListEntry {
        version: 1,
        pro_reg_tx_hash: pro_tx_hash,
        confirmed_hash: None,
        service_address: MasternodeNetInfo::Legacy(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::new(10, 0, 0, 7),
            9999,
        ))),
        operator_public_key: BLSPublicKey::from([0u8; 48]),
        key_id_voting: PubkeyHash::from_byte_array([7; 20]),
        is_valid: true,
        mn_type: EntryMasternodeType::Regular,
    };
    let list = MasternodeList::build(
        BTreeMap::from([(pro_tx_hash, Arc::new(entry.into()))]),
        BTreeMap::new(),
        BlockHash::from_byte_array([3; 32]),
        RESTORED_HEIGHT,
    )
    .build();
    let engine = {
        let client = runtime.client.read().await;
        dash_spv::test_utils::masternode_list_engine(client.as_ref().unwrap()).unwrap()
    };
    let mut engine = engine.write().await;
    engine.masternode_lists.insert(RESTORED_HEIGHT, list);
    assert!(engine
        .latest_masternode_list()
        .unwrap()
        .masternodes
        .contains_key(&pro_tx_hash));
    pro_tx_hash.to_byte_array()
}

fn blocking_test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn should_refuse_a_list_restored_from_disk_while_sync_catches_up() {
    let wallet = sync_test_platform_wallet();
    let rt = blocking_test_runtime();
    let (runtime, _storage) = rt.block_on(offline_runtime());
    rt.block_on(run_offline(&runtime));
    rt.block_on(hold_restored_list(&runtime));

    let read = runtime.current_masternode_list_summaries_blocking();
    assert_matches!(
        read,
        Err(PlatformWalletError::MasternodeListUnavailable(
            MasternodeListNotCurrentError::Syncing
        ))
    );
    for kind in [ProviderKeyKind::Operator, ProviderKeyKind::Voting] {
        let candidates = live_provider_key_candidates_blocking(&wallet, &runtime, kind, 3);
        assert_matches!(
            candidates,
            Err(PlatformWalletError::MasternodeListUnavailable(
                MasternodeListNotCurrentError::Syncing
            )),
            "{kind:?}: expected MasternodeListUnavailable, got {candidates:?}"
        );
    }

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn should_report_why_the_masternode_locator_refuses_a_restored_list() {
    let rt = blocking_test_runtime();
    let storage = tempfile::tempdir().unwrap();
    let (manager, _) = rt.block_on(test_platform_wallet_manager());
    let runtime = manager.spv_arc();
    rt.block_on(runtime.start(offline_config(&storage)))
        .unwrap();
    rt.block_on(run_offline(&runtime));
    let listed = rt.block_on(hold_restored_list(&runtime));
    let locator = manager.masternode_locator_blocking();
    let result = rt.block_on(locator.locate(&hex::encode(listed), LocateOptions::default()));
    let Err(error) = result else {
        panic!("expected the locator to refuse a restored list");
    };
    assert_matches!(error, MasternodeLocateError::ListUnavailable(_));
    assert_eq!(
        error
            .source()
            .and_then(|source| source.downcast_ref::<MasternodeListNotCurrentError>()),
        Some(&MasternodeListNotCurrentError::Syncing)
    );
    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn should_not_take_key_references_from_a_list_restored_from_disk() {
    let rt = blocking_test_runtime();
    let storage = tempfile::tempdir().unwrap();
    let (manager, _wallet_id) = rt.block_on(test_platform_wallet_manager());
    let runtime = manager.spv_arc();
    rt.block_on(runtime.start(offline_config(&storage)))
        .unwrap();
    rt.block_on(run_offline(&runtime));
    let listed = rt.block_on(hold_restored_list(&runtime));

    assert_matches!(
        manager.masternode_key_reference_blocking(&listed),
        Err(PlatformWalletError::MasternodeListUnavailable(
            MasternodeListNotCurrentError::Syncing
        ))
    );

    rt.block_on(runtime.stop()).unwrap();
}

/// The validity snapshot, the voting-key lookup and the tracked-masternode
/// reads do not answer from a list restored from disk while sync catches up:
/// the node may have replaced its keys or left the list since. The snapshot
/// and the tracked records report the status as unknown and the lookup
/// fails, so a key a node still uses never comes back as unused.
#[test]
fn should_refuse_the_remaining_blocking_reads_from_a_list_restored_from_disk() {
    let rt = blocking_test_runtime();
    let storage = tempfile::tempdir().unwrap();
    let (manager, _wallet_id) = rt.block_on(test_platform_wallet_manager());
    let runtime = manager.spv_arc();
    rt.block_on(runtime.start(offline_config(&storage)))
        .unwrap();
    rt.block_on(run_offline(&runtime));
    let listed = rt.block_on(hold_restored_list(&runtime));
    let tracked = manager.tracked_masternodes_service();

    assert_eq!(runtime.masternode_validity_snapshot_blocking(), None);
    assert_matches!(
        runtime.masternodes_by_voting_key_blocking(&PubkeyHash::from_byte_array([7; 20])),
        Err(PlatformWalletError::MasternodeListUnavailable(
            MasternodeListNotCurrentError::Syncing
        ))
    );
    let record = tracked.track_blocking(listed, None).unwrap();
    assert_eq!(record.status, MasternodeStatus::Unknown);
    let snapshot = tracked.get(&listed).unwrap().snapshot;
    assert_eq!((snapshot.list, snapshot.ever_listed), (None, false));
    assert_eq!(
        tracked
            .list_blocking()
            .unwrap()
            .iter()
            .map(|record| record.status)
            .collect::<Vec<_>>(),
        vec![MasternodeStatus::Unknown]
    );

    rt.block_on(runtime.stop()).unwrap();
}

#[test]
fn not_connected_classifies_never_sent_on_acceptance_path() {
    let result = classify_spv_send_error(SpvError::Network(NetworkError::NotConnected));
    assert_matches!(result, BroadcastError::Rejected { .. });
}

#[tokio::test(start_paused = true)]
async fn readiness_is_not_reached_while_the_client_is_unstarted() {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));

    assert!(!runtime.wait_until_ready(Duration::from_secs(30)).await);
}

#[tokio::test(start_paused = true)]
async fn an_extreme_readiness_budget_does_not_panic() {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));

    let outcome = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.wait_until_ready(Duration::MAX),
    )
    .await;

    assert!(outcome.is_err());
}

#[tokio::test(start_paused = true)]
async fn readiness_arrives_when_a_started_client_reports_its_first_peer() {
    use dash_spv::network::NetworkEvent;
    use dash_spv::{ClientConfig, EventHandler};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    let storage = std::env::temp_dir().join(format!(
        "platform-wallet-spv-readiness-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&storage).unwrap();
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));
    runtime
        .start(
            ClientConfig::testnet()
                .with_storage_path(&storage)
                .with_restrict_to_configured_peers(true),
        )
        .await
        .unwrap();
    assert!(runtime.is_started());

    assert!(!runtime.wait_until_ready(Duration::from_secs(30)).await);

    runtime
        .peer_tracker
        .on_network_event(&NetworkEvent::PeersUpdated {
            addresses: vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4)),
                19999,
            )],
            best_height: 1_100_000,
        });

    assert!(runtime.wait_until_ready(Duration::from_secs(30)).await);

    runtime.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&storage);
}

fn one_peer_connected() -> dash_spv::network::NetworkEvent {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    dash_spv::network::NetworkEvent::PeersUpdated {
        addresses: vec![SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4)),
            19999,
        )],
        best_height: 1_100_000,
    }
}

async fn parked_readiness_wait(runtime: &Arc<SpvRuntime>) -> tokio::task::JoinHandle<bool> {
    let waiter = {
        let runtime = Arc::clone(runtime);
        tokio::spawn(async move { runtime.wait_until_ready(Duration::from_secs(30)).await })
    };
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert!(!waiter.is_finished());
    waiter
}

#[tokio::test(start_paused = true)]
async fn should_resolve_a_parked_wait_on_the_first_peers_updated_event() {
    use dash_spv::EventHandler;

    let (runtime, _storage) = offline_runtime().await;
    let waiter = parked_readiness_wait(&runtime).await;
    let parked_at = tokio::time::Instant::now();

    runtime.peer_tracker.on_network_event(&one_peer_connected());

    assert!(waiter.await.unwrap());
    assert_eq!(parked_at.elapsed(), Duration::ZERO);
    runtime.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn should_resolve_a_parked_wait_when_the_client_starts() {
    use dash_spv::EventHandler;

    let runtime = Arc::new(unstarted_runtime());
    runtime.peer_tracker.on_network_event(&one_peer_connected());
    let waiter = parked_readiness_wait(&runtime).await;
    let parked_at = tokio::time::Instant::now();

    let storage = tempfile::tempdir().unwrap();
    runtime
        .start(
            ClientConfig::testnet()
                .with_storage_path(storage.path())
                .with_restrict_to_configured_peers(true),
        )
        .await
        .unwrap();

    assert!(waiter.await.unwrap());
    assert_eq!(parked_at.elapsed(), Duration::ZERO);
    runtime.stop().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn should_not_recheck_readiness_while_nothing_changes() {
    use dash_spv::EventHandler;
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let runtime = unstarted_runtime();
    runtime.peer_tracker.on_network_event(&one_peer_connected());

    let polls = AtomicUsize::new(0);
    let mut wait = std::pin::pin!(runtime.wait_until_ready(Duration::from_secs(30)));
    let ready = std::future::poll_fn(|cx| {
        polls.fetch_add(1, Ordering::Relaxed);
        wait.as_mut().poll(cx)
    })
    .await;

    assert!(!ready);
    let polls = polls.into_inner();
    assert!(
        polls <= 2,
        "the wait re-checked {polls} times with no change"
    );
}

#[test]
fn other_acceptance_path_errors_classify_maybe_sent() {
    for error in [
        SpvError::Network(NetworkError::Timeout),
        SpvError::Network(NetworkError::PeerDisconnected),
        SpvError::Config("bad config".to_string()),
    ] {
        let result = classify_spv_send_error(error);
        assert_matches!(result, BroadcastError::MaybeSent { .. });
    }
}

#[test]
fn quorum_hash_reversed_to_internal_order_before_lookup() {
    use dashcore::QuorumHash;

    let display_bytes: [u8; 32] = std::array::from_fn(|i| (i as u8) + 1);
    let mut internal_bytes = display_bytes;
    internal_bytes.reverse();

    let pubkey = [0xABu8; 48];
    let mut quorums: BTreeMap<QuorumHash, [u8; 48]> = BTreeMap::new();
    quorums.insert(QuorumHash::from_byte_array(internal_bytes), pubkey);

    assert_eq!(
        quorums.get(&quorum_lookup_key(display_bytes)),
        Some(&pubkey)
    );

    assert_eq!(
        quorums.get(&QuorumHash::from_byte_array(display_bytes)),
        None
    );
}

/// A tracked refresh while sync catches up from a list restored from disk.
mod tracked_refresh_while_catching_up {
    use super::*;
    use crate::masternode::list::test_support::masternode;
    use crate::masternode::locator::operator_identity_ids;
    use crate::masternode::{
        MasternodeListSummary, MasternodeStatus, RegistrationDetails, TrackedMasternode,
        TrackedMasternodeSnapshot,
    };
    use crate::test_support::{test_platform_wallet_manager_on, RecordingPersister};

    const REFRESHED_AT: u64 = 1_700_000_000;

    /// The node may have changed its keys or left the list since the restored list was
    /// recorded: the refresh keeps its cached entry and `refreshed_at`, and returns the record
    /// with the cached fields and status Unknown.
    #[test]
    fn should_keep_a_tracked_node_s_cached_entry_while_the_list_catches_up() {
        let node = [7; 32];
        let cached = MasternodeListSummary {
            pro_tx_hash: node,
            ..masternode(8)
        };
        let row = TrackedMasternode {
            pro_tx_hash: node,
            label: None,
            added_at: 1,
            snapshot: TrackedMasternodeSnapshot {
                list: Some(cached.clone()),
                ever_listed: true,
                registration: Some(RegistrationDetails {
                    height: 1000,
                    collateral: ([9; 32], 1),
                    owner_key_hash: [1; 20],
                    voting_key_hash: [2; 20],
                    operator_public_key: cached.operator_public_key,
                    payout_script: Vec::new(),
                    service_address: None,
                    is_evonode: false,
                    platform_node_id: None,
                    platform_http_port: None,
                }),
                platform: None,
                refreshed_at: Some(REFRESHED_AT),
            },
        };
        let rt = blocking_test_runtime();
        let mut sdk = mock_testnet();
        // Platform knows neither identity. The operator identities of the restored entry's key
        // are answered too, so only the list step decides the outcome.
        let operator_ids: BTreeSet<Identifier> = [cached.operator_public_key, [0; 48]]
            .iter()
            .flat_map(|key| operator_identity_ids(&node, key))
            .collect();
        rt.block_on(async {
            sdk.mock()
                .expect_fetch::<Identity, Identifier>(Identifier::from(node), None)
                .await
                .unwrap();
            for id in operator_ids {
                sdk.mock()
                    .expect_fetch::<Identity, Identifier>(id, None)
                    .await
                    .unwrap();
            }
        });
        let (manager, _wallet_id) = rt.block_on(test_platform_wallet_manager_on(
            sdk,
            Arc::new(RecordingPersister::new().tracking(vec![row])),
        ));
        rt.block_on(manager.load_tracked_masternodes_from_persistence());
        let runtime = manager.spv_arc();
        let storage = tempfile::tempdir().unwrap();
        rt.block_on(runtime.start(offline_config(&storage)))
            .unwrap();
        rt.block_on(run_offline(&runtime));
        assert_eq!(rt.block_on(hold_restored_list(&runtime)), node);
        let tracked = manager.tracked_masternodes_service();

        let record = rt.block_on(tracked.refresh(&node)).unwrap();

        assert_eq!(record.status, MasternodeStatus::Unknown);
        assert_eq!(record.service_address.as_deref(), Some("10.0.0.8:9999"));
        let snapshot = tracked.get(&node).unwrap().snapshot;
        assert_eq!(
            (snapshot.list, snapshot.ever_listed, snapshot.refreshed_at),
            (Some(cached), true, Some(REFRESHED_AT))
        );

        rt.block_on(runtime.stop()).unwrap();
    }
}
