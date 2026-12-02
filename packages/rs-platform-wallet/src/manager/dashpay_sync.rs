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

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::{ThreadRegistry, WorkerConfig};
use dpp::prelude::Identifier;
use tokio::sync::watch;

use crate::error::PlatformWalletError;
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::transition_watch::{watch_contact_requests, SdkTransitions};
use crate::manager::{
    coordinator_worker_config, QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET,
};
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

/// Stack size for the DashPay sync loop's OS thread.
///
/// DashPay sync verifies GroveDB *document-query* proofs (contactRequest /
/// profile fetches), whose recursive `verify_layer_proof_v1` descent
/// overflows the platform default thread stack (SIGBUS on the stack guard,
/// observed on-device 2026-06-12). The sibling sync loops survive on the
/// default only because their proofs are shallower. Matches the FFI worker
/// convention (`runtime.rs` WORKER_STACK_BYTES) since `Handle::block_on`
/// polls the future on the registry's worker thread.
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
    /// The lifecycle shared with the sibling coordinators: the
    /// registry-owned loop thread (spawned with the deep-stack config
    /// below), the `is_syncing` slot, the last-pass timestamp, and the
    /// admission gate. `sync_now` bails (after taking the slot) when the
    /// gate is closed — by a [`quiesce`](Self::quiesce) draining an
    /// in-flight pass, by a [`QuiesceGuard`] holder mutating state, or
    /// terminally once shutdown seals it — so once a drain observes
    /// `is_syncing == false` no further pass can start, giving shutdown a
    /// real "no more host-visible persister stores" barrier that
    /// cancel-only [`stop`](Self::stop) does not provide.
    sync: SyncLoop,
    /// The network the contact request watcher subscribes on.
    sdk: Arc<dash_sdk::Sdk>,
    /// Owns the contact request watcher's thread, as it owns the loop's.
    registry: Arc<ThreadRegistry<WalletWorker>>,
    /// The identities of every wallet as the latest pass found them: the
    /// ones the contact request watcher subscribes for.
    watched_identities: watch::Sender<BTreeSet<Identifier>>,
    /// Held by [`start`](Self::start) and [`stop`](Self::stop), so the
    /// loop and the watcher are started and cancelled as a pair: an
    /// overlapping start and stop cannot leave one running without the
    /// other.
    lifecycle: Mutex<()>,
}

