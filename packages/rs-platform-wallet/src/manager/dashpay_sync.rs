//! Periodic DashPay (contact-request + profile) sync coordinator.
//!
//! Folds the DashPay refresh into the recurring background loop, alongside
//! the platform-address, identity-token, and shielded coordinators. Before
//! this, contact requests and DashPay profiles only refreshed when the host
//! explicitly called the FFI sync entry point; there was no background DashPay
//! refresh at all.
//!
//! **Wallet-driven, not registry-driven — by design.** This coordinator is a
//! sibling of [`PlatformAddressSyncManager`](super::platform_address_sync::PlatformAddressSyncManager):
//! it holds the same `wallets` map, snapshots the wallet `Arc`s under a read
//! guard each sweep, and refreshes **every** wallet. It deliberately does NOT
//! extend [`IdentitySyncManager`](super::identity_sync::IdentitySyncManager):
//! that one is token-registry-driven and skips identities with no watched
//! tokens, so a DashPay-only identity would never sync under its gating.
//!
//! **The DashPay sync orchestration lives here**, in the coordinator
//! ([`DashPaySyncManager::sync_wallet_dashpay`]): the per-wallet refresh
//! sequences the six DashPay steps (contact requests → own profiles → contact
//! profiles → contactInfo → incoming/sent payment reconciles). Each step is an
//! `IdentityWallet` domain operation (which also has standalone on-demand FFI
//! callers); the coordinator owns only the *sequencing* and the log-and-continue
//! policy.
//!
//! Each pass:
//! 1. Snapshots the wallet map (short read lock, no await while held).
//! 2. Runs [`sync_wallet_dashpay`](DashPaySyncManager::sync_wallet_dashpay) per wallet.
//! 3. Stores the pass timestamp.
//!
//! **Error semantics: log-and-continue per wallet.** A failing per-wallet
//! refresh is logged and recorded in the pass summary; it never aborts the
//! sweep across the other wallets. Within a wallet the six steps run
//! independently — one step's failure doesn't skip the rest — and the
//! per-*identity* continue (so one identity's fetch failure doesn't abort the
//! others within a step) lives inside the steps themselves.
//!
//! `sync_now` is re-entrant-safe: if a pass is already running, calling
//! `sync_now` again returns an empty summary immediately (the caller
//! can check `is_syncing()` to distinguish). Shutdown drains an
//! in-flight pass via [`quiesce`](DashPaySyncManager::quiesce), exactly
//! like the address-sync coordinator.
//!
//! Not auto-started. Call [`DashPaySyncManager::start`] once the
//! wallets are registered and the SDK is connected. The on-demand FFI
//! entry points stay available for pull-to-refresh.

use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;

use super::sync_control::{sync_api, SyncControl};
use crate::error::PlatformWalletError;
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Default cadence for the DashPay sync loop.
///
/// Matches Android's `PlatformSyncService` 15s ticker so new contact
/// requests, profiles, and payments surface within ~15s. The fetch is
/// incremental (high-water cursor + overlap) and profiles are throttled by
/// their own refresh window, so the tighter cadence does not multiply DAPI
/// traffic by 4. Tunable at runtime via [`DashPaySyncManager::set_interval`].
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 15;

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
    control: SyncControl,
}

