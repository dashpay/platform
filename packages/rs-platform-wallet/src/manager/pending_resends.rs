//! The resend loop: handing the sends a load found unfinished to the network again.
//!
//! Started by the manager itself, once a load gave it such a send. A registry worker, so
//! [`PlatformWalletManager::shutdown`] ends the pass in flight and joins the loop thread like every
//! other coordinator. A send leaves the loop once it was handed to the network, whose own
//! rebroadcast goes on from there, once it is known to be lost, or once it is too old. One that did
//! not leave the device stays for the next pass.

use std::collections::{BTreeSet, VecDeque};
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
use crate::util::now_secs;
use crate::wallet::core::stored_send::is_past_replay_limit;
use crate::wallet::core::WatchedSend;
use crate::wallet::ledger::WalletLedger;

/// The stack of the loop thread, as much as the other loop that sends Core transactions has.
const RESEND_STACK_BYTES: usize = 8 * 1024 * 1024;

/// How long a pass waits for peers before it leaves its sends to the next one.
const TRANSPORT_READY_WAIT: Duration = Duration::from_secs(90);

const SECONDS_BETWEEN_PASSES: u64 = 60;

/// A send that goes to the network again.
pub(super) struct Resend {
    transaction: Transaction,
    /// When its age starts, in Unix seconds.
    since: u64,
    _watched: WatchedSend,
}

impl Resend {
    /// `first_seen` is when the store first had it, in Unix seconds, or `0` if that is not known.
    /// An unknown age starts now: a process can be suspended for weeks and go on, and it would
    /// then still send a payment that has no age.
    pub(super) fn new(transaction: Transaction, first_seen: u64, watched: WatchedSend) -> Self {
        let since = match first_seen {
            0 => now_secs(),
            known => known,
        };
        Self {
            transaction,
            since,
            _watched: watched,
        }
    }
}

/// The sends of one loaded wallet that go to the network again, a parent before its child.
pub(super) struct PendingResends {
    ledger: Arc<WalletLedger>,
    broadcaster: Arc<dyn TransactionBroadcaster>,
    sends: Mutex<VecDeque<Resend>>,
}

impl PendingResends {
    pub(super) fn new(
        ledger: Arc<WalletLedger>,
        broadcaster: Arc<dyn TransactionBroadcaster>,
        sends: Vec<Resend>,
    ) -> Self {
        Self {
            ledger,
            broadcaster,
            sends: Mutex::new(sends.into()),
        }
    }

    fn sends(&self) -> MutexGuard<'_, VecDeque<Resend>> {
        self.sends.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The send to hand over next. It stays first until its outcome is known, so a pass that is
    /// dropped loses none.
    fn next(&self) -> Option<Transaction> {
        self.sends().front().map(|send| send.transaction.clone())
    }

    /// Take out the sends that are too old at `now` ([`is_past_replay_limit`]), and what is built
    /// on them. The load looked at their age, but an app may have waited for the network since, for
    /// days. Each stays recorded and keeps its coins, and the next load decides about it.
    fn give_up_too_old(&self, now: u64) {
        let mut given_up = BTreeSet::new();
        self.sends().retain(|send| {
            let mut inputs = send.transaction.input.iter();
            let too_old = is_past_replay_limit(send.since, now);
            if !too_old && !inputs.any(|input| given_up.contains(&input.previous_output.txid)) {
                return true;
            }
            let txid = send.transaction.txid();
            tracing::warn!(
                wallet_id = %hex::encode(self.ledger.wallet_id()),
                %txid,
                since = send.since,
                "an unconfirmed send is too old to be sent again, or spends the change of one"
            );
            given_up.insert(txid);
            false
        });
    }

    /// Hand the sends over, one after the other, until one does not leave the device.
    async fn resend(&self) {
        let broadcaster = self.broadcaster.as_ref();
        while self.next().is_some() {
            if !broadcaster.wait_until_ready(TRANSPORT_READY_WAIT).await {
                break;
            }
            self.give_up_too_old(now_secs());
            let Some(transaction) = self.next() else {
                break;
            };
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
