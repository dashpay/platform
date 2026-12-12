//! Periodic DPNS username-marketplace sync coordinator.
//!
//! Wallet-driven sweep (like [`DashPaySyncManager`](super::dashpay_sync::DashPaySyncManager))
//! that runs [`IdentityWallet::sync_dpns_marketplace`](crate::wallet::identity::IdentityWallet::sync_dpns_marketplace)
//! per registered wallet on a 60s default cadence, logs non-fatal errors, and
//! dispatches [`PlatformEventManager::on_dpns_marketplace_sync_completed`].
//! Lifecycle and quiesce semantics are owned by [`SyncLoop`].

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;

use crate::events::PlatformEventManager;
use crate::manager::sync_loop::{delegate_sync_loop, SyncLoop};
use crate::manager::WalletWorker;
use crate::wallet::identity::network::DpnsMarketplaceSyncSummary;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Default cadence for the DPNS marketplace sync loop (tunable via `set_interval`).
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

/// Deep OS-thread stack for GroveDB document-query proof verification.
const DPNS_SYNC_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Outcome of syncing a single wallet's marketplace state in a pass.
#[derive(Debug)]
pub enum WalletDpnsSyncOutcome {
    Ok(DpnsMarketplaceSyncSummary),
    Err(String),
}

impl WalletDpnsSyncOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, WalletDpnsSyncOutcome::Ok(_))
    }
}

/// Summary of one full DPNS marketplace sync pass across registered wallets.
#[derive(Debug, Default)]
pub struct DpnsSyncPassSummary {
    pub wallet_results: BTreeMap<WalletId, WalletDpnsSyncOutcome>,
    /// Unix seconds at pass completion (`0` means skipped).
    pub sync_unix_seconds: u64,
}

impl DpnsSyncPassSummary {
    pub fn is_empty(&self) -> bool {
        self.wallet_results.is_empty()
    }

    pub fn success_count(&self) -> usize {
        self.wallet_results.values().filter(|o| o.is_ok()).count()
    }

    pub fn error_count(&self) -> usize {
        self.wallet_results.len() - self.success_count()
    }

    /// Whether any wallet reported a marketplace delta this pass.
    pub fn has_delta(&self) -> bool {
        self.wallet_results.values().any(|o| match o {
            WalletDpnsSyncOutcome::Ok(s) => !s.is_empty_delta(),
            WalletDpnsSyncOutcome::Err(_) => false,
        })
    }
}

/// Periodic DPNS username-marketplace sync coordinator.
pub struct DpnsSyncManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    events: Arc<PlatformEventManager>,
    sync: SyncLoop,
}

impl DpnsSyncManager {
    pub fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
        events: Arc<PlatformEventManager>,
    ) -> Self {
        Self {
            wallets,
            events,
            sync: SyncLoop::new(WalletWorker::DpnsSync, registry, DEFAULT_SYNC_INTERVAL_SECS),
        }
    }

    /// Run one marketplace sync pass across every registered wallet.
    pub async fn sync_now(&self) -> DpnsSyncPassSummary {
        let Some((wallet_results, sync_unix_seconds, _permit)) = self
            .sync
            .run_wallet_sweep(&self.wallets, |wallet_id, wallet| async move {
                match wallet.identity().sync_dpns_marketplace().await {
                    Ok(wallet_summary) => WalletDpnsSyncOutcome::Ok(wallet_summary),
                    Err(e) => {
                        tracing::warn!(
                            wallet_id = %hex::encode(wallet_id),
                            error = %e,
                            "DPNS marketplace sync failed for wallet; continuing with the rest"
                        );
                        WalletDpnsSyncOutcome::Err(e.to_string())
                    }
                }
            })
            .await
        else {
            return DpnsSyncPassSummary::default();
        };

        let summary = DpnsSyncPassSummary {
            wallet_results,
            sync_unix_seconds,
        };
        // Dispatch while `_permit` still holds `is_syncing` so `quiesce()` waits out callbacks.
        self.events.on_dpns_marketplace_sync_completed(&summary);
        summary
    }
}

delegate_sync_loop! {
    DpnsSyncManager,
    label: "dpns",
    stack_size: NonZeroUsize::new(DPNS_SYNC_STACK_BYTES),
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
        manager: OnceLock<Weak<DpnsSyncManager>>,
    }

    impl EventHandler for CompletionCounter {}
    impl PlatformEventHandler for CompletionCounter {
        fn on_dpns_marketplace_sync_completed(&self, _summary: &DpnsSyncPassSummary) {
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_wire_sync_loop_and_dispatch_completion_with_slot_held() {
        let wallets = Arc::new(ArcSwap::from_pointee(BTreeMap::new()));
        let counter = Arc::new(CompletionCounter {
            completions: AtomicUsize::new(0),
            dispatched_with_slot_held: AtomicUsize::new(0),
            manager: OnceLock::new(),
        });
        let events = Arc::new(PlatformEventManager::new(vec![
            Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
        ]));
        let registry = ThreadRegistry::<WalletWorker>::new();
        let mgr = Arc::new(DpnsSyncManager::new(wallets, Arc::clone(&registry), events));
        counter.manager.set(Arc::downgrade(&mgr)).expect("set once");

        let summary = mgr.sync_now().await;
        assert_ne!(summary.sync_unix_seconds, 0);
        assert_eq!(
            mgr.last_sync_unix_seconds(),
            Some(summary.sync_unix_seconds)
        );
        assert_eq!(counter.completions.load(Ordering::SeqCst), 1);
        assert_eq!(counter.dispatched_with_slot_held.load(Ordering::SeqCst), 1);
        assert!(!mgr.is_syncing());

        let guard = mgr
            .quiesce_held_within(Duration::from_secs(1))
            .await
            .expect("idle drain");
        let skipped = mgr.sync_now().await;
        assert_eq!(skipped.sync_unix_seconds, 0);
        assert_eq!(counter.completions.load(Ordering::SeqCst), 1);
        drop(guard);

        Arc::clone(&mgr).start();
        assert!(mgr.is_running());
        assert!(mgr.quiesce().await);
        assert!(registry.shutdown().await.all_clean());
    }
}
