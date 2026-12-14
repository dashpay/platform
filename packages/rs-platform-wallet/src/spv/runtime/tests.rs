use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dash_spv::error::{NetworkError, SpvError};
use dashcore::bls_sig_utils::BLSPublicKey;
use dashcore::sml::masternode_list::MasternodeList;
use dashcore::sml::masternode_list_entry::{
    EntryMasternodeType, MasternodeListEntry, MasternodeNetInfo,
};
use dashcore::{BlockHash, Network, ProTxHash, PubkeyHash};
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use super::{
    classify_spv_send_error, is_synced_to_tip, quorum_lookup_key, SpvRuntime,
    MASTERNODE_LIST_TIP_LAG,
};
use crate::broadcaster::BroadcastError;
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler, PlatformEventManager};
use crate::masternode::live_provider_key_candidates_blocking;
use crate::test_support::{sync_test_platform_wallet, test_platform_wallet_manager};
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::provider_key_at_index::ProviderKeyKind;
use dash_spv::{BlockHeadersProgress, ClientConfig, MasternodesProgress, SyncProgress, SyncState};

fn unstarted_runtime() -> SpvRuntime {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])))
}

/// Poll until `ready` holds, failing the test instead of hanging it.
async fn wait_until(what: &str, ready: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// An outstanding startup must remain owned until stop joins it.
#[tokio::test]
async fn should_refuse_a_start_while_a_parked_run_loop_is_live() {
    let runtime = unstarted_runtime();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let parked = tokio::spawn(async move {
        let _ = release_rx.await;
    });
    *runtime.task.lock().expect("spv task mutex poisoned") = Some(parked);

    let result = runtime.start(ClientConfig::testnet()).await;

    assert!(
        is_retryable(&result),
        "a start over a live parked run loop must ask for a stop, got {result:?}"
    );
    assert!(!runtime.is_started(), "no client may be started");
    assert!(
        runtime
            .task
            .lock()
            .expect("spv task mutex poisoned")
            .is_some(),
        "the live run loop must stay parked for a later stop to join"
    );
    let _ = release_tx.send(());
}

/// Startup remains owned by teardown while its original slot is empty.
#[tokio::test]
async fn should_refuse_a_start_while_a_stop_is_joining_the_run_loop() {
    let runtime = Arc::new(unstarted_runtime());
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let run_loop = tokio::spawn(async move {
        let _ = release_rx.await;
    });
    *runtime.task.lock().expect("spv task mutex poisoned") = Some(run_loop);

    let stopping = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    // The stop takes the handle out of `task` before it joins it.
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime
            .task
            .lock()
            .expect("spv task mutex poisoned")
            .is_some()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the stop should take the run-loop handle promptly");

    let result = runtime.start(ClientConfig::testnet()).await;

    assert!(
        matches!(result, Err(PlatformWalletError::SpvError(_))),
        "a start during a stop must fail, got {result:?}"
    );
    assert!(!runtime.is_started(), "no client may be started");

    release_tx
        .send(())
        .expect("the run loop is still waiting to be released");
    stopping
        .await
        .expect("the stop task completes")
        .expect("the released run loop exits cleanly");
    assert!(
        runtime.ensure_no_live_run_loop().is_ok(),
        "a finished stop must not block the next start"
    );
}

/// A second stop issued while the first is still joining the run loop
/// must not report success before that loop has exited.
#[tokio::test]
async fn should_not_finish_a_second_stop_while_the_first_is_joining() {
    let runtime = Arc::new(unstarted_runtime());
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let run_loop = tokio::spawn(async move {
        let _ = release_rx.await;
    });
    *runtime.task.lock().expect("spv task mutex poisoned") = Some(run_loop);

    let first = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime
            .task
            .lock()
            .expect("spv task mutex poisoned")
            .is_some()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the first stop should take the run-loop handle promptly");

    let second = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    assert!(
        !second.is_finished(),
        "a second stop must wait while the first is still joining the run loop"
    );

    release_tx
        .send(())
        .expect("the run loop is still waiting to be released");
    first
        .await
        .expect("the first stop task completes")
        .expect("the released run loop exits cleanly");
    second
        .await
        .expect("the second stop task completes")
        .expect("the second stop finds nothing left to stop");
}

/// Completion alone cannot prove success: stop must check the join result.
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
    .expect("an empty task should finish promptly");
    *runtime.task.lock().expect("spv task mutex poisoned") = Some(exited);

    assert!(runtime.ensure_no_live_run_loop().is_err());
    runtime.stop().await.unwrap();
    assert!(runtime.ensure_no_live_run_loop().is_ok());
    assert!(
        runtime
            .task
            .lock()
            .expect("spv task mutex poisoned")
            .is_none(),
        "an exited run loop must be dropped"
    );
}

