//! What this process knows of the flushes of each wallet's records.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::traits::{PersistenceError, PlatformWalletPersistence, StoreAndCommitError};
use crate::wallet::platform_wallet::WalletId;
use dashcore::{Address, OutPoint};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::AddressPoolType;

/// What this process knows of the flushes of one wallet's records.
///
/// A backend buffers a wallet's records under its id, whoever stored them,
/// and a flush takes that buffer, whoever flushed: one that fails for good
/// drops what it took, and one that fails transiently puts it back. So what
/// a flush did to the buffer is known only where every flush of the id is
/// counted: one ledger per backend instance and wallet id, shared by every
/// manager made over the backend and by every handle of a wallet under that
/// id, a removed wallet's handles and its same-id successor's alike
/// ([`FlushLedgers::of_backend`]). Every flush of the wallet's records the
/// wallet makes goes through [`Self::flush`], and every store it commits in
/// one step through [`Self::store_and_commit`]: that step drains the same
/// buffer, so it is counted as the flush it contains.
///
/// A drain of the backend made any other way is not counted here: a commit
/// its host calls on it, and a plain `store` on a backend whose store is the
/// commit and that keeps a buffer ([`keeps_a_buffer`]), which writes or
/// drops what an earlier commit left in it. The backend reports what it
/// dropped ([`PlatformWalletPersistence::buffered_writes_dropped`]), and a
/// wallet's handle adds that to the losses it compares.
#[derive(Debug, Default)]
pub(crate) struct FlushLedger {
    /// How many flushes are in progress: each is counted from before it calls
    /// the backend until its outcome is recorded in `failed` and `lost`, so
    /// while none is, they tell of every flush that failed. One whose backend
    /// panicked is recorded too, as failed for good, before it stops being
    /// counted.
    in_flight: AtomicUsize,
    /// How many flushes have returned, whatever their outcome: each is
    /// counted here before it stops being counted in `in_flight`. So a flush
    /// that was in progress and no longer is shows here, one that succeeded
    /// included, which `failed` and `lost` say nothing of.
    returned: AtomicU64,
    /// How many flushes failed, for good or not: none wrote what it had taken
    /// from the buffer, which the backend dropped or put back.
    failed: AtomicU64,
    /// How many of them failed for good, the backend dropping what it
    /// buffered.
    lost: AtomicU64,
}

/// One flush in progress, or one store being committed in one step, counted
/// in its [`FlushLedger`] until dropped.
///
/// Dropped before its outcome was recorded, its backend panicked: what that
/// did with what it took from the buffer is not known, so it is recorded as
/// failed for good before it stops being counted. A caller that catches the
/// panic and carries on then finds the loss, as it would any other.
///
/// A backend that keeps no buffer ([`keeps_a_buffer`]) has nothing a flush
/// could drop, whatever the flush answers: its flush is counted as failed
/// and never as lost. A store committed in one step that fails for good
/// dropped what the backend had buffered, by that step's contract: it is
/// counted as lost on every backend ([`FlushLedger::store_and_commit`]).
struct InFlight<'a> {
    ledger: &'a FlushLedger,
    /// Whether a failure for good, or a panic, dropped what the backend had
    /// buffered: for a flush, whether the backend keeps a buffer
    /// ([`keeps_a_buffer`]), and always for a store committed in one step.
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
        // Counted as returned before it stops being counted as in progress:
        // a reader that finds no flush in progress, and then the same count
        // of returned ones as before, knows none returned in between.
        self.ledger.returned.fetch_add(1, Ordering::SeqCst);
        self.ledger.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether `backend` can hold records of a wallet that are not on disk, for
/// a later flush to write or to drop.
///
/// One that buffers what is stored until a flush does. So does one that
/// commits a store in one step
/// ([`PlatformWalletPersistence::store_and_commit`]), its `store` being the
/// commit or not
/// ([`PlatformWalletPersistence::store_commits_inline`]): by that step's
/// contract a changeset whose commit failed transiently stays buffered, for
/// a later flush or step to write. Only a backend whose store is the commit
/// and that does not offer the step holds nothing: a flush of it only
/// notifies the host.
pub(crate) fn keeps_a_buffer(backend: &dyn PlatformWalletPersistence) -> bool {
    !backend.store_commits_inline() || backend.offers_store_and_commit()
}

impl FlushLedger {
    /// Flush `wallet_id`'s records on `backend`: in progress from before the
    /// backend is called until its outcome is recorded, counted as failed
    /// when it fails, and as lost too when it fails for good (anything but a
    /// transient failure, which keeps the buffer) or the backend panics.
    ///
    /// Never as lost on a backend that keeps no buffer ([`keeps_a_buffer`]):
    /// a flush there only notifies the host, and what was stored is already
    /// on disk whatever the notification answers. As lost on one whose store
    /// is the commit and that commits a store in one step: its flush writes
    /// what a commit that failed transiently left buffered, and drops it
    /// when it fails for good.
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

