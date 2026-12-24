//! Periodic DashPay (contact-request + profile) sync coordinator.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;

use crate::manager::sync_loop::{
    start_sync_loop, sync_controls, Admission, SyncCoordinator, SyncLoop,
};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::WalletResult;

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
/// [`PlatformWalletManager`](super::PlatformWalletManager) (via `Arc`), so wallets added after
/// `start` are picked up on the next tick without any re-registration — and crucially without
/// consulting the token registry, so DashPay-only identities are never skipped.
pub struct DashPaySyncManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    sync: SyncLoop,
    /// The first block of the profile changes a working stream delivers, as
    /// the state transition watch last said. `0`: no stream delivers them.
    contact_profiles_streamed_from: AtomicU64,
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
            contact_profiles_streamed_from: AtomicU64::new(0),
        }
    }

    /// The state transition watch's word that a working stream delivers every
    /// create, replace and delete of a DashPay profile from the block `from`
    /// on, or with `None` that no stream does. It sets the refresh window of
    /// the contact-profile sweep; see
    /// [`sync_contact_profiles`](crate::wallet::identity::network::DashPayView::sync_contact_profiles).
    pub(crate) fn set_contact_profiles_streamed_from(&self, from: Option<u64>) {
        self.contact_profiles_streamed_from
            .store(from.unwrap_or(0), Ordering::Release);
    }

    /// The block a working stream delivers profile changes from, if one does.
    pub(crate) fn contact_profiles_streamed_from(&self) -> Option<u64> {
        let from = self.contact_profiles_streamed_from.load(Ordering::Acquire);
        (from != 0).then_some(from)
    }

    sync_controls!();

    /// Start the background sync loop. Idempotent — calling while
    /// already running is a no-op.
    pub fn start(self: Arc<Self>) {
        start_sync_loop(self, NonZeroUsize::new(DASHPAY_SYNC_STACK_BYTES), "dashpay");
    }

    /// Stop the background sync loop. No-op if not running.
    pub fn stop(&self) {
        self.sync.cancel_loop();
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

    /// Run one DashPay sync pass across every registered wallet.
    ///
    /// Iterates **every** wallet in the snapshot (token registry is not
    /// consulted), calling `dashpay_sync()` per wallet. Errors are
    /// logged and recorded in the summary but never abort the sweep.
    pub async fn sync_now(&self) -> DashPaySyncSummary {
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return DashPaySyncSummary::default();
        };

        let mut summary = DashPaySyncSummary::default();
        let profiles_streamed_from = self.contact_profiles_streamed_from();
        for (&wallet_id, wallet) in self.wallets.load_full().iter() {
            // Log-and-continue per wallet: one wallet's failure must not
            // abort DashPay sync for the others.
            let outcome = match Self::sync_wallet_dashpay(wallet, profiles_streamed_from).await {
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

    /// Run only the contact-profile sweep, for every registered wallet: the
    /// pass a stream match of a contact's profile asks for. Returns how many
    /// cached contact profiles changed, `0` too when another pass holds the
    /// slot; that pass, or the next one, reads what is due.
    pub(crate) async fn sync_contact_profiles_now(&self) -> u32 {
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return 0;
        };
        let profiles_streamed_from = self.contact_profiles_streamed_from();
        let mut changed = 0u32;
        for (&wallet_id, wallet) in self.wallets.load_full().iter() {
            match wallet
                .identity()
                .dashpay()
                .sync_contact_profiles_streamed_from(profiles_streamed_from)
                .await
            {
                Ok(written) => changed = changed.saturating_add(written),
                Err(e) => tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "DashPay contact-profile sync failed"
                ),
            }
        }
        changed
    }

    async fn sync_wallet_dashpay(
        wallet: &PlatformWallet,
        profiles_streamed_from: Option<u64>,
    ) -> WalletResult<()> {
        let dashpay = wallet.identity().dashpay();
        let wallet_id = wallet.wallet_id();

        let contact_result = dashpay.sync_contact_requests().await;
        if let Err(e) = &contact_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contact-request sync failed; continuing to profile sync"
            );
        }

        let profile_result = dashpay.sync_profiles().await;
        if let Err(e) = &profile_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay profile sync failed"
            );
        }

        if let Err(e) = dashpay
            .sync_contact_profiles_streamed_from(profiles_streamed_from)
            .await
        {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contact-profile sync failed"
            );
        }

        if let Err(e) = dashpay.sync_contact_infos().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contactInfo sync failed"
            );
        }

        if let Err(e) = dashpay.reconcile_incoming_payments().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay incoming-payment reconcile failed"
            );
        }

        let reconstruct_result = dashpay.reconcile_sent_payments_from_tx_history().await;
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
        if let Err(e) = dashpay.reconcile_dashpay_rescan().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay rescan reconcile failed"
            );
        }

        let confirm_result = dashpay.reconcile_sent_payments().await;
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

    async fn due_pass(&self) {
        self.sync_contact_profiles_now().await;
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
