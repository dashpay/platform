//! Event handler that drives the DashPay payment hooks off upstream
//! `WalletEvent`s.
//!
//! Registered as one of the [`PlatformEventHandler`]s in
//! [`PlatformEventManager`](crate::events::PlatformEventManager), this
//! keeps the DashPay-payment domain logic out of the generic
//! core-changeset bridge ([`spawn_wallet_event_adapter`]): the bridge
//! projects every event into a `CoreChangeSet` and persists it, while
//! this handler independently records incoming payments.
//!
//! # Incoming only
//!
//! A *sent* payment's status is not this handler's to write. The broadcast
//! bus this handler runs off is lossy — it drops events under
//! `RecvError::Lagged` during catch-up — and the two events that decide a
//! sent payment's fate do not survive that: a sweep never re-emits once the
//! wallet has dropped the loser's record, so a dropped one is unrecoverable.
//! The adapter drains the lossless persistence channel instead, and resolves
//! every sent-payment verdict there so the flip rides the same `store()`
//! round as the rows that justify it (`sent_payment_verdicts` in
//! `crate::changeset::core_bridge`). Incoming payments have no such
//! constraint: they are idempotent inserts re-derivable from
//! receival-account UTXOs, so a dropped event costs nothing but latency.
//!
//! # Why it spawns
//!
//! [`PlatformEventHandler::on_wallet_event`] is synchronous and is
//! dispatched from dash-spv's wallet-event broadcast monitor, which can
//! fire while SPV holds the wallet-manager write lock. The payment hooks
//! are async and take that same write lock, so they cannot run inline.
//! The handler therefore captures an owned copy of the event and spawns
//! a task that queues on the write lock and runs once SPV releases it.
//! Every hook path is idempotent per txid (re-detections converge and
//! the recurring reconcile sweep backfills anything a lagged broadcast
//! dropped), so running off the core-store bridge's ordering is safe —
//! a payment row's only foreign key is to its `identities` parent, never
//! to a core transaction row.

use std::sync::Arc;
use std::{future::Future, sync::Mutex};

use dash_spv::EventHandler;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet_manager::{WalletEvent, WalletId, WalletManager};
use tokio::sync::RwLock;

use crate::changeset::traits::PlatformWalletPersistence;
use crate::events::PlatformEventHandler;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Records incoming DashPay payments in response to upstream
/// `WalletEvent`s. Sent-payment verdicts belong to the wallet-event
/// adapter — see the module docs.
///
/// Holds the manager's `wallet_manager` (for the in-memory identity /
/// payment state the hooks mutate) and an `Arc<dyn PlatformWalletPersistence>`
/// (to persist the resulting payment entries). Both are cheap `Arc`
/// clones taken at manager construction.
pub(crate) struct DashPayPaymentHandler {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Arc<dyn PlatformWalletPersistence>,
    tasks: PaymentTaskTracker,
}

struct PaymentTaskState {
    accepting: bool,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

/// Admission gate and join barrier for asynchronous payment hooks.
///
/// Event dispatch is synchronous, so the gate uses a short standard mutex:
/// checking admission and recording the resulting task happen atomically with
/// respect to shutdown. No mutex guard is held while a task is awaited.
struct PaymentTaskTracker {
    state: Mutex<PaymentTaskState>,
}

impl PaymentTaskTracker {
    fn new() -> Self {
        Self {
            state: Mutex::new(PaymentTaskState {
                accepting: true,
                handles: Vec::new(),
            }),
        }
    }

    fn spawn<F>(&self, future: F) -> bool
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut state = self.state.lock().expect("payment task mutex poisoned");
        if !state.accepting {
            return false;
        }

        // Completed tasks cannot fire another callback and need not be kept
        // until manager destruction. This bounds the tracker during long syncs.
        state.handles.retain(|handle| !handle.is_finished());
        state.handles.push(tokio::spawn(future));
        true
    }

    /// Unbounded drain — test-only convenience over
    /// [`quiesce_within`](Self::quiesce_within) with an effectively
    /// infinite budget.
    #[cfg(test)]
    async fn quiesce(&self) {
        let _ = self
            .quiesce_within(std::time::Duration::from_secs(60 * 60))
            .await;
    }

