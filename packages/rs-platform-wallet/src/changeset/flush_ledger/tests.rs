use std::panic::{catch_unwind, AssertUnwindSafe};

use super::*;
use crate::changeset::{ClientStartState, PersistenceErrorKind};

/// A backend whose flush panics.
struct Panicking;

impl PlatformWalletPersistence for Panicking {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        panic!("the backend panics in its flush")
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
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
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("the host refused the flush"))
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// A backend whose store is the commit buffers nothing, so a flush of it
/// that fails dropped nothing: it is counted as failed, never as lost. A
/// buffering backend's flush that fails the same way is counted as both.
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
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("the database is corrupt"))
    }
    fn offers_store_and_commit(&self) -> bool {
        true
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// A backend whose store is the commit still keeps a buffer when it
/// commits a store in one step: a changeset whose commit failed
/// transiently stays in it. A flush of such a backend that fails for good
/// dropped that changeset, so it is counted as lost, as on a backend
/// that buffers every store.
#[test]
fn should_count_a_flush_that_fails_for_good_as_lost_on_an_inline_backend_that_commits_in_one_step()
{
    assert!(keeps_a_buffer(&InlineInOneStepFailing));
    assert!(!keeps_a_buffer(&Failing { inline: true }));
    let ledger = FlushLedger::default();

    let flushed = ledger.flush(&InlineInOneStepFailing, [0; 32]);

    assert!(flushed.is_err_and(|error| !error.is_transient()));
    assert_eq!(
        (ledger.failed(), ledger.lost()),
        (1, 1),
        "what a failed commit left buffered went with the flush"
    );
}

/// The ledgers of a backend instance live as long as the instance does,
/// whoever asks for them and whatever was dropped in between: a handle
/// that outlived its manager keeps only its own wallet id's ledger, and
/// a handle made later over the same backend still counts in that one.
/// Another backend instance has its own.
#[test]
fn should_keep_a_backends_ledgers_for_as_long_as_the_backend_lives() {
    let backend: Arc<dyn PlatformWalletPersistence> = Arc::new(Failing { inline: false });
    let wallet_id: WalletId = [5; 32];

    // All an earlier handle keeps: the ledger of its own wallet id.
    let earlier = FlushLedgers::of_backend(&backend).of(wallet_id);
    let later = FlushLedgers::of_backend(&backend).of(wallet_id);
    assert!(Arc::ptr_eq(&earlier, &later), "one ledger for the id");

    assert!(earlier.flush(backend.as_ref(), wallet_id).is_err());
    assert_eq!(
        later.lost(),
        1,
        "the later handle sees the earlier one's loss"
    );

    let other: Arc<dyn PlatformWalletPersistence> = Arc::new(Failing { inline: false });
    assert_eq!(
        FlushLedgers::of_backend(&other).of(wallet_id).lost(),
        0,
        "another backend instance counts apart"
    );
}

/// A buffering backend of no size whose flush fails for good. `N` makes
/// distinct types of it.
struct Unit<const N: usize>;

impl<const N: usize> PlatformWalletPersistence for Unit<N> {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("the database is corrupt"))
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// Backend instances are told apart by their `Arc` allocation, which a
/// backend type of no size has too: two live backends of such types, the
/// same type or not, have their own ledgers, and a flush of one that
/// fails is not counted against the others. The same instance, asked
/// again, has the same ledger.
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
    assert_eq!(of_second.lost(), 0, "another instance of the same type");
    assert_eq!(of_third.lost(), 0, "an instance of another type");
    assert!(
        Arc::ptr_eq(&ledger_of(&first), &of_first),
        "the same instance has the same ledger"
    );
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
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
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
        self.answers
            .lock()
            .expect("answers")
            .pop()
            .expect("the backend panics in its step")
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

fn busy() -> PersistenceError {
    PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "the disk is busy")
}

fn corrupt() -> PersistenceError {
    PersistenceError::backend("the database is corrupt")
}

