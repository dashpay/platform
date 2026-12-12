//! Event handler driving incoming DashPay payment hooks off `WalletEvent`s.
//!
//! Sent-payment verdicts belong to the lossless wallet-event adapter in
//! `crate::changeset::core_bridge`; this handler records incoming payments only
//! (idempotent and re-derivable from receival-account UTXOs).

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dash_spv::EventHandler;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet_manager::{WalletEvent, WalletId, WalletManager};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tokio::time::{timeout_at, Instant};

use crate::changeset::traits::PlatformWalletPersistence;
use crate::events::PlatformEventHandler;
use crate::manager::PAYMENT_ABORT_GRACE;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::network::record_incoming_dashpay_payments;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Records incoming DashPay payments in response to upstream `WalletEvent`s.
pub(crate) struct DashPayPaymentHandler {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Arc<dyn PlatformWalletPersistence>,
    tasks: PaymentTaskTracker,
}

struct PaymentTaskState {
    accepting: bool,
    handles: Vec<JoinHandle<()>>,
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
        let mut state = lock_unpoisoned(&self.state);
        if !state.accepting {
            return false;
        }
        state.handles.retain(|handle| !handle.is_finished());
        state.handles.push(tokio::spawn(future));
        true
    }

    #[cfg(test)]
    async fn quiesce(&self) {
        let _ = self.quiesce_within(Duration::from_secs(60 * 60)).await;
    }

    async fn quiesce_within(&self, budget: Duration) -> bool {
        let handles = {
            let mut state = lock_unpoisoned(&self.state);
            state.accepting = false;
            std::mem::take(&mut state.handles)
        };

        let deadline = Instant::now() + budget;
        let mut survivors = Vec::new();
        for mut handle in handles {
            match timeout_at(deadline, &mut handle).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(?error, "DashPay payment task join error"),
                Err(_) => survivors.push(handle),
            }
        }
        if survivors.is_empty() {
            return true;
        }

        for handle in &survivors {
            handle.abort();
        }
        let abort_deadline = Instant::now() + PAYMENT_ABORT_GRACE;
        let mut still_live = Vec::new();
        for mut handle in survivors {
            match timeout_at(abort_deadline, &mut handle).await {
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
        lock_unpoisoned(&self.state).handles.extend(still_live);
        false
    }

    #[cfg(test)]
    fn is_accepting(&self) -> bool {
        lock_unpoisoned(&self.state).accepting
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

    /// Stop admitting work and join every admitted task within `budget`.
    #[must_use = "a false return means a callback-capable task is still live; report non-clean"]
    pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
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
            let wallet_persister = WalletPersister::new(wallet_id, persister);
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

/// Run the incoming DashPay payment hooks for every record carried by `event`.
pub(crate) async fn run_dashpay_payment_hooks(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    persister: &WalletPersister,
    event: &WalletEvent,
) {
    for record in dashpay_payment_records(event) {
        record_incoming_dashpay_payments(wallet_manager, wallet_id, persister, record).await;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    use dashcore::blockdata::transaction::Transaction;
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::{OutPoint, TxIn, Txid};
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::transaction_record::TransactionDirection;
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};
    use key_wallet::WalletCoreBalance;

    use super::*;

    fn record(seed: u8) -> TransactionRecord {
        let tx = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from([seed; 32]), 0),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        )
    }

    fn block_processed(
        inserted: Vec<TransactionRecord>,
        updated: Vec<TransactionRecord>,
        matured: Vec<TransactionRecord>,
    ) -> WalletEvent {
        WalletEvent::BlockProcessed {
            wallet_id: [0u8; 32],
            height: 1,
            chain_lock: None,
            inserted,
            updated,
            matured,
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
            addresses_derived: Vec::new(),
            locked_outpoints: Vec::new(),
        }
    }

    #[test]
    fn dashpay_payment_records_covers_block_processed_inserted_and_updated() {
        let event = block_processed(vec![record(0x01)], vec![record(0x02)], vec![record(0x03)]);
        let txids: Vec<_> = dashpay_payment_records(&event)
            .iter()
            .map(|r| r.txid)
            .collect();
        assert_eq!(txids, vec![record(0x01).txid, record(0x02).txid]);
        assert!(drives_payment_hooks(&event));
    }

    #[test]
    fn dashpay_payment_records_covers_transaction_detected() {
        let event = WalletEvent::TransactionDetected {
            wallet_id: [0u8; 32],
            record: Box::new(record(0x07)),
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
            addresses_derived: Vec::new(),
            locked_outpoints: Vec::new(),
        };
        let txids: Vec<_> = dashpay_payment_records(&event)
            .iter()
            .map(|r| r.txid)
            .collect();
        assert_eq!(txids, vec![record(0x07).txid]);
        assert!(drives_payment_hooks(&event));
    }

    #[test]
    fn should_skip_non_record_and_empty_block_events() {
        let skipped = [
            WalletEvent::SyncHeightAdvanced {
                wallet_id: [0u8; 32],
                height: 42,
            },
            WalletEvent::TransactionInstantLocked {
                wallet_id: [0u8; 32],
                txid: Txid::from([0x11; 32]),
                instant_lock: InstantLock::default(),
                balance: WalletCoreBalance::default(),
                account_balances: BTreeMap::new(),
            },
            WalletEvent::TransactionsSwept {
                wallet_id: [0u8; 32],
                txids: vec![Txid::from([0x21; 32])],
                superseded_by: Txid::from([0x22; 32]),
                winner_block: None,
                released_outpoints: Vec::new(),
                balance: WalletCoreBalance::default(),
                account_balances: BTreeMap::new(),
            },
            WalletEvent::ChainTruncated {
                wallet_id: [0u8; 32],
                height: 42,
                txids: vec![Txid::from([0x31; 32])],
                unconfirmed_txids: vec![Txid::from([0x32; 32])],
                restored_outpoints: Vec::new(),
                balance: WalletCoreBalance::default(),
                account_balances: BTreeMap::new(),
            },
            block_processed(Vec::new(), Vec::new(), vec![record(0x05)]),
        ];
        for event in &skipped {
            assert!(dashpay_payment_records(event).is_empty(), "{event:?}");
            assert!(!drives_payment_hooks(event), "{event:?}");
        }
    }

    #[tokio::test]
    async fn payment_task_quiesce_closes_admission_and_joins_in_flight_work() {
        let tasks = Arc::new(PaymentTaskTracker::new());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let completed = Arc::new(AtomicBool::new(false));
        let completed_by_task = Arc::clone(&completed);

        assert!(tasks.spawn(async move {
            let _ = started_tx.send(());
            let _ = release_rx.await;
            completed_by_task.store(true, Ordering::SeqCst);
        }));
        started_rx.await.expect("tracked task should start");

        let tasks_for_shutdown = Arc::clone(&tasks);
        let shutdown = tokio::spawn(async move { tasks_for_shutdown.quiesce().await });

        while tasks.is_accepting() {
            tokio::task::yield_now().await;
        }
        assert!(!shutdown.is_finished(), "quiesce must await admitted work");

        let ran_after_close = Arc::new(AtomicBool::new(false));
        let ran_flag = Arc::clone(&ran_after_close);
        assert!(!tasks.spawn(async move {
            ran_flag.store(true, Ordering::SeqCst);
        }));

        release_tx
            .send(())
            .expect("tracked task should still exist");
        shutdown.await.expect("quiesce task should join");
        assert!(completed.load(Ordering::SeqCst));
        assert!(!ran_after_close.load(Ordering::SeqCst));

        tasks.quiesce().await;
        assert!(!tasks.spawn(async {}));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quiesce_within_aborts_await_parked_straggler_and_reports_clean() {
        let tasks = Arc::new(PaymentTaskTracker::new());
        assert!(tasks.spawn(async { std::future::pending::<()>().await }));

        let drained = tokio::time::timeout(
            Duration::from_secs(5),
            tasks.quiesce_within(Duration::from_millis(50)),
        )
        .await
        .expect("bounded quiesce must return");
        assert!(drained);
        assert!(!tasks.spawn(async {}));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn quiesce_within_keeps_unabortable_straggler_tracked_and_reports_false() {
        let tasks = Arc::new(PaymentTaskTracker::new());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        assert!(tasks.spawn(async move {
            let _ = started_tx.send(());
            std::thread::sleep(Duration::from_millis(2500));
        }));
        started_rx.await.expect("straggler should start");

        assert!(!tasks.quiesce_within(Duration::from_millis(50)).await);
        let retry = tokio::time::timeout(
            Duration::from_secs(10),
            tasks.quiesce_within(Duration::from_secs(10)),
        )
        .await
        .expect("retry quiesce must return");
        assert!(retry);
    }
}