#[tokio::test]
async fn should_retain_client_after_successful_startup() {
    let (runtime, _storage) = offline_runtime().await;
    runtime.finish_startup(Ok(())).await.unwrap();
    *runtime.task.lock().unwrap() = Some(tokio::spawn(async {}));
    assert!(matches!(
        runtime.start(ClientConfig::testnet()).await,
        Err(PlatformWalletError::SpvAlreadyRunning)
    ));
    let retained = runtime.is_started();
    let progress = runtime.sync_progress().await;
    let broadcast = runtime
        .broadcast_transaction_and_wait(&dummy_tx(), None)
        .await;
    assert!(
        matches!(broadcast, Err(BroadcastError::Rejected { reason }) if reason.contains("no connected peers")),
        "broadcast must reach the retained client"
    );
    runtime.stop().await.unwrap();
    assert!(
        retained,
        "successful startup must retain access to the background client"
    );
    assert!(
        progress.is_some(),
        "queries must remain available after startup"
    );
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
    assert!(
        blocked,
        "cancelling stop must not permit a restart over live work"
    );
    assert!(
        retry.is_err(),
        "retry must wait for the original work to finish"
    );
}

/// Teardown is still tracked: the host should stop again.
fn is_retryable(result: &Result<(), PlatformWalletError>) -> bool {
    matches!(result, Err(PlatformWalletError::ShutdownIncomplete(_)))
}

