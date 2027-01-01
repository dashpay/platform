//! The resend loop: handing the sends a load found unfinished to the network again.
//!
//! Started by the manager itself, once a load gave it such a send. A registry worker, so
//! [`PlatformWalletManager::shutdown`] ends the pass in flight and joins the loop thread like every
//! other coordinator. A send leaves the loop once it was handed to the network, whose own
//! rebroadcast goes on from there, or once it is known to be lost. One that did not leave the
//! device stays for the next pass.

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dash_async::ThreadRegistry;
use dashcore::Transaction;
use futures::future::join_all;

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::PlatformWalletPersistence;
use crate::manager::load::{resend_one, ResendOutcome};
use crate::manager::pending_operations::resume_loop_can_run;
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::{PlatformWalletManager, WalletWorker};
use crate::wallet::core::WatchedSend;
use crate::wallet::ledger::WalletLedger;

/// The stack of the loop thread, as much as the other loop that sends Core transactions has.
const RESEND_STACK_BYTES: usize = 8 * 1024 * 1024;

/// How long a pass waits for peers before it leaves its sends to the next one.
const TRANSPORT_READY_WAIT: Duration = Duration::from_secs(90);

const SECONDS_BETWEEN_PASSES: u64 = 60;

/// The sends of one loaded wallet that go to the network again, a parent before its child.
pub(super) struct PendingResends {
    ledger: Arc<WalletLedger>,
    broadcaster: Arc<dyn TransactionBroadcaster>,
    sends: Mutex<VecDeque<(Transaction, WatchedSend)>>,
}

impl PendingResends {
    pub(super) fn new(
        ledger: Arc<WalletLedger>,
        broadcaster: Arc<dyn TransactionBroadcaster>,
        sends: Vec<(Transaction, WatchedSend)>,
    ) -> Self {
        Self {
            ledger,
            broadcaster,
            sends: Mutex::new(sends.into()),
        }
    }

    fn sends(&self) -> MutexGuard<'_, VecDeque<(Transaction, WatchedSend)>> {
        self.sends.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The send to hand over next. It stays first until its outcome is known, so a pass that is
    /// dropped loses none.
    fn next(&self) -> Option<Transaction> {
        self.sends()
            .front()
            .map(|(transaction, _)| transaction.clone())
    }

    /// Hand the sends over, one after the other, until one does not leave the device.
    async fn resend(&self) {
        let broadcaster = self.broadcaster.as_ref();
        while let Some(transaction) = self.next() {
            if !broadcaster.wait_until_ready(TRANSPORT_READY_WAIT).await {
                break;
            }
            match resend_one(&self.ledger, broadcaster, &transaction).await {
                ResendOutcome::Dispatched | ResendOutcome::Superseded => {
                    self.sends().pop_front();
                }
                ResendOutcome::Abandoned => self.sends().clear(),
                ResendOutcome::NotSent => break,
            }
        }
        let waiting = self.sends().len();
        if waiting > 0 {
            tracing::warn!(
                wallet_id = %hex::encode(self.ledger.wallet_id()),
                waiting,
                "no peers to hand unconfirmed sends to; they are tried again later"
            );
        }
    }
}

/// The coordinator of the resend loop.
pub(crate) struct PendingResendsManager {
    sync: SyncLoop,
    queue: Mutex<Vec<Arc<PendingResends>>>,
}

impl PendingResendsManager {
    pub(crate) fn new(registry: Arc<ThreadRegistry<WalletWorker>>) -> Self {
        Self {
            sync: SyncLoop::new(
                WalletWorker::PendingResends,
                registry,
                SECONDS_BETWEEN_PASSES,
            ),
            queue: Mutex::default(),
        }
    }

    fn queue(&self) -> MutexGuard<'_, Vec<Arc<PendingResends>>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start(self: Arc<Self>) {
        if self.sync.is_running() {
            self.sync.trigger().wake();
        } else {
            start_sync_loop(
                self,
                NonZeroUsize::new(RESEND_STACK_BYTES),
                "pending resends",
            );
        }
    }

    /// Stop the loop without waiting for the pass in flight.
    pub(super) fn stop(&self) {
        self.sync.cancel_loop();
    }

    /// Stop the loop and wait up to `budget` for the pass in flight, which ends at its next look,
    /// for good: no pass is admitted on this coordinator again. Returns whether the pass drained.
    pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
        self.sync.drain_sealed(|| self.stop(), budget).await
    }

    /// One pass: every wallet at once, so that one which waits does not hold up another.
    async fn resend_all(&self) {
        // The permit holds the slot until the pass is over: a shutdown that drains it waits.
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return;
        };
        let wallets = self.queue().clone();
        if !wallets.is_empty() {
            tokio::select! {
                _ = join_all(wallets.iter().map(|wallet| wallet.resend())) => {}
                () = self.sync.drain_begins() => {}
            }
            self.queue().retain(|wallet| wallet.next().is_some());
        }
        self.sync.record_completed(SyncLoop::unix_now());
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.sync.is_running()
    }

    #[cfg(test)]
    pub(crate) fn is_resending(&self) -> bool {
        self.sync.is_syncing()
    }

    /// How many sends wait for the network.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.queue().iter().map(|wallet| wallet.sends().len()).sum()
    }
}

impl SyncCoordinator for PendingResendsManager {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        self.resend_all().await;
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Hand `resends` to the network in the background. Called once the whole load succeeded: a
    /// wallet it takes back again must not have one of its sends go out.
    ///
    /// The loop is a registry worker, which needs a multi-thread Tokio runtime. A manager driven
    /// from any other runtime has no loop, and its sends wait for the next launch.
    pub(super) fn resend_unfinished(&self, resends: Vec<PendingResends>) {
        if resends.is_empty() {
            return;
        }
        self.pending_resends_manager
            .queue()
            .extend(resends.into_iter().map(Arc::new));
        if resume_loop_can_run() {
            Arc::clone(&self.pending_resends_manager).start();
        }
    }
}

#[cfg(test)]
mod tests;
