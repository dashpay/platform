//! Persister reads performed off the async runtime.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio_util::task::{AbortOnDropHandle, TaskTracker};

use crate::changeset::{ClientStartState, PersistenceError, PlatformWalletPersistence};
use crate::PlatformWalletError;

use super::PlatformWalletManager;

/// A storage read refused because the wallet manager is shutting down.
#[derive(Debug, thiserror::Error)]
#[error("wallet manager shutdown has started")]
pub struct PersisterReadAfterShutdown;

/// Share admission and in-flight accounting across a manager and its wallets.
#[derive(Clone, Default)]
pub(crate) struct BlockingPersisterReads(Arc<Mutex<TaskTracker>>);

impl BlockingPersisterReads {
    pub(crate) fn lock(&self) -> MutexGuard<'_, TaskTracker> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    pub(super) async fn load_persisted_state(
        &self,
    ) -> Result<ClientStartState, PlatformWalletError> {
        let persister = Arc::clone(&self.persister);
        match run_blocking_load(&self.blocking_persister_reads, move || persister.load()).await {
            Err(PersistenceError::Backend { source, .. })
                if source.is::<PersisterReadAfterShutdown>() =>
            {
                let error = dash_sdk::Error::Cancelled(source.to_string());
                tracing::debug!(%error, "persister load cancelled");
                Err(PlatformWalletError::from(error).before_dispatch())
            }
            result => result.map_err(PlatformWalletError::from_load_failure),
        }
    }
}

