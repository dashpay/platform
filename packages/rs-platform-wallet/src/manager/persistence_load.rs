//! Persister reads performed off the async runtime, and the wallet snapshot reads counted for
//! shutdown.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;

use crate::changeset::PersistenceError;

/// The wallet snapshot reads ([`PlatformWalletPersistence::load`]) the manager runs on the
/// blocking pool ([`run_counted_load`]) for a load or a registration. Counted from admission until
/// the read returns, whether or not its caller still waits, so [`shutdown`] can wait for them or
/// report them; refused once [`shutdown`] has begun.
///
/// [`PlatformWalletPersistence::load`]: crate::changeset::PlatformWalletPersistence::load
/// [`shutdown`]: crate::PlatformWalletManager::shutdown
#[derive(Debug, Default)]
pub(crate) struct PersisterReads {
    state: Mutex<ReadsState>,
    idle: Notify,
}

#[derive(Debug, Default)]
struct ReadsState {
    in_flight: usize,
    closed: bool,
}

/// The source of the [`PersistenceError`] a load gets once the manager is shutting down.
#[derive(Debug, thiserror::Error)]
#[error("the wallet manager is shutting down; the persister load was not started")]
pub(crate) struct LoadRefusedDuringShutdown;

/// One admitted read. Moved into the blocking closure, so it is released when the read returns,
/// panics, or is dropped unstarted.
struct InFlightRead(Arc<PersisterReads>);

impl Drop for InFlightRead {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.in_flight -= 1;
        if state.in_flight == 0 {
            self.0.idle.notify_waiters();
        }
    }
}

impl PersisterReads {
    fn state(&self) -> MutexGuard<'_, ReadsState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn admit(self: &Arc<Self>) -> Option<InFlightRead> {
        let mut state = self.state();
        if state.closed {
            return None;
        }
        state.in_flight += 1;
        Some(InFlightRead(Arc::clone(self)))
    }

    /// Refuse every read from now on.
    pub(crate) fn close(&self) {
        self.state().closed = true;
    }

    /// Wait up to `budget` for the admitted reads to return; how many still run.
    pub(crate) async fn drain_within(&self, budget: Duration) -> usize {
        let deadline = tokio::time::Instant::now() + budget;
        loop {
            let idle = self.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            let in_flight = self.state().in_flight;
            if in_flight == 0 {
                return 0;
            }
            if tokio::time::timeout_at(deadline, idle).await.is_err() {
                return self.state().in_flight;
            }
        }
    }
}

/// [`run_blocking_load`] for a wallet snapshot read counted in `reads`, refused once the manager
/// began shutting down.
pub(crate) async fn run_counted_load<T, F>(
    reads: &Arc<PersisterReads>,
    op: F,
) -> Result<T, PersistenceError>
where
    F: FnOnce() -> Result<T, PersistenceError> + Send + 'static,
    T: Send + 'static,
{
    let Some(read) = reads.admit() else {
        return Err(PersistenceError::backend(LoadRefusedDuringShutdown));
    };
    run_blocking_load(move || {
        let _read = read;
        op()
    })
    .await
}

// TODO(load-holds-persister-strong-ref): `spawn_blocking` is uncancellable, so
// an abandoned caller retains its persister until `load` returns.
pub(crate) async fn run_blocking_load<T, F>(op: F) -> Result<T, PersistenceError>
where
    F: FnOnce() -> Result<T, PersistenceError> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(op).await {
        Ok(result) => result,
        Err(join_err) if join_err.is_panic() => std::panic::resume_unwind(join_err.into_panic()),
        Err(_cancelled) => Err(PersistenceError::backend(
            "runtime shutting down during persister load",
        )),
    }
}

#[cfg(test)]
mod tests;
