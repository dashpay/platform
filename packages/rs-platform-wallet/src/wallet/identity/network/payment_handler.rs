//! Event handler that drives the DashPay payment hooks off upstream
//! `WalletEvent`s.

use std::sync::Arc;
use std::{future::Future, sync::Mutex};

use dash_spv::EventHandler;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet_manager::{WalletEvent, WalletId, WalletManager};
use tokio::sync::RwLock;

use crate::changeset::traits::PlatformWalletPersistence;
use crate::events::PlatformEventHandler;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Records incoming DashPay payments in response to upstream `WalletEvent`s. Sent-payment verdicts
/// belong to the wallet-event adapter — see the module docs.
pub(crate) struct DashPayPaymentHandler {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Arc<dyn PlatformWalletPersistence>,
    tasks: PaymentTaskTracker,
}

struct PaymentTaskState {
    accepting: bool,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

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

    #[cfg(test)]
    async fn quiesce(&self) {
        let _ = self
            .quiesce_within(std::time::Duration::from_secs(60 * 60))
            .await;
    }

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
        let wallet_manager = Arc::clone(&self.wallet_manager);
        let persister = Arc::clone(&self.persister);
        let event = event.clone();
        self.tasks.spawn(async move {
            let wallet_id = event.wallet_id();
            let wallet_persister =
                crate::wallet::persister::WalletPersister::new(wallet_id, persister);
            run_dashpay_payment_hooks(&wallet_manager, &wallet_id, &wallet_persister, &event).await;
        });
    }
}

impl PlatformEventHandler for DashPayPaymentHandler {}

fn dashpay_payment_records(event: &WalletEvent) -> Vec<&TransactionRecord> {
    match event {
        WalletEvent::TransactionDetected { record, .. } => vec![record.as_ref()],
        WalletEvent::BlockProcessed {
            inserted, updated, ..
        } => inserted.iter().chain(updated.iter()).collect(),
        WalletEvent::TransactionInstantLocked { .. }
        | WalletEvent::TransactionsSwept { .. }
        | WalletEvent::ChainTruncated { .. }
        | WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::ChainLockProcessed { .. } => Vec::new(),
    }
}

fn drives_payment_hooks(event: &WalletEvent) -> bool {
    match event {
        WalletEvent::TransactionDetected { .. } => true,
        WalletEvent::BlockProcessed {
            inserted, updated, ..
        } => !inserted.is_empty() || !updated.is_empty(),
        WalletEvent::TransactionInstantLocked { .. }
        | WalletEvent::TransactionsSwept { .. }
        | WalletEvent::ChainTruncated { .. }
        | WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::ChainLockProcessed { .. } => false,
    }
}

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