/// Startup or teardown panicked: only a process restart recovers.
fn needs_restart(result: &Result<(), PlatformWalletError>) -> bool {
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

/// Wait out two periods of upstream's five-second storage writer and
/// check that nothing re-created the removed directory.
async fn assert_no_storage_writer_survives(storage: &tempfile::TempDir) {
    std::fs::remove_dir_all(storage.path()).unwrap();
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert!(
        !storage.path().exists(),
        "a storage writer outlived its client"
    );
}

/// A storage writer that outlives its client keeps writing into a
/// directory that was cleared or handed to the next client. Neither a
/// client that never ran nor the client that clears the storage may leave
/// one behind.
#[tokio::test(start_paused = true)]
async fn should_leave_no_storage_writer_after_clearing_a_client_that_never_ran() {
    let (runtime, storage) = offline_runtime().await;
    runtime.clear_storage().await.unwrap();
    assert_no_storage_writer_survives(&storage).await;
}

/// The hash Platform names the [`hold_quorum`] quorum by: dash-spv's
/// quorum hash in the reverse byte order.
const QUORUM_FIXTURE_PLATFORM_HASH: [u8; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31,
];

/// Height of the masternode list holding the fixture quorum.
const QUORUM_FIXTURE_HEIGHT: u32 = 1_000;

/// Make the offline runtime's engine hold, at [`QUORUM_FIXTURE_HEIGHT`], one
/// LLMQ type 6 quorum with key `[9; 48]` and the given dash-spv status.
async fn hold_quorum(
    runtime: &SpvRuntime,
    status: dashcore::sml::llmq_entry_verification::LLMQEntryVerificationStatus,
) {
    use std::collections::BTreeMap;

    use dashcore::bls_sig_utils::{BLSPublicKey, BLSSignature};
    use dashcore::hash_types::QuorumVVecHash;
    use dashcore::sml::llmq_type::LLMQType;
    use dashcore::sml::masternode_list::MasternodeList;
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

/// The status-carrying lookup returns the key with dash-spv's status for
/// the quorum, whatever the status. It does not return a quorum dash-spv
/// found `Invalid`.
#[tokio::test]
async fn should_return_the_quorum_status_with_its_key() {
    use dashcore::sml::llmq_entry_verification::{
        LLMQEntryVerificationSkipStatus, LLMQEntryVerificationStatus,
    };
    use dashcore::sml::quorum_validation_error::QuorumValidationError;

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

/// The key-only lookup feeds Platform proof verification, so it returns
/// only a key dash-spv verified. A quorum dash-spv holds unverified fails
/// with `QuorumNotVerified` naming the quorum and its status, which a
/// caller tells apart from a quorum dash-spv does not hold or found
/// `Invalid`.
#[tokio::test]
async fn should_reject_an_unverified_quorum_key_for_proof_verification() {
    use dashcore::sml::llmq_entry_verification::{
        LLMQEntryVerificationSkipStatus, LLMQEntryVerificationStatus,
    };
    use dashcore::sml::quorum_validation_error::QuorumValidationError;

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
    assert!(
        matches!(missing, Err(PlatformWalletError::SpvError(_))),
        "a quorum dash-spv does not hold is not found, got {missing:?}"
    );

    hold_quorum(
        &runtime,
        LLMQEntryVerificationStatus::Invalid(QuorumValidationError::InvalidQuorumPublicKey),
    )
    .await;
    let invalid = runtime
        .get_quorum_public_key(6, QUORUM_FIXTURE_PLATFORM_HASH, QUORUM_FIXTURE_HEIGHT)
        .await;
    assert!(
        matches!(invalid, Err(PlatformWalletError::SpvError(_))),
        "an Invalid quorum is not found, got {invalid:?}"
    );
}

/// A caller-supplied type that names no LLMQ type must fail instead of
/// aliasing another quorum family: 262 would otherwise wrap onto the held
/// type 6 quorum and hand back its key, and 7 or 255 would search the
/// quorums dash-spv files under an unknown type.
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
        assert!(
            matches!(with_status, Err(PlatformWalletError::InvalidParameter(_))),
            "quorum type {quorum_type} must be rejected, got {with_status:?}"
        );

        let verified = runtime
            .get_quorum_public_key(
                quorum_type,
                QUORUM_FIXTURE_PLATFORM_HASH,
                QUORUM_FIXTURE_HEIGHT,
            )
            .await;
        assert!(
            matches!(verified, Err(PlatformWalletError::InvalidParameter(_))),
            "quorum type {quorum_type} must be rejected, got {verified:?}"
        );
    }
}

/// Progress with headers and masternode lists both `Synced`, the headers
/// at `tip` and the newest masternode list at `list_height`.
fn synced_progress(tip: u32, list_height: u32) -> SyncProgress {
    let mut headers = BlockHeadersProgress::default();
    headers.set_state(SyncState::Synced);
    headers.update_tip_height(tip);
    let mut masternodes = MasternodesProgress::default();
    masternodes.set_state(SyncState::Synced);
    masternodes.update_block_header_tip_height(tip);
    masternodes.update_current_height(list_height);
    let mut progress = SyncProgress::default();
    progress.update_headers(headers);
    progress.update_masternodes(masternodes);
    progress
}

/// dash-spv keeps masternode sync `Synced` when later list updates fail,
/// for example a restored list whose every QRInfo attempt timed out. Such
/// a list misses every quorum mined since, and a miss on a ready source
/// is blamed on the node, so a list that stopped following the header tip
/// must not count as ready: lookups then fail as unavailable instead of
/// banning honest nodes.
#[test]
fn should_not_be_ready_while_the_masternode_list_trails_the_header_tip() {
    let tip = 1_100_000;
    assert!(is_synced_to_tip(&synced_progress(tip, tip)));
    assert!(
        is_synced_to_tip(&synced_progress(tip, tip - MASTERNODE_LIST_TIP_LAG)),
        "a tip diff in flight must not drop readiness"
    );
    assert!(
        !is_synced_to_tip(&synced_progress(tip, tip - MASTERNODE_LIST_TIP_LAG - 1)),
        "a list behind the header tip must not be ready"
    );
    assert!(!is_synced_to_tip(&synced_progress(tip, 0)));
}

/// Drive the production startup path and wait for upstream `run` to return.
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

/// `start_and_spawn` keeps construction and run-loop publication under
/// the shutdown lock: a stop issued between them waits for the published
/// run loop, tears it down with the client, and leaves nothing unjoined
/// for the next start — the failure mode this guards against is that
/// next start reporting `ShutdownIncomplete` for a run loop the stop
/// never saw.
///
/// The racing stop is established, not timed: `publish` polls the stop
/// future once while it holds the lock and asserts it is pending there
/// (the stop's first poll is its `shutdown` acquisition), then the same
/// future is driven to completion after publication.
#[tokio::test]
async fn should_publish_the_run_loop_before_a_concurrent_stop_can_run() {
    type StopFuture = std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), PlatformWalletError>> + Send>,
    >;

    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<StopFuture>();
    let stopper = Arc::clone(&runtime);

    let published = runtime
        .start_and_spawn(offline_config(&storage), move || {
            // The racing stop: the client exists, the run loop does not yet.
            let mut racing: StopFuture = Box::pin(async move { stopper.stop().await });
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(
                racing.as_mut().poll(&mut cx).is_pending(),
                "the stop must wait for the shutdown lock the start holds"
            );
            stop_tx.send(racing).expect("test receives the stop");
            true
        })
        .await
        .expect("start");
    assert!(published, "the owner was still there");

    let racing = stop_rx.try_recv().expect("the publish callback ran");
    racing
        .await
        .expect("the racing stop completes once the published run loop is torn down");
    assert!(!runtime.is_started());

    runtime
        .start(offline_config(&storage))
        .await
        .expect("the stop joined the published run loop, so nothing is left unjoined");
    runtime.stop().await.unwrap();
}

/// The manager publishes its SPV quorum source for its SDK's network,
/// and that source reads this runtime's client. A client started for
/// another network would sync that chain, and its Platform quorums would
/// vouch for the SDK's proofs. Both starts refuse such a config before
/// they open the store or build a client.
#[tokio::test]
async fn should_refuse_to_start_a_client_for_another_network_than_its_wallets() {
    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    let mainnet = ClientConfig::mainnet()
        .with_storage_path(storage.path())
        .with_restrict_to_configured_peers(true);

    let refused = runtime.start(mainnet.clone()).await;
    assert!(
        matches!(refused, Err(PlatformWalletError::InvalidParameter(_))),
        "{refused:?}"
    );
    let refused = runtime
        .start_and_spawn(mainnet, || {
            panic!("publish must not run for a client that was never built")
        })
        .await;
    assert!(
        matches!(refused, Err(PlatformWalletError::InvalidParameter(_))),
        "{refused:?}"
    );

    assert!(!runtime.is_started());
    assert_eq!(
        std::fs::read_dir(storage.path()).unwrap().count(),
        0,
        "the store must not be opened for another network's client"
    );
}

