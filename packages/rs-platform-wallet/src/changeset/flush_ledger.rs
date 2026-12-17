//! What this process knows of the flushes of each wallet's records.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::traits::{PersistenceError, PlatformWalletPersistence, StoreAndCommitError};
use crate::wallet::platform_wallet::WalletId;
use dashcore::OutPoint;
use dpp::prelude::Identifier;

/// What this process knows of the flushes of one wallet's records.
#[derive(Debug, Default)]
pub(crate) struct FlushLedger {
    in_flight: AtomicUsize,
    returned: AtomicU64,
    failed: AtomicU64,
    lost: AtomicU64,
}

/// One flush in progress, or one store being committed in one step, counted
/// in its [`FlushLedger`] until dropped.
struct InFlight<'a> {
    ledger: &'a FlushLedger,
    buffers: bool,
    recorded: bool,
}

impl<'a> InFlight<'a> {
    fn enter(ledger: &'a FlushLedger, buffers: bool) -> Self {
        ledger.in_flight.fetch_add(1, Ordering::SeqCst);
        Self {
            ledger,
            buffers,
            recorded: false,
        }
    }

    /// Record the backend's answer, `failure` being how its write of what
    /// it took from the buffer failed, if it did: a failure is counted, and
    /// counted as lost too when it is for good and the backend buffers. A
    /// failure raised after the buffer was committed
    /// ([`PersistenceError::left_buffer_committed`]) took nothing from it and
    /// is recorded as a flush that succeeded.
    fn record(&mut self, failure: Option<&PersistenceError>) {
        if let Some(error) = failure.filter(|error| !error.left_buffer_committed()) {
            self.ledger
                .record_failure(self.buffers && !error.is_transient());
        }
        self.recorded = true;
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if !self.recorded {
            self.ledger.record_failure(self.buffers);
        }
        self.ledger.returned.fetch_add(1, Ordering::SeqCst);
        self.ledger.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn keeps_a_buffer(backend: &dyn PlatformWalletPersistence) -> bool {
    !backend.store_commits_inline() || backend.offers_store_and_commit()
}

impl FlushLedger {
    pub(crate) fn assign_identity_recipient(
        &self,
        backend: &dyn PlatformWalletPersistence,
        wallet_id: WalletId,
        out_point: OutPoint,
        identity: Identifier,
    ) -> Result<(), PersistenceError> {
        let mut in_flight = InFlight::enter(self, !backend.store_commits_inline());
        let assigned = backend.assign_asset_lock_identity_recipient(wallet_id, out_point, identity);
        in_flight.record(assigned.as_ref().err());
        assigned
    }
    pub(crate) fn flush(
        &self,
        backend: &dyn PlatformWalletPersistence,
        wallet_id: WalletId,
    ) -> Result<(), PersistenceError> {
        let mut in_flight = InFlight::enter(self, keeps_a_buffer(backend));
        let flushed = backend.flush(wallet_id);
        in_flight.record(flushed.as_ref().err());
        flushed
    }

    pub(crate) fn store_and_commit(
        &self,
        backend: &dyn PlatformWalletPersistence,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        let mut in_flight = InFlight::enter(self, true);
        let committed = backend.store_and_commit(wallet_id, changeset);
        in_flight.record(match &committed {
            Err(StoreAndCommitError::NotCommitted(error)) => Some(error),
            Ok(()) | Err(StoreAndCommitError::NotStaged(_)) => None,
        });
        committed
    }

    fn record_failure(&self, for_good: bool) {
        if for_good {
            self.lost.fetch_add(1, Ordering::SeqCst);
        }
        self.failed.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }

    pub(crate) fn returned(&self) -> u64 {
        self.returned.load(Ordering::SeqCst)
    }

    pub(crate) fn failed(&self) -> u64 {
        self.failed.load(Ordering::SeqCst)
    }

    pub(crate) fn lost(&self) -> u64 {
        self.lost.load(Ordering::SeqCst)
    }
}

/// The [`FlushLedger`] of each wallet id, for the records one backend instance holds. An entry
/// outlives its wallet, as the backend's buffer under the id does.
#[derive(Debug, Default)]
pub(crate) struct FlushLedgers(Mutex<BTreeMap<WalletId, Arc<FlushLedger>>>);

/// The ledgers of each backend instance that is still alive ([`FlushLedgers::of_backend`]): kept
/// for as long as anything holds the backend, and dropped once nothing does. The backend is held
/// weakly, which keeps its allocation from being reused while its entry stands, so an entry is
/// never taken for another backend's.
static BACKEND_LEDGERS: Mutex<Vec<BackendLedgers>> = Mutex::new(Vec::new());

type BackendLedgers = (Weak<dyn PlatformWalletPersistence>, Arc<FlushLedgers>);

impl FlushLedgers {
    pub(crate) fn of_backend(backend: &Arc<dyn PlatformWalletPersistence>) -> Arc<Self> {
        let mut known = BACKEND_LEDGERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        known.retain(|(held, _)| held.strong_count() > 0);
        let address = Arc::as_ptr(backend).cast::<()>();
        let shared = known
            .iter()
            .find(|(held, _)| held.as_ptr().cast::<()>() == address)
            .map(|(_, ledgers)| Arc::clone(ledgers));
        if let Some(ledgers) = shared {
            return ledgers;
        }
        let ledgers = Arc::new(Self::default());
        known.push((Arc::downgrade(backend), Arc::clone(&ledgers)));
        ledgers
    }

    pub(crate) fn of(&self, wallet_id: WalletId) -> Arc<FlushLedger> {
        Arc::clone(
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(wallet_id)
                .or_default(),
        )
    }
}

#[cfg(test)]
mod tests;
