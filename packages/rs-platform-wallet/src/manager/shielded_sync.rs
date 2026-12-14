//! Periodic shielded (Orchard) note sync coordinator. Spends are
//! detected during the note scan (scan-based nullifier matching),
//! so there is no separate nullifier-sync pass.
//!
//! Mirrors [`PlatformAddressSyncManager`](super::platform_address_sync::PlatformAddressSyncManager):
//! drives a single
//! [`NetworkShieldedCoordinator::sync`](crate::wallet::shielded::NetworkShieldedCoordinator::sync)
//! pass on a fixed cadence and emits a summary event so UI and
//! persistence layers can react. The coordinator pass itself
//! covers every wallet registered on the network in a single
//! SDK fetch (see the coordinator's module docs).
//!
//! Empty-coordinator handling: if shielded support hasn't been
//! configured (no [`configure_shielded`] call has run yet), sync
//! passes return an empty summary — no wallet on this manager
//! can have shielded state until the coordinator exists, so
//! iterating wallets here would just produce noise.
//!
//! Not auto-started. Call [`ShieldedSyncManager::start`] once
//! shielded support has been configured and at least one wallet
//! has bound.
//!
//! Feature-gated behind `shielded` — when the feature is off,
//! the whole module is omitted from the build.
//!
//! [`configure_shielded`]: crate::manager::PlatformWalletManager::configure_shielded

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use dash_async::ThreadRegistry;

use crate::events::PlatformEventManager;
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedSyncSummary};

/// Default cadence — 60s. Shielded sync is heavier than address sync
/// (chunked at 2048 entries with trial decryption per entry), so this
/// is conservative compared to the 15s address-sync cadence.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

/// Outcome of syncing a single wallet in a shielded sync pass.
///
/// Not `Clone` because `ShieldedSyncSummary` carries the underlying
/// `dash_sdk` result types that aren't `Clone` either. Consumers
/// receive it by reference through the event-manager dispatch.
#[derive(Debug)]
pub enum WalletShieldedOutcome {
    /// Successful sync. Carries the per-wallet sync summary
    /// (`new_notes`, `total_scanned`, `newly_spent`, current `balance`).
    Ok(ShieldedSyncSummary),
    /// Either the wallet has no bound shielded sub-wallet (skipped) or
    /// the sync failed. The string is empty for "skipped" and carries
    /// an error message otherwise.
    Skipped,
    /// Error message from a failed sync.
    Err(String),
}

impl WalletShieldedOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, WalletShieldedOutcome::Ok(_))
    }

    pub fn is_skipped(&self) -> bool {
        matches!(self, WalletShieldedOutcome::Skipped)
    }
}

/// Summary of one full shielded sync pass across every registered
/// wallet.
#[derive(Debug, Default)]
pub struct ShieldedSyncPassSummary {
    /// Per-wallet outcomes keyed by `WalletId`. Wallets without a
    /// bound shielded sub-wallet appear as
    /// [`WalletShieldedOutcome::Skipped`] so consumers can distinguish
    /// "no shielded wallet here" from "sync errored".
    pub wallet_results: BTreeMap<WalletId, WalletShieldedOutcome>,
    /// Unix seconds at which the pass completed. `0` means "no pass
    /// ran" (e.g. a concurrent pass was already in flight and we
    /// skipped).
    pub sync_unix_seconds: u64,
}

impl ShieldedSyncPassSummary {
    pub fn is_empty(&self) -> bool {
        self.wallet_results.is_empty()
    }

    pub fn success_count(&self) -> usize {
        self.wallet_results.values().filter(|o| o.is_ok()).count()
    }

    pub fn skipped_count(&self) -> usize {
        self.wallet_results
            .values()
            .filter(|o| o.is_skipped())
            .count()
    }

    pub fn error_count(&self) -> usize {
        self.wallet_results.len() - self.success_count() - self.skipped_count()
    }
}

