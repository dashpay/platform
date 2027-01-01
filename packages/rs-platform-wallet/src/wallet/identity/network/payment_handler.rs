//! Event handler that drives the DashPay payment hooks off upstream
//! `WalletEvent`s.

use std::sync::Arc;
use std::{future::Future, sync::Mutex};

use crate::manager::PAYMENT_ABORT_GRACE;
use dash_spv::EventHandler;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet_manager::{WalletEvent, WalletId, WalletManager};
use tokio::sync::{Mutex as AsyncMutex, RwLock};
use tokio::task::JoinHandle;
use tokio::time::{timeout, timeout_at, Instant};

use crate::changeset::CommitQueue;
use crate::events::PlatformEventHandler;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Records incoming DashPay payments in response to upstream `WalletEvent`s. Sent-payment verdicts
/// belong to the wallet-event adapter — see the module docs.
pub(crate) struct DashPayPaymentHandler {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    commits: Arc<CommitQueue>,
    tasks: PaymentTaskTracker,
}

struct PaymentTaskTracker {
    accepting: Mutex<Option<Vec<JoinHandle<()>>>>,
    draining: AsyncMutex<Vec<JoinHandle<()>>>,
}

impl PaymentTaskTracker {
    fn new() -> Self {
        Self {
            accepting: Mutex::new(Some(Vec::new())),
            draining: AsyncMutex::default(),
        }
    }

    fn spawn<F>(&self, future: F) -> bool
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut state = self.accepting.lock().expect("payment task mutex poisoned");
        let Some(handles) = state.as_mut() else {
            return false;
        };
        handles.retain(|handle| !handle.is_finished());
        handles.push(tokio::spawn(future));
        true
    }

    #[cfg(test)]
    async fn quiesce(&self) {
        let _ = self
            .quiesce_within(std::time::Duration::from_secs(60 * 60))
            .await;
    }

    async fn quiesce_within(&self, budget: std::time::Duration) -> bool {
        let deadline = Instant::now() + budget;
        let Ok(mut handles) = timeout_at(deadline, self.draining.lock()).await else {
            return false;
        };
        if let Some(tasks) = self
            .accepting
            .lock()
            .expect("payment task mutex poisoned")
            .take()
        {
            *handles = tasks;
        }
        if timeout_at(deadline, Self::join(&mut handles)).await.is_ok() {
            return true;
        }
        for task in handles.iter() {
            task.abort();
        }
        timeout(PAYMENT_ABORT_GRACE, Self::join(&mut handles))
            .await
            .is_ok()
    }

    async fn join(handles: &mut Vec<JoinHandle<()>>) {
        while let Some(task) = handles.last_mut() {
            if let Err(error) = task.await {
                if !error.is_cancelled() {
                    tracing::warn!(?error, "DashPay payment task join error");
                }
            }
            handles.pop();
        }
    }

    #[cfg(test)]
    fn is_accepting(&self) -> bool {
        self.accepting.lock().unwrap().is_some()
    }
}

impl DashPayPaymentHandler {
    pub(crate) fn new(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        commits: Arc<CommitQueue>,
    ) -> Self {
        Self {
            wallet_manager,
            commits,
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
        let commits = Arc::clone(&self.commits);
        let event = event.clone();
        self.tasks.spawn(async move {
            let wallet_id = event.wallet_id();
            let Some(commits) = commits.registered(&wallet_id) else {
                return;
            };
            let wallet_persister = crate::wallet::persister::WalletPersister::on(commits);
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
