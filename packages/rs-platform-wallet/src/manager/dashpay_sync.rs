//! Periodic DashPay (contact-request + profile) sync coordinator.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;

use crate::error::PlatformWalletError;
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Default cadence for the DashPay sync loop.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 15;

const DASHPAY_SYNC_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Outcome of syncing a single wallet's DashPay state in a pass.
#[derive(Debug)]
pub enum WalletDashPaySyncOutcome {
    /// `dashpay_sync()` completed for this wallet.
    Ok,
    /// `dashpay_sync()` returned an error message (logged, non-fatal to
    /// the rest of the pass).
    Err(String),
}

impl WalletDashPaySyncOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, WalletDashPaySyncOutcome::Ok)
    }
}

/// Summary of one full DashPay sync pass across every registered wallet.
#[derive(Debug, Default)]
pub struct DashPaySyncSummary {
    /// Per-wallet outcomes keyed by `WalletId`.
    pub wallet_results: BTreeMap<WalletId, WalletDashPaySyncOutcome>,
    /// Unix seconds at which the pass completed. `0` means "no pass ran"
    /// (e.g. a concurrent pass was already in flight and we skipped).
    pub sync_unix_seconds: u64,
}

impl DashPaySyncSummary {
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

/// Periodic DashPay (contact-request + profile) sync coordinator.
///
/// Holds a handle to the same `wallets` map owned by
/// [`PlatformWalletManager`](super::PlatformWalletManager) (via `Arc`),
/// so wallets added after `start` are picked up on the next tick
/// without any re-registration — and crucially without consulting the
/// token registry, so DashPay-only identities are never skipped.
pub struct DashPaySyncManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    sync: SyncLoop,
}

impl DashPaySyncManager {
    pub fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            wallets,
            sync: SyncLoop::new(
                WalletWorker::DashPaySync,
                registry,
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
        }
    }

    /// Set the polling interval. Clamped to a minimum of 1s.
    ///
    /// The running loop picks this up on its next sleep.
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

    /// Unix seconds of the last completed pass, or `None` if no pass
    /// has ever completed.
    pub fn last_sync_unix_seconds(&self) -> Option<u64> {
        self.sync.last_sync_unix_seconds()
    }

    /// Start the background sync loop. Idempotent — calling while
    /// already running is a no-op.
    pub fn start(self: Arc<Self>) {
        start_sync_loop(self, NonZeroUsize::new(DASHPAY_SYNC_STACK_BYTES), "dashpay");
    }

    /// Stop the background sync loop. No-op if not running.
    pub fn stop(&self) {
        self.sync.cancel_loop();
    }

    /// Cancel the background loop **and wait for any in-flight sync pass
    /// to fully drain** before returning — a real quiescence barrier,
    /// unlike cancel-only [`stop`](Self::stop).
    #[must_use = "a false return means the pass did NOT drain; the caller must fail closed"]
    pub async fn quiesce(&self) -> bool {
        self.quiesce_within(COORDINATOR_DRAIN_BUDGET).await
    }

    pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
        self.quiesce_held_within(budget).await.is_some()
    }

    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        self.sync.drain(|| self.stop(), budget).await
    }

    /// [`quiesce_within`](Self::quiesce_within) that **seals** the gate:
    /// admission never reopens on this coordinator instance.
    pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
        self.sync.drain_sealed(|| self.stop(), budget).await
    }

    #[cfg(test)]
    pub(crate) fn wedge_sync_slot_for_test(&self) -> bool {
        self.sync.wedge_slot_for_test()
    }

    #[cfg(test)]
    pub(crate) fn release_sync_slot_for_test(&self) {
        self.sync.release_slot_for_test();
    }

    #[cfg(test)]
    pub(crate) fn sync_admission_closed(&self) -> bool {
        self.sync.admission_closed()
    }

    /// Run one DashPay sync pass across every registered wallet.
    ///
    /// Iterates **every** wallet in the snapshot (token registry is not
    /// consulted), calling `dashpay_sync()` per wallet. Errors are
    /// logged and recorded in the summary but never abort the sweep.
    pub async fn sync_now(&self) -> DashPaySyncSummary {
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return DashPaySyncSummary::default();
        };

        let snapshot: Vec<(WalletId, Arc<PlatformWallet>)> = {
            let wallets = self.wallets.load();
            wallets.iter().map(|(id, w)| (*id, Arc::clone(w))).collect()
        };

        let mut summary = DashPaySyncSummary::default();
        for (wallet_id, wallet) in snapshot {
            // Log-and-continue per wallet: one wallet's failure must not
            // abort DashPay sync for the others.
            let outcome = match self.sync_wallet_dashpay(&wallet).await {
                Ok(()) => WalletDashPaySyncOutcome::Ok,
                Err(e) => {
                    tracing::warn!(
                        wallet_id = %hex::encode(wallet_id),
                        error = %e,
                        "DashPay sync failed for wallet; continuing with the rest"
                    );
                    WalletDashPaySyncOutcome::Err(e.to_string())
                }
            };
            summary.wallet_results.insert(wallet_id, outcome);
        }

        let now = SyncLoop::unix_now();
        summary.sync_unix_seconds = now;
        self.sync.record_completed(now);

        summary
    }

    async fn sync_wallet_dashpay(
        &self,
        wallet: &Arc<PlatformWallet>,
    ) -> Result<(), PlatformWalletError> {
        let identity = wallet.identity();
        let wallet_id = wallet.wallet_id();

        let contact_result = identity.dashpay().sync_contact_requests().await;
        if let Err(e) = &contact_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contact-request sync failed; continuing to profile sync"
            );
        }

        let profile_result = identity.dashpay().sync_profiles().await;
        if let Err(e) = &profile_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay profile sync failed"
            );
        }

        if let Err(e) = identity.dashpay().sync_contact_profiles().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contact-profile sync failed"
            );
        }

        if let Err(e) = identity.dashpay().sync_contact_infos().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contactInfo sync failed"
            );
        }

        if let Err(e) = identity.dashpay().reconcile_incoming_payments().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay incoming-payment reconcile failed"
            );
        }

        let reconstruct_result = identity
            .dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await;
        if let Err(e) = &reconstruct_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay sent-payment reconstruction failed"
            );
        }

        // Local-only: DIP-15 §12.6 coreHeight backfill — lower SPV synced_height
        // to re-scan for incoming payments that landed on a contact's receival
        // address before it was watched (restore-from-seed / 2nd device /
        // offline-accept→pay). After the reconcile above so newly registered
        // receival accounts (sent or established) are visible; a per-contact
        // guard prevents re-triggering and thrashing the in-flight backfill.
        if let Err(e) = identity.dashpay().reconcile_dashpay_rescan().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay rescan reconcile failed"
            );
        }

        let confirm_result = identity.dashpay().reconcile_sent_payments().await;
        if let Err(e) = &confirm_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay sent-payment reconcile failed"
            );
        }

        contact_result?;
        profile_result?;
        reconstruct_result?;
        confirm_result?;
        Ok(())
    }
}

impl SyncCoordinator for DashPaySyncManager {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        self.sync_now().await;
    }
}

impl std::fmt::Debug for DashPaySyncManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashPaySyncManager")
            .field("is_running", &self.is_running())
            .field("is_syncing", &self.is_syncing())
            .field("interval_secs", &self.interval().as_secs())
            .field("last_sync_unix", &self.last_sync_unix_seconds())
            .finish()
    }
}

#[cfg(test)]
mod tests;
