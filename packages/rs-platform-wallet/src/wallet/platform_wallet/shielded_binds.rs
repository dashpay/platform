//! Where the binds of a wallet's shielded side stand.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::watch;

/// What a contact request must know of the wallet's binds before it goes out with or without a
/// shielded address. Kept here in so many words, not read from which locks a bind holds or which
/// keys it has installed so far: a bind also runs while it waits for its first lock or for the
/// host's seed, and one that failed after it installed the keys has not finished.
#[derive(Default)]
pub(crate) struct ShieldedBinds {
    running: watch::Sender<usize>,
    finished: AtomicBool,
}

impl ShieldedBinds {
    pub(super) fn begin(self: &Arc<Self>) -> RunningShieldedBind {
        self.running.send_modify(|running| *running += 1);
        RunningShieldedBind {
            binds: Arc::clone(self),
        }
    }

    pub(super) fn is_running(&self) -> bool {
        *self.running.borrow() > 0
    }

    /// Waits until no bind runs.
    pub(crate) async fn none_running(&self) {
        let mut running = self.running.subscribe();
        // An error means that the sender is gone, and `self` holds it
        drop(running.wait_for(|running| *running == 0).await);
    }

    /// Whether the last bind that changed the bound accounts finished: it installed their keys and
    /// restored what the wallet stored for them.
    pub(super) fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub(super) fn set_finished(&self, finished: bool) {
        self.finished.store(finished, Ordering::Release);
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
