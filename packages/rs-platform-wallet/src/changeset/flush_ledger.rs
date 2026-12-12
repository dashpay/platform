//! Per-backend, per-wallet tracking of in-flight and completed flushes.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::traits::{PersistenceError, PlatformWalletPersistence, StoreAndCommitError};
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::WalletId;

/// Tracks flushes and one-step commits for one `(backend, wallet_id)` pair across all handles and
/// managers sharing that backend instance.
#[derive(Debug, Default)]
pub(crate) struct FlushLedger {
    in_flight: AtomicUsize,
    returned: AtomicU64,
    failed: AtomicU64,
    lost: AtomicU64,
}

/// Guard recording an active flush or `store_and_commit`; if dropped unrecorded (panic), counts
/// the operation as lost (when `buffers`) and failed before decrementing `in_flight`.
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

    fn record(&mut self, failure: Option<&PersistenceError>) {
        if let Some(error) = failure {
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
        // Increment `returned` before decrementing `in_flight` so readers observing
        // `in_flight == 0` with an unchanged `returned` count know no flush completed in between.
        self.ledger.returned.fetch_add(1, Ordering::SeqCst);
        self.ledger.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether `backend` may hold uncommitted buffered writes (buffering backends, or inline backends
/// that also offer `store_and_commit`, which retains transiently-failed commits in a buffer).
pub(crate) fn keeps_a_buffer(backend: &dyn PlatformWalletPersistence) -> bool {
    !backend.store_commits_inline() || backend.offers_store_and_commit()
}

impl FlushLedger {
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

/// Map of `WalletId -> Arc<FlushLedger>` scoped to one live backend instance.
#[derive(Debug, Default)]
pub(crate) struct FlushLedgers(Mutex<BTreeMap<WalletId, Arc<FlushLedger>>>);

type BackendLedgers = (Weak<dyn PlatformWalletPersistence>, Arc<FlushLedgers>);

static BACKEND_LEDGERS: Mutex<Vec<BackendLedgers>> = Mutex::new(Vec::new());

impl FlushLedgers {
    /// Return the shared [`FlushLedgers`] for this backend `Arc` instance (identified by `Arc`
    /// allocation address; dead entries are pruned on lookup).
    pub(crate) fn of_backend(backend: &Arc<dyn PlatformWalletPersistence>) -> Arc<Self> {
        let mut known = lock_unpoisoned(&BACKEND_LEDGERS);
        known.retain(|(held, _)| held.strong_count() > 0);
        let address = Arc::as_ptr(backend).cast::<()>();
        if let Some((_, ledgers)) = known
            .iter()
            .find(|(held, _)| held.as_ptr().cast::<()>() == address)
        {
            return Arc::clone(ledgers);
        }
        let ledgers = Arc::new(Self::default());
        known.push((Arc::downgrade(backend), Arc::clone(&ledgers)));
        ledgers
    }

    pub(crate) fn of(&self, wallet_id: WalletId) -> Arc<FlushLedger> {
        Arc::clone(lock_unpoisoned(&self.0).entry(wallet_id).or_default())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use super::*;
    use crate::changeset::{ClientStartState, PersistenceErrorKind};

    type FlushFn = Box<dyn Fn() -> Result<(), PersistenceError> + Send + Sync>;

    struct ScriptedLedgerBackend {
        inline: bool,
        offers_one_step: bool,
        flush_fn: FlushFn,
        one_step: Mutex<VecDeque<Result<(), StoreAndCommitError>>>,
        ledger: Arc<FlushLedger>,
        seen_in_flight: AtomicUsize,
    }

    impl ScriptedLedgerBackend {
        fn failing(inline: bool, offers_one_step: bool) -> Self {
            Self {
                inline,
                offers_one_step,
                flush_fn: Box::new(|| Err(PersistenceError::backend("failed"))),
                one_step: Mutex::default(),
                ledger: Arc::default(),
                seen_in_flight: AtomicUsize::new(0),
            }
        }

        fn one_step(inline: bool, answers: Vec<Result<(), StoreAndCommitError>>) -> Self {
            Self {
                inline,
                offers_one_step: true,
                flush_fn: Box::new(|| Ok(())),
                one_step: Mutex::new(answers.into()),
                ledger: Arc::default(),
                seen_in_flight: AtomicUsize::new(0),
            }
        }

        fn step(&self) -> Result<(), StoreAndCommitError> {
            self.ledger
                .store_and_commit(self, [0; 32], PlatformWalletChangeSet::default())
        }
    }

    impl PlatformWalletPersistence for ScriptedLedgerBackend {
        fn store_commits_inline(&self) -> bool {
            self.inline
        }
        fn offers_store_and_commit(&self) -> bool {
            self.offers_one_step
        }
        fn store(&self, _: WalletId, _: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            (self.flush_fn)()
        }
        fn store_and_commit(
            &self,
            _: WalletId,
            _: PlatformWalletChangeSet,
        ) -> Result<(), StoreAndCommitError> {
            self.seen_in_flight
                .store(self.ledger.in_flight(), Ordering::SeqCst);
            lock_unpoisoned(&self.one_step)
                .pop_front()
                .expect("panic in store_and_commit")
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    struct Unit<const N: usize>;
    impl<const N: usize> PlatformWalletPersistence for Unit<N> {
        fn store(&self, _: WalletId, _: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Err(PersistenceError::backend("corrupt"))
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    #[test]
    fn should_classify_flush_losses_by_buffering_mode() {
        for (inline, one_step, expected_lost) in
            [(true, false, 0), (false, false, 1), (true, true, 1)]
        {
            let backend = ScriptedLedgerBackend::failing(inline, one_step);
            assert_eq!(keeps_a_buffer(&backend), expected_lost == 1);
            let ledger = FlushLedger::default();
            assert!(ledger.flush(&backend, [0; 32]).is_err());
            assert_eq!((ledger.failed(), ledger.lost()), (1, expected_lost));
        }
    }

    #[test]
    fn should_share_ledgers_per_backend_arc_including_zst() {
        let w = [5; 32];
        let b1: Arc<dyn PlatformWalletPersistence> =
            Arc::new(ScriptedLedgerBackend::failing(false, false));
        let b2: Arc<dyn PlatformWalletPersistence> =
            Arc::new(ScriptedLedgerBackend::failing(false, false));
        let l1 = FlushLedgers::of_backend(&b1).of(w);
        let l1_again = FlushLedgers::of_backend(&b1).of(w);
        assert!(Arc::ptr_eq(&l1, &l1_again));
        assert!(l1.flush(b1.as_ref(), w).is_err());
        assert_eq!(l1_again.lost(), 1);
        assert_eq!(FlushLedgers::of_backend(&b2).of(w).lost(), 0);

        assert_eq!(std::mem::size_of::<Unit<0>>(), 0);
        let u0a: Arc<dyn PlatformWalletPersistence> = Arc::new(Unit::<0>);
        let u0b: Arc<dyn PlatformWalletPersistence> = Arc::new(Unit::<0>);
        let u1: Arc<dyn PlatformWalletPersistence> = Arc::new(Unit::<1>);
        let (la, lb, lc) = (
            FlushLedgers::of_backend(&u0a).of(w),
            FlushLedgers::of_backend(&u0b).of(w),
            FlushLedgers::of_backend(&u1).of(w),
        );
        assert!(la.flush(u0a.as_ref(), w).is_err());
        assert_eq!((la.lost(), lb.lost(), lc.lost()), (1, 0, 0));
        assert!(Arc::ptr_eq(&FlushLedgers::of_backend(&u0a).of(w), &la));
    }

    #[test]
    fn should_track_store_and_commit_in_flight_failures_and_panics() {
        let busy = || PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "busy");
        let fatal = || PersistenceError::backend("corrupt");

        let b = ScriptedLedgerBackend::one_step(
            false,
            vec![
                Ok(()),
                Err(StoreAndCommitError::NotStaged(fatal())),
                Err(StoreAndCommitError::NotCommitted(busy())),
                Err(StoreAndCommitError::NotCommitted(fatal())),
            ],
        );
        let counts = || (b.ledger.failed(), b.ledger.lost());
        assert!(b.step().is_ok());
        assert_eq!(b.seen_in_flight.load(Ordering::SeqCst), 1);
        assert_eq!((b.ledger.in_flight(), counts()), (0, (0, 0)));
        assert!(matches!(b.step(), Err(StoreAndCommitError::NotStaged(_))));
        assert_eq!(counts(), (0, 0));
        assert!(matches!(
            b.step(),
            Err(StoreAndCommitError::NotCommitted(_))
        ));
        assert_eq!(counts(), (1, 0));
        assert!(matches!(
            b.step(),
            Err(StoreAndCommitError::NotCommitted(_))
        ));
        assert_eq!(counts(), (2, 1));
        // Empty queue panics -> counted as failed+lost and in_flight returns to 0.
        assert!(catch_unwind(AssertUnwindSafe(|| b.step())).is_err());
        assert_eq!((b.ledger.in_flight(), counts()), (0, (3, 2)));

        let inline = ScriptedLedgerBackend::one_step(
            true,
            vec![Err(StoreAndCommitError::NotCommitted(fatal()))],
        );
        assert!(inline.step().is_err());
        assert_eq!((inline.ledger.failed(), inline.ledger.lost()), (1, 1));
    }

    #[test]
    fn should_count_panics_and_returned_flushes() {
        let ledger = Arc::new(FlushLedger::default());
        let panicking = ScriptedLedgerBackend {
            flush_fn: Box::new(|| panic!("boom")),
            ..ScriptedLedgerBackend::failing(false, false)
        };
        assert!(catch_unwind(AssertUnwindSafe(|| ledger.flush(&panicking, [0; 32]))).is_err());
        assert_eq!(
            (
                ledger.in_flight(),
                ledger.failed(),
                ledger.lost(),
                ledger.returned()
            ),
            (0, 1, 1, 1)
        );

        let seen = Arc::new(Mutex::new(None));
        let obs = ScriptedLedgerBackend {
            flush_fn: {
                let ledger = Arc::clone(&ledger);
                let seen = Arc::clone(&seen);
                Box::new(move || {
                    *lock_unpoisoned(&seen) = Some((ledger.in_flight(), ledger.returned()));
                    Ok(())
                })
            },
            ..ScriptedLedgerBackend::failing(false, false)
        };
        assert!(ledger.flush(&obs, [0; 32]).is_ok());
        assert_eq!(*lock_unpoisoned(&seen), Some((1, 1)));
        assert_eq!(
            (ledger.in_flight(), ledger.returned(), ledger.failed()),
            (0, 2, 1)
        );
    }
}
