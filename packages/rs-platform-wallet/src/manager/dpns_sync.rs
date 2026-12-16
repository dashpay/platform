//! Periodic DPNS username-marketplace sync coordinator.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;

use crate::events::PlatformEventManager;
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::identity::network::DpnsMarketplaceSyncSummary;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Default cadence for the DPNS marketplace sync loop.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

const DPNS_SYNC_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Outcome of syncing a single wallet's marketplace state in a pass.
#[derive(Debug)]
pub enum WalletDpnsSyncOutcome {
    /// `sync_dpns_marketplace()` completed; carries its per-wallet delta.
    Ok(DpnsMarketplaceSyncSummary),
    /// `sync_dpns_marketplace()` returned an error message (logged,
    /// non-fatal to the rest of the pass).
    Err(String),
}

impl WalletDpnsSyncOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, WalletDpnsSyncOutcome::Ok(_))
    }
}

/// Summary of one full DPNS marketplace sync pass across every
/// registered wallet.
#[derive(Debug, Default)]
pub struct DpnsSyncPassSummary {
    /// Per-wallet outcomes keyed by `WalletId`.
    pub wallet_results: BTreeMap<WalletId, WalletDpnsSyncOutcome>,
    /// Unix seconds at which the pass completed. `0` means "no pass ran"
    /// (a concurrent pass was already in flight and we skipped).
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

    /// Whether any wallet reported a marketplace delta (names added,
    /// departed, or re-priced) this pass.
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

    /// Set the polling interval. Clamped to a minimum of 1s. The running
    /// loop picks this up on its next sleep.
    pub fn set_interval(&self, interval: Duration) {
        self.sync.set_interval(interval);
    }

    /// Current polling interval.
    pub fn interval(&self) -> Duration {
        self.sync.interval()
    }

    /// Whether the background loop is currently running.
    pub fn is_running(&self) -> bool {
        self.sync.is_running()
    }

    /// Whether a sync pass is in flight right now.
    pub fn is_syncing(&self) -> bool {
        self.sync.is_syncing()
    }

    /// Unix seconds of the last completed pass, or `None` if no pass has
    /// ever completed.
    pub fn last_sync_unix_seconds(&self) -> Option<u64> {
        self.sync.last_sync_unix_seconds()
    }

    /// Start the background sync loop.
    pub fn start(self: Arc<Self>) {
        start_sync_loop(self, NonZeroUsize::new(DPNS_SYNC_STACK_BYTES), "dpns");
    }

    /// Stop the background sync loop.
    pub fn stop(&self) {
        self.sync.cancel_loop();
    }

    /// Cancel the loop and wait for any in-flight pass to fully drain —
    /// same contract as `DashPaySyncManager::quiesce`.
    #[must_use = "a false return means the pass did NOT drain; the caller must fail closed"]
    pub async fn quiesce(&self) -> bool {
        self.quiesce_within(COORDINATOR_DRAIN_BUDGET).await
    }

    /// [`quiesce`](Self::quiesce) with an explicit drain budget. On
    /// timeout the admission gate is left closed and the caller must
    /// fail closed. A later successful `quiesce` reopens the gate, as
    /// does [`start`](Self::start), the running loop, or a one-shot
    /// `sync_now`, once the wedged pass has released `is_syncing`.
    pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
        self.quiesce_held_within(budget).await.is_some()
    }

    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        self.sync.drain(|| self.stop(), budget).await
    }

    pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
        self.sync.drain_sealed(|| self.stop(), budget).await
    }

    /// Test-only: claim the `is_syncing` slot and never release it,
    /// standing in for a pass wedged in a network / persister await.
    /// Returns `false` if the slot was already taken.
    #[cfg(test)]
    pub(crate) fn wedge_sync_slot_for_test(&self) -> bool {
        self.sync.wedge_slot_for_test()
    }

    /// Test-only: release a slot taken by
    /// [`wedge_sync_slot_for_test`](Self::wedge_sync_slot_for_test), as the
    /// wedged pass finally draining would.
    #[cfg(test)]
    pub(crate) fn release_sync_slot_for_test(&self) {
        self.sync.release_slot_for_test();
    }

    /// Test-only: whether new sync passes are currently barred — a drain in
    /// flight, a latched timeout, or the terminal seal `shutdown` applies.
    #[cfg(test)]
    pub(crate) fn sync_admission_closed(&self) -> bool {
        self.sync.admission_closed()
    }

    /// Run one marketplace sync pass across every registered wallet.
    ///
    /// If a pass is already in flight, returns an empty summary and skips — the caller can inspect
    /// [`Self::is_syncing`] to distinguish. Per-wallet errors are logged and recorded in the
    /// summary but never abort the sweep. Dispatches the completion event before returning.
    pub async fn sync_now(&self) -> DpnsSyncPassSummary {
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return DpnsSyncPassSummary::default();
        };

        let snapshot: Vec<(WalletId, Arc<PlatformWallet>)> = {
            let wallets = self.wallets.load();
            wallets.iter().map(|(id, w)| (*id, Arc::clone(w))).collect()
        };

        let mut summary = DpnsSyncPassSummary::default();
        for (wallet_id, wallet) in snapshot {
            let outcome = match wallet.identity().sync_dpns_marketplace().await {
                Ok(wallet_summary) => WalletDpnsSyncOutcome::Ok(wallet_summary),
                Err(e) => {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        error = %e,
                        "DPNS marketplace sync failed for wallet; continuing with the rest"
                    );
                    WalletDpnsSyncOutcome::Err(e.to_string())
                }
            };
            summary.wallet_results.insert(wallet_id, outcome);
        }

        let now = SyncLoop::unix_now();
        summary.sync_unix_seconds = now;
        self.sync.record_completed(now);

        self.events.on_dpns_marketplace_sync_completed(&summary);

        summary
    }
}

impl SyncCoordinator for DpnsSyncManager {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        self.sync_now().await;
    }
}

#[cfg(test)]
mod tests;