/// Periodic shielded sync coordinator.
///
/// Holds a handle to the same `coordinator_slot` owned by
/// [`PlatformWalletManager`](super::PlatformWalletManager) (via
/// `Arc`), so wallets bound after `start` are picked up on the
/// next tick without any re-registration (the network-scoped
/// coordinator iterates its own registry).
///
/// Each pass:
/// 1. Snapshots the coordinator `Arc` (short read lock, no
///    `.await` while held).
/// 2. Calls [`NetworkShieldedCoordinator::sync`] once — the
///    coordinator handles the union of every registered
///    subwallet's IVK in a single SDK fetch.
/// 3. Stores the pass timestamp.
/// 4. Dispatches
///    [`PlatformEventManager::on_shielded_sync_completed`].
///
/// `sync_now` is re-entrant-safe: if a pass is already running,
/// calling `sync_now` again returns an empty summary
/// immediately.
pub struct ShieldedSyncManager {
    event_manager: Arc<PlatformEventManager>,
    /// Network-scoped shielded coordinator slot, shared with the
    /// owning `PlatformWalletManager`. Sync passes route through
    /// `coordinator.sync(force, &pass_cancel)` — under the
    /// manager-owned pass token — whenever the slot is populated;
    /// an empty slot returns an empty pass summary (no wallets
    /// can be shielded-bound without `configure_shielded` having
    /// run first, so an empty slot guarantees no shielded state
    /// exists).
    coordinator_slot: Arc<RwLock<Option<Arc<NetworkShieldedCoordinator>>>>,
    /// The lifecycle shared with the sibling coordinators: the
    /// registry-owned loop thread (whose per-key clearing latch bars a
    /// (re)start mid `clear_shielded`), the `is_syncing` slot, the
    /// last-pass timestamp, and the admission gate. `sync_now` /
    /// `sync_wallet` bail (after taking the slot) when the gate is closed
    /// — by a [`quiesce`](Self::quiesce) draining an in-flight pass, by a
    /// [`QuiesceGuard`] holder mutating state, or terminally once shutdown
    /// seals it — so once a drain observes `is_syncing == false` no
    /// further pass can start, giving Clear / stop a real "no more
    /// host-visible mutations" barrier that cancel-only
    /// [`stop`](Self::stop) does not provide.
    sync: SyncLoop,
    /// Parent of the cancellation token every pass runs under. The
    /// manager owns it rather than reusing the loop's registry token so a
    /// pass dispatched directly from a host thread (`sync_now(true)`,
    /// `sync_wallet`) is cancellable too: [`stop`](Self::stop) cancels the
    /// current parent and rotates in a fresh one, so passes started after
    /// the stop are not born cancelled. Held only for a handful of
    /// instructions, never across an `.await`.
    pass_cancel: std::sync::Mutex<CancellationToken>,
}

impl ShieldedSyncManager {
    pub fn new(
        event_manager: Arc<PlatformEventManager>,
        coordinator_slot: Arc<RwLock<Option<Arc<NetworkShieldedCoordinator>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            event_manager,
            coordinator_slot,
            sync: SyncLoop::new(
                WalletWorker::ShieldedSync,
                registry,
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
            pass_cancel: std::sync::Mutex::new(CancellationToken::new()),
        }
    }

