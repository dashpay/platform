//! Shared lifecycle, admission gate, and drain machinery for periodic sync
//! coordinators.
//!
//! Each coordinator embeds a [`SyncLoop`] and uses [`delegate_sync_loop!`] to
//! forward its cadence, start/stop, quiesce, `SyncCoordinator`, and `Debug`
//! surface.

use std::collections::BTreeMap;
use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwap;
use dash_async::{ThreadRegistry, WorkerConfig, DEFAULT_JOIN_BUDGET};
use tokio::sync::Notify;

use crate::manager::{WalletWorker, LATCHED_RETRY_INTERVAL};
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Shortest sleep between passes of a loop covered by a working state
/// transition stream (backstop cadence). Longer configured intervals stay.
pub(crate) const STREAMED_SYNC_INTERVAL: Duration = Duration::from_secs(120);

/// Delay before the follow-up pass a stream wake requests, and before retrying
/// when another pass held the slot.
pub(crate) const STREAM_FOLLOW_UP_DELAY: Duration = Duration::from_secs(5);

/// Passes a stream wake asks for: one immediately and one after
/// [`STREAM_FOLLOW_UP_DELAY`].
const PASSES_PER_WAKE: u8 = 2;

/// RAII holder for a coordinator's `is_syncing` slot: clears the flag on drop,
/// including panic unwind, so a failed pass can never wedge `quiesce()`.
pub(crate) struct SyncSlotGuard<'a>(pub(crate) &'a AtomicBool);

impl Drop for SyncSlotGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Sync-pass admission gate shared by all coordinators.
///
/// Four independent reasons close admission:
/// - an active drain ([`drain_pass`]), counted as a holder from entry,
/// - a live [`QuiesceGuard`] holder mutating state,
/// - the timeout latch (left closed when a drain times out until a later
///   successful drain or [`reopen_if_drained`](Self::reopen_if_drained)),
/// - [`seal`](Self::seal) (terminal close applied by manager shutdown).
#[derive(Default)]
pub(crate) struct QuiesceGate {
    closed: AtomicBool,
    bookkeeping: Mutex<GateBookkeeping>,
}

#[derive(Default)]
struct GateBookkeeping {
    holds: usize,
    latched: bool,
    sealed: bool,
}

impl GateBookkeeping {
    fn should_close(&self) -> bool {
        self.sealed || self.latched || self.holds > 0
    }
}

impl QuiesceGate {
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn publish_locked(&self, bookkeeping: &GateBookkeeping) {
        self.closed
            .store(bookkeeping.should_close(), Ordering::Release);
    }

    fn hold(&self) -> QuiesceGuard<'_> {
        let mut bookkeeping = lock_unpoisoned(&self.bookkeeping);
        bookkeeping.holds += 1;
        self.publish_locked(&bookkeeping);
        QuiesceGuard(self)
    }

    fn drain_succeeded(&self) {
        let mut bookkeeping = lock_unpoisoned(&self.bookkeeping);
        bookkeeping.latched = false;
        self.publish_locked(&bookkeeping);
    }

    fn latch_closed(&self) {
        let mut bookkeeping = lock_unpoisoned(&self.bookkeeping);
        bookkeeping.latched = true;
        self.publish_locked(&bookkeeping);
    }

    /// Clear a timeout latch once `is_syncing` is false. Returns `true` when
    /// no latch remains after the call.
    fn reopen_if_drained(&self, is_syncing: &AtomicBool) -> bool {
        let mut bookkeeping = lock_unpoisoned(&self.bookkeeping);
        if bookkeeping.latched && !is_syncing.load(Ordering::Acquire) {
            bookkeeping.latched = false;
        }
        self.publish_locked(&bookkeeping);
        !bookkeeping.latched
    }

    fn release(&self) {
        let mut bookkeeping = lock_unpoisoned(&self.bookkeeping);
        bookkeeping.holds = bookkeeping.holds.saturating_sub(1);
        self.publish_locked(&bookkeeping);
    }

    /// Close admission permanently (used by manager shutdown).
    pub(crate) fn seal(&self) {
        let mut bookkeeping = lock_unpoisoned(&self.bookkeeping);
        bookkeeping.sealed = true;
        self.publish_locked(&bookkeeping);
    }
}

