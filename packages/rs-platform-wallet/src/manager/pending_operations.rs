//! The resume loop: finding the outcome of operations that were sent with an
//! unknown outcome, without waiting for a request to meet them.
//!
//! An operation whose sender did not see its result (the process was killed,
//! the connection dropped, the wait timed out) stays recorded, holding what
//! it reserved. This coordinator looks for its outcome from proved reads,
//! writes the outcome to the wallet's state and closes the record, and while
//! the operation may still execute sends its exact bytes again, on the pace
//! of [`ResumePolicy`]. It never gives up on an operation: only the user
//! does ([`PlatformWalletManager::abandon_pending_operation`]).
//!
//! Each pass then settles the asset locks a chain scan rebuilt, whose use on
//! Platform is as unknown ([`RecoveredLockReads`]).
//!
//! Started by the manager itself, once it holds a wallet: when it loads the
//! persisted wallets and when one is created. The first pass runs at once,
//! which is what resumes the operations an earlier process left. A registry
//! worker, so [`PlatformWalletManager::shutdown`] drains the pass in flight
//! and joins the loop thread like every other coordinator.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::time::Instant;

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::{PlatformWalletManager, QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
#[cfg(feature = "shielded")]
use crate::outbox::kind::ApplyError;
use crate::outbox::now;
use crate::outbox::policy::{ResumePolicy, ResumeSchedule};
use crate::outbox::record::OperationId;
use crate::outbox::resolve::GiveUpError;
#[cfg(test)]
use crate::outbox::resolve::OutcomeSource;
use crate::outbox::store::OutboxStoreError;
use crate::outbox::view::{PendingOperationInfo, PendingOperationStoreStatus};
use crate::wallet::asset_lock::recovered::RecoveredLockReads;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// The stack of the loop thread: a pass verifies proofs, as a sync pass does.
const RESUME_STACK_BYTES: usize = 8 * 1024 * 1024;

/// How long giving up on an operation waits for the wallet. A host may call it
/// on its UI thread, and the work itself is short. It does not cut off a write
/// to a store that has started.
const GIVE_UP_WAIT: Duration = Duration::from_secs(1);

/// The operations a pass found still open, wallet by wallet, and whether
/// every wallet could be listed.
#[derive(Default)]
struct OpenOperations {
    ids: Vec<OperationId>,
    a_listing_failed: bool,
}

impl OpenOperations {
    /// One wallet's answer: its open operations, or `None` when they could
    /// not be listed.
    fn add(&mut self, wallet: Option<Vec<OperationId>>) {
        match wallet {
            Some(ids) => self.ids.extend(ids),
            None => self.a_listing_failed = true,
        }
    }

    /// Forget the schedule of every operation that is no longer open. Not
    /// after a pass in which a wallet could not be listed: its operations
    /// are not among `ids`, and forgetting them would have each looked at
    /// again before its wait is over. The next pass that lists every
    /// wallet prunes.
    fn prune(&self, schedule: &ResumeSchedule) {
        if !self.a_listing_failed {
            schedule.keep_only(&self.ids);
        }
    }
}

/// The coordinator of the resume loop.
pub struct PendingOperationsManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    sync: SyncLoop,
    policy: ResumePolicy,
    schedule: ResumeSchedule,
    recovered_locks: RecoveredLockReads,
}