/// A client limited to configured peers that all have port 0 could never
/// find a peer. Both starts refuse it before they open the store. A list
/// with one peer that can be dialed is not refused on those grounds.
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
    assert!(
        matches!(&refused, Err(PlatformWalletError::InvalidParameter(m)) if m.contains("port 0")),
        "{refused:?}"
    );
    let refused = runtime
        .start_and_spawn(config.clone(), || {
            panic!("publish must not run for a client that was never built")
        })
        .await;
    assert!(
        matches!(&refused, Err(PlatformWalletError::InvalidParameter(m)) if m.contains("port 0")),
        "{refused:?}"
    );
    assert!(!runtime.is_started());
    assert_eq!(std::fs::read_dir(storage.path()).unwrap().count(), 0);

    // Not restricted, the same list is the client's to deal with.
    config.restrict_to_configured_peers = false;
    assert!(runtime.ensure_startable(&config).await.is_ok());
    // Restricted with one peer that can be dialed is fine too.
    config.restrict_to_configured_peers = true;
    config.peers.push("192.0.2.2:19999".parse().unwrap());
    assert!(runtime.ensure_startable(&config).await.is_ok());
}

/// The network check comes after the running-client check: a start on a
/// running client is refused as already running without waiting for the
/// wallet manager, which that client's sync may be writing to.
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
    assert!(
        matches!(refused, Ok(Err(PlatformWalletError::SpvAlreadyRunning))),
        "{refused:?}"
    );
    runtime.stop().await.expect("stop the offline client");
}

/// `start_and_spawn` whose owner is already gone when it takes the lock
/// (its teardown's stop ran ahead of the start) opens no store at all:
/// nothing is created in the data directory, `publish` never runs.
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
        .expect("bailing out is not an error");

    assert!(!published);
    assert!(!runtime.is_started());
    assert_eq!(
        std::fs::read_dir(storage.path()).unwrap().count(),
        0,
        "the store must not be opened for an owner that is gone"
    );
}

/// `start_and_spawn` with an owner that went away during the start stops
/// the client it just built instead of publishing it.
#[tokio::test]
async fn should_stop_the_built_client_when_its_owner_is_gone_at_publication() {
    let storage = tempfile::tempdir().unwrap();
    let runtime = Arc::new(unstarted_runtime());
    assert!(!runtime.owner_released());

    let owner = Arc::clone(&runtime);
    let published = runtime
        .start_and_spawn(offline_config(&storage), move || {
            // The owner's teardown beginning while the start held the lock.
            owner.release_owner();
            !owner.owner_released()
        })
        .await
        .expect("the start itself succeeds");

    assert!(!published);
    assert!(!runtime.is_started(), "the unowned client must be stopped");
    runtime
        .start(offline_config(&storage))
        .await
        .expect("the orphan stop left nothing unjoined");
    runtime.stop().await.unwrap();
}

/// The production startup path: `spawn_run_loop` drives upstream `run`,
/// the client stays available for queries, and stop tears down a client
/// whose sync loop is live.
#[tokio::test]
async fn should_run_the_real_startup_and_stop_a_running_client() {
    let (runtime, storage) = offline_runtime().await;
    assert!(
        !runtime.is_running(),
        "a client that never ran is not running"
    );

    run_offline(&runtime).await;
    assert!(runtime.is_started(), "startup must retain the client");
    assert!(runtime.is_running());
    assert!(
        runtime.sync_progress().await.is_some(),
        "queries must reach the retained client"
    );

    runtime.stop().await.unwrap();
    assert!(!runtime.is_started());
    assert!(!runtime.is_running());
    runtime
        .start(offline_config(&storage))
        .await
        .expect("restart after stopping a running client");
    runtime.stop().await.unwrap();
}

