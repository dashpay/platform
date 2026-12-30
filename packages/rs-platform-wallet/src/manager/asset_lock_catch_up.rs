//! The catch-up loop: finishing the asset locks an earlier process left without a proof, without
//! waiting for the user or the host to resume them.
//!
//! What it does for each lock, and which locks it takes, is in
//! [`catch_up`](crate::wallet::asset_lock::catch_up). It is a loop of its own, beside the one
//! over pending operations ([`PendingOperationsManager`]): an attempt sends a Core transaction and
//! waits for its proof, for minutes, and an operation must not wait for that to be settled.
//!
//! Started by the manager itself, once a load gave it a wallet with such a lock. The first pass
//! runs at once. A registry worker, so [`PlatformWalletManager::shutdown`] ends the pass in flight
//! and joins the loop thread like every other coordinator.
//!
//! [`PendingOperationsManager`]: crate::manager::pending_operations::PendingOperationsManager

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;
use dashcore::OutPoint;
use futures::future::join_all;
use tokio::time::Instant;

use crate::changeset::PlatformWalletPersistence;
use crate::manager::pending_operations::resume_loop_can_run;
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::{PlatformWalletManager, WalletWorker};
use crate::outbox::now;
use crate::outbox::policy::ResumePolicy;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// The stack of the loop thread. An attempt runs the same resume a host's call does, which the
/// FFI gives as much.
const CATCH_UP_STACK_BYTES: usize = 8 * 1024 * 1024;

/// The coordinator of the catch-up loop.
pub(crate) struct AssetLockCatchUpManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    sync: SyncLoop,
    policy: ResumePolicy,
}

impl AssetLockCatchUpManager {
    pub(crate) fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        let policy = ResumePolicy::DEFAULT;
        Self {
            wallets,
            sync: SyncLoop::new(WalletWorker::AssetLockCatchUp, registry, policy.check_base),
            policy,
        }
    }

    /// Start the loop, unless it runs already.
    fn start(self: Arc<Self>) {
        if !self.sync.is_running() {
            start_sync_loop(
                self,
                NonZeroUsize::new(CATCH_UP_STACK_BYTES),
                "asset lock catch-up",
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

    /// One pass at `now`, in seconds since the Unix epoch: catch up on the locks of every wallet
    /// that are due.
    pub(crate) async fn catch_up_at(&self, now: u64) {
        // The permit holds the slot until the pass, and every callback it fires, is over: a
        // shutdown that drains the pass waits for them.
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return;
        };
        let began = Instant::now();
        let clock = || now.saturating_add(began.elapsed().as_secs());
        let wallets = self.wallets.load_full();
        let passes = wallets.values().map(|wallet| {
            wallet
                .asset_locks()
                .catch_up_interrupted_locks(&self.policy, clock)
        });
        tokio::select! {
            _ = join_all(passes) => {}
            () = self.sync.drain_begins() => {}
        }
        self.sync.record_completed(SyncLoop::unix_now());
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self) -> bool {
        self.sync.is_running()
    }

    #[cfg(test)]
    pub(crate) fn is_catching_up(&self) -> bool {
        self.sync.is_syncing()
    }
}

impl SyncCoordinator for AssetLockCatchUpManager {
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        self.catch_up_at(now()).await;
    }
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Catch up on the locks a load found interrupted, wallet by wallet. Called once the whole
    /// load succeeded: a wallet it takes back again must not have one of its locks sent.
    ///
    /// The loop is a registry worker, which needs a multi-thread Tokio runtime. A manager driven
    /// from any other runtime has no loop, and its interrupted locks wait for a resume the user
    /// asks for.
    pub(super) fn catch_up_asset_locks(
        &self,
        interrupted: Vec<(Arc<PlatformWallet>, BTreeSet<OutPoint>)>,
    ) {
        if interrupted.is_empty() {
            return;
        }
        for (wallet, locks) in interrupted {
            wallet.asset_locks().catch_up_on(locks);
        }
        if resume_loop_can_run() {
            Arc::clone(&self.asset_lock_catch_up_manager).start();
        }
    }
}

#[cfg(test)]
mod tests;