impl PendingOperationsManager {
    pub(crate) fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        let policy = ResumePolicy::DEFAULT;
        Self {
            wallets,
            sync: SyncLoop::new(WalletWorker::PendingOperations, registry, policy.check_base),
            policy,
            schedule: ResumeSchedule::default(),
            recovered_locks: RecoveredLockReads::default(),
        }
    }

    /// Whether the loop is running.
    pub fn is_running(&self) -> bool {
        self.sync.is_running()
    }

    /// Start the loop, unless it runs already. The first pass runs at once.
    /// Called whenever a wallet is loaded or created, so the asset locks an
    /// earlier pass gave up on are asked about again.
    pub(crate) fn start(self: Arc<Self>) {
        self.recovered_locks.start_over();
        if self.is_running() {
            return;
        }
        start_sync_loop(
            self,
            NonZeroUsize::new(RESUME_STACK_BYTES),
            "pending operations",
        );
    }

    /// Stop the loop without waiting for the pass in flight.
    pub(super) fn stop(&self) {
        self.sync.cancel_loop();
    }

    /// Bar new passes and wait for the pass in flight, without stopping the
    /// loop: passes run again once the guard is dropped. `None` when the
    /// pass did not drain in time.
    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held(&self) -> Option<QuiesceGuard<'_>> {
        self.sync.drain(|| {}, COORDINATOR_DRAIN_BUDGET).await
    }

    /// Stop the loop and wait up to `budget` for the pass in flight, for
    /// good: no pass is admitted on this coordinator again. Returns whether
    /// the pass drained.
    pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
        self.sync.drain_sealed(|| self.stop(), budget).await
    }

    /// Run one pass now: look at every operation that is due, then at the
    /// asset locks a chain scan rebuilt.
    pub async fn settle_now(&self) {
        self.settle_at(now()).await;
    }

    /// One pass at `now`, in seconds since the Unix epoch.
    pub(crate) async fn settle_at(&self, now: u64) {
        // The permit holds the slot until the pass, and every callback it
        // fires, is over: a shutdown that drains the pass waits for them.
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return;
        };
        let began = Instant::now();
        let mut open = OpenOperations::default();
        for wallet in self.snapshot() {
            open.add(
                wallet
                    .settle_due_operations(&self.policy, &self.schedule, now)
                    .await,
            );
        }
        open.prune(&self.schedule);
        self.settle_recovered_locks(|| now.saturating_add(began.elapsed().as_secs()))
            .await;
        self.sync.record_completed(SyncLoop::unix_now());
    }

    async fn settle_recovered_locks(&self, clock: impl Fn() -> u64) {
        let asset_locks: Vec<_> = self
            .snapshot()
            .iter()
            .map(|wallet| Arc::clone(wallet.asset_locks()))
            .collect();
        tokio::select! {
            () = self.recovered_locks.settle(&asset_locks, &self.policy, clock) => {}
            () = self.sync.drain_begins() => {}
        }
    }

    fn snapshot(&self) -> Vec<Arc<PlatformWallet>> {
        self.wallets.load().values().map(Arc::clone).collect()
    }

    /// [`Self::settle_at`], reading outcomes from `source`: a seam so a test
    /// can script the proved reads. Returns whether the pass was admitted.
    #[cfg(test)]
    pub(crate) async fn settle_at_from(&self, source: &impl OutcomeSource, now: u64) -> bool {
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return false;
        };
        let mut open = OpenOperations::default();
        for wallet in self.snapshot() {
            open.add(
                wallet
                    .settle_due_operations_from(source, &self.policy, &self.schedule, now)
                    .await,
            );
        }
        open.prune(&self.schedule);
        true
    }

    #[cfg(test)]
    pub(crate) fn recovered_locks(&self) -> &RecoveredLockReads {
        &self.recovered_locks
    }

    #[cfg(test)]
    pub(crate) fn is_settling(&self) -> bool {
        self.sync.is_syncing()
    }

    /// Stop the loop and join its thread, leaving admission open: a test
    /// then runs the passes itself.
    #[cfg(test)]
    pub(crate) async fn stop_loop_for_test(&self) {
        self.sync.join_loop_for_test().await;
    }
}

impl SyncCoordinator for PendingOperationsManager {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        self.settle_now().await;
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// The coordinator of the resume loop.
    pub fn pending_operations_resume(&self) -> &PendingOperationsManager {
        &self.pending_operations_manager
    }

    /// Start the resume loop, unless it runs already. Called once the
    /// manager holds a wallet.
    ///
    /// The loop is a registry worker, which needs a multi-thread Tokio
    /// runtime. A manager driven from any other runtime has no loop: its
    /// pending operations are then looked at when the next request on the
    /// wallet meets them, and by [`PendingOperationsManager::settle_now`].
    pub(super) fn resume_pending_operations(&self) {
        if resume_loop_can_run() {
            Arc::clone(&self.pending_operations_manager).start();
        }
    }

    /// Where this manager keeps its pending operations.
    pub fn pending_operation_store_status(&self) -> PendingOperationStoreStatus {
        self.outbox.store_status()
    }

    /// Every pending operation of the wallet the store holds, oldest first:
    /// the open ones, and the closed ones the store still keeps (thirty
    /// days).
    pub fn pending_operations(
        &self,
        wallet_id: &WalletId,
    ) -> Result<Vec<PendingOperationInfo>, PlatformWalletError> {
        self.outbox
            .operations(*wallet_id)
            .map_err(|error| PlatformWalletError::PendingOperationStore(error.to_string()))
    }