/// Upstream stops itself when its sync loop fails and reports that only
/// through `on_error`, so the retained client must stop counting as
/// running.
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

    // Dropping the empty fixture's wallet closes its event channel. The
    // real upstream monitor reports the failure and stops the sync loop.
    *runtime.wallet_manager.write().await = WalletManager::new(Network::Testnet);
    let (error, running_in_callback) = tokio::time::timeout(Duration::from_secs(5), error)
        .await
        .expect("upstream must report the background failure")
        .expect("the error observer must remain registered");
    assert!(
        !running_in_callback,
        "a callback querying the running state must get the stopped answer"
    );
    assert!(
        error.contains("WalletEvent monitor channel closed unexpectedly"),
        "expected a wallet event monitor failure, got {error}"
    );

    assert!(runtime.is_started(), "the client stays owned until stop");
    // Upstream cleans up after the failure in a task of its own.
    for _ in 0..1000 {
        assert!(
            !runtime.is_running(),
            "a failed sync must not report running while upstream cleans up"
        );
        tokio::task::yield_now().await;
    }
    runtime.stop().await.unwrap();
    assert!(!runtime.is_started());
    assert!(!runtime.is_running());
    runtime
        .start(offline_config(&storage))
        .await
        .expect("restart after releasing the stopped client");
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
    assert!(
        is_retryable(&runtime.clear_storage().await),
        "storage must not be cleared under a pending upstream stop"
    );
    assert!(
        is_retryable(&runtime.stop().await),
        "retry must not report clean while upstream stop is pending"
    );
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
        .expect("restart after confirmed teardown");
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
    release
        .send(())
        .expect("cancelled caller must leave upstream stop owned");
    runtime.stop().await.unwrap();
}

/// Clearing stops the client, so the runtime must not keep reporting it
/// as started or holding its startup task.
#[tokio::test]
async fn should_leave_spv_stopped_and_restartable_after_clearing_a_running_client() {
    let (runtime, storage) = offline_runtime().await;
    runtime.finish_startup(Ok(())).await.unwrap();
    *runtime.task.lock().unwrap() = Some(tokio::spawn(async {}));

    runtime.clear_storage().await.unwrap();

    assert!(
        !runtime.is_started(),
        "a cleared client is stopped and must not be reported as started"
    );
    runtime
        .start(
            ClientConfig::testnet()
                .with_storage_path(storage.path())
                .with_restrict_to_configured_peers(true),
        )
        .await
        .expect("restart after clearing a running client");
    runtime.stop().await.unwrap();
}

/// Clearing a running client must drop the chain it persisted. A client
/// finding stored headers resumes from their tip, so only a cleared
/// storage lets the restart below anchor at genesis instead of at the
/// checkpoint the first run stored.
#[tokio::test]
async fn should_drop_the_persisted_chain_when_clearing_a_running_client() {
    use crate::wallet::asset_lock::sync::locate::HeaderLookup;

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
    assert_eq!(
        runtime.header_hash_at(0).await,
        HeaderLookup::Absent,
        "a chain anchored at a checkpoint holds nothing below it"
    );
    runtime.stop().await.unwrap();

    runtime.start(starting_at(0)).await.unwrap();
    assert_eq!(
        runtime.tip_block_time().await,
        checkpoint_time,
        "a restart must resume from the persisted checkpoint"
    );
    run_offline(&runtime).await;
    assert!(runtime.is_running());
    runtime.clear_storage().await.unwrap();
    assert!(!runtime.is_started());
    assert!(!runtime.is_running());

    runtime.start(starting_at(0)).await.unwrap();
    assert_eq!(
        runtime.tip_block_time().await,
        Some(genesis.time),
        "after clearing, a restart must anchor at genesis"
    );
    assert_eq!(
        runtime.header_hash_at(0).await,
        HeaderLookup::Found(genesis.block_hash())
    );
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
            .is_err(),
        "a retried clear must wait for the teardown it left running"
    );
    release
        .send(())
        .expect("cancelled caller must leave upstream stop owned");
    runtime.clear_storage().await.unwrap();
    runtime
        .start(
            ClientConfig::testnet()
                .with_storage_path(storage.path())
                .with_restrict_to_configured_peers(true),
        )
        .await
        .expect("restart after the retried clear joins teardown");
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
    assert!(
        runtime.is_running(),
        "a client whose startup is in progress counts as running"
    );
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
    assert!(
        runtime.task.lock().unwrap().is_none(),
        "cannot spawn during teardown"
    );
    release.send(()).unwrap();
    stopping.await.unwrap().unwrap();
}

/// Failed-startup cleanup runs inside the startup task, whose finished
/// handle stays owned until stop joins it.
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

    assert!(!runtime.is_started(), "failed startup must drop its client");
    assert!(
        is_retryable(&runtime.start(config()).await),
        "an unjoined startup must block restart until a stop joins it"
    );
    runtime.stop().await.unwrap();
    runtime
        .start(config())
        .await
        .expect("restart after stop joins the failed startup");
    runtime.stop().await.unwrap();
}

#[tokio::test]
async fn should_never_report_clean_after_a_startup_task_panics() {
    let runtime = Arc::new(unstarted_runtime());
    *runtime.task.lock().unwrap() = Some(tokio::spawn(async { panic!("mock startup panic") }));
    assert!(needs_restart(&runtime.stop().await));
    assert!(
        needs_restart(&runtime.stop().await),
        "a join failure cannot be forgotten by a retry"
    );
    assert!(needs_restart(&runtime.start(ClientConfig::testnet()).await));
    assert!(needs_restart(&runtime.clear_storage().await));
    runtime.spawn_run_loop();
    assert!(
        runtime.task.lock().unwrap().is_none(),
        "no run loop may be spawned over a panicked startup"
    );
}

