//! Periodic shielded (Orchard) note sync coordinator. Spends are
//! detected during the note scan (scan-based nullifier matching),
//! so there is no separate nullifier-sync pass.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::RwLock;
use tokio::task::JoinError;
use tokio_util::sync::CancellationToken;

use dash_async::{StartOutcome, ThreadRegistry};

use crate::error::PlatformWalletError;
use crate::events::PlatformEventManager;
#[cfg(test)]
use crate::manager::sync_loop::PassPermit;
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedSyncSummary};

/// Default cadence — 60s. Shielded sync is heavier than address sync (chunked at 2048 entries with
/// trial decryption per entry), so this is conservative compared to the 15s address-sync cadence.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

/// Outcome of syncing a single wallet in a shielded sync pass.
#[derive(Debug)]
pub enum WalletShieldedOutcome {
    /// Successful sync. Carries the per-wallet sync summary
    /// (`new_notes`, `total_scanned`, `newly_spent`, current `balance`).
    Ok(ShieldedSyncSummary),
    /// Either the wallet has no bound shielded sub-wallet (skipped) or the sync failed. The string
    /// is empty for "skipped" and carries an error message otherwise.
    Skipped,
    /// Error message from a failed sync.
    Err(String),
    /// The pass found the local commitment tree inconsistent with the chain
    /// (see [`PlatformWalletError::ShieldedTreeInconsistent`]). Resyncing
    /// cannot repair it; call
    /// [`PlatformWalletManager::rebuild_shielded_tree`](crate::PlatformWalletManager::rebuild_shielded_tree).
    TreeInconsistent {
        /// Number of leaves in the local tree after consuming the stream.
        local_leaf_count: u64,
        /// Largest commitment count reported by the stream's proofs.
        chain_leaf_count: u64,
    },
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
    /// Per-wallet outcomes keyed by `WalletId`.
    pub wallet_results: BTreeMap<WalletId, WalletShieldedOutcome>,
    /// Unix seconds at which the pass completed. `0` means "no pass ran" (e.g. a concurrent pass
    /// was already in flight and we skipped).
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

/// Typed outcome of the blocking-pool task behind
/// [`ShieldedSyncManager::resume_off_worker_after_pause`].
fn restart_outcome(
    joined: Result<Result<(), PlatformWalletError>, JoinError>,
) -> Result<(), PlatformWalletError> {
    joined
        .map_err(|join_err| {
            let cause = if join_err.is_panic() {
                "the restart task panicked"
            } else {
                "the restart task was cancelled"
            };
            PlatformWalletError::ShieldedSyncRestartFailed(cause.to_string())
        })
        .and_then(std::convert::identity)
}

/// The host's last [`start`](ShieldedSyncManager::start) or stop request,
/// numbered so a pause can tell whether one arrived meanwhile.
#[derive(Debug, Default)]
struct HostIntent {
    seq: u64,
    run: bool,
}

impl HostIntent {
    fn record(&mut self, run: bool) {
        self.seq = self.seq.wrapping_add(1);
        self.run = run;
    }
}

/// Loop state when a pausing operation began, taken by
/// [`ShieldedSyncManager::pause_point`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct PausePoint {
    pub(crate) seq: u64,
    pub(crate) was_running: bool,
}

/// Periodic shielded sync coordinator.
///
/// Holds a handle to the same `coordinator_slot` owned by
/// [`PlatformWalletManager`](super::PlatformWalletManager) (via `Arc`), so wallets bound after
/// `start` are picked up on the next tick without any re-registration (the network-scoped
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
/// `sync_now` is re-entrant-safe: if a pass is already running, calling `sync_now` again returns an
/// empty summary immediately.
pub struct ShieldedSyncManager {
    event_manager: Arc<PlatformEventManager>,
    coordinator_slot: Arc<RwLock<Option<Arc<NetworkShieldedCoordinator>>>>,
    sync: SyncLoop,

