use super::*;

use dash_async::WorkerStatus;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;

use crate::changeset::PersistenceError;
use crate::error::PlatformWalletError;
use crate::manager::WalletWorker;
use crate::test_support::{
    prelude::*, test_platform_wallet_manager_with, Gate, GatedPersister, RecordingPersister,
};

/// Opens the gate when the test ends, failed or not: a read held at it would keep the runtime
/// from shutting down.
struct OpenOnDrop(Gate);

impl Drop for OpenOnDrop {
    fn drop(&mut self) {
        self.0.open();
    }
}

fn assert_refused_during_shutdown(error: PlatformWalletError) {
    assert_matches!(
        &error,
        PlatformWalletError::PersisterLoad(PersistenceError::Backend { source, .. })
            if source.downcast_ref::<LoadRefusedDuringShutdown>().is_some(),
        "{error:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_count_a_running_load_read_in_the_shutdown_report_and_refuse_new_loads() {
    let persister = Arc::new(GatedPersister::new(RecordingPersister::new()).gating_loads());
    let (manager, _) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    let gate = persister.gate();
    let _open_on_drop = OpenOnDrop(gate.clone());
    gate.close();
    let loading = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.load_from_persistor().await }
    });
    let held = gate.clone();
    tokio::task::spawn_blocking(move || held.wait_for_held(1))
        .await
        .unwrap();

    let report = manager.shutdown().await;
    assert_eq!(
        report.per_worker.get(&WalletWorker::PersisterReads),
        Some(&WorkerStatus::Timeout)
    );
    assert!(!report.all_clean());

    // The held read was admitted before shutdown began: it returns, and the load, which has no
    // other snapshot read, finishes. Every later load and registration is refused.
    gate.open();
    loading.await.unwrap().unwrap();
    assert_refused_during_shutdown(manager.load_from_persistor().await.unwrap_err());
    assert_refused_during_shutdown(
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &[7; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap_err(),
    );

    let report = manager.shutdown().await;
    assert_eq!(
        report.per_worker.get(&WalletWorker::PersisterReads),
        Some(&WorkerStatus::Ok)
    );
}

#[tokio::test]
async fn should_release_the_count_of_a_read_that_panicked() {
    let reads = Arc::new(PersisterReads::default());
    let panicked = tokio::spawn({
        let reads = Arc::clone(&reads);
        async move {
            run_counted_load(&reads, || -> Result<(), PersistenceError> {
                panic!("read failed")
            })
            .await
        }
    })
    .await;
    assert!(panicked.unwrap_err().is_panic());
    assert_eq!(reads.drain_within(Duration::ZERO).await, 0);
}