#[tokio::test]
async fn should_preserve_ownership_when_cancelled_while_waiting_for_client_access() {
    let (runtime, _storage) = offline_runtime().await;
    let guard = runtime.client.read().await;
    let stopping = {
        let runtime = Arc::clone(&runtime);
        tokio::spawn(async move { runtime.stop().await })
    };
    // Stop takes `shutdown` and then parks on the client write lock.
    wait_until("stop to take the shutdown lock", || {
        runtime.shutdown.try_lock().is_err()
    })
    .await;
    stopping.abort();
    let _ = stopping.await;
    assert!(
        guard.is_some(),
        "a cancelled lock wait must not take the client"
    );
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

/// A panic under the `task` mutex must not make every later lifecycle
/// call panic too: teardown has to stay reachable.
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

/// A minimal valid transaction — the unstarted-client arm never
/// inspects it.
fn dummy_tx() -> dashcore::Transaction {
    dashcore::Transaction {
        version: 2,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    }
}

/// An unstarted client fails the acceptance-check path before any bytes
/// leave the process, so it must classify `Rejected` ("never sent") per
/// the `SpvChannel` error contract — this is what lets a
/// DAPI-unreachable + SPV-down send release its UTXO reservation.
#[tokio::test]
async fn broadcast_and_wait_on_unstarted_client_is_never_sent() {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));

    let result = runtime
        .broadcast_transaction_and_wait(&dummy_tx(), None)
        .await;
    assert!(
        matches!(result, Err(BroadcastError::Rejected { .. })),
        "unstarted client must classify never-sent on the acceptance path, got {result:?}"
    );
}

/// A runtime that does not follow the chain hands out nothing through
/// the gated read, whatever the read itself would return. An unstarted
/// client is the simplest such runtime.
#[tokio::test]
async fn should_drop_a_gated_read_while_the_runtime_does_not_follow_the_chain() {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));

    let read = runtime
        .while_following_the_chain(async { Some("a list restored from disk") })
        .await;

    assert_eq!(read, None);
    assert_eq!(runtime.current_masternode_list_summaries().await, None);
}

/// The public list read is gated like the crate-private ones: a runtime
/// that does not follow the chain has no current list to hand out.
#[tokio::test]
async fn should_have_no_current_masternode_list_while_not_following_the_chain() {
    let read = unstarted_runtime().current_masternode_list().await;

    assert!(
        matches!(read, Err(PlatformWalletError::MasternodeListUnavailable)),
        "expected MasternodeListUnavailable, got {read:?}"
    );
}

/// The blocking twin is gated like the async read it drives.
#[test]
fn should_have_no_current_masternode_list_through_the_blocking_read_while_not_running() {
    let read = unstarted_runtime().current_masternode_list_summaries_blocking();

    assert!(
        matches!(read, Err(PlatformWalletError::MasternodeListUnavailable)),
        "expected MasternodeListUnavailable, got {read:?}"
    );
}

/// Make the offline runtime's engine hold a one-masternode list, as a
/// client that restored its list from disk does before sync catches up.
/// Returns that masternode's proTxHash as the summaries carry it.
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
    engine
        .write()
        .await
        .masternode_lists
        .insert(RESTORED_HEIGHT, list);

    let summaries = runtime.masternode_list_summaries().await.unwrap();
    assert_eq!(summaries.len(), 1, "the plain read sees the restored list");
    summaries[0].pro_tx_hash
}

fn blocking_test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A list the engine already holds (as one restored from disk) while
/// sync catches up is refused by the gated blocking read and by the
/// provider key candidates, although the plain reads hand it out:
/// otherwise a key a node still uses comes back as unused.
#[test]
fn should_refuse_a_list_restored_from_disk_while_sync_catches_up() {
    let wallet = sync_test_platform_wallet();
    let rt = blocking_test_runtime();
    let (runtime, _storage) = rt.block_on(offline_runtime());
    rt.block_on(run_offline(&runtime));
    rt.block_on(hold_restored_list(&runtime));

    assert_eq!(
        runtime
            .masternode_list_summaries_blocking()
            .map(|summaries| summaries.len()),
        Some(1),
        "the plain blocking read sees the restored list"
    );

    let read = runtime.current_masternode_list_summaries_blocking();
    assert!(
        matches!(read, Err(PlatformWalletError::MasternodeListUnavailable)),
        "expected MasternodeListUnavailable, got {read:?}"
    );
    for kind in [ProviderKeyKind::Operator, ProviderKeyKind::Voting] {
        let candidates = live_provider_key_candidates_blocking(&wallet, &runtime, kind, 3);
        assert!(
            matches!(
                candidates,
                Err(PlatformWalletError::MasternodeListUnavailable)
            ),
            "{kind:?}: expected MasternodeListUnavailable, got {candidates:?}"
        );
    }

    rt.block_on(runtime.stop()).unwrap();
}