    /// Give up on a pending operation of the wallet whose outcome is not
    /// known: it is closed without an outcome, the wallet stops sending and
    /// resolving it, and what it reserved (the same request, and its input
    /// addresses) is free again.
    ///
    /// **This is not a cancel.** The operation's signed bytes were handed to
    /// the network, or may have been: it may already have executed, and it
    /// may still execute later; a send of its bytes that had already
    /// started when it was given up on may still go out. Giving up does
    /// **not** make asking for the
    /// same thing again safe. A new spend from the same Platform addresses
    /// signs the nonces the old one signed only while the old one has not
    /// executed, and then at most one of the two executes; once the old one
    /// has executed, the new one signs the next nonces and executes too. A
    /// new top-up of the same identity from other addresses can always
    /// execute beside the old one. Either way the identity can be topped up
    /// twice, so the user checks the balance before sending again. A host
    /// must say so before it lets the user do this, and passes
    /// `acknowledge_possible_execution` only once the user accepted it.
    ///
    /// Taken for an open operation that is dispatched, and for one this
    /// build cannot read, which it could never resolve
    /// ([`PendingOperationInfo::can_abandon`]). Refused, with nothing
    /// changed, for one that is being signed now, for one whose outcome is
    /// known, and without the acknowledgement. The wallet never abandons an
    /// operation by itself.
    ///
    /// The record is closed only once what giving up leaves in the wallet's
    /// state is written: the activity row of a shield then reads as unknown,
    /// not as pending. While that cannot be written (the wallet is not loaded,
    /// the shielded account the row belongs to is not bound, the host refuses
    /// the change, or the wallet stays busy for a second) this is refused and
    /// the operation stays open, to be given up on again. When it is the
    /// shielded account, the refusal names it.
    ///
    /// Should the abandoned operation execute after all, the wallet's
    /// ordinary sync shows its effect on the balances; its record stays
    /// closed. An operation a host's storage holds in a form this build
    /// cannot decode at all (a later build wrote it) is removed from the
    /// storage instead of closed.
    pub async fn abandon_pending_operation(
        &self,
        wallet_id: &WalletId,
        operation_id: [u8; 16],
        acknowledge_possible_execution: bool,
    ) -> Result<(), PlatformWalletError> {
        let id = OperationId(operation_id);
        let refused = |reason: String| PlatformWalletError::PendingOperationNotAbandoned {
            operation: id.to_string(),
            reason,
        };
        if !acknowledge_possible_execution {
            return Err(refused(
                "the operation may have executed or may still execute, and that was not \
                 acknowledged"
                    .to_string(),
            ));
        }
        let Some(wallet) = self.get_wallet_blocking(wallet_id) else {
            return Err(refused("its wallet is not loaded".to_string()));
        };
        tokio::time::timeout(GIVE_UP_WAIT, self.outbox.give_up(&wallet, id))
            .await
            .map_err(|_| refused("the wallet is busy; try again".to_string()))?
            .map_err(|error| match error {
                #[cfg(feature = "shielded")]
                GiveUpError::NotWritten(ApplyError::ShieldedAccountNotBound { account }) => {
                    refused(format!(
                        "its shielded account {account} is not loaded; bind that account and \
                         stop it again"
                    ))
                }
                GiveUpError::NotWritten(error) => refused(format!(
                    "the wallet could not write what giving up leaves: {error}; try again"
                )),
                GiveUpError::Store(OutboxStoreError::NotFound(_)) => {
                    refused("the wallet has no such operation".to_string())
                }
                GiveUpError::Store(OutboxStoreError::NotAllowed { state, .. }) => refused(format!(
                    "it is {state:?}; only an operation that was sent and whose outcome is \
                         not known can be given up on"
                )),
                GiveUpError::Store(OutboxStoreError::Unreadable(_)) => {
                    refused("it is already closed".to_string())
                }
                GiveUpError::Store(other @ OutboxStoreError::Storage(_)) => {
                    PlatformWalletError::PendingOperationStore(other.to_string())
                }
            })
    }
}

/// Whether a loop the manager starts by itself can run on the runtime this is
/// called from: it is a registry worker, which needs a multi-thread Tokio
/// runtime.
pub(super) fn resume_loop_can_run() -> bool {
    Handle::try_current().is_ok_and(|handle| handle.runtime_flavor() == RuntimeFlavor::MultiThread)
}
