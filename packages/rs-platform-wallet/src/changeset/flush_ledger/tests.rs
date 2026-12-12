use crate::test_support::noop_persistence;
use std::panic::{catch_unwind, AssertUnwindSafe};

use super::*;
use crate::changeset::PersistenceErrorKind;

/// A backend whose flush panics.
struct Panicking;

impl PlatformWalletPersistence for Panicking {
    noop_persistence!(store, load);
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        panic!("the backend panics in its flush")
    }
}

/// A buffering backend whose flush fails for good, and one whose store is
/// the commit, whose flush only notifies the host and fails the same way.
struct Failing {
    inline: bool,
}

impl PlatformWalletPersistence for Failing {
    fn store_commits_inline(&self) -> bool {
        self.inline
    }
    noop_persistence!(store, load);
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("the host refused the flush"))
    }
}

#[test]
fn should_not_count_a_failed_flush_of_an_inline_backend_as_lost() {
    for inline in [true, false] {
        let ledger = FlushLedger::default();

        let flushed = ledger.flush(&Failing { inline }, [0; 32]);

        assert!(flushed.is_err_and(|error| !error.is_transient()));
        assert_eq!(ledger.failed(), 1, "inline: {inline}");
        assert_eq!(ledger.lost(), u64::from(!inline), "inline: {inline}");
    }
}

/// A backend whose store is the commit and that commits a store in one
/// step, whose flush fails for good.
struct InlineInOneStepFailing;

impl PlatformWalletPersistence for InlineInOneStepFailing {
    fn store_commits_inline(&self) -> bool {
        true
    }
    noop_persistence!(store, load);
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("the database is corrupt"))
    }
    fn offers_store_and_commit(&self) -> bool {
        true
    }
}

#[test]
fn should_count_a_flush_that_fails_for_good_as_lost_on_an_inline_backend_that_commits_in_one_step()
{
    assert!(keeps_a_buffer(&InlineInOneStepFailing));
    assert!(!keeps_a_buffer(&Failing { inline: true }));
    let ledger = FlushLedger::default();

    let flushed = ledger.flush(&InlineInOneStepFailing, [0; 32]);

    assert!(flushed.is_err_and(|error| !error.is_transient()));
    assert_eq!((ledger.failed(), ledger.lost()), (1, 1));
}

#[test]
fn should_keep_a_backends_ledgers_for_as_long_as_the_backend_lives() {
    let backend: Arc<dyn PlatformWalletPersistence> = Arc::new(Failing { inline: false });
    let wallet_id: WalletId = [5; 32];

    // All an earlier handle keeps: the ledger of its own wallet id.
    let earlier = FlushLedgers::of_backend(&backend).of(wallet_id);
    let later = FlushLedgers::of_backend(&backend).of(wallet_id);
    assert!(Arc::ptr_eq(&earlier, &later));

    assert!(earlier.flush(backend.as_ref(), wallet_id).is_err());
    assert_eq!(later.lost(), 1);

    let other: Arc<dyn PlatformWalletPersistence> = Arc::new(Failing { inline: false });
    assert_eq!(FlushLedgers::of_backend(&other).of(wallet_id).lost(), 0);
}

/// A buffering backend of no size whose flush fails for good. `N` makes
/// distinct types of it.
struct Unit<const N: usize>;

impl<const N: usize> PlatformWalletPersistence for Unit<N> {
    noop_persistence!(store, load);
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("the database is corrupt"))
    }
}

#[test]
fn should_tell_apart_live_backends_of_zero_sized_types() {
    assert_eq!(std::mem::size_of::<Unit<0>>(), 0);
    let first: Arc<dyn PlatformWalletPersistence> = Arc::new(Unit::<0>);
    let second: Arc<dyn PlatformWalletPersistence> = Arc::new(Unit::<0>);
    let third: Arc<dyn PlatformWalletPersistence> = Arc::new(Unit::<1>);
    let wallet_id: WalletId = [6; 32];
    let ledger_of = |backend| FlushLedgers::of_backend(backend).of(wallet_id);
    let (of_first, of_second, of_third) =
        (ledger_of(&first), ledger_of(&second), ledger_of(&third));

    assert!(of_first.flush(first.as_ref(), wallet_id).is_err());

    assert_eq!(of_first.lost(), 1);
    assert_eq!(of_second.lost(), 0);
    assert_eq!(of_third.lost(), 0);
    assert!(Arc::ptr_eq(&ledger_of(&first), &of_first));
}

/// A backend that commits a store in one step, and answers each call
/// with the next of `answers`, or panics once they run out. It buffers
/// unless `inline`. It notes how many flushes its ledger counted as in
/// progress while the step ran.
struct InOneStep {
    inline: bool,
    answers: Mutex<Vec<Result<(), StoreAndCommitError>>>,
    ledger: Arc<FlushLedger>,
    in_flight_during_the_step: AtomicUsize,
}