    /// Close admission and join every admitted task, bounded by `budget`.
    ///
    /// Returns `true` when every task terminated. Two phases, each under a
    /// **shared** deadline so the whole drain is bounded by
    /// `budget + PAYMENT_ABORT_GRACE` regardless of how many stragglers
    /// there are: every task gets until `budget` to finish on its own, then
    /// every survivor is aborted *first* and only then confirmed, all
    /// against one [`PAYMENT_ABORT_GRACE`](crate::manager::PAYMENT_ABORT_GRACE)
    /// deadline. (Aborting and confirming one straggler at a time would
    /// cost `survivors × PAYMENT_ABORT_GRACE`, which is not the bound
    /// `shutdown` advertises.)
    ///
    /// A task stuck in a synchronous call (e.g. an FFI persister `store`)
    /// cannot be interrupted by an abort — it is put **back into the
    /// tracker** (so a destroy retry re-joins it instead of silently
    /// detaching a callback-capable task) and the method returns `false`.
    ///
    /// Aborting is safe here: the payment hooks are reconciliation-based
    /// (re-derivable from wallet transaction records on the next launch),
    /// so a hook cancelled between awaits loses no unrecoverable state.
    async fn quiesce_within(&self, budget: std::time::Duration) -> bool {
        let handles = {
            let mut state = self.state.lock().expect("payment task mutex poisoned");
            state.accepting = false;
            std::mem::take(&mut state.handles)
        };

        // Phase 1 — graceful, one shared deadline for all tasks.
        let deadline = tokio::time::Instant::now() + budget;
        let mut survivors = Vec::new();
        for mut handle in handles {
            match tokio::time::timeout_at(deadline, &mut handle).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(?error, "DashPay payment task join error"),
                Err(_) => survivors.push(handle),
            }
        }

        if survivors.is_empty() {
            return true;
        }

        // Phase 2 — abort EVERY straggler before awaiting any of them, so
        // the grace below is paid once rather than once per straggler.
        for handle in &survivors {
            handle.abort();
        }
        let abort_deadline = tokio::time::Instant::now() + crate::manager::PAYMENT_ABORT_GRACE;
        let mut still_live = Vec::new();
        for mut handle in survivors {
            match tokio::time::timeout_at(abort_deadline, &mut handle).await {
                Ok(Err(error)) if !error.is_cancelled() => {
                    tracing::warn!(?error, "DashPay payment task abort join error");
                }
                Ok(_) => {}
                Err(_) => still_live.push(handle),
            }
        }

        if still_live.is_empty() {
            return true;
        }
        tracing::warn!(
            survivors = still_live.len(),
            "DashPay payment tasks did not terminate within the drain budget; \
             keeping them tracked for a retry"
        );
        let mut state = self.state.lock().expect("payment task mutex poisoned");
        state.handles.extend(still_live);
        false
    }

    #[cfg(test)]
    fn is_accepting(&self) -> bool {
        self.state
            .lock()
            .expect("payment task mutex poisoned")
            .accepting
    }
}

impl DashPayPaymentHandler {
    pub(crate) fn new(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        persister: Arc<dyn PlatformWalletPersistence>,
    ) -> Self {
        Self {
            wallet_manager,
            persister,
            tasks: PaymentTaskTracker::new(),
        }
    }

    /// Stop admitting callback-bearing work and join every task admitted
    /// before the gate closed, bounded by `budget`. Idempotent.
    ///
    /// Returns `false` when a task outlived the budget (and its post-abort
    /// grace); the straggler stays tracked so a retry can re-join it, and
    /// the caller must report the shutdown non-clean — these tasks clone
    /// the FFI persister and can fire host callbacks.
    #[must_use = "a false return means a callback-capable task is still live; report non-clean"]
    pub(crate) async fn quiesce_within(&self, budget: std::time::Duration) -> bool {
        self.tasks.quiesce_within(budget).await
    }
}