    /// The host's last request: [`start`](Self::start), or a stop
    /// ([`stop`](Self::stop), [`quiesce`](Self::quiesce), Clear). Each request
    /// is recorded and carried out under this lock, and a pausing operation
    /// snapshots and resumes under it, so the last request always wins.
    host_intent: Mutex<HostIntent>,
    /// Parent of the cancellation token every pass runs under. The manager owns it rather than
    /// reusing the loop's registry token so a pass dispatched directly from a host thread
    /// (`sync_now(true)`, `sync_wallet`) is cancellable too: [`stop`](Self::stop) cancels the
    /// current parent and rotates in a fresh one, so passes started after the stop are not born
    /// cancelled. Held only for a handful of instructions, never across an `.await`.
    pass_cancel: std::sync::Mutex<CancellationToken>,
    /// Test seam: the next loop start fails as a refused OS thread spawn would.
    #[cfg(test)]
    pub(crate) fail_next_spawn: std::sync::atomic::AtomicBool,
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
            host_intent: Mutex::new(HostIntent::default()),
            pass_cancel: std::sync::Mutex::new(CancellationToken::new()),
            #[cfg(test)]
            fail_next_spawn: std::sync::atomic::AtomicBool::new(false),
        }
    }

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

    /// Whether the background loop is currently running. A running loop can
    /// still be doing no work: see [`start`](Self::start) on a latched gate.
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
    /// A start that arrives while a tree rebuild holds the loop stopped takes
    /// effect when the rebuild ends.
    pub fn start(self: Arc<Self>) {
        let mut intent = self.lock_host_intent();
        intent.record(true);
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
        self.start_loop();
    }

    fn start_loop(self: &Arc<Self>) -> StartOutcome {
        #[cfg(test)]
        if self
            .fail_next_spawn
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return StartOutcome::SpawnFailed(std::io::Error::other("forced spawn failure"));
        }
        start_sync_loop(Arc::clone(self), None, "shielded")
    }

    /// Stop the background sync loop and cancel the in-flight pass, if
    /// any. Returns immediately.
    pub fn stop(&self) {
        let mut intent = self.lock_host_intent();
        intent.record(false);
        self.cancel_loop();
    }

    fn cancel_loop(&self) {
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

    /// Lock order: `host_intent`, then the pass-cancel lock, the gate's
    /// bookkeeping and the registry. Nothing takes them the other way round.
    /// A [`start`](Self::start) holds it while the registry reaps a prior loop
    /// thread, up to the registry's reap backstop (1 s by default).
    fn lock_host_intent(&self) -> MutexGuard<'_, HostIntent> {
        self.host_intent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Snapshot for [`resume_after_pause`](Self::resume_after_pause), atomic
    /// with host requests.
    pub(crate) fn pause_point(&self) -> PausePoint {
        let intent = self.lock_host_intent();
        PausePoint {
            seq: intent.seq,
            was_running: self.is_running(),
        }
    }

    /// Leave the loop as the host last asked since `point`, or else as it was
    /// at `point`. Restoring skips a loop whose gate is stuck closed, since
    /// every pass would bail; a host start runs as [`start`](Self::start)
    /// does. Blocks briefly like `start`.
    ///
    /// Returns [`PlatformWalletError::ShieldedSyncRestartFailed`] when the
    /// loop's thread could not be spawned. A start refused by a Clear or
    /// shutdown in progress is not an error: either stops the loop anyway.
    pub(crate) fn resume_after_pause(
        self: &Arc<Self>,
        point: PausePoint,
    ) -> Result<(), PlatformWalletError> {
        let intent = self.lock_host_intent();
        if intent.seq == point.seq {
            if !point.was_running {
                return Ok(());
            }
            if self.sync.admission_stuck_closed() {
                tracing::warn!(
                    "shielded sync gate is latched or sealed; leaving the background loop stopped"
                );
                return Ok(());
            }
        } else if !intent.run {
            return Ok(());
        }
        match self.start_loop() {
            StartOutcome::SpawnFailed(spawn_err) => {
                Err(PlatformWalletError::ShieldedSyncRestartFailed(format!(
                    "the sync thread could not be spawned: {spawn_err}"
                )))
            }
            StartOutcome::Started
            | StartOutcome::AlreadyRunning
            | StartOutcome::Clearing
            | StartOutcome::Closing => Ok(()),
        }
    }

    /// [`resume_after_pause`](Self::resume_after_pause) on the blocking pool,
    /// because a start can spin for the registry's reap backstop and must not
    /// occupy an async worker.
    pub(crate) async fn resume_off_worker_after_pause(
        self: &Arc<Self>,
        point: PausePoint,
    ) -> Result<(), PlatformWalletError> {
        let this = Arc::clone(self);
        let resume = tokio::task::spawn_blocking(move || this.resume_after_pause(point));
        restart_outcome(resume.await)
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

    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held(&self) -> Option<QuiesceGuard<'_>> {
        self.quiesce_held_within(COORDINATOR_DRAIN_BUDGET).await
    }

    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        self.sync.drain(|| self.stop(), budget).await
    }

    /// Pause for a rebuild. A timeout releases this hold without latching
    /// admission because the caller leaves the store intact and resumes sync.
    pub(crate) async fn quiesce_held_releasing_within(
        &self,
        budget: Duration,
    ) -> Option<QuiesceGuard<'_>> {
        self.sync
            .drain_releasing(|| self.cancel_loop(), budget)
            .await
    }

    /// Whether a host start or stop is being carried out right now.
    #[cfg(test)]
    pub(crate) fn host_request_in_flight(&self) -> bool {
        self.host_intent.try_lock().is_err()
    }

    /// Hold the pass-cancel lock, so a [`stop`](Self::stop) blocks halfway.
    #[cfg(test)]
    pub(crate) fn lock_pass_cancel(&self) -> MutexGuard<'_, CancellationToken> {
        self.pass_cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Occupy the pass slot as a wedged pass would, until the permit drops.
    #[cfg(test)]
    pub(crate) fn hold_sync_slot(&self) -> PassPermit<'_> {
        let Admission::Admitted(permit) = self.sync.admit() else {
            panic!("a pass already holds the slot or admission is closed");
        };
        permit
    }

    /// [`quiesce_within`](Self::quiesce_within) that **seals** the gate:
    /// admission never reopens on this coordinator instance.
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

    /// Run one sync pass across every registered wallet.
    pub async fn sync_now(&self, force: bool) -> ShieldedSyncPassSummary {
        let pass_cancel = self.pass_token();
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

        if pass_cancel.is_cancelled() && summary.is_empty() {
            return summary;
        }
        if ran_coordinator_pass && summary.is_empty() && summary.sync_unix_seconds == 0 {
            return summary;
        }

        let now = SyncLoop::unix_now();
        if summary.sync_unix_seconds == 0 {
            summary.sync_unix_seconds = now;
        }
        self.sync.record_completed(summary.sync_unix_seconds);

        self.event_manager.on_shielded_sync_completed(&summary);

        summary
    }

    /// Sync a single wallet on demand.
    ///
    /// Returns `Ok(None)` if `wallet_id` isn't registered on the coordinator (e.g. shielded support
    /// hasn't been configured, or the wallet has never called `bind_shielded`), if another sync
    /// pass was already in flight, or if the pass's scan was cut short, by [`stop`](Self::stop) or
    /// at a gap between two fetched ranges (the coordinator then reports no wallets).
    /// A cut-short scan whose prefix proved the tree inconsistent returns
    /// `Err(ShieldedTreeInconsistent)` instead.
    pub async fn sync_wallet(
        &self,
        wallet_id: &WalletId,
        force: bool,
    ) -> Result<Option<ShieldedSyncSummary>, crate::error::PlatformWalletError> {
        let pass_cancel = self.pass_token();
        let coordinator_snapshot: Option<Arc<NetworkShieldedCoordinator>> = {
            let slot = self.coordinator_slot.read().await;
            slot.as_ref().map(Arc::clone)
        };
        let Some(coordinator) = coordinator_snapshot else {
            return Ok(None);
        };
        let Admission::Admitted(_permit) = self.sync.admit() else {
            return Ok(None);
        };

        if !coordinator
            .registered_subwallets()
            .await
            .iter()
            .any(|id| &id.wallet_id == wallet_id)
        {
            return Ok(None);
        }
        let pass = coordinator.try_sync(force, &pass_cancel).await?;

        match pass
            .wallet_results
            .into_iter()
            .find(|(id, _)| id == wallet_id)
        {
            Some((_, WalletShieldedOutcome::Ok(summary))) => Ok(Some(summary)),
            Some((_, WalletShieldedOutcome::Skipped)) => Ok(None),
            Some((_, WalletShieldedOutcome::Err(e))) => {
                Err(PlatformWalletError::ShieldedSyncFailed(e))
            }
            Some((
                _,
                WalletShieldedOutcome::TreeInconsistent {
                    local_leaf_count,
                    chain_leaf_count,
                },
            )) => Err(PlatformWalletError::ShieldedTreeInconsistent {
                local_leaf_count,
                chain_leaf_count,
            }),
            None => Ok(None),
        }
    }
}

impl SyncCoordinator for ShieldedSyncManager {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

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
mod restart_outcome_tests {
    use super::*;

    #[tokio::test]
    async fn should_report_a_typed_error_when_the_restart_task_panics() {
        let joined = tokio::task::spawn_blocking(|| -> Result<(), PlatformWalletError> {
            panic!("restart")
        })
        .await;

        let outcome = restart_outcome(joined);

        assert!(
            matches!(
                &outcome,
                Err(PlatformWalletError::ShieldedSyncRestartFailed(cause)) if cause.contains("panicked")
            ),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn should_report_a_typed_error_when_the_restart_task_is_cancelled() {
        let task = tokio::spawn(std::future::pending::<Result<(), PlatformWalletError>>());
        task.abort();

        let outcome = restart_outcome(task.await);

        assert!(
            matches!(
                &outcome,
                Err(PlatformWalletError::ShieldedSyncRestartFailed(cause)) if cause.contains("cancelled")
            ),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn should_report_success_when_the_restart_task_completes() {
        let joined = tokio::task::spawn_blocking(|| Ok(())).await;

        assert!(restart_outcome(joined).is_ok());
    }
}

#[cfg(test)]
mod tests;