/// Run one synchronous persister read on the blocking pool.
pub(crate) async fn run_blocking_load<T, F>(
    reads: &BlockingPersisterReads,
    op: F,
) -> Result<T, PersistenceError>
where
    F: FnOnce() -> Result<T, PersistenceError> + Send + 'static,
    T: Send + 'static,
{
    let token = {
        let tasks = reads.lock();
        if tasks.is_closed() {
            return Err(PersistenceError::backend(PersisterReadAfterShutdown));
        }
        tasks.token()
    };
    // Drop the backend closure before the token even if Tokio discards queued work.
    let queued = (op, token);
    match AbortOnDropHandle::new(tokio::task::spawn_blocking(move || {
        let (op, _token) = std::convert::identity(queued);
        op()
    }))
    .await
    {
        Ok(result) => result,
        Err(join_err) if join_err.is_panic() => std::panic::resume_unwind(join_err.into_panic()),
        Err(cancelled) => Err(PersistenceError::backend(cancelled)),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    use dash_async::WorkerStatus;
    use dashcore::{Network, OutPoint, Transaction, Txid};
    use key_wallet::managed_account::transaction_record::TransactionRecord;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    use crate::changeset::{ClientStartState, PlatformWalletChangeSet, PlatformWalletPersistence};
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::manager::WalletWorker;
    use crate::wallet::platform_wallet::WalletId;
    use crate::{AssetLockStatus, PlatformWalletError, PlatformWalletManager, TrackedAssetLock};

    use super::{run_blocking_load, BlockingPersisterReads, PersistenceError};

    const DEADLINE: Duration = Duration::from_secs(5);

    struct ReadGate {
        started: oneshot::Sender<()>,
        release: mpsc::Receiver<()>,
    }

    #[derive(Default)]
    struct GatedPersister {
        load: Mutex<Option<ReadGate>>,
        finality: Mutex<Option<ReadGate>>,
    }

    fn arm(slot: &Mutex<Option<ReadGate>>) -> (oneshot::Receiver<()>, mpsc::Sender<()>) {
        let (started, entered) = oneshot::channel();
        let (release, wait) = mpsc::channel();
        *slot.lock().unwrap() = Some(ReadGate {
            started,
            release: wait,
        });
        (entered, release)
    }

    fn wait_if_armed(slot: &Mutex<Option<ReadGate>>) {
        let gate = slot.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.started.send(()).unwrap();
            let _ = gate.release.recv();
        }
    }

    impl PlatformWalletPersistence for GatedPersister {
        fn store(&self, _: WalletId, _: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            wait_if_armed(&self.load);
            Ok(ClientStartState::default())
        }

        fn get_core_tx_record(
            &self,
            _: WalletId,
            _: &Txid,
        ) -> Result<Option<TransactionRecord>, PersistenceError> {
            wait_if_armed(&self.finality);
            Ok(None)
        }
    }

    struct NoopHandler;
    impl EventHandler for NoopHandler {}
    impl PlatformEventHandler for NoopHandler {}

    fn manager(persister: Arc<GatedPersister>) -> PlatformWalletManager<GatedPersister> {
        PlatformWalletManager::new(
            Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
            persister,
            Arc::new(NoopHandler),
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_report_a_blocking_persister_load_until_it_finishes() {
        let persister = Arc::new(GatedPersister::default());
        let manager = manager(Arc::clone(&persister));
        let (started, release) = arm(&persister.load);
        let load = manager.load_from_persistor();
        tokio::pin!(load);
        assert!(futures::poll!(&mut load).is_pending());
        timeout(DEADLINE, started).await.unwrap().unwrap();

        let report = timeout(DEADLINE, manager.shutdown()).await.unwrap();
        drop(release);
        timeout(DEADLINE, load).await.unwrap().unwrap();
        assert!(!report.all_clean(), "load still running: {report:?}");
        assert_eq!(
            report.per_worker.get(&WalletWorker::PersisterReads),
            Some(&WorkerStatus::InFlight(1))
        );
        assert!(manager.shutdown().await.all_clean());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_keep_cancelled_blocking_persister_reads_in_the_shutdown_report() {
        let persister = Arc::new(GatedPersister::default());
        let manager = manager(Arc::clone(&persister));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &[4; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        let tx = Transaction {
            version: 1,
            lock_time: 0,
            input: Vec::new(),
            output: Vec::new(),
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(tx.txid(), 0);
        manager
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks
            .insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction: tx,
                    account_index: 0,
                    funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                    identity_index: 0,
                    amount: 1_000_000,
                    status: AssetLockStatus::Broadcast,
                    proof: None,
                },
            );
        let (load_started, release_load) = arm(&persister.load);
        let (finality_started, release_finality) = arm(&persister.finality);
        {
            let load = manager.load_from_persistor();
            let finality = wallet
                .asset_locks()
                .upgrade_to_chain_lock_proof(&out_point, None);
            tokio::pin!(load, finality);
            assert!(futures::poll!(&mut load).is_pending());
            assert!(futures::poll!(&mut finality).is_pending());
            timeout(DEADLINE, load_started).await.unwrap().unwrap();
            timeout(DEADLINE, finality_started).await.unwrap().unwrap();
            manager.cancel_pending_asset_lock_waits();
            assert!(matches!(
                futures::poll!(&mut finality),
                std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(Some(op))))
                    if op == out_point
            ));
        }

        let report = timeout(DEADLINE, manager.shutdown()).await.unwrap();
        assert!(
            !report.all_clean(),
            "both reads are still running: {report:?}"
        );
        assert_eq!(
            report.per_worker.get(&WalletWorker::PersisterReads),
            Some(&WorkerStatus::InFlight(2))
        );
        let tracker = manager.blocking_persister_reads.lock().clone();
        drop(release_load);
        drop(release_finality);
        timeout(DEADLINE, tracker.wait()).await.unwrap();
        assert!(manager.shutdown().await.all_clean());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_refuse_a_blocking_persister_load_after_shutdown_starts() {
        let persister = Arc::new(GatedPersister::default());
        let manager = manager(Arc::clone(&persister));
        let adapter_join = manager.event_adapter_join.lock().await;
        let shutdown = manager.shutdown();
        tokio::pin!(shutdown);
        assert!(futures::poll!(&mut shutdown).is_pending());
        let (_started, release) = arm(&persister.load);
        let result = timeout(DEADLINE, manager.load_from_persistor()).await;
        drop(release);
        drop(adapter_join);
        assert!(matches!(
            result.unwrap().as_ref().map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::Sdk(dash_sdk::Error::Cancelled(reason)))
                if reason.contains("wallet manager shutdown")
        ));
        assert!(persister.load.lock().unwrap().is_some());
        assert!(shutdown.await.all_clean());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_cancel_a_blocking_persister_load_during_registration_after_shutdown() {
        let persister = Arc::new(GatedPersister::default());
        let manager = manager(Arc::clone(&persister));
        assert!(manager.shutdown().await.all_clean());
        let (_started, release) = arm(&persister.load);

        let result = timeout(
            DEADLINE,
            manager.create_wallet_from_seed_bytes(
                Network::Testnet,
                &[4; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            ),
        )
        .await;
        drop(release);
        assert!(matches!(
            result.unwrap().as_ref().map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::Sdk(dash_sdk::Error::Cancelled(reason)))
                if reason.contains("wallet manager shutdown")
        ));
        assert!(persister.load.lock().unwrap().is_some());
    }

    #[test]
    fn should_release_the_count_when_a_queued_blocking_persister_read_is_aborted() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (occupied, entered) = oneshot::channel();
            let (release, wait) = mpsc::channel::<()>();
            let blocker = tokio::task::spawn_blocking(move || {
                occupied.send(()).unwrap();
                let _ = wait.recv();
            });
            timeout(DEADLINE, entered).await.unwrap().unwrap();

            let reads = BlockingPersisterReads::default();
            let tracker = reads.lock().clone();
            let (started, read_entered) = oneshot::channel();
            {
                let read = run_blocking_load(&reads, move || {
                    let _ = started.send(());
                    Ok(())
                });
                tokio::pin!(read);
                assert!(futures::poll!(&mut read).is_pending());
                assert_eq!(tracker.len(), 1);
            }

            tracker.close();
            drop(release);
            timeout(DEADLINE, blocker).await.unwrap().unwrap();
            assert!(timeout(DEADLINE, read_entered).await.unwrap().is_err());
            timeout(DEADLINE, tracker.wait()).await.unwrap();
            assert!(tracker.is_empty());
        });
    }
}