    /// A child of the current pass-cancellation parent. Fires when
    /// [`stop`](Self::stop) runs before the pass that took it finishes.
    pub(crate) fn pass_token(&self) -> CancellationToken {
        self.pass_cancel
            .lock()
            .expect("shielded pass-cancel mutex poisoned")
            .child_token()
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
    /// Runs on a dedicated OS thread, not on a tokio worker, because
    /// the underlying `dash-sdk` shielded-sync future is `!Send` (the
    /// GRPC client state isn't `Send + Sync`). Same trade-off as
    /// [`PlatformAddressSyncManager::start`](super::platform_address_sync::PlatformAddressSyncManager::start).
    ///
    /// **Blocks briefly on restart**: the shared registry synchronously
    /// reaps a still-draining prior-generation thread, spinning up to the
    /// registry reap backstop (default 1 s) before returning. Call it from
    /// the FFI host thread, not an async task.
    pub fn start(self: Arc<Self>) {
        // The registry owns the whole lifecycle under one slot lock: it
        // refuses the start if teardown has latched `closing` OR a
        // `clear_shielded` holds this key's clearing latch (so no fresh pass
        // can re-persist notes into the store the clear is about to wipe),
        // installs the cancellation token, spawns the thread, and reaps any
        // prior generation. No check-then-spawn gap to race.
        //
        // A `quiesce` that timed out latched the gate closed. The start
        // clears it if the wedged pass has since drained; otherwise the
        // loop re-checks after each pass, so admission resumes the moment
        // the pass is gone without the host having to stop again.
        start_sync_loop(self, None, "shielded");
    }

    /// Stop the background sync loop and cancel the in-flight pass, if
    /// any. Returns immediately.
    ///
    /// A pass already inside `coordinator.sync()` observes the
    /// cancellation at its next batch or network boundary: a scan cut
    /// short keeps the commitments it appended to the local tree and
    /// publishes nothing else, a scan that had completed still flushes
    /// its result, then the pass releases `is_syncing`. So this is
    /// **not** a barrier: for a real "nothing is running and nothing
    /// more will be persisted" guarantee — required by Clear,
    /// unregister, and rebind — use [`quiesce`](Self::quiesce), which
    /// calls this first and then waits for that release.
    pub fn stop(&self) {
        // Cancel the current pass parent and rotate in a fresh one, so a
        // pass that starts after this stop runs under an uncancelled token.
        let previous = {
            let mut parent = self
                .pass_cancel
                .lock()
                .expect("shielded pass-cancel mutex poisoned");
            std::mem::replace(&mut *parent, CancellationToken::new())
        };
        previous.cancel();
        self.sync.cancel_loop();
    }

    /// Cancel the background loop **and wait for any in-flight sync pass
    /// to fully drain** before returning — a real quiescence barrier,
    /// unlike cancel-only [`stop`](Self::stop).
    ///
    /// After this returns, no sync pass is running and none can start
    /// until the next [`start`](Self::start) / `sync_now`, so a caller
    /// that immediately mutates state a pass touches (Clear's registry
    /// wipe + the host's SwiftData delete; wallet unregister; rebind)
    /// cannot be raced by a pass that re-persists notes after the caller
    /// believed sync had stopped.
    ///
    /// Mechanism: close the `quiescing` gate so any pass that hasn't yet
    /// taken the `is_syncing` slot bails, cancel the loop, then wait for
    /// `is_syncing` to clear. `is_syncing` is held for the whole pass
    /// including the persister fan-out, so its falling edge (with the
    /// gate closed) is a sound "fully drained" signal. The gate is
    /// reopened before returning so a later start/sync works normally —
    /// a caller that must keep admission shut across a follow-up state
    /// mutation uses [`quiesce_held`](Self::quiesce_held) instead.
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
    /// Returns `true` when the drain completed. Returns `false` when
    /// `is_syncing` was still held at the deadline — a wedged pass. On
    /// that path the `quiescing` gate is deliberately **left closed** so
    /// the wedged pass cannot be followed by a fresh one; the caller must
    /// treat the coordinator as non-clean (Clear aborts fail-closed, the
    /// FFI stop surfaces `ErrorShutdownIncomplete`). A later successful
    /// `quiesce` reopens the gate, as does [`start`](Self::start), the
    /// running loop, or a one-shot `sync_now`, once the wedged pass has
    /// released `is_syncing`.
    pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
        // The guard drops here, reopening the gate — this is the
        // "drain only" flavor.
        self.quiesce_held_within(budget).await.is_some()
    }