/// Key verification must not take a node's keys from a list restored
/// from disk while sync catches up: the node may have replaced them
/// since. A node only that list knows is reported as "list unavailable",
/// not as absent, so the host retries.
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

    assert!(matches!(
        manager.masternode_key_reference_blocking(&listed),
        Err(PlatformWalletError::MasternodeListUnavailable)
    ));

    rt.block_on(runtime.stop()).unwrap();
}

/// dash-spv raises `NotConnected` from its zero-peer check before the
/// transaction enters the send pipeline, so it is the one error the
/// acceptance path may classify as never-sent. If dash-spv ever starts
/// raising `NotConnected` after a partial send, this pin must be
/// revisited — releasing on a post-send failure reopens the
/// double-spend-on-retry window.
#[test]
fn not_connected_classifies_never_sent_on_acceptance_path() {
    let result = classify_spv_send_error(SpvError::Network(NetworkError::NotConnected));
    assert!(
        matches!(result, BroadcastError::Rejected { .. }),
        "NotConnected must classify never-sent on the acceptance path, got {result:?}"
    );
}

/// The readiness predicate must fail closed on an unstarted client:
/// the acceptance path rejects that state before any send, so reporting
/// it ready hands the caller straight back into the never-sent verdict
/// the gate exists to avoid.
#[tokio::test(start_paused = true)]
async fn readiness_is_not_reached_while_the_client_is_unstarted() {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));

    assert!(
        !runtime.wait_until_ready(Duration::from_secs(30)).await,
        "an unstarted client must never report broadcast-ready"
    );
}

/// An `extern "C"` caller supplies the readiness budget as an
/// unrestricted `u64` of seconds. Building the deadline with
/// `Instant::now() + timeout` panics once that instant is not
/// representable, and a panic inside an FFI frame aborts the host
/// process instead of returning a result code — so the wait has to
/// survive an extreme budget rather than take the host down with it.
#[tokio::test(start_paused = true)]
async fn an_extreme_readiness_budget_does_not_panic() {
    let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let runtime = SpvRuntime::new(wallet_manager, Arc::new(PlatformEventManager::new(vec![])));

    // Never resolves (the client is unstarted), so cut it short: the
    // assertion here is that constructing the wait survives, not that
    // it finishes.
    let outcome = tokio::time::timeout(
        Duration::from_secs(1),
        runtime.wait_until_ready(Duration::MAX),
    )
    .await;

    assert!(outcome.is_err(), "an extreme budget must park, not resolve");
}

/// A started client with no peers is the OTHER pre-send rejection, and
/// readiness has to observe both halves and then actually resolve.
///
/// The launch race this gate exists for ends the moment dash-spv reports
/// its first connection, so the predicate must go from false to true on
/// that event alone — with no restart, and without the caller polling
/// anything itself. A predicate that only ever reported false would keep
/// every recovery test green (they all assert around an expired wait)
/// while turning the gate into a fixed 15s delay before the same
/// never-sent broadcast, which is strictly worse than not waiting.
///
/// This starts a real client — offline, restricted to a configured peer
/// list that is empty, so it opens its storage and connects to nothing —
/// because "started" is exactly the half a double cannot stand in for.
#[tokio::test(start_paused = true)]
async fn readiness_arrives_when_a_started_client_reports_its_first_peer() {
    use dash_spv::network::NetworkEvent;
    use dash_spv::{ClientConfig, EventHandler};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    // dash-spv locks the storage directory it opens, so the client gets
    // one of its own and the stop below releases it.
    let storage = std::env::temp_dir().join(format!(
        "platform-wallet-spv-readiness-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&storage).expect("private storage dir");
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
        .expect("an offline client with no configured peers still starts");
    assert!(runtime.is_started(), "the client must be started");

    assert!(
        !runtime.wait_until_ready(Duration::from_secs(30)).await,
        "a started client with no connected peers must not report ready — \
             dash-spv's zero-peer check rejects the send before it dispatches, \
             exactly like an unstarted client"
    );

    // The event dash-spv pushes to its handlers on the first connection.
    runtime
        .peer_tracker
        .on_network_event(&NetworkEvent::PeersUpdated {
            addresses: vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(1, 2, 3, 4)),
                19999,
            )],
            best_height: 1_100_000,
        });

    assert!(
        runtime.wait_until_ready(Duration::from_secs(30)).await,
        "a started client that has just reported its first peer must \
             report ready — this transition is the whole point of the wait"
    );

    runtime
        .stop()
        .await
        .expect("clean stop releases the data dir");
    let _ = std::fs::remove_dir_all(&storage);
}

/// The `PeersUpdated` event dash-spv pushes after a connection change.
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