    /// Stage `changeset` and commit `wallet_id`'s buffer on `backend` in one
    /// step ([`PlatformWalletPersistence::store_and_commit`]), counted as
    /// [`Self::flush`] counts a flush: in progress from before the backend
    /// is called until its outcome is recorded, as failed when the commit
    /// fails, and as lost too when it fails for good or the backend panics.
    ///
    /// As lost on every backend, one whose store is the commit
    /// ([`PlatformWalletPersistence::store_commits_inline`]) included. That
    /// attestation says what a `store` does, and nothing of what this step
    /// holds: a backend may keep a changeset whose commit failed
    /// transiently, from a `store` or from this step, and commit it with
    /// the next one. A step that then fails for good drops it too. Its
    /// contract says so (everything buffered for the wallet is dropped), and
    /// whether anything but the step's own changeset was in that buffer is
    /// not known here, so the loss is counted.
    ///
    /// The caller needs none of this for its own answer, which the backend
    /// gives. It is counted for every other reader of the ledger: a commit
    /// that fails for good drops the whole buffer, what other handles stored
    /// plainly included, and they learn of it here.
    ///
    /// A changeset refused before it was staged took nothing from the
    /// buffer, so it is not counted as a failure.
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

    /// Assign an asset lock's identity recipient on `backend`
    /// ([`PlatformWalletPersistence::assign_asset_lock_identity_recipient`]),
    /// counted as a flush: a backend writes what it buffered before the
    /// recipient, so one that fails for good there drops what others stored,
    /// and their callers must learn of it. A refusal or failure of the
    /// recipient's own write after that commit dropped nothing, and the
    /// backend says so ([`PersistenceError::after_buffer_committed`]).
    pub(crate) fn assign_identity_recipient(
        &self,
        backend: &dyn PlatformWalletPersistence,
        wallet_id: WalletId,
        out_point: OutPoint,
        identity: Identifier,
    ) -> Result<(), PersistenceError> {
        let mut in_flight = InFlight::enter(self, keeps_a_buffer(backend));
        let assigned = backend.assign_asset_lock_identity_recipient(wallet_id, out_point, identity);
        in_flight.record(assigned.as_ref().err());
        assigned
    }

    /// Release an unsent address's used mark on `backend`
    /// ([`PlatformWalletPersistence::release_unsent_pool_address`]), counted
    /// as a flush for the same reason as
    /// [`assign_identity_recipient`](Self::assign_identity_recipient).
    pub(crate) fn release_unsent_pool_address(
        &self,
        backend: &dyn PlatformWalletPersistence,
        wallet_id: WalletId,
        account_type: &AccountType,
        pool_type: AddressPoolType,
        index: u32,
        address: &Address,
    ) -> Result<(), PersistenceError> {
        let mut in_flight = InFlight::enter(self, keeps_a_buffer(backend));
        let released =
            backend.release_unsent_pool_address(wallet_id, account_type, pool_type, index, address);
        in_flight.record(released.as_ref().err());
        released
    }

    /// Count one flush that failed, `for_good` when the backend dropped what
    /// it had taken.
    fn record_failure(&self, for_good: bool) {
        if for_good {
            self.lost.fetch_add(1, Ordering::SeqCst);
        }
        self.failed.fetch_add(1, Ordering::SeqCst);
    }

    /// How many flushes are in progress.
    pub(crate) fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }

    /// How many flushes have returned so far, whatever their outcome. Read
    /// after [`Self::in_flight`] found none in progress, and equal to what it
    /// was at an earlier read, it says no flush returned since that read.
    pub(crate) fn returned(&self) -> u64 {
        self.returned.load(Ordering::SeqCst)
    }

    /// How many flushes failed so far, for good or not.
    pub(crate) fn failed(&self) -> u64 {
        self.failed.load(Ordering::SeqCst)
    }

    /// How many flushes failed for good so far.
    pub(crate) fn lost(&self) -> u64 {
        self.lost.load(Ordering::SeqCst)
    }
}

/// The [`FlushLedger`] of each wallet id, for the records one backend
/// instance holds. An entry outlives its wallet, as the backend's buffer
/// under the id does.
#[derive(Debug, Default)]
pub(crate) struct FlushLedgers(Mutex<BTreeMap<WalletId, Arc<FlushLedger>>>);

/// The ledgers of each backend instance that is still alive
/// ([`FlushLedgers::of_backend`]): kept for as long as anything holds the
/// backend, and dropped once nothing does. The backend is held weakly, which
/// keeps its allocation from being reused while its entry stands, so an
/// entry is never taken for another backend's.
///
/// A backend instance is told apart by the address of its `Arc` allocation.
/// Every `Arc` has one, a backend type of no size included, as the
/// allocation holds the reference counts: two live backends never share it.
///
/// An entry whose backend is gone is dropped at the next lookup, by any
/// caller. So what outlives a backend is bounded: the entries of the
/// backends that went since the last lookup, each a few counters per wallet
/// id, until the next wallet handle is made anywhere in the process. They do
/// not add up over repeated manager or backend lifetimes.
static BACKEND_LEDGERS: Mutex<Vec<BackendLedgers>> = Mutex::new(Vec::new());

type BackendLedgers = (Weak<dyn PlatformWalletPersistence>, Arc<FlushLedgers>);

impl FlushLedgers {
    /// The ledgers of `backend`'s records: the same ones for every caller
    /// that passes this backend instance, for as long as the instance lives.
    ///
    /// A backend buffers a wallet's records under its id whoever stored
    /// them, so the count of its flushes belongs with the backend and lives
    /// as long as it does, not as long as one manager or one handle: whoever
    /// can still flush the backend holds it, and so finds the same ledgers
    /// here. Every handle of a wallet takes its ledger from here
    /// (`WalletPersister::new`), however it was made.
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

    /// The ledger of `wallet_id`'s records, made on first use.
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