    /// [`quiesce`](Self::quiesce) that **keeps sync admission shut** until
    /// the returned guard drops.
    ///
    /// Required by `clear_shielded`: `quiesce()` alone reopens the gate the
    /// instant it returns, so the wipe that follows runs with admission
    /// already re-opened and a direct `sync_now` / `sync_wallet` on a host
    /// thread can snapshot the old account set and refill the commitment
    /// tree right after `coord.clear()` reset it. Holding the guard across
    /// the whole quiesce → mutate section closes that window.
    ///
    /// `None` means the in-flight pass did not drain within
    /// `COORDINATOR_DRAIN_BUDGET`; the caller must fail closed.
    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held(&self) -> Option<QuiesceGuard<'_>> {
        self.quiesce_held_within(COORDINATOR_DRAIN_BUDGET).await
    }

    /// [`quiesce_held`](Self::quiesce_held) with an explicit drain budget.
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

    /// Run one sync pass across every registered wallet.
    ///
    /// `force` is propagated to each wallet's
    /// [`shielded_sync(force)`](crate::wallet::PlatformWallet::shielded_sync):
    /// the background loop passes `false` to honor the per-wallet
    /// caught-up cooldown; user-initiated paths (the manual
    /// "Sync Now" FFI) pass `true` so a tap always re-checks
    /// Platform.
    ///
    /// If a pass is already in flight, returns an empty summary and
    /// skips — the caller can inspect [`is_syncing`] to distinguish.
    pub async fn sync_now(&self, force: bool) -> ShieldedSyncPassSummary {
        // Take the pass token BEFORE claiming the slot. A `stop()` that
        // lands after the token is taken cancels this lineage, whichever
        // side of the CAS it falls on; taken after the CAS, a stop that
        // slipped in between would rotate the parent first and hand this
        // pass a fresh, uncancelled child. Losing the CAS just drops the
        // token. It is also before the gate check: `drain_pass` takes its
        // hold (closing the gate) and only then calls `stop()`, so a pass
        // that took its token before the rotation is on the cancelled
        // lineage, and one that took it after sees the closed gate below.
        // Either way no pass runs past a drain.
        let pass_cancel = self.pass_token();
        // Bail without running a pass when another one holds the slot, or
        // when a `quiesce()` has closed the gate — so the drain can complete
        // and Clear/stop get a true barrier. The permit holds `is_syncing`
        // until it drops at the end of this function, on panic unwind too,
        // so a failed pass can never wedge `quiesce()`'s drain.
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return ShieldedSyncPassSummary::default();
        };

        // Snapshot the coordinator Arc and release the slot lock
        // before awaiting so a concurrent `configure_shielded`
        // can't deadlock against our pass.
        //
        // Empty-coordinator handling: if shielded support hasn't
        // been configured yet, return an empty pass summary —
        // `bind_shielded` requires `configure_shielded` to run
        // first (the FFI enforces this), so no wallet on this
        // manager can possibly have shielded state until the
        // coordinator exists.
        let coordinator_snapshot: Option<Arc<NetworkShieldedCoordinator>> = {
            let slot = self.coordinator_slot.read().await;
            slot.as_ref().map(Arc::clone)
        };

        let ran_coordinator_pass = coordinator_snapshot.is_some();
        let mut summary = if let Some(coordinator) = coordinator_snapshot {
            coordinator.sync(force, &pass_cancel).await
        } else {
            ShieldedSyncPassSummary::default()
        };

        // A pass whose scan was cut short is not a completed pass: no
        // timestamp, no completion event (same as losing the slot CAS).
        // The coordinator returns the empty summary for exactly that case;
        // a pass stopped only after its scan completed has flushed the
        // scan to the persisters, so it is reported like any other pass
        // and the host applies the deltas.
        if pass_cancel.is_cancelled() && summary.is_empty() {
            return summary;
        }
        // So is a pass whose scan stopped at a gap between two fetched
        // ranges, with no stop requested: it reconciled no wallet's ledger,
        // and the coordinator hands back the same summary, with no wallet
        // results and no timestamp
        // ([`NetworkShieldedCoordinator::sync`]). A coordinator pass that
        // completed with nothing to report (no account registered) carries
        // its timestamp, and is reported.
        if ran_coordinator_pass && summary.is_empty() && summary.sync_unix_seconds == 0 {
            return summary;
        }

        let now = SyncLoop::unix_now();
        // Honor the coordinator's own `sync_unix_seconds` stamp
        // when it set one; supply our own otherwise (empty pass).
        if summary.sync_unix_seconds == 0 {
            summary.sync_unix_seconds = now;
        }
        self.sync.record_completed(summary.sync_unix_seconds);

        // Dispatch the completion event BEFORE clearing `is_syncing`.
        // `quiesce()` drains on the falling edge of `is_syncing`, so if
        // we cleared the flag first a stop/clear caller could unblock
        // while this completion event (FFI callback → Swift
        // `handleShieldedSyncCompleted`) is still pending — surfacing a
        // stale post-stop/post-clear event. Holding the flag across the
        // dispatch makes quiesce's barrier cover the event too (`_permit`
        // drops — and clears the flag — only after this dispatch returns).
        self.event_manager.on_shielded_sync_completed(&summary);

        summary
    }

    /// Sync a single wallet on demand.
    ///
    /// Post-Phase-2b shape: since the coordinator's sync pass is
    /// already network-wide (one SDK fetch covers every
    /// registered IVK), "sync this wallet" is implemented as a
    /// full coordinator pass that returns this wallet's slice of
    /// the result. The result map is keyed by `WalletId`; this
    /// method extracts the requested wallet's
    /// [`ShieldedSyncSummary`] before returning.
    ///
    /// Returns `Ok(None)` if `wallet_id` isn't registered on the
    /// coordinator (e.g. shielded support hasn't been configured,
    /// or the wallet has never called `bind_shielded`), if
    /// another sync pass was already in flight, or if the pass's scan
    /// was cut short, by [`stop`](Self::stop) or at a gap between two
    /// fetched ranges (the coordinator then reports no wallets).
    pub async fn sync_wallet(
        &self,
        wallet_id: &WalletId,
        force: bool,
    ) -> Result<Option<ShieldedSyncSummary>, crate::error::PlatformWalletError> {
        // Token first — before the coordinator read below as well as the
        // slot CAS and the gate check (see `sync_now` for the ordering):
        // a `stop()` that lands while this waits for the coordinator lock
        // must still cancel this pass, not hand it a child of the rotated,
        // uncancelled parent.
        let pass_cancel = self.pass_token();
        let coordinator_snapshot: Option<Arc<NetworkShieldedCoordinator>> = {
            let slot = self.coordinator_slot.read().await;
            slot.as_ref().map(Arc::clone)
        };
        let Some(coordinator) = coordinator_snapshot else {
            return Ok(None);
        };
        // Reuse the manager-wide `is_syncing` flag so a per-wallet
        // `sync_wallet()` can't race the periodic `sync_now()`
        // against the same store — both go through
        // `coordinator.sync()`, which serializes per-coordinator
        // but the manager flag is what the host UI watches.
        // Same admission as `sync_now`, reached only once a coordinator
        // is known to exist: bail when another pass holds the slot or a
        // `quiesce()` has closed the gate, so the drain barrier holds. The
        // permit holds `is_syncing` until it drops at the end of this
        // function, on panic unwind too.
        let Admission::Admitted(_permit) = self.sync.admit() else {
            return Ok(None);
        };

        let pass = coordinator.sync(force, &pass_cancel).await;

        // Extract this wallet's slice from the network-wide pass
        // summary. If the wallet is registered, we'll get back an
        // outcome; otherwise `None`.
        match pass
            .wallet_results
            .into_iter()
            .find(|(id, _)| id == wallet_id)
        {
            Some((_, WalletShieldedOutcome::Ok(summary))) => Ok(Some(summary)),
            Some((_, WalletShieldedOutcome::Skipped)) => Ok(None),
            Some((_, WalletShieldedOutcome::Err(e))) => {
                Err(crate::error::PlatformWalletError::ShieldedSyncFailed(e))
            }
            None => Ok(None),
        }
    }
}

impl SyncCoordinator for ShieldedSyncManager {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    /// Background-loop cadence — honor the per-wallet caught-up cooldown
    /// so a sleepy network doesn't refetch + re-trial-decrypt the partial
    /// buffer chunk every interval. User-initiated syncs pass `force=true`
    /// to `sync_now` from the FFI entry point and bypass this.
    async fn background_pass(&self) {
        self.sync_now(false).await;
    }
}

impl std::fmt::Debug for ShieldedSyncManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShieldedSyncManager")
            .field("is_running", &self.is_running())
            .field("is_syncing", &self.is_syncing())
            .field("interval_secs", &self.interval().as_secs())
            .field("last_sync_unix", &self.last_sync_unix_seconds())
            .finish()
    }
}

#[cfg(test)]
mod tests;