impl InOneStep {
    /// A backend that gives `answers` in order, with its ledger.
    fn answering(inline: bool, mut answers: Vec<Result<(), StoreAndCommitError>>) -> Self {
        answers.reverse();
        Self {
            inline,
            answers: Mutex::new(answers),
            ledger: Arc::default(),
            in_flight_during_the_step: AtomicUsize::new(0),
        }
    }

    fn step(&self) -> Result<(), StoreAndCommitError> {
        self.ledger
            .store_and_commit(self, [0; 32], PlatformWalletChangeSet::default())
    }
}

impl PlatformWalletPersistence for InOneStep {
    fn store_commits_inline(&self) -> bool {
        self.inline
    }
    noop_persistence!(store, flush, load);

    fn offers_store_and_commit(&self) -> bool {
        true
    }
    fn store_and_commit(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        self.in_flight_during_the_step
            .store(self.ledger.in_flight(), Ordering::SeqCst);
        self.answers.lock().unwrap().pop().unwrap()
    }
}

fn busy() -> PersistenceError {
    PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "the disk is busy")
}

fn corrupt() -> PersistenceError {
    PersistenceError::backend("the database is corrupt")
}

#[test]
fn should_count_a_failed_commit_of_a_store_made_in_one_step_as_a_failed_flush() {
    let backend = InOneStep::answering(
        false,
        vec![
            Ok(()),
            Err(StoreAndCommitError::NotStaged(corrupt())),
            Err(StoreAndCommitError::NotCommitted(busy())),
            Err(StoreAndCommitError::NotCommitted(corrupt())),
        ],
    );
    let counted = |backend: &InOneStep| (backend.ledger.failed(), backend.ledger.lost());

    assert!(backend.step().is_ok());
    assert_eq!(counted(&backend), (0, 0));
    std::assert_matches!(backend.step(), Err(StoreAndCommitError::NotStaged(_)));
    assert_eq!(counted(&backend), (0, 0));
    std::assert_matches!(backend.step(), Err(StoreAndCommitError::NotCommitted(_)));
    assert_eq!(counted(&backend), (1, 0));
    std::assert_matches!(backend.step(), Err(StoreAndCommitError::NotCommitted(_)));
    assert_eq!(counted(&backend), (2, 1));

    let inline = InOneStep::answering(
        true,
        vec![Err(StoreAndCommitError::NotCommitted(corrupt()))],
    );
    assert!(inline.step().is_err());
    assert_eq!(counted(&inline), (1, 1));
}

#[test]
fn should_count_a_store_being_committed_in_one_step_as_a_flush_in_progress() {
    let backend = InOneStep::answering(false, vec![Ok(())]);

    assert!(backend.step().is_ok());
    assert_eq!(backend.in_flight_during_the_step.load(Ordering::SeqCst), 1);
    assert_eq!(backend.ledger.in_flight(), 0);

    let panicked = catch_unwind(AssertUnwindSafe(|| backend.step()));
    assert!(panicked.is_err());
    assert_eq!(backend.ledger.in_flight(), 0);
    assert_eq!((backend.ledger.failed(), backend.ledger.lost()), (1, 1));
}

#[test]
fn should_count_a_flush_that_panics_as_lost() {
    let ledger = FlushLedger::default();

    let flushed = catch_unwind(AssertUnwindSafe(|| ledger.flush(&Panicking, [0; 32])));

    assert!(flushed.is_err());
    assert_eq!(ledger.in_flight(), 0);
    assert_eq!(ledger.lost(), 1);
    assert_eq!(ledger.failed(), 1);
}

/// A backend whose flush succeeds, and notes from inside it what the
/// ledger counts as in progress and as returned.
struct Observing {
    ledger: Arc<FlushLedger>,
    seen_inside: Mutex<Option<(usize, u64)>>,
}

impl PlatformWalletPersistence for Observing {
    noop_persistence!(store, load);
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        *self.seen_inside.lock().unwrap() = Some((self.ledger.in_flight(), self.ledger.returned()));
        Ok(())
    }
}

#[test]
fn should_count_a_flush_as_returned_once_it_has_whatever_its_outcome() {
    let ledger = Arc::new(FlushLedger::default());
    let backend = Observing {
        ledger: Arc::clone(&ledger),
        seen_inside: Mutex::new(None),
    };

    assert!(ledger.flush(&backend, [0; 32]).is_ok());

    assert_eq!(
        *backend.seen_inside.lock().expect("seen inside"),
        Some((1, 0))
    );
    assert_eq!((ledger.in_flight(), ledger.returned()), (0, 1));
    assert_eq!(ledger.failed(), 0);

    assert!(ledger.flush(&Failing { inline: false }, [0; 32]).is_err());
    assert_eq!(ledger.returned(), 2);
}