/// Spawn a readiness wait and prove it parked: it is still pending
/// after the runtime has had every chance to run it.
async fn parked_readiness_wait(runtime: &Arc<SpvRuntime>) -> tokio::task::JoinHandle<bool> {
    let waiter = {
        let runtime = Arc::clone(runtime);
        tokio::spawn(async move { runtime.wait_until_ready(Duration::from_secs(30)).await })
    };
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert!(!waiter.is_finished(), "the wait must park while not ready");
    waiter
}

/// Readiness is pushed, not polled: the first `PeersUpdated` of a
/// started client resolves a parked wait without any virtual time
/// passing. A sleep-poll would only notice on its next tick.
#[tokio::test(start_paused = true)]
async fn should_resolve_a_parked_wait_on_the_first_peers_updated_event() {
    use dash_spv::EventHandler;

    let (runtime, _storage) = offline_runtime().await;
    let waiter = parked_readiness_wait(&runtime).await;
    let parked_at = tokio::time::Instant::now();

    runtime.peer_tracker.on_network_event(&one_peer_connected());

    assert!(
        waiter.await.unwrap(),
        "the first peer makes the client ready"
    );
    assert_eq!(
        parked_at.elapsed(),
        Duration::ZERO,
        "the event itself must wake the wait, not a later poll tick"
    );
    runtime.stop().await.unwrap();
}

/// The client-start transition is the other half of readiness, so it
/// must wake a parked wait on its own too — here with the peer snapshot
/// already populated, so `start` is the transition that completes it.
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

    assert!(
        waiter.await.unwrap(),
        "a started client with a peer is ready"
    );
    assert_eq!(
        parked_at.elapsed(),
        Duration::ZERO,
        "the start itself must wake the wait, not a later poll tick"
    );
    runtime.stop().await.unwrap();
}

/// `stop` takes the client before it clears the peer snapshot, so
/// "peers but no client" is a real, possibly long-lived state while
/// teardown runs. A wait in it must sleep until something changes —
/// not re-check on a timer for its whole budget.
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

    assert!(!ready, "peers without a client are not ready");
    let polls = polls.into_inner();
    // One poll to park, one when the budget expires. A 250 ms poll
    // would take 120 over the 30 s budget.
    assert!(
        polls <= 2,
        "the wait re-checked {polls} times with no change"
    );
}

/// Every other error on the acceptance path may follow a partial send
/// and must stay `MaybeSent`.
#[test]
fn other_acceptance_path_errors_classify_maybe_sent() {
    for error in [
        SpvError::Network(NetworkError::Timeout),
        SpvError::Network(NetworkError::PeerDisconnected),
        SpvError::Config("bad config".to_string()),
    ] {
        let result = classify_spv_send_error(error);
        assert!(
            matches!(result, BroadcastError::MaybeSent { .. }),
            "non-NotConnected errors must stay MaybeSent, got {result:?}"
        );
    }
}

/// Regression guard for the quorum-hash byte order used by
/// [`SpvRuntime::get_quorum_public_key_with_status`].
///
/// This exercises the production transform directly — [`quorum_lookup_key`]
/// is the exact function the lookup calls to build its engine key — so
/// dropping (or re-introducing a spurious) reversal there fails this test,
/// rather than the test asserting standalone `BTreeMap` semantics that
/// can't detect a change in the real code.
///
/// The masternode engine keys its quorum map — `quorum_entry_of_type_for_quorum_hash`,
/// a `BTreeMap<QuorumHash, _>::get` — in internal byte order, but the SDK
/// proof verifier supplies the hash in display (reversed) order. Verified
/// end-to-end against a synced testnet node: the engine stores the reversed
/// form of each requested hash (requested `0000…`, stored `…0000`), so a
/// non-reversed lookup misses every real quorum and falls through to
/// fail-closed rejection.
#[test]
fn quorum_hash_reversed_to_internal_order_before_lookup() {
    use dashcore::QuorumHash;
    use std::collections::BTreeMap;

    // The hash as the proof verifier supplies it (display order).
    let display_bytes: [u8; 32] = std::array::from_fn(|i| (i as u8) + 1);
    // The engine keys the quorum under the internal (reversed) order.
    let mut internal_bytes = display_bytes;
    internal_bytes.reverse();

    let pubkey = [0xABu8; 48];
    let mut quorums: BTreeMap<QuorumHash, [u8; 48]> = BTreeMap::new();
    quorums.insert(QuorumHash::from_byte_array(internal_bytes), pubkey);

    // The production key builder must land on the internally-keyed quorum.
    assert_eq!(
        quorums.get(&quorum_lookup_key(display_bytes)),
        Some(&pubkey),
        "quorum_lookup_key must reverse display order to the engine's internal key"
    );

    // Sanity: the un-reversed display-order key is absent — this is exactly
    // the miss that `quorum_lookup_key`'s reversal exists to prevent, so if
    // the reversal is removed the assertion above fails.
    assert_eq!(
        quorums.get(&QuorumHash::from_byte_array(display_bytes)),
        None,
        "using the hash without reversal must miss — this was the regression"
    );
}