/// RAII hold keeping a [`QuiesceGate`] closed until dropped.
#[must_use = "dropping the guard immediately reopens sync admission, which defeats the barrier"]
pub(crate) struct QuiesceGuard<'a>(&'a QuiesceGate);

impl Drop for QuiesceGuard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Close admission, invoke `stop`, and wait up to `budget` for `is_syncing` to
/// clear. Returns `Some(guard)` on clean drain, or `None` on timeout (leaving
/// the gate latched closed).
pub(crate) async fn drain_pass<'a>(
    gate: &'a QuiesceGate,
    is_syncing: &AtomicBool,
    stop: impl FnOnce(),
    budget: Duration,
) -> Option<QuiesceGuard<'a>> {
    let guard = gate.hold();
    stop();
    let deadline = tokio::time::Instant::now() + budget;
    while is_syncing.load(Ordering::Acquire) {
        if tokio::time::Instant::now() >= deadline {
            // Latch before dropping the guard so the gate never briefly opens.
            gate.latch_closed();
            drop(guard);
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    gate.drain_succeeded();
    Some(guard)
}

/// Base [`WorkerConfig`] for coordinator loop threads.
pub(crate) fn coordinator_worker_config() -> WorkerConfig {
    WorkerConfig {
        join_budget: DEFAULT_JOIN_BUDGET,
        stack_size: None,
    }
}

/// Signal channel from the state transition stream to a coordinator's loop.
#[derive(Default)]
pub(crate) struct StreamTrigger {
    wake: Notify,
    streamed: AtomicBool,
    on_loop_start: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl StreamTrigger {
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    pub(crate) fn set_streamed(&self, streamed: bool) -> bool {
        self.streamed.swap(streamed, Ordering::AcqRel)
    }

    pub(crate) fn is_streamed(&self) -> bool {
        self.streamed.load(Ordering::Acquire)
    }

    pub(crate) fn on_loop_start(&self, hook: impl Fn() + Send + Sync + 'static) {
        let _ = self.on_loop_start.set(Box::new(hook));
    }

    fn loop_started(&self) {
        if let Some(hook) = self.on_loop_start.get() {
            hook();
        }
    }
}

/// Loop, admission, and drain state shared by every sync coordinator.
pub(crate) struct SyncLoop {
    worker: WalletWorker,
    registry: Arc<ThreadRegistry<WalletWorker>>,
    interval_secs: AtomicU64,
    is_syncing: AtomicBool,
    gate: QuiesceGate,
    /// Unix seconds of the last completed pass (`0` = never).
    last_sync_unix: AtomicU64,
    trigger: StreamTrigger,
    /// Sweeps admitted so far (loop or manual `sync_now`); one-wallet passes
    /// do not increment this.
    sweeps: AtomicU64,
}

/// Outcome of asking to run a pass.
#[must_use = "check admission and hold the permit until the pass and its callbacks finish"]
pub(crate) enum Admission<'a> {
    Admitted(PassPermit<'a>),
    Busy,
    Closed,
}

/// Holds a coordinator's `is_syncing` slot for one pass and its completion
/// event dispatch, releasing it on drop (including panic unwind).
pub(crate) struct PassPermit<'a> {
    _slot: SyncSlotGuard<'a>,
}

impl SyncLoop {
    pub(crate) fn new(
        worker: WalletWorker,
        registry: Arc<ThreadRegistry<WalletWorker>>,
        default_interval_secs: u64,
    ) -> Self {
        Self {
            worker,
            registry,
            interval_secs: AtomicU64::new(default_interval_secs),
            is_syncing: AtomicBool::new(false),
            gate: QuiesceGate::default(),
            last_sync_unix: AtomicU64::new(0),
            trigger: StreamTrigger::default(),
            sweeps: AtomicU64::new(0),
        }
    }

    pub(crate) fn trigger(&self) -> &StreamTrigger {
        &self.trigger
    }

    pub(crate) fn pace(&self) -> Duration {
        let interval = self.interval();
        if self.trigger.is_streamed() {
            interval.max(STREAMED_SYNC_INTERVAL)
        } else {
            interval
        }
    }

    pub(crate) fn set_interval(&self, interval: Duration) {
        self.interval_secs
            .store(interval.as_secs().max(1), Ordering::Release);
    }

    pub(crate) fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_secs.load(Ordering::Acquire))
    }

    pub(crate) fn is_running(&self) -> bool {
        self.registry.is_running(self.worker)
    }

    pub(crate) fn is_syncing(&self) -> bool {
        self.is_syncing.load(Ordering::Acquire)
    }

    pub(crate) fn last_sync_unix_seconds(&self) -> Option<u64> {
        match self.last_sync_unix.load(Ordering::Acquire) {
            0 => None,
            n => Some(n),
        }
    }

    pub(crate) fn cancel_loop(&self) {
        self.registry.cancel(self.worker);
    }

    /// Claim the `is_syncing` slot and honor the admission gate.
    pub(crate) fn admit(&self) -> Admission<'_> {
        self.gate.reopen_if_drained(&self.is_syncing);
        if self
            .is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Admission::Busy;
        }
        let slot = SyncSlotGuard(&self.is_syncing);
        if self.gate.is_closed() {
            return Admission::Closed;
        }
        Admission::Admitted(PassPermit { _slot: slot })
    }

    /// [`admit`](Self::admit) a full sweep across wallets, counting it toward
    /// stream-wake obligations.
    pub(crate) fn admit_sweep(&self) -> Admission<'_> {
        let admission = self.admit();
        if matches!(admission, Admission::Admitted(_)) {
            self.sweeps.fetch_add(1, Ordering::AcqRel);
        }
        admission
    }

    /// Run a wallet-driven sweep: admit the sweep, snapshot `wallets`, invoke
    /// `sync_wallet` per wallet, stamp completion, and return `(results,
    /// unix_now, permit)` so the caller can dispatch any completion event
    /// while `is_syncing` is still held.
    pub(crate) async fn run_wallet_sweep<O, F, Fut>(
        &self,
        wallets: &ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>,
        mut sync_wallet: F,
    ) -> Option<(BTreeMap<WalletId, O>, u64, PassPermit<'_>)>
    where
        F: FnMut(WalletId, Arc<PlatformWallet>) -> Fut,
        Fut: Future<Output = O>,
    {
        let Admission::Admitted(permit) = self.admit_sweep() else {
            return None;
        };

        let snapshot: Vec<(WalletId, Arc<PlatformWallet>)> = {
            let map = wallets.load();
            map.iter().map(|(id, w)| (*id, Arc::clone(w))).collect()
        };

        let mut results = BTreeMap::new();
        for (wallet_id, wallet) in snapshot {
            let outcome = sync_wallet(wallet_id, wallet).await;
            results.insert(wallet_id, outcome);
        }

        let now = Self::unix_now();
        self.record_completed(now);
        Some((results, now, permit))
    }

    pub(crate) fn admission_closed(&self) -> bool {
        self.gate.is_closed()
    }

    pub(crate) fn latch_admission_closed(&self) {
        self.gate.latch_closed();
    }

    pub(crate) fn seal_admission(&self) {
        self.gate.seal();
    }

    pub(crate) fn record_completed(&self, unix: u64) {
        self.last_sync_unix.store(unix, Ordering::Release);
    }

    pub(crate) fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub(crate) async fn drain(
        &self,
        stop: impl FnOnce(),
        budget: Duration,
    ) -> Option<QuiesceGuard<'_>> {
        drain_pass(&self.gate, &self.is_syncing, stop, budget).await
    }

    #[cfg(test)]
    pub(crate) fn wedge_slot_for_test(&self) -> bool {
        self.is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn release_slot_for_test(&self) {
        self.is_syncing.store(false, Ordering::Release);
    }
}

