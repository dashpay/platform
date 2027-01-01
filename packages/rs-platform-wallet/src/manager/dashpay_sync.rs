//! Periodic DashPay (contact-request + profile) sync coordinator. It is also the loop that reads
//! the credit balance and keys of the wallets' identities, on a timer and when a state
//! transition match says they may have changed.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;
use dpp::prelude::Identifier;
use tokio::time::Instant;

use crate::error::PlatformWalletError;
use crate::manager::sync_loop::{
    start_sync_loop, sync_controls, Admission, SyncCoordinator, SyncLoop,
};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::identity::network::FoldStoreFailure;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::WalletResult;

/// Default cadence for the DashPay sync loop.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 15;

const DASHPAY_SYNC_STACK_BYTES: usize = 8 * 1024 * 1024;

/// How often a pass reads the credit balance and the revision of every identity the wallets
/// own, whether or not anything reported a change, while a stream reports what those
/// identities do. It is the only read that shows what no state transition match reports: a fee
/// paid for a transition that failed, a refund, sale proceeds, a reward. Without a stream
/// nothing is read on a timer, as before there was one: the app reads when it wants to.
pub(crate) const IDENTITY_READ_INTERVAL: Duration = Duration::from_secs(120);

/// A read of one identity that a state transition match asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct IdentityRead {
    /// Read its keys too, not only its credit balance and revision.
    pub(crate) keys: bool,
    /// The block the match is of. A read proved below it has not seen what the match
    /// reported, and leaves the read owed.
    pub(crate) changed_at: u64,
}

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
    /// The reads of an identity that state transition matches asked for and no pass has made
    /// yet. Several matches of one identity make one entry, and so one read.
    identities_due: std::sync::Mutex<BTreeMap<Identifier, IdentityRead>>,
    /// When a pass last read every identity.
    identities_read_at: std::sync::Mutex<Option<Instant>>,
    /// Whether a working stream reports what the wallets' own identities sign and receive, as
    /// the state transition watch last said.
    own_identities_streamed: AtomicBool,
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
            identities_due: Default::default(),
            identities_read_at: Default::default(),
            own_identities_streamed: AtomicBool::new(false),
        }
    }

    /// The state transition watch's word on whether a working stream reports what the wallets'
    /// own identities sign and receive. While one does, the timed pass also reads every
    /// identity once per [`IDENTITY_READ_INTERVAL`].
    pub(crate) fn set_own_identities_streamed(&self, streamed: bool) {
        self.own_identities_streamed
            .store(streamed, Ordering::Release);
    }

    fn identities_due(&self) -> std::sync::MutexGuard<'_, BTreeMap<Identifier, IdentityRead>> {
        self.identities_due
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Ask for a read of `identity_id`'s credit balance and revision, and with `keys` of its
    /// keys, outside the timed pass: the caller then wakes the loop with
    /// [`StreamTrigger::wake_for_due`](crate::manager::sync_loop::StreamTrigger::wake_for_due).
    /// A state transition match asks, with the block it is of. Reads asked for before a pass
    /// made them are merged, so matches that come close together make one read. A read proved
    /// below `changed_at` has not seen what the match reported and stays owed.
    ///
    /// A balance the wallet already holds proved at `changed_at` or above is not read again:
    /// whatever stored it, this wallet's own send included, has seen the block of the match.
    pub(crate) fn mark_identity_due(&self, identity_id: Identifier, keys: bool, changed_at: u64) {
        let mut due = self.identities_due();
        let read = due.entry(identity_id).or_default();
        read.keys |= keys;
        read.changed_at = read.changed_at.max(changed_at);
    }

    #[cfg(test)]
    pub(crate) fn identities_marked_due(&self) -> BTreeMap<Identifier, IdentityRead> {
        self.identities_due().clone()
    }

    #[cfg(test)]
    pub(crate) fn forget_identities_marked_due(&self) {
        self.identities_due().clear();
    }

    /// Make the identity reads marked as due. One that fails, or is proved below the block of
    /// the match that asked for it, stays marked for the next pass, and so does every read a
    /// caller that drops this pass leaves unmade.
    async fn read_due_identities(&self) {
        let due = self.identities_due().clone();
        for (identity_id, read) in due {
            if !read.keys
                && self
                    .holds_balance_proved_at(&identity_id, read.changed_at)
                    .await
            {
                self.settle_identity_read(&identity_id, read);
                continue;
            }
            let (proved_at, keys) = self.read_identity(&identity_id, read.keys).await;
            if proved_at.is_some_and(|proved_at| proved_at >= read.changed_at) {
                self.settle_identity_read(&identity_id, read);
            } else if keys {
                // The balance may be stored already, at the block of the match: without this the
                // next pass would take the read for made and never read the keys.
                self.mark_identity_due(identity_id, true, read.changed_at);
            }
        }
    }

    /// `read` was made: forget it, unless a match asked for more of the identity meanwhile.
    fn settle_identity_read(&self, identity_id: &Identifier, read: IdentityRead) {
        let mut due = self.identities_due();
        if due.get(identity_id) == Some(&read) {
            due.remove(identity_id);
        }
    }

    /// Whether a wallet holds a credit balance of `identity_id` proved at `height` or above.
    async fn holds_balance_proved_at(&self, identity_id: &Identifier, height: u64) -> bool {
        for wallet in self.wallets.load_full().values() {
            let wallets = wallet.wallet_manager().read().await;
            let proved_at = wallets
                .get_wallet_info(&wallet.wallet_id())
                .and_then(|info| {
                    info.identity_manager
                        .wallet_identity(&wallet.wallet_id(), identity_id)
                })
                .and_then(|managed| managed.last_updated_balance_block_time);
            if proved_at.is_some_and(|proved_at| proved_at.height >= height) {
                return true;
            }
        }
        false
    }

    /// While a stream reports what the wallets' identities do, once per
    /// [`IDENTITY_READ_INTERVAL`]: read the credit balance and revision of every identity the
    /// wallets own, and the keys of one whose revision moved.
    async fn read_every_identity_when_due(&self) {
        if !self.own_identities_streamed.load(Ordering::Acquire) {
            return;
        }
        {
            let mut read_at = self
                .identities_read_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if read_at.is_some_and(|at| at.elapsed() < IDENTITY_READ_INTERVAL) {
                return;
            }
            *read_at = Some(Instant::now());
        }
        for wallet in self.wallets.load_full().values() {
            let identity_ids = {
                let wallets = wallet.wallet_manager().read().await;
                let Some(info) = wallets.get_wallet_info(&wallet.wallet_id()) else {
                    continue;
                };
                info.identity_manager
                    .wallet_identity_ids(&wallet.wallet_id())
            };
            for identity_id in identity_ids {
                self.read_identity(&identity_id, false).await;
            }
        }
    }

    /// Read the credit balance and revision of `identity_id` in the wallet that owns it, and
    /// its keys when `keys` is asked for or Platform holds a later revision. Returns the lowest
    /// height the answers were proved at (`u64::MAX` when no loaded wallet owns the identity,
    /// as there is nothing to read, and `None` when a read failed), and whether its keys had to
    /// be read.
    ///
    /// The keys are folded as [`IdentityWallet::refresh_identity`] folds them: a key the wallet
    /// did not hold is stored without a derivation breadcrumb, and a key it held keeps the one
    /// it has. Another device may have added a key this wallet cannot derive, and nothing here
    /// has the seed to check: the next `refresh_identity` that can read the seed does.
    ///
    /// [`IdentityWallet::refresh_identity`]: crate::wallet::identity::network::IdentityWallet::refresh_identity
    async fn read_identity(&self, identity_id: &Identifier, keys: bool) -> (Option<u64>, bool) {
        for wallet in self.wallets.load_full().values() {
            let identity = wallet.identity();
            let (revision_ahead, mut proved_at) =
                match identity.refresh_balance_and_revision(identity_id).await {
                    Ok(read) => read,
                    Err(PlatformWalletError::IdentityNotFound(_)) => continue,
                    Err(error) => {
                        tracing::warn!(identity = %identity_id, %error,
                            "Reading an identity's balance and revision failed");
                        return (None, keys);
                    }
                };
            let keys = keys || revision_ahead;
            if keys {
                match identity
                    .fetch_and_fold_identity(identity_id, FoldStoreFailure::Return)
                    .await
                {
                    Ok((_, keys_proved_at)) => proved_at = proved_at.min(keys_proved_at),
                    Err(error) => {
                        tracing::warn!(identity = %identity_id, %error,
                            "Reading an identity's keys failed");
                        return (None, keys);
                    }
                }
            }
            return (Some(proved_at), keys);
        }
        (Some(u64::MAX), keys)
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
        self.read_due_identities().await;
        self.read_every_identity_when_due().await;

        let now = SyncLoop::unix_now();
        summary.sync_unix_seconds = now;
        self.sync.record_completed(now);

        summary
    }

    /// Run only what state transition matches marked as due: the
    /// contact-profile sweep, for every registered wallet, and the identity
    /// reads ([`Self::mark_identity_due`]). Returns how many cached contact
    /// profiles changed, `0` too when another pass holds the slot; that
    /// pass, or the next one, reads what is due.
    pub(crate) async fn read_due_now(&self) -> u32 {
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
        self.read_due_identities().await;
        changed
    }

    async fn sync_wallet_dashpay(
        wallet: &PlatformWallet,
        profiles_streamed_from: Option<u64>,
    ) -> WalletResult<()> {
        let dashpay = wallet.identity().dashpay();
        let wallet_id = wallet.wallet_id();
        wallet.identity().save_owed_identity_records().await;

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
        self.read_due_now().await;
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