impl EventHandler for DashPayPaymentHandler {
    fn on_wallet_event(&self, event: &WalletEvent) {
        if !drives_payment_hooks(event) {
            return;
        }
        // Capture owned clones so the async hooks can outlive this
        // synchronous dispatch. See the module docs for why this runs on
        // its own task rather than inline.
        let wallet_manager = Arc::clone(&self.wallet_manager);
        let persister = Arc::clone(&self.persister);
        let event = event.clone();
        self.tasks.spawn(async move {
            let wallet_id = event.wallet_id();
            // A fresh handle carries its own contact-payment gate, so it must
            // only write incoming-payment history, never the external-account
            // pools that `WalletPersister::lock_contact_payments` orders.
            let wallet_persister =
                crate::wallet::persister::WalletPersister::new(wallet_id, persister);
            run_dashpay_payment_hooks(&wallet_manager, &wallet_id, &wallet_persister, &event).await;
        });
    }
}

impl PlatformEventHandler for DashPayPaymentHandler {}

/// Transaction records carried by `event` that should drive the DashPay
/// incoming-payment recorder.
///
/// [`WalletEvent::TransactionDetected`] is the first off-chain sighting of
/// a transaction — mempool, or a direct InstantSend lock.
/// [`WalletEvent::BlockProcessed`] carries the records a block changed:
/// `inserted` (first stored in this block) and `updated`
/// (previously-known records that this block confirmed); a payment first
/// seen in a block arrives only in `inserted`. `matured` is
/// coinbase-maturity only — never a DashPay payment — so it is excluded.
fn dashpay_payment_records(event: &WalletEvent) -> Vec<&TransactionRecord> {
    // Exhaustive on purpose (no `_` arm): a new upstream `WalletEvent`
    // variant that carries transaction records must fail to compile here
    // rather than be silently dropped.
    match event {
        WalletEvent::TransactionDetected { record, .. } => vec![record.as_ref()],
        WalletEvent::BlockProcessed {
            inserted, updated, ..
        } => inserted.iter().chain(updated.iter()).collect(),
        // Neither of the two sent-payment verdict carriers routes here.
        // `TransactionsSwept` carries txids, not records — the wallet has
        // already dropped the records it names — and
        // `TransactionInstantLocked` carries only a txid. Both are resolved
        // by the wallet-event adapter instead, on the lossless channel and
        // on the same store round as the rows that justify the verdict
        // (see the module docs).
        // `ChainTruncated` carries txids of dropped records, not records.
        WalletEvent::TransactionInstantLocked { .. }
        | WalletEvent::TransactionsSwept { .. }
        | WalletEvent::ChainTruncated { .. }
        | WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::ChainLockProcessed { .. } => Vec::new(),
    }
}

/// Whether `event` is worth spawning a payment-hook task for.
///
/// Exactly the record-bearing events ([`dashpay_payment_records`]). A
/// `BlockProcessed` that changed no records — the common case while syncing
/// past empty blocks — has no payment work, so it is skipped rather than
/// spawning a task that would only take and release the wallet-manager write
/// lock for nothing. Allocation-free.
fn drives_payment_hooks(event: &WalletEvent) -> bool {
    match event {
        WalletEvent::TransactionDetected { .. } => true,
        WalletEvent::BlockProcessed {
            inserted, updated, ..
        } => !inserted.is_empty() || !updated.is_empty(),
        // No records to route (see `dashpay_payment_records`), so a task here
        // would take and release the wallet-manager write lock for nothing.
        // `TransactionInstantLocked` and `TransactionsSwept` are the two
        // sent-payment verdict carriers and belong to the wallet-event
        // adapter's own store round.
        WalletEvent::TransactionInstantLocked { .. }
        | WalletEvent::TransactionsSwept { .. }
        | WalletEvent::ChainTruncated { .. }
        | WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::ChainLockProcessed { .. } => false,
    }
}

/// Run the DashPay payment hooks for `event`: record any incoming DashPay
/// payment the records it carries pay to.
///
/// Sent payments are not touched here — both terminals of a sent entry are
/// resolved by the wallet-event adapter, on the lossless channel and on the
/// same store round as the rows that justify them (see the module docs).
/// Idempotent per txid, so re-detections and repeated block-processing rounds
/// converge without duplicating entries.
pub(crate) async fn run_dashpay_payment_hooks(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    persister: &crate::wallet::persister::WalletPersister,
    event: &WalletEvent,
) {
    for record in dashpay_payment_records(event) {
        crate::wallet::identity::network::record_incoming_dashpay_payments(
            wallet_manager,
            wallet_id,
            persister,
            record,
        )
        .await;
    }
}

#[cfg(test)]
mod tests;