impl DashPaySyncManager {
    pub fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        sdk: Arc<dash_sdk::Sdk>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            wallets,
            sync: SyncLoop::new(
                WalletWorker::DashPaySync,
                Arc::clone(&registry),
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
            sdk,
            registry,
            watched_identities: watch::Sender::new(BTreeSet::new()),
            lifecycle: Mutex::new(()),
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
    ///
    /// The loop runs on a dedicated OS thread, not on a tokio worker,
    /// because the SDK futures driven by `dashpay_sync` are `!Send` (the
    /// gRPC client state inside the SDK isn't `Send + Sync`), so they
    /// can't ride on `tokio::spawn`, which demands `Future: Send +
    /// 'static`. We use [`tokio::runtime::Handle::block_on`] so the
    /// future still has access to the main runtime's reactor for network
    /// I/O — only the polling thread is dedicated. Mirrors the address-
    /// and identity-sync coordinators.
    ///
    /// The first pass runs immediately; subsequent passes fire every
    /// [`interval`](Self::interval), and sooner when the network commits a
    /// contact request for one of the wallets' identities: a watcher
    /// started with the loop asks for a pass then. On a network that
    /// does not serve the subscription the watcher stays quiet and the
    /// interval is all there is.
    ///
    /// **Blocks briefly on restart**: the shared registry synchronously
    /// reaps a still-draining prior-generation thread, spinning up to the
    /// registry reap backstop (default 1 s) before returning. Call it from
    /// the FFI host thread, not an async task.
    pub fn start(self: Arc<Self>) {
        let _lifecycle = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        // Deep stack for the GroveDB proof descent — see
        // [`DASHPAY_SYNC_STACK_BYTES`]. The registry spawns the OS thread
        // with this size and owns the whole lifecycle: teardown latch,
        // cancellation token, thread spawn, and prior-generation reap under
        // one slot lock.
        start_sync_loop(
            Arc::clone(&self),
            NonZeroUsize::new(DASHPAY_SYNC_STACK_BYTES),
            "dashpay",
        );
        // Only beside a running loop: a start the registry refused (teardown
        // or a clear in progress) leaves nothing to wake.
        if self.sync.is_running() {
            Arc::clone(&self).start_contact_request_watch();
        }
    }

    /// Start the watcher that wakes the loop on a committed contact
    /// request. A no-op while one is running.
    fn start_contact_request_watch(self: Arc<Self>) {
        let handle = tokio::runtime::Handle::current();
        let registry = Arc::clone(&self.registry);
        // The watcher verifies proofs too (the block of every match and
        // checkpoint, and the read a live start begins with), so it gets
        // the loop's stack.
        let cfg = WorkerConfig {
            stack_size: NonZeroUsize::new(DASHPAY_SYNC_STACK_BYTES),
            ..coordinator_worker_config()
        };
        registry.start_thread(WalletWorker::ContactRequestWatch, cfg, move |cancel| {
            handle.block_on(watch_contact_requests(
                SdkTransitions(Arc::clone(&self.sdk)),
                self.watched_identities.subscribe(),
                || self.sync.wake(),
                cancel,
            ));
        });
    }

    /// Stop the background sync loop. No-op if not running.
    ///
    /// **Cancel-only**: requests cancellation and returns without waiting
    /// for the loop (a [`start`](Self::start) running at the same moment
    /// is waited for, which is brief). A
    /// pass already inside `sync_now` keeps running to completion,
    /// including its per-wallet persister fan-out. For a real "nothing
    /// is running and nothing more will be persisted" barrier — required
    /// by manager shutdown so the host can free the persister context —
    /// use [`quiesce`](Self::quiesce).
    pub fn stop(&self) {
        let _lifecycle = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        self.sync.cancel_loop();
        self.registry.cancel(WalletWorker::ContactRequestWatch);
        // The next start subscribes for what its first pass finds, not for
        // identities a wallet removed in between may have had.
        self.watched_identities.send_replace(BTreeSet::new());
    }

    /// Cancel the background loop **and wait for any in-flight sync pass
    /// to fully drain** before returning — a real quiescence barrier,
    /// unlike cancel-only [`stop`](Self::stop).
    ///
    /// After this returns, no sync pass is running and none can start
    /// until the next [`start`](Self::start) / `sync_now`, so a caller
    /// that immediately tears the manager down (and frees the host-owned
    /// persister context the FFI handed to us) cannot be raced by a pass
    /// that calls `persister.store(...)` through a now-dangling pointer.
    ///
    /// Mechanism: close the `quiescing` gate so any pass that hasn't yet
    /// taken the `is_syncing` slot bails, cancel the loop, then wait for
    /// `is_syncing` to clear. `is_syncing` is held for the whole pass
    /// including the per-wallet persister fan-out (`sync_now` clears it
    /// only after every wallet's `dashpay_sync` completes), so its
    /// falling edge (with the gate up) is a sound "fully drained"
    /// signal. The gate is reopened before returning so a later
    /// start/sync works normally.
    ///
    /// **Bounded** by `COORDINATOR_DRAIN_BUDGET`: returns `false` if
    /// the in-flight pass did not drain in time — see
    /// `quiesce_within` for the timeout contract.
    #[must_use = "a false return means the pass did NOT drain; the caller must fail closed"]
    pub async fn quiesce(&self) -> bool {
        self.quiesce_within(COORDINATOR_DRAIN_BUDGET).await
    }

    /// [`quiesce`](Self::quiesce) with an explicit drain budget.
    ///
    /// Returns `true` when the drain completed: no pass is running and
    /// none can start until the next `start`/`sync_now`. Returns `false`
    /// when `is_syncing` was still held at the deadline — a pass is
    /// wedged (stalled network / persister / host-callback await). On
    /// that path the `quiescing` gate is deliberately **left closed** so the
    /// wedged pass cannot be followed by a fresh one; the caller must
    /// treat the coordinator as non-clean (shutdown reports it, clear /
    /// reset paths abort fail-closed). A later successful `quiesce`
    /// reopens the gate, as does [`start`](Self::start), the running
    /// loop, or a one-shot `sync_now`, once the wedged pass has released
    /// `is_syncing`.
    pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
        // The guard drops here, reopening the gate — this is the
        // "drain only" flavor.
        self.quiesce_held_within(budget).await.is_some()
    }

