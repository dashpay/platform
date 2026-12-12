//! Periodic platform-address balance sync coordinator.
//!
//! Runs [`PlatformAddressWallet::sync_balances`] for every registered wallet
//! on a fixed cadence and dispatches
//! [`PlatformEventManager::on_platform_address_sync_completed`]. Lifecycle and
//! quiesce semantics are owned by [`SyncLoop`].

use std::collections::BTreeMap;
use std::sync::Arc;

use arc_swap::{ArcSwap, ArcSwapOption};
use dash_async::ThreadRegistry;
use dash_sdk::platform::address_sync::{AddressSyncConfig, AddressSyncResult};
use key_wallet::PlatformP2PKHAddress;

use crate::error::PlatformWalletError;
use crate::events::PlatformEventManager;
use crate::manager::sync_loop::{delegate_sync_loop, Admission, SyncLoop};
use crate::manager::WalletWorker;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::{PlatformAddressTag, PlatformWallet};

/// Default cadence.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 15;

/// Outcome of syncing a single wallet in a pass.
#[derive(Debug)]
pub enum WalletSyncOutcome {
    Ok(AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>),
    Err(String),
}

impl WalletSyncOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, WalletSyncOutcome::Ok(_))
    }
}

/// Summary of one full pass across every registered wallet.
#[derive(Debug, Default)]
pub struct PlatformAddressSyncSummary {
    pub wallet_results: BTreeMap<WalletId, WalletSyncOutcome>,
    /// Unix seconds at pass completion (`0` means skipped).
    pub sync_unix_seconds: u64,
}

impl PlatformAddressSyncSummary {
    pub fn is_empty(&self) -> bool {
        self.wallet_results.is_empty()
    }

    pub fn success_count(&self) -> usize {
        self.wallet_results.values().filter(|o| o.is_ok()).count()
    }

    pub fn error_count(&self) -> usize {
        self.wallet_results.len() - self.success_count()
    }
}

/// Periodic platform-address balance sync coordinator.
pub struct PlatformAddressSyncManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    event_manager: Arc<PlatformEventManager>,
    sync: SyncLoop,
    config: ArcSwapOption<AddressSyncConfig>,
}

impl PlatformAddressSyncManager {
    pub fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        event_manager: Arc<PlatformEventManager>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            wallets,
            event_manager,
            sync: SyncLoop::new(
                WalletWorker::PlatformAddressSync,
                registry,
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
            config: ArcSwapOption::empty(),
        }
    }

    /// Replace the shared [`AddressSyncConfig`] used on every pass (`None` = SDK defaults).
    pub fn set_config(&self, config: Option<AddressSyncConfig>) {
        self.config.store(config.map(Arc::new));
    }

    fn current_config(&self) -> Option<AddressSyncConfig> {
        self.config.load().as_ref().map(|arc| (**arc).clone())
    }

    /// Run one sync pass across every registered wallet.
    pub async fn sync_now(&self) -> PlatformAddressSyncSummary {
        let config = self.current_config();
        let Some((wallet_results, sync_unix_seconds, _permit)) = self
            .sync
            .run_wallet_sweep(&self.wallets, |wallet_id, wallet| {
                let config = config.clone();
                async move {
                    match wallet.platform().sync_balances(config).await {
                        Ok(result) => WalletSyncOutcome::Ok(result),
                        Err(e) => {
                            tracing::warn!(
                                "Platform address sync failed for wallet {}: {}",
                                hex::encode(wallet_id),
                                e
                            );
                            WalletSyncOutcome::Err(e.to_string())
                        }
                    }
                }
            })
            .await
        else {
            return PlatformAddressSyncSummary::default();
        };

        let summary = PlatformAddressSyncSummary {
            wallet_results,
            sync_unix_seconds,
        };
        // Dispatch while `_permit` still holds `is_syncing` so `quiesce()` waits out callbacks.
        self.event_manager
            .on_platform_address_sync_completed(&summary);
        summary
    }

    /// Sync a single wallet on demand under the same admission gate as [`Self::sync_now`].
    pub async fn sync_wallet(
        &self,
        wallet_id: &WalletId,
    ) -> Result<AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>, PlatformWalletError>
    {
        let _permit = match self.sync.admit() {
            Admission::Admitted(permit) => permit,
            Admission::Busy => {
                return Err(PlatformWalletError::AddressSync(
                    "a platform-address sync pass is already in flight; retry once it completes"
                        .to_string(),
                ));
            }
            Admission::Closed => {
                return Err(PlatformWalletError::AddressSync(
                    "platform-address sync is quiescing; retry once the reset / teardown completes"
                        .to_string(),
                ));
            }
        };

        let wallet = self
            .wallets
            .load()
            .get(wallet_id)
            .cloned()
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(wallet_id)))?;

        wallet.platform().sync_balances(self.current_config()).await
    }
}