/// A store committed in one step drains the buffer every flush drains,
/// so its commit is counted as a flush is: failed when it fails, and lost
/// too when it fails for good, as it dropped what other handles had
/// stored with it. A changeset refused before it was staged took nothing
/// from the buffer, and one that committed dropped nothing: neither is
/// counted.
///
/// A backend whose store is the commit is counted the same way. Its
/// attestation speaks for its `store`, not for what the step held: a
/// changeset whose commit failed transiently earlier may still have been
/// buffered, and a step that fails for good dropped it.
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
    assert_eq!(counted(&backend), (0, 0), "committed");
    assert!(matches!(
        backend.step(),
        Err(StoreAndCommitError::NotStaged(_))
    ));
    assert_eq!(counted(&backend), (0, 0), "refused before it was staged");
    assert!(matches!(
        backend.step(),
        Err(StoreAndCommitError::NotCommitted(_))
    ));
    assert_eq!(counted(&backend), (1, 0), "put back");
    assert!(matches!(
        backend.step(),
        Err(StoreAndCommitError::NotCommitted(_))
    ));
    assert_eq!(counted(&backend), (2, 1), "dropped");

    let inline = InOneStep::answering(
        true,
        vec![Err(StoreAndCommitError::NotCommitted(corrupt()))],
    );
    assert!(inline.step().is_err());
    assert_eq!(
        counted(&inline),
        (1, 1),
        "what the step dropped is a loss whatever the backend's store does"
    );
}

/// A store being committed in one step is counted as a flush in progress
/// from before the backend is called until its outcome is recorded: a
/// reader that infers from the ledger then waits for it, as it would for
/// a flush. One whose backend panics is recorded as lost first.
#[test]
fn should_count_a_store_being_committed_in_one_step_as_a_flush_in_progress() {
    let backend = InOneStep::answering(false, vec![Ok(())]);

    assert!(backend.step().is_ok());
    assert_eq!(
        backend.in_flight_during_the_step.load(Ordering::SeqCst),
        1,
        "in progress while the backend ran it"
    );
    assert_eq!(backend.ledger.in_flight(), 0, "and not afterwards");

    let panicked = catch_unwind(AssertUnwindSafe(|| backend.step()));
    assert!(panicked.is_err(), "the panic reaches the caller");
    assert_eq!(backend.ledger.in_flight(), 0, "no longer in progress");
    assert_eq!(
        (backend.ledger.failed(), backend.ledger.lost()),
        (1, 1),
        "counted as failed for good"
    );
}

/// A flush whose backend panics is recorded as failed for good before it
/// stops being counted as in progress: what it did with what it took from
/// the buffer is not known, so a caller that catches the panic and
/// carries on finds the loss rather than a ledger showing nothing.
#[test]
fn should_count_a_flush_that_panics_as_lost() {
    let ledger = FlushLedger::default();

    let flushed = catch_unwind(AssertUnwindSafe(|| ledger.flush(&Panicking, [0; 32])));

    assert!(flushed.is_err(), "the panic reaches the caller");
    assert_eq!(ledger.in_flight(), 0, "no longer in progress");
    assert_eq!(ledger.lost(), 1, "counted as failed for good");
    assert_eq!(ledger.failed(), 1, "counted as failed");
}

/// A backend whose flush succeeds, and notes from inside it what the
/// ledger counts as in progress and as returned.
struct Observing {
    ledger: Arc<FlushLedger>,
    seen_inside: Mutex<Option<(usize, u64)>>,
}

impl PlatformWalletPersistence for Observing {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        *self.seen_inside.lock().expect("seen inside") =
            Some((self.ledger.in_flight(), self.ledger.returned()));
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// Every flush that returns is counted as returned, one that succeeded
/// included, which the counts of failed flushes say nothing of. None is
/// before it returns: inside the backend it is counted as in progress
/// only.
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
        Some((1, 0)),
        "in progress and not yet returned inside the backend"
    );
    assert_eq!((ledger.in_flight(), ledger.returned()), (0, 1));
    assert_eq!(ledger.failed(), 0, "a flush that succeeded");

    assert!(ledger.flush(&Failing { inline: false }, [0; 32]).is_err());
    assert_eq!(ledger.returned(), 2, "one that failed is counted too");
}
