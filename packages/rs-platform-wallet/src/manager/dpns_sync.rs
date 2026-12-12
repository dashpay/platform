//! Periodic DPNS username-marketplace sync coordinator.

use std::collections::BTreeMap;
use std::sync::Arc;

use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;

use super::sync_control::{sync_api, SyncControl};
use crate::events::PlatformEventManager;
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::identity::network::DpnsMarketplaceSyncSummary;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Default cadence for the DPNS marketplace sync loop.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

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

/// Periodic DPNS username-marketplace sync coordinator. See the module
/// docs for the design; the lifecycle (start / stop / quiesce semantics,
/// registry-owned thread, deep stack) mirrors
/// [`DashPaySyncManager`](super::dashpay_sync::DashPaySyncManager)
/// verbatim.
pub struct DpnsSyncManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    control: SyncControl,
    events: Arc<PlatformEventManager>,
}

impl DpnsSyncManager {
    pub fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
        events: Arc<PlatformEventManager>,
    ) -> Self {
        Self {
            wallets,
            control: SyncControl::new(registry, WalletWorker::DpnsSync, DEFAULT_SYNC_INTERVAL_SECS),
            events,
        }
    }

    sync_api!();

    /// Stop the background sync loop. Cancel-only — a pass already
    /// inside `sync_now` keeps running to completion; use
    /// [`quiesce`](Self::quiesce) for a real drain barrier.
    pub fn stop(&self) {
        self.control.stop();
    }

    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        self.control.drain(|| self.stop(), budget).await
    }

    /// Run one marketplace sync pass across every registered wallet.
    ///
    /// If a pass is already in flight, returns an empty summary and
    /// skips — the caller can inspect [`Self::is_syncing`] to
    /// distinguish. Per-wallet errors are logged and recorded in the
    /// summary but never abort the sweep. Dispatches the completion
    /// event before returning.
    pub async fn sync_now(&self) -> DpnsSyncPassSummary {
        let Ok(_slot) = self.control.enter() else {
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

        summary.sync_unix_seconds = self.control.complete(0);

        self.events.on_dpns_marketplace_sync_completed(&summary);

        summary
    }
}
