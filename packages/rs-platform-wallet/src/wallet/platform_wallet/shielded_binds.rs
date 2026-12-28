//! Whether a wallet has a shielded side, and whether a bind of it runs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::watch;

/// A wallet has a shielded side from the moment its host begins to bind one. That is recorded here
/// and never read from what a bind has installed so far: one that waits for a lock or for the host's
/// seed, or that failed, has installed nothing, and the wallet has a shielded side all the same.
#[derive(Default)]
pub(crate) struct ShieldedBinds {
    has_begun: AtomicBool,
    running: watch::Sender<usize>,
}

impl ShieldedBinds {
    /// A bind the host makes.
    pub(super) fn begin(self: &Arc<Self>) -> RunningShieldedBind {
        // It runs before it can be seen to have begun, or a request would find none to wait for
        let running = self.run();
        self.has_begun.store(true, Ordering::Release);
        running
    }

    /// Anything that installs accounts, which alone gives a wallet no shielded side.
    pub(super) fn run(self: &Arc<Self>) -> RunningShieldedBind {
        self.running.send_modify(|running| *running += 1);
        RunningShieldedBind {
            binds: Arc::clone(self),
        }
    }

    pub(crate) fn has_begun(&self) -> bool {
        self.has_begun.load(Ordering::Acquire)
    }

    pub(super) fn is_running(&self) -> bool {
        *self.running.borrow() > 0
    }

    /// Waits until no bind runs.
    pub(super) async fn none_running(&self) {
        let mut running = self.running.subscribe();
        // An error means that the sender is gone, and `self` holds it
        drop(running.wait_for(|running| *running == 0).await);
    }
}

/// A bind of a wallet's shielded side that runs, until this is dropped
/// ([`PlatformWallet::shielded_bind_begun`](super::PlatformWallet::shielded_bind_begun)).
#[must_use = "the bind counts as running only while this lives"]
pub struct RunningShieldedBind {
    binds: Arc<ShieldedBinds>,
}

impl Drop for RunningShieldedBind {
    fn drop(&mut self) {
        self.binds.running.send_modify(|running| *running -= 1);
    }
}