    /// [`quiesce_within`](Self::quiesce_within) that **keeps sync admission
    /// shut** until the returned guard drops — the barrier a caller needs
    /// when it mutates state a pass touches right after draining.
    ///
    /// `None` means the in-flight pass did not drain within `budget`; the
    /// gate is left closed and the caller must fail closed.
    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        self.sync.drain(|| self.stop(), budget).await
    }

    /// [`quiesce_within`](Self::quiesce_within) that **seals** the gate:
    /// admission never reopens on this coordinator instance.
    ///
    /// Used by manager shutdown. Reopening there would let a direct
    /// `sync_now` that was already dispatched on a host thread — the FFI
    /// resolves the manager under a shared read guard, so it can be
    /// mid-flight while `destroy` runs — start a fresh pass *after* the
    /// drain concluded and fire persister / completion callbacks through
    /// a context the host has since freed.
    pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
        // Seals before the drain's guard drops, so its Drop cannot reopen.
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

    /// Run one DashPay sync pass across every registered wallet.
    ///
    /// If a pass is already in flight, returns an empty summary and
    /// skips — the caller can inspect [`is_syncing`] to distinguish.
    ///
    /// Iterates **every** wallet in the snapshot (token registry is not
    /// consulted), calling `dashpay_sync()` per wallet. Errors are
    /// logged and recorded in the summary but never abort the sweep.
    pub async fn sync_now(&self) -> DashPaySyncSummary {
        // Bail without running a pass when another one holds the slot, or
        // when a `quiesce()` has closed the gate — so the drain can complete
        // and shutdown gets a true barrier (no further `persister.store(...)`
        // after quiesce returns). The permit holds `is_syncing` until it
        // drops at the end of this function, on panic unwind too, so a
        // failed pass can never wedge `quiesce()`'s drain.
        let Admission::Admitted(_permit) = self.sync.admit() else {
            return DashPaySyncSummary::default();
        };

        let snapshot: Vec<(WalletId, Arc<PlatformWallet>)> = {
            let wallets = self.wallets.load();
            wallets.iter().map(|(id, w)| (*id, Arc::clone(w))).collect()
        };
        self.publish_watched_identities(&snapshot).await;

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

    /// Tell the contact request watcher which identities this pass reads
    /// contact requests for, so it subscribes for the same ones. Read at
    /// the start of every pass, which is where a wallet or identity added
    /// or removed since the pass before shows.
    async fn publish_watched_identities(&self, wallets: &[(WalletId, Arc<PlatformWallet>)]) {
        let mut identities = BTreeSet::new();
        for (wallet_id, wallet) in wallets {
            let wallet_manager = wallet.wallet_manager().read().await;
            if let Some(info) = wallet_manager.get_wallet_info(wallet_id) {
                identities.extend(info.identity_manager.identity_ids());
            }
        }
        self.watched_identities.send_if_modified(|watched| {
            let changed = *watched != identities;
            if changed {
                *watched = identities;
            }
            changed
        });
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
mod tests {
    use super::*;

    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use crate::changeset::{
        ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::PlatformWalletManager;

    // Canonical all-`abandon` BIP-39 test vector. Deterministic, so the
    // wallet id is reproducible across runs.
    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    /// No-op persister: these tests don't need the real persistence
    /// pipeline, just a handle satisfying the manager constructor.
    struct NoopPersister;

    impl PlatformWalletPersistence for NoopPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

    /// Build a manager over a mock SDK. None of the tests below reach
    /// the network: the wallets they register carry zero identities, so
    /// each `dashpay_sync()` iterates an empty identity set and returns
    /// `Ok(())` without issuing a query.
    fn make_manager() -> Arc<PlatformWalletManager<NoopPersister>> {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let persister = Arc::new(NoopPersister);
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        Arc::new(PlatformWalletManager::new(sdk, persister, event_handler))
    }

    /// Register a fresh wallet on the manager and return its id.
    /// `Some(0)` birth height skips the SPV-tip lookup so the test never
    /// consults SPV. A fresh wallet carries no managed identities — so
    /// it carries **zero watched tokens** in the
    /// [`IdentitySyncManager`](crate::manager::identity_sync::IdentitySyncManager)
    /// registry, which is exactly the case that registry-driven DashPay
    /// sync would skip.
    async fn register_test_wallet(manager: &Arc<PlatformWalletManager<NoopPersister>>) -> WalletId {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
        let seed_bytes = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed_bytes,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet registration should succeed");
        wallet.wallet_id()
    }

    /// **The load-bearing assertion.** A recurring DashPay sync pass
    /// must drive `dashpay_sync()` for **every** registered wallet —
    /// including wallets whose identities watch **zero tokens**.
    ///
    /// `IdentitySyncManager`'s registry skips identities with empty token
    /// lists (`identity_sync.rs` filters `!row.tokens.is_empty()`), so a
    /// DashPay coordinator driven off that registry would never sync a
    /// token-less wallet. This test pins that the sweep is **wallet-driven,
    /// not registry-driven**: the wallet is present in the `wallets` map
    /// but absent from the token registry, and the sweep must still visit
    /// it.
    #[tokio::test]
    async fn recurring_pass_syncs_every_wallet_including_zero_token_identities() {
        let manager = make_manager();
        let wallet_id = register_test_wallet(&manager).await;

        // Precondition: the token registry is empty (the wallet has no
        // identities, hence no watched tokens). A registry-driven sweep
        // would have nothing to iterate and would skip this wallet.
        assert_eq!(
            manager.identity_sync().try_queue_depth().unwrap_or(0),
            0,
            "token registry must be empty — this is the case registry-driven DashPay would skip"
        );

        // Run one recurring DashPay sweep.
        let summary = manager.dashpay_sync().sync_now().await;

        // The wallet was swept despite watching zero tokens.
        assert!(
            summary.wallet_results.contains_key(&wallet_id),
            "recurring DashPay sweep must visit every wallet, including zero-token ones"
        );
        assert_eq!(
            summary.success_count(),
            1,
            "the wallet's sync should succeed"
        );
        assert_eq!(summary.error_count(), 0);
        assert!(
            manager.dashpay_sync().last_sync_unix_seconds().is_some(),
            "a completed pass stamps last_sync_unix"
        );
    }

    /// `sync_now` is re-entrant-safe: a second concurrent call returns an
    /// empty summary and does no work while a pass is in flight. We drive
    /// the real `is_syncing` lifecycle directly (the pass body itself is
    /// network-bound and not easily held open in a unit test).
    #[tokio::test]
    async fn sync_now_is_reentrant_safe() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        // Take the `is_syncing` slot exactly as a real pass does, so the
        // concurrent `sync_now` below observes a pass in flight.
        assert!(
            mgr.wedge_sync_slot_for_test(),
            "test should own the is_syncing slot"
        );

        // While the slot is held, `sync_now` must bail with an empty
        // summary rather than running a second overlapping pass.
        let summary = mgr.sync_now().await;
        assert!(
            summary.is_empty(),
            "re-entrant sync_now must return an empty summary"
        );
        assert_eq!(summary.sync_unix_seconds, 0, "0 means no pass ran");
        assert_eq!(mgr.last_sync_unix_seconds(), None);
        assert!(
            mgr.is_syncing(),
            "the losing call must not release the in-flight pass's slot"
        );

        // Release the slot — a subsequent pass works normally.
        mgr.release_sync_slot_for_test();
    }

    /// `quiesce()` must not return while a pass is in flight, and must
    /// return promptly once the pass drains — the shutdown barrier that
    /// guarantees no further `dashpay_sync()`/persister fan-out runs
    /// after the manager is torn down.
    ///
    /// Drives the real `is_syncing` lifecycle: the test takes the slot via
    /// the same `compare_exchange` the real `sync_now` uses and holds it
    /// (standing in for the pass body), then clears it. We assert
    /// `quiesce()` is still pending while the flag is held and completes
    /// after it falls.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quiesce_blocks_until_in_flight_pass_drains() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        // Hold the slot as an in-flight pass would, for exactly as long as
        // the test decides — no timer the test could miss on a loaded runner.
        assert!(
            mgr.wedge_sync_slot_for_test(),
            "test should own the is_syncing slot"
        );

        let quiesce_fut = mgr.quiesce();
        tokio::pin!(quiesce_fut);

        // While the pass holds the slot, quiesce must stay pending, with
        // admission already shut.
        assert!(
            futures::poll!(quiesce_fut.as_mut()).is_pending(),
            "quiesce returned while a pass was in flight"
        );
        assert!(mgr.sync_admission_closed());
        assert!(mgr.is_syncing(), "pass should still be in flight");

        // Once the pass drains, quiesce must return, with admission reopened.
        mgr.release_sync_slot_for_test();
        let drained = tokio::time::timeout(Duration::from_secs(2), quiesce_fut)
            .await
            .expect("quiesce did not return after the pass drained");
        assert!(drained);
        assert!(!mgr.sync_admission_closed());
        assert!(!mgr.is_syncing());
    }

    /// A pass that never drains must NOT hang `quiesce_within` forever:
    /// the drain returns `false` at its deadline and deliberately leaves
    /// the `quiescing` gate closed (so the wedged pass cannot be followed by
    /// a fresh one). A later successful quiesce reopens the gate. This is
    /// the bound that keeps FFI `destroy` from blocking indefinitely on a
    /// stalled network / persister await.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quiesce_within_times_out_and_leaves_gate_up_when_pass_never_drains() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        // Wedge: take the slot exactly as a real pass would and never
        // release it (stands in for a pass stalled in an await).
        assert!(mgr.wedge_sync_slot_for_test());

        let drained = tokio::time::timeout(
            Duration::from_secs(2),
            mgr.quiesce_within(Duration::from_millis(100)),
        )
        .await
        .expect("bounded quiesce must return at its deadline");
        assert!(!drained, "a wedged pass must be reported as non-drained");
        assert!(
            mgr.sync_admission_closed(),
            "gate must stay up after a timed-out drain"
        );

        // Release the wedge; the next quiesce drains and reopens the gate.
        mgr.release_sync_slot_for_test();
        assert!(mgr.quiesce().await);
        assert!(!mgr.sync_admission_closed());
    }

    /// A `sync_now()` invoked while `quiescing` is set must bail without
    /// running the pass — the gate that prevents a pass slipping in
    /// between `quiesce`'s `stop()` and its drain.
    #[tokio::test]
    async fn sync_now_bails_when_quiescing() {
        let manager = make_manager();
        let _wallet_id = register_test_wallet(&manager).await;
        let mgr = manager.dashpay_sync_arc();

        // Raise the gate as an in-flight `quiesce()` would (a drain holds
        // the gate from its first instruction).
        let gate_hold = mgr
            .quiesce_held_within(Duration::from_secs(1))
            .await
            .expect("an idle coordinator must drain immediately");

        let summary = mgr.sync_now().await;

        // Empty summary (the registered wallet was NOT swept), slot
        // released so a later (post-quiesce) pass can still run.
        assert!(summary.is_empty());
        assert!(!mgr.is_syncing());
        drop(gate_hold);
    }

    /// Regression: a `stop()` + quick `start()` must leave the NEW loop
    /// running and cancellable — a stale prior generation's exit epilogue
    /// must not clobber the new generation's cancellation token.
    ///
    /// The failure this pins is a use-after-free across the FFI persister:
    /// if the old loop's exit nulled the new loop's token, `is_running()`
    /// would lie (`false` while the new loop runs) and a shutdown
    /// `stop()`/`quiesce()` would silently no-op while the new loop kept
    /// fanning out `persister.store(...)` through a freed context.
    ///
    /// `stop()` / `is_running()` now route through the shared
    /// `ThreadRegistry`, whose generation-guarded slot enforces this: a
    /// restart reaps the prior generation under the start slot lock and the
    /// prior's epilogue is gen-gated. The registry's own
    /// `generation_match_epilogue_preserves_new_token` test pins the
    /// primitive; this one pins the manager wiring through real
    /// `start()`/`stop()` on live OS-thread loops.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stop_then_quick_start_keeps_new_loop_cancellable() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        // Loop A starts (empty wallet set → each pass is a no-op, no I/O).
        Arc::clone(&mgr).start();
        assert!(mgr.is_running());

        // stop() cancels loop A; the running flag clears immediately.
        mgr.stop();
        assert!(!mgr.is_running(), "stop() clears the running flag at once");

        // Loop B starts before loop A has necessarily drained. The registry
        // reaps the prior generation under the start slot lock and installs a
        // fresh generation, so A's later epilogue cannot clear B's token.
        Arc::clone(&mgr).start();
        assert!(mgr.is_running(), "loop B must be running after the restart");

        // A real shutdown still cancels loop B and joins it cleanly — proof
        // B stayed cancellable after A's stale exit.
        mgr.stop();
        assert!(!mgr.is_running());
        let report = manager.shutdown().await;
        assert!(
            report.all_clean(),
            "clean shutdown after restart: {report:?}"
        );
    }

    /// `set_interval` clamps to >=1s and round-trips through `interval`.
    /// The default matches the documented constant.
    #[tokio::test]
    async fn interval_round_trip() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        assert_eq!(
            mgr.interval(),
            Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS)
        );

        mgr.set_interval(Duration::from_secs(0));
        assert_eq!(mgr.interval(), Duration::from_secs(1));

        mgr.set_interval(Duration::from_secs(120));
        assert_eq!(mgr.interval(), Duration::from_secs(120));
    }

    /// Poll until the coordinator has stamped a completed pass.
    async fn wait_for_a_pass(stamped: impl Fn() -> bool, what: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !stamped() {
            assert!(tokio::time::Instant::now() < deadline, "{what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Admission stays shut for as long as the drain's guard is held and
    /// is restored when it drops.
    #[tokio::test]
    async fn should_bar_passes_until_the_quiesce_guard_drops() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        let guard = mgr
            .quiesce_held_within(Duration::from_secs(1))
            .await
            .expect("an idle coordinator must drain immediately");
        assert!(mgr.sync_admission_closed());

        assert!(mgr.sync_now().await.is_empty());
        assert_eq!(
            mgr.last_sync_unix_seconds(),
            None,
            "no pass may run while the guard is held"
        );
        assert!(!mgr.is_syncing(), "the slot must be released on the bail");

        drop(guard);

        assert!(!mgr.sync_admission_closed());
        mgr.sync_now().await;
        assert!(mgr.last_sync_unix_seconds().is_some());
    }

    /// Overlapping holders compose: the gate reopens only when the last
    /// guard drops.
    #[tokio::test]
    async fn should_reopen_admission_only_after_the_last_quiesce_guard_drops() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        let outer = mgr
            .quiesce_held_within(Duration::from_secs(1))
            .await
            .expect("drain");
        let inner = mgr
            .quiesce_held_within(Duration::from_secs(1))
            .await
            .expect("drain");

        drop(inner);
        assert!(
            mgr.sync_admission_closed(),
            "the outer holder is still mutating; admission must stay shut"
        );

        drop(outer);
        assert!(!mgr.sync_admission_closed());
    }

    /// The shutdown drain seals the gate: no later pass or drain reopens
    /// it.
    #[tokio::test]
    async fn should_never_reopen_admission_after_a_sealed_quiesce() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        assert!(mgr.quiesce_sealed_within(Duration::from_secs(1)).await);
        assert!(mgr.sync_admission_closed(), "seal must leave the gate shut");

        assert!(mgr.sync_now().await.is_empty());
        assert_eq!(mgr.last_sync_unix_seconds(), None);

        assert!(mgr.quiesce().await);
        assert!(mgr.sync_admission_closed());
        assert!(mgr.sync_now().await.is_empty());
        assert_eq!(mgr.last_sync_unix_seconds(), None);
        assert!(!mgr.is_syncing());
    }

    /// A sealed drain that times out still seals, and reports non-drained.
    #[tokio::test]
    async fn should_seal_admission_even_when_the_sealed_quiesce_times_out() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();
        assert!(mgr.wedge_sync_slot_for_test());

        assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);

        mgr.release_sync_slot_for_test();
        assert!(mgr.sync_now().await.is_empty());
        assert!(
            mgr.sync_admission_closed(),
            "a sealed gate survives the drained-latch reopen"
        );
        assert_eq!(mgr.last_sync_unix_seconds(), None);
    }

    /// A loop started behind a pass a timed-out drain gave up on runs no
    /// pass while that one is wedged, and resumes once it drains.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_resume_passes_once_the_wedged_pass_drains_after_start() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        assert!(mgr.wedge_sync_slot_for_test());
        assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
        assert!(
            mgr.sync_admission_closed(),
            "timed-out drain latches the gate"
        );

        // The loop's first attempt loses the slot CAS to the wedge; it then
        // polls at `LATCHED_RETRY_INTERVAL`, not the 15 s default.
        Arc::clone(&mgr).start();
        assert!(mgr.is_running());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            mgr.sync_admission_closed(),
            "gate stays latched while wedged"
        );
        assert_eq!(
            mgr.last_sync_unix_seconds(),
            None,
            "no pass may run behind a wedged one"
        );

        mgr.release_sync_slot_for_test();
        wait_for_a_pass(
            || mgr.last_sync_unix_seconds().is_some(),
            "loop never resumed passes after the wedged pass drained",
        )
        .await;
        assert!(!mgr.sync_admission_closed(), "latch is cleared");

        mgr.stop();
        assert!(mgr.quiesce().await);
    }

    /// The wedged pass is already gone when `start()` runs: the start
    /// itself clears the latch.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_reopen_a_latched_gate_on_start_when_the_wedged_pass_is_gone() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        assert!(mgr.wedge_sync_slot_for_test());
        assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
        mgr.release_sync_slot_for_test();
        assert!(
            mgr.sync_admission_closed(),
            "latch outlives the wedged pass"
        );

        Arc::clone(&mgr).start();
        assert!(!mgr.sync_admission_closed(), "start clears a stale latch");

        wait_for_a_pass(
            || mgr.last_sync_unix_seconds().is_some(),
            "loop never ran a pass after start cleared the latch",
        )
        .await;

        mgr.stop();
        assert!(mgr.quiesce().await);
    }

    /// A one-shot `sync_now` with no loop running clears a latch whose
    /// wedged pass has drained, and not one whose pass is still wedged.
    #[tokio::test]
    async fn should_reopen_a_drained_latch_on_sync_now() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        assert!(mgr.wedge_sync_slot_for_test());
        assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
        assert!(mgr.sync_now().await.is_empty());
        assert_eq!(mgr.last_sync_unix_seconds(), None, "bails behind the wedge");
        assert!(mgr.sync_admission_closed(), "latch stays while wedged");

        mgr.release_sync_slot_for_test();
        mgr.sync_now().await;
        assert!(
            mgr.last_sync_unix_seconds().is_some(),
            "a direct pass runs once the wedged pass is gone"
        );
        assert!(
            !mgr.sync_admission_closed(),
            "the direct pass cleared the latch"
        );
    }

    /// The first pass runs as soon as the loop starts, not one interval
    /// later (the default interval is far longer than the wait here).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_run_first_pass_immediately_after_start() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        Arc::clone(&mgr).start();
        wait_for_a_pass(
            || mgr.last_sync_unix_seconds().is_some(),
            "the loop never ran its first pass",
        )
        .await;

        mgr.stop();
        assert!(mgr.quiesce().await);
    }

    /// A refused `sync_now` behind a closed gate leaves no timestamp, in
    /// the summary or on the coordinator.
    #[tokio::test]
    async fn should_not_stamp_sync_now_refused_by_a_shut_gate() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();
        let _guard = mgr
            .quiesce_held_within(Duration::from_secs(1))
            .await
            .expect("drain");

        let summary = mgr.sync_now().await;

        assert_eq!(summary.sync_unix_seconds, 0);
        assert_eq!(mgr.last_sync_unix_seconds(), None);
    }

    /// A pass that ran stamps the summary and the coordinator alike.
    #[tokio::test]
    async fn should_stamp_a_completed_pass() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        let summary = mgr.sync_now().await;

        assert_ne!(summary.sync_unix_seconds, 0);
        assert_eq!(
            mgr.last_sync_unix_seconds(),
            Some(summary.sync_unix_seconds)
        );
        assert!(!mgr.is_syncing());
    }

    /// `start()` on a running loop is a no-op: the loop keeps running, one
    /// `stop()` cancels it, and shutdown joins it cleanly.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn should_ignore_start_when_loop_is_running() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        Arc::clone(&mgr).start();
        assert!(mgr.is_running());

        Arc::clone(&mgr).start();
        assert!(mgr.is_running());

        mgr.stop();
        assert!(!mgr.is_running(), "one stop cancels the only loop");
        let report = manager.shutdown().await;
        assert!(report.all_clean(), "clean join: {report:?}");
        assert_eq!(report.detached, 0, "no second loop thread was left behind");
    }
}
