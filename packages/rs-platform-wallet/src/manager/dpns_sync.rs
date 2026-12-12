//! Periodic DPNS username-marketplace sync coordinator.
//!
//! Folds the marketplace refresh — owned-name sale state (`$price`),
//! newly acquired names, and names that LEFT an identity (sold /
//! transferred away) — into the recurring background loop, alongside the
//! platform-address, identity-token, DashPay, and shielded coordinators.
//! Before this, DPNS state only refreshed when the host explicitly
//! called an FFI sync entry point.
//!
//! **Wallet-driven, not registry-driven — by design.** A sibling of
//! [`DashPaySyncManager`](super::dashpay_sync::DashPaySyncManager): it
//! holds the same `wallets` map, snapshots the wallet `Arc`s from its
//! wait-free map each sweep, and refreshes **every** wallet. It is a
//! separate coordinator (not a seventh DashPay step) because the DashPay
//! pass is contact/profile-scoped and runs at a 15s cadence, while
//! marketplace state changes are rare — this loop defaults to 60s.
//!
//! The per-wallet refresh is one `IdentityWallet` domain operation,
//! [`sync_dpns_marketplace`](crate::wallet::identity::IdentityWallet::sync_dpns_marketplace)
//! (which also has a standalone on-demand FFI caller); the coordinator
//! owns only the sweep, the log-and-continue policy, and the completion
//! event dispatch.
//!
//! Each pass:
//! 1. Snapshots the wallet map (short read lock, no await while held).
//! 2. Runs `sync_dpns_marketplace()` per wallet (log-and-continue).
//! 3. Stores the pass timestamp and dispatches
//!    [`PlatformEventManager::on_dpns_marketplace_sync_completed`].
//!
//! `sync_now` is re-entrant-safe (an in-flight pass makes it return an
//! empty summary immediately) and shutdown drains an in-flight pass via
//! [`quiesce`](DpnsSyncManager::quiesce), exactly like the sibling
//! coordinators.
//!
//! Not auto-started. Call [`DpnsSyncManager::start`] once the wallets
//! are registered and the SDK is connected.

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
///
/// Marketplace state (listings, sales) changes far less often than
/// DashPay contact state, and each pass costs one indexed document query
/// per identity — 60s keeps sale/departure detection timely without
/// multiplying DAPI traffic. Tunable at runtime via
/// [`DpnsSyncManager::set_interval`].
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
    /// Dispatches `on_dpns_marketplace_sync_completed` after each pass.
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

    /// Drain variant that keeps sync admission shut until the returned
    /// guard drops.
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