/// A coordinator whose background loop [`start_sync_loop`] can drive.
pub(crate) trait SyncCoordinator: Send + Sync + 'static {
    fn sync_loop(&self) -> &SyncLoop;
    fn background_pass(&self) -> impl Future<Output = ()>;
}

/// Start `this` coordinator's background loop on a registry-owned OS thread
/// (SDK futures are `!Send` and polled via `Handle::block_on`). Idempotent.
pub(crate) fn start_sync_loop<C: SyncCoordinator>(
    this: Arc<C>,
    stack_size: Option<NonZeroUsize>,
    label: &'static str,
) {
    let handle = tokio::runtime::Handle::current();
    let started = Arc::clone(&this);
    let sync = this.sync_loop();
    let registry = Arc::clone(&sync.registry);
    let worker = sync.worker;
    let cfg = WorkerConfig {
        stack_size,
        ..coordinator_worker_config()
    };
    if !sync.gate.reopen_if_drained(&sync.is_syncing) {
        tracing::debug!(
            "{label} sync loop started behind a wedged pass; passes resume once it drains"
        );
    }
    registry.start_thread(worker, cfg, move |cancel| {
        handle.block_on(async move {
            let sync = this.sync_loop();
            let mut owed: u8 = 0;
            loop {
                if cancel.is_cancelled() {
                    break;
                }

                let swept = sync.sweeps.load(Ordering::Acquire);
                this.background_pass().await;
                if sync.sweeps.load(Ordering::Acquire) != swept {
                    owed = owed.saturating_sub(1);
                }

                let gate_open = sync.gate.reopen_if_drained(&sync.is_syncing);
                let interval = if !gate_open {
                    sync.interval().min(LATCHED_RETRY_INTERVAL)
                } else if owed > 0 {
                    sync.interval().min(STREAM_FOLLOW_UP_DELAY)
                } else {
                    sync.pace()
                };
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = sync.trigger.wake.notified() => owed = PASSES_PER_WAKE,
                    _ = cancel.cancelled() => break,
                }
            }
        });
    });
    started.sync_loop().trigger.loop_started();
}