impl DashPaySyncManager {
    pub fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            wallets,
            control: SyncControl::new(
                registry,
                WalletWorker::DashPaySync,
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
        }
    }

    sync_api!();

    /// Stop the background sync loop. No-op if not running.
    ///
    /// **Cancel-only**: requests cancellation and returns immediately. A
    /// pass already inside `sync_now` keeps running to completion,
    /// including its per-wallet persister fan-out. For a real "nothing
    /// is running and nothing more will be persisted" barrier — required
    /// by manager shutdown so the host can free the persister context —
    /// use [`quiesce`](Self::quiesce).
    pub fn stop(&self) {
        self.control.stop();
    }

    /// [`quiesce_within`](Self::quiesce_within) that **keeps sync admission
    /// shut** until the returned guard drops — the barrier a caller needs
    /// when it mutates state a pass touches right after draining.
    ///
    /// `None` means the in-flight pass did not drain within `budget`; the
    /// gate is left closed and the caller must fail closed.
    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        self.control.drain(|| self.stop(), budget).await
    }

    /// Run one DashPay sync pass across every registered wallet.
    ///
    /// If a pass is already in flight, returns an empty summary and
    /// skips — the caller can inspect [`is_syncing`] to distinguish.
    ///
    /// Iterates **every** wallet in the snapshot (token registry is not
    /// consulted), calling `dashpay_sync()` per wallet. Errors are
    /// logged and recorded in the summary but never abort the sweep.
    pub async fn sync_now(&self) -> DashPaySyncSummary {
        let Ok(_slot) = self.control.enter() else {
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

        summary.sync_unix_seconds = self.control.complete(0);

        summary
    }

    /// Run one wallet's comprehensive DashPay refresh. The orchestration lives
    /// here in the sync coordinator; each step is an `IdentityWallet` domain
    /// operation (each also has its own standalone on-demand FFI caller).
    ///
    /// The six steps run **independently** (log-and-continue) so a failure in
    /// one does not skip the others. Four of them surface their first error
    /// once every step has run, so the sweep can record this wallet as failed:
    /// the two network *fetch* steps (`sync_contact_requests`,
    /// `sync_profiles`), plus the two sent-payment reconciles, whose only
    /// failure mode is a permanently unreadable persisted record — a store
    /// fault the host has to hear about, not a display gap. The display-only
    /// steps (contact profiles, contactInfo, the incoming reconcile, the
    /// rescan backfill) never fail the pass. Contact requests run first so
    /// freshly established contacts' accounts are registered before the
    /// incoming-payment reconcile.
    async fn sync_wallet_dashpay(
        &self,
        wallet: &Arc<PlatformWallet>,
    ) -> Result<(), PlatformWalletError> {
        let identity = wallet.identity();
        let wallet_id = wallet.wallet_id();

        // Contact requests first — may establish new contacts.
        let contact_result = identity.dashpay().sync_contact_requests().await;
        if let Err(e) = &contact_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contact-request sync failed; continuing to profile sync"
            );
        }

        // Own-identity profiles — attempted even if the contact step failed.
        let profile_result = identity.dashpay().sync_profiles().await;
        if let Err(e) = &profile_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay profile sync failed"
            );
        }

        // Contact profiles (established contacts + pending senders) for the UI.
        // Distinct target set/cache from own profiles; display-only.
        if let Err(e) = identity.dashpay().sync_contact_profiles().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contact-profile sync failed"
            );
        }

        // contactInfo (alias/note/hidden) — cross-device metadata.
        if let Err(e) = identity.dashpay().sync_contact_infos().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay contactInfo sync failed"
            );
        }

        // Local-only: derive missing `Received` entries from receival-account
        // UTXOs. After the contact step so newly established accounts exist.
        if let Err(e) = identity.dashpay().reconcile_incoming_payments().await {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay incoming-payment reconcile failed"
            );
        }

        // Local-only: rebuild missing `Sent` entries from persisted
        // wallet transaction history + the contact external-account
        // address pools. Runs after the incoming reconcile so an
        // existing received entry under the txid wins the dedup guard.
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

        // Local-only: confirm `Pending` `Sent` payments the persisted core
        // record reports final (mined or InstantSend-locked).
        let confirm_result = identity.dashpay().reconcile_sent_payments().await;
        if let Err(e) = &confirm_result {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "DashPay sent-payment reconcile failed"
            );
        }

        // Surface the first error (if any); every step above has already run,
        // so reporting one costs the others nothing.
        contact_result?;
        profile_result?;
        reconstruct_result?;
        confirm_result?;
        Ok(())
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