delegate_sync_loop! {
    PlatformAddressSyncManager,
    label: "platform-address",
    stack_size: None,
    background_pass: |this| this.sync_now().await,
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{OnceLock, Weak};
    use std::time::Duration;

    use dash_spv::EventHandler;

    use super::*;
    use crate::events::PlatformEventHandler;

    struct CompletionCounter {
        completions: AtomicUsize,
        dispatched_with_slot_held: AtomicUsize,
        manager: OnceLock<Weak<PlatformAddressSyncManager>>,
    }

    impl EventHandler for CompletionCounter {}
    impl PlatformEventHandler for CompletionCounter {
        fn on_platform_address_sync_completed(&self, _summary: &PlatformAddressSyncSummary) {
            self.completions.fetch_add(1, Ordering::SeqCst);
            if self
                .manager
                .get()
                .and_then(Weak::upgrade)
                .is_some_and(|m| m.is_syncing())
            {
                self.dispatched_with_slot_held
                    .fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn make_manager() -> (
        Arc<PlatformAddressSyncManager>,
        Arc<CompletionCounter>,
        Arc<ThreadRegistry<WalletWorker>>,
    ) {
        let wallets = Arc::new(ArcSwap::from_pointee(BTreeMap::new()));
        let counter = Arc::new(CompletionCounter {
            completions: AtomicUsize::new(0),
            dispatched_with_slot_held: AtomicUsize::new(0),
            manager: OnceLock::new(),
        });
        let event_manager = Arc::new(PlatformEventManager::new(vec![
            Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
        ]));
        let registry = ThreadRegistry::<WalletWorker>::new();
        let manager = Arc::new(PlatformAddressSyncManager::new(
            wallets,
            event_manager,
            Arc::clone(&registry),
        ));
        counter
            .manager
            .set(Arc::downgrade(&manager))
            .expect("set once");
        (manager, counter, registry)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_wire_sync_loop_and_dispatch_completion_with_slot_held() {
        let (mgr, counter, registry) = make_manager();

        let summary = mgr.sync_now().await;
        assert_ne!(summary.sync_unix_seconds, 0);
        assert_eq!(
            mgr.last_sync_unix_seconds(),
            Some(summary.sync_unix_seconds)
        );
        assert_eq!(counter.completions.load(Ordering::SeqCst), 1);
        assert_eq!(counter.dispatched_with_slot_held.load(Ordering::SeqCst), 1);
        assert!(!mgr.is_syncing());

        let guard = mgr.quiesce_held().await.expect("idle drain");
        assert_eq!(mgr.sync_now().await.sync_unix_seconds, 0);
        assert_eq!(counter.completions.load(Ordering::SeqCst), 1);
        drop(guard);

        Arc::clone(&mgr).start();
        assert!(mgr.is_running());
        assert!(mgr.quiesce().await);
        assert!(registry.shutdown().await.all_clean());
    }

    #[tokio::test]
    async fn should_return_busy_error_when_slot_is_held() {
        let (mgr, _counter, _registry) = make_manager();
        assert!(mgr.wedge_sync_slot_for_test());

        let error = mgr.sync_wallet(&[7u8; 32]).await.expect_err("refused");
        assert!(matches!(
            error,
            PlatformWalletError::AddressSync(ref msg)
                if msg == "a platform-address sync pass is already in flight; retry once it completes"
        ));
        assert!(mgr.is_syncing());
        mgr.release_sync_slot_for_test();
    }

    #[tokio::test]
    async fn should_return_quiescing_error_when_admission_is_shut() {
        let (mgr, _counter, _registry) = make_manager();
        let _guard = mgr.quiesce_held().await.expect("drain");

        let error = mgr.sync_wallet(&[7u8; 32]).await.expect_err("refused");
        assert!(matches!(
            error,
            PlatformWalletError::AddressSync(ref msg)
                if msg == "platform-address sync is quiescing; retry once the reset / teardown completes"
        ));
        assert!(!mgr.is_syncing());
    }

    #[tokio::test]
    async fn should_admit_sync_wallet_and_release_the_slot_for_an_unknown_wallet() {
        let (mgr, counter, _registry) = make_manager();

        assert!(mgr.wedge_sync_slot_for_test());
        assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
        mgr.release_sync_slot_for_test();
        assert!(mgr.sync_admission_closed());

        let error = mgr
            .sync_wallet(&[7u8; 32])
            .await
            .expect_err("unknown wallet");
        assert!(matches!(error, PlatformWalletError::WalletNotFound(_)));
        assert!(!mgr.sync_admission_closed());
        assert!(!mgr.is_syncing());
        assert_eq!(counter.completions.load(Ordering::SeqCst), 0);
        assert_eq!(mgr.last_sync_unix_seconds(), None);
    }
}