/// Generate the standard `SyncLoop` forwarding methods, `SyncCoordinator`, and
/// `Debug` implementation for a sync manager with a `sync: SyncLoop` field.
macro_rules! delegate_sync_loop {
    (@quiesce_held $self:ident, $budget:ident,) => {
        $self.sync.drain(|| $self.stop(), $budget).await
    };
    (@quiesce_held $self:ident, $budget:ident, |$q_self:ident, $q_budget:ident| $q_body:expr) => {{
        let $q_self = $self;
        let $q_budget = $budget;
        $q_body
    }};
    (
        $ty:ident $(<$($gen:ident : $bound:ident $(+ $lt:lifetime)?),+>)?,
        label: $label:literal,
        stack_size: $stack:expr,
        background_pass: |$bg_self:ident| $bg_body:expr
        $(, on_stop: |$stop_self:ident| $stop_body:expr)?
        $(, quiesce_held_within: |$q_self:ident, $q_budget:ident| $q_body:expr)?
        $(,)?
    ) => {
        impl $(<$($gen : $bound $(+ $lt)?),+>)? $ty $(<$($gen),+>)? {
            /// Set the polling interval (clamped to a minimum of 1s).
            pub fn set_interval(&self, interval: ::std::time::Duration) {
                self.sync.set_interval(interval);
            }

            /// Current polling interval.
            pub fn interval(&self) -> ::std::time::Duration {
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

            /// Unix seconds of the last completed pass, or `None` if none ran.
            pub fn last_sync_unix_seconds(&self) -> ::std::option::Option<u64> {
                self.sync.last_sync_unix_seconds()
            }

            /// Start the background sync loop on a registry-owned OS thread.
            /// Idempotent. See [`start_sync_loop`]($crate::manager::sync_loop::start_sync_loop).
            pub fn start(self: ::std::sync::Arc<Self>) {
                $crate::manager::sync_loop::start_sync_loop(self, $stack, $label);
            }

            /// Stop the background sync loop (cancel-only; use [`Self::quiesce`]
            /// for a drain barrier).
            pub fn stop(&self) {
                $(
                    let $stop_self = self;
                    $stop_body;
                )?
                self.sync.cancel_loop();
            }

            /// Cancel the loop and wait up to `COORDINATOR_DRAIN_BUDGET` for any
            /// in-flight pass to drain. Returns `false` on timeout (leaving
            /// admission latched closed).
            #[must_use = "a false return means the pass did NOT drain; the caller must fail closed"]
            pub async fn quiesce(&self) -> bool {
                self.quiesce_within($crate::manager::COORDINATOR_DRAIN_BUDGET)
                    .await
            }

            /// [`Self::quiesce`] with an explicit drain budget.
            pub(crate) async fn quiesce_within(&self, budget: ::std::time::Duration) -> bool {
                self.quiesce_held_within(budget).await.is_some()
            }

            /// Drain and keep sync admission shut until the returned guard drops.
            #[allow(dead_code)]
            #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
            pub(crate) async fn quiesce_held(
                &self,
            ) -> ::std::option::Option<$crate::manager::sync_loop::QuiesceGuard<'_>> {
                self.quiesce_held_within($crate::manager::COORDINATOR_DRAIN_BUDGET)
                    .await
            }

            /// [`Self::quiesce_held`] with an explicit drain budget.
            #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
            pub(crate) async fn quiesce_held_within(
                &self,
                budget: ::std::time::Duration,
            ) -> ::std::option::Option<$crate::manager::sync_loop::QuiesceGuard<'_>> {
                $crate::manager::sync_loop::delegate_sync_loop!(
                    @quiesce_held self, budget, $(|$q_self, $q_budget| $q_body)?
                )
            }

            /// Drain and permanently seal admission (used by manager shutdown).
            pub(crate) async fn quiesce_sealed_within(
                &self,
                budget: ::std::time::Duration,
            ) -> bool {
                let guard = self.quiesce_held_within(budget).await;
                let drained = guard.is_some();
                // Seal before the guard drops so its Drop cannot reopen.
                self.sync.seal_admission();
                drop(guard);
                drained
            }

            #[cfg(test)]
            #[allow(dead_code)]
            pub(crate) fn wedge_sync_slot_for_test(&self) -> bool {
                self.sync.wedge_slot_for_test()
            }

            #[cfg(test)]
            #[allow(dead_code)]
            pub(crate) fn release_sync_slot_for_test(&self) {
                self.sync.release_slot_for_test();
            }

            #[cfg(test)]
            #[allow(dead_code)]
            pub(crate) fn sync_admission_closed(&self) -> bool {
                self.sync.admission_closed()
            }
        }

        impl $(<$($gen : $bound $(+ $lt)?),+>)? $crate::manager::sync_loop::SyncCoordinator
            for $ty $(<$($gen),+>)?
        {
            fn sync_loop(&self) -> &$crate::manager::sync_loop::SyncLoop {
                &self.sync
            }

            async fn background_pass(&self) {
                let $bg_self = self;
                $bg_body;
            }
        }

        impl $(<$($gen : $bound $(+ $lt)?),+>)? ::std::fmt::Debug for $ty $(<$($gen),+>)? {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.debug_struct(stringify!($ty))
                    .field("is_running", &self.is_running())
                    .field("is_syncing", &self.is_syncing())
                    .field("interval_secs", &self.interval().as_secs())
                    .field("last_sync_unix", &self.last_sync_unix_seconds())
                    .finish()
            }
        }
    };
}
pub(crate) use delegate_sync_loop;

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn make_loop() -> SyncLoop {
        SyncLoop::new(WalletWorker::DpnsSync, ThreadRegistry::new(), 60)
    }

    #[test]
    fn sync_loop_interval_pacing_sweeps_last_sync_and_slot_admission() {
        let sync = make_loop();
        // Interval clamp and pacing.
        assert_eq!(sync.interval(), Duration::from_secs(60));
        sync.set_interval(Duration::from_secs(0));
        assert_eq!(sync.interval(), Duration::from_secs(1));
        sync.set_interval(Duration::from_secs(15));
        assert_eq!(sync.pace(), Duration::from_secs(15));
        assert!(!sync.trigger().set_streamed(true));
        assert_eq!(sync.pace(), STREAMED_SYNC_INTERVAL);
        sync.set_interval(Duration::from_secs(600));
        assert_eq!(sync.pace(), Duration::from_secs(600));
        assert!(sync.trigger().set_streamed(false));
        sync.set_interval(Duration::from_secs(15));
        assert_eq!(sync.pace(), Duration::from_secs(15));

        // Last completed timestamp.
        assert_eq!(sync.last_sync_unix_seconds(), None);
        sync.record_completed(1_700_000_000);
        assert_eq!(sync.last_sync_unix_seconds(), Some(1_700_000_000));
        assert_ne!(SyncLoop::unix_now(), 0);

        // Slot admission, busy rejection, sweep counter, and panic safety.
        let first = sync.admit();
        assert!(matches!(first, Admission::Admitted(_)) && sync.is_syncing());
        assert!(matches!(sync.admit(), Admission::Busy));
        assert!(matches!(sync.admit_sweep(), Admission::Busy));
        assert_eq!(sync.sweeps.load(Ordering::Acquire), 0);
        drop(first);
        assert!(!sync.is_syncing());

        drop(sync.admit_sweep());
        assert_eq!(sync.sweeps.load(Ordering::Acquire), 1);

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _permit = sync.admit();
            panic!("pass body panicked");
        }));
        assert!(panicked.is_err() && !sync.is_syncing());
    }

    #[tokio::test]
    async fn should_hold_gate_until_last_quiesce_guard_drops() {
        let sync = make_loop();
        let outer = sync.drain(|| {}, Duration::from_secs(1)).await.unwrap();
        let inner = sync.drain(|| {}, Duration::from_secs(1)).await.unwrap();
        assert!(matches!(sync.admit(), Admission::Closed) && !sync.is_syncing());
        drop(inner);
        assert!(sync.admission_closed());
        drop(outer);
        assert!(!sync.admission_closed());
        assert!(matches!(sync.admit(), Admission::Admitted(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_block_drain_until_in_flight_pass_releases_slot() {
        let sync = make_loop();
        assert!(sync.wedge_slot_for_test());
        let drain_fut = sync.drain(|| {}, Duration::from_secs(2));
        tokio::pin!(drain_fut);
        assert!(futures::poll!(drain_fut.as_mut()).is_pending());
        assert!(sync.admission_closed());
        assert!(sync.is_syncing());

        sync.release_slot_for_test();
        let guard = tokio::time::timeout(Duration::from_secs(2), drain_fut)
            .await
            .expect("drain completes once slot releases");
        assert!(guard.is_some());
        drop(guard);
        assert!(!sync.admission_closed());
        assert!(!sync.is_syncing());
    }

    #[tokio::test]
    async fn should_call_stop_once_and_latch_the_gate_when_the_drain_times_out() {
        let sync = make_loop();
        assert!(sync.wedge_slot_for_test());
        let stops = AtomicUsize::new(0);

        let guard = sync
            .drain(
                || {
                    stops.fetch_add(1, Ordering::SeqCst);
                },
                Duration::from_millis(50),
            )
            .await;

        assert!(guard.is_none());
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        assert!(sync.admission_closed());

        assert!(matches!(sync.admit(), Admission::Busy));
        assert!(sync.admission_closed());

        sync.release_slot_for_test();
        assert!(matches!(sync.admit(), Admission::Admitted(_)));
        assert!(!sync.admission_closed());
    }

    #[tokio::test]
    async fn should_seal_admission_for_good_even_after_timeout() {
        let sync = make_loop();
        assert!(sync.wedge_slot_for_test());
        let guard = sync.drain(|| {}, Duration::from_millis(50)).await;
        assert!(guard.is_none());
        sync.seal_admission();

        sync.release_slot_for_test();
        assert!(matches!(sync.admit(), Admission::Closed));
        assert!(sync.admission_closed());

        let later = sync.drain(|| {}, Duration::from_secs(1)).await;
        assert!(later.is_some());
        drop(later);
        assert!(matches!(sync.admit(), Admission::Closed));
    }

    #[tokio::test]
    async fn should_hold_slot_until_wallet_sweep_permit_drops() {
        let sync = make_loop();
        let wallets = ArcSwap::from_pointee(BTreeMap::new());

        let (results, unix, permit) = sync
            .run_wallet_sweep(&wallets, |_id, _w| async {})
            .await
            .expect("admitted");
        assert!(results.is_empty());
        assert_ne!(unix, 0);
        assert!(sync.is_syncing());
        assert!(sync
            .run_wallet_sweep(&wallets, |_id, _w| async {})
            .await
            .is_none());
        drop(permit);
        assert!(!sync.is_syncing());

        let _guard = sync.drain(|| {}, Duration::from_secs(1)).await.unwrap();
        assert!(sync
            .run_wallet_sweep(&wallets, |_id, _w| async {})
            .await
            .is_none());
    }

    struct CountingCoordinator {
        sync: SyncLoop,
        passes: AtomicUsize,
    }

    impl SyncCoordinator for CountingCoordinator {
        fn sync_loop(&self) -> &SyncLoop {
            &self.sync
        }

        async fn background_pass(&self) {
            if let Admission::Admitted(_permit) = self.sync.admit_sweep() {
                self.passes.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    async fn wait_for_passes(coordinator: &CountingCoordinator, passes: usize, why: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while coordinator.passes.load(Ordering::SeqCst) < passes {
            assert!(tokio::time::Instant::now() < deadline, "{why}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn streamed_counting_coordinator() -> Arc<CountingCoordinator> {
        let coordinator = Arc::new(CountingCoordinator {
            sync: make_loop(),
            passes: AtomicUsize::new(0),
        });
        coordinator.sync.set_interval(Duration::from_secs(1));
        coordinator.sync.trigger().set_streamed(true);
        coordinator
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_poll_briskly_behind_a_latched_gate_and_resume_when_it_drains() {
        let coordinator = Arc::new(CountingCoordinator {
            sync: make_loop(),
            passes: AtomicUsize::new(0),
        });
        let sync = coordinator.sync_loop();
        sync.set_interval(Duration::from_secs(3600));

        assert!(sync.wedge_slot_for_test());
        assert!(sync.drain(|| {}, Duration::from_millis(50)).await.is_none());

        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(sync.is_running());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(coordinator.passes.load(Ordering::SeqCst), 0);

        sync.release_slot_for_test();
        wait_for_passes(&coordinator, 1, "loop resumed after wedge drained").await;
        assert!(!sync.admission_closed());

        assert!(sync
            .drain(|| sync.cancel_loop(), Duration::from_secs(2))
            .await
            .is_some());
        assert!(!sync.is_running());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_reopen_stale_latch_on_start_and_keep_restart_cancellable() {
        let registry = ThreadRegistry::<WalletWorker>::new();
        let coordinator = Arc::new(CountingCoordinator {
            sync: SyncLoop::new(WalletWorker::DpnsSync, Arc::clone(&registry), 60),
            passes: AtomicUsize::new(0),
        });
        let sync = coordinator.sync_loop();

        assert!(sync.wedge_slot_for_test());
        assert!(sync.drain(|| {}, Duration::from_millis(50)).await.is_none());
        sync.release_slot_for_test();
        assert!(sync.admission_closed());

        // Start clears stale latch and runs first pass immediately; second start is a no-op.
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(!sync.admission_closed());
        wait_for_passes(&coordinator, 1, "first pass ran").await;

        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(coordinator.passes.load(Ordering::SeqCst), 1);

        // Quick stop + restart keeps new loop cancellable and joins cleanly.
        sync.cancel_loop();
        assert!(!sync.is_running());
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(sync.is_running());
        sync.cancel_loop();
        assert!(!sync.is_running());

        let report = registry.shutdown().await;
        assert!(report.all_clean(), "{report:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_run_a_pass_when_woken_before_the_interval() {
        let coordinator = Arc::new(CountingCoordinator {
            sync: make_loop(),
            passes: AtomicUsize::new(0),
        });
        let sync = coordinator.sync_loop();
        sync.set_interval(Duration::from_secs(3600));

        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        wait_for_passes(&coordinator, 1, "first pass runs immediately").await;
        sync.trigger().wake();
        wait_for_passes(&coordinator, 2, "wake ended the sleep").await;

        assert!(sync
            .drain(|| sync.cancel_loop(), Duration::from_secs(2))
            .await
            .is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_run_a_second_pass_shortly_after_a_wake() {
        let coordinator = streamed_counting_coordinator();
        let sync = coordinator.sync_loop();
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        wait_for_passes(&coordinator, 1, "first pass runs").await;

        sync.trigger().wake();
        wait_for_passes(&coordinator, 3, "wake's two passes ran").await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(coordinator.passes.load(Ordering::SeqCst), 3);

        assert!(sync
            .drain(|| sync.cancel_loop(), Duration::from_secs(2))
            .await
            .is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_retry_a_woken_pass_another_pass_held_off() {
        let coordinator = streamed_counting_coordinator();
        let sync = coordinator.sync_loop();
        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        wait_for_passes(&coordinator, 1, "first pass runs").await;

        assert!(sync.wedge_slot_for_test());
        sync.trigger().wake();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(coordinator.passes.load(Ordering::SeqCst), 1);
        sync.release_slot_for_test();
        wait_for_passes(&coordinator, 2, "owed pass ran once slot freed").await;

        assert!(sync
            .drain(|| sync.cancel_loop(), Duration::from_secs(2))
            .await
            .is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_call_the_start_hook_once_the_loop_runs() {
        let coordinator = Arc::new(CountingCoordinator {
            sync: make_loop(),
            passes: AtomicUsize::new(0),
        });
        let saw_running = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(&coordinator);
        let seen = Arc::clone(&saw_running);
        coordinator.sync_loop().trigger().on_loop_start(move || {
            let running = weak
                .upgrade()
                .is_some_and(|coordinator| coordinator.sync_loop().is_running());
            seen.store(running, Ordering::SeqCst);
        });

        start_sync_loop(Arc::clone(&coordinator), None, "counting");
        assert!(saw_running.load(Ordering::SeqCst));

        let sync = coordinator.sync_loop();
        assert!(sync
            .drain(|| sync.cancel_loop(), Duration::from_secs(2))
            .await
            .is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_keep_gate_closed_when_another_holder_drops_during_in_flight_drain() {
        let gate = Arc::new(QuiesceGate::default());
        let is_syncing = Arc::new(AtomicBool::new(false));
        let guard_a = drain_pass(&gate, &is_syncing, || {}, Duration::from_secs(1))
            .await
            .expect("idle drain");

        is_syncing.store(true, Ordering::Release);
        let gate_b = Arc::clone(&gate);
        let is_syncing_b = Arc::clone(&is_syncing);
        let (b_drained_tx, b_drained_rx) = tokio::sync::oneshot::channel::<bool>();
        let (b_release_tx, b_release_rx) = tokio::sync::oneshot::channel::<()>();
        let b = tokio::spawn(async move {
            let guard = drain_pass(&gate_b, &is_syncing_b, || {}, Duration::from_secs(5)).await;
            let _ = b_drained_tx.send(guard.is_some());
            let _ = b_release_rx.await;
            drop(guard);
        });
        tokio::time::sleep(Duration::from_millis(50)).await;

        drop(guard_a);
        assert!(gate.is_closed());

        is_syncing.store(false, Ordering::Release);
        assert!(tokio::time::timeout(Duration::from_secs(2), b_drained_rx)
            .await
            .unwrap()
            .unwrap());
        assert!(gate.is_closed());

        b_release_tx.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), b)
            .await
            .unwrap()
            .unwrap();
        assert!(!gate.is_closed());
    }

    #[tokio::test(start_paused = true)]
    async fn should_clear_latch_via_reopen_if_drained_only_when_idle_and_respect_holds_and_seal() {
        let gate = QuiesceGate::default();
        let is_syncing = AtomicBool::new(true);

        assert!(
            drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
                .await
                .is_none()
        );
        assert!(!gate.reopen_if_drained(&is_syncing));
        assert!(gate.is_closed());

        is_syncing.store(false, Ordering::Release);
        assert!(gate.reopen_if_drained(&is_syncing));
        assert!(!gate.is_closed());
        assert!(gate.reopen_if_drained(&is_syncing));

        is_syncing.store(true, Ordering::Release);
        assert!(
            drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
                .await
                .is_none()
        );
        is_syncing.store(false, Ordering::Release);
        let hold = gate.hold();
        assert!(gate.reopen_if_drained(&is_syncing));
        assert!(gate.is_closed());
        drop(hold);
        assert!(!gate.is_closed());

        gate.seal();
        assert!(gate.reopen_if_drained(&is_syncing));
        assert!(gate.is_closed());
    }
}
