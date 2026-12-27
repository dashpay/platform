use super::*;
use crate::{
    changeset::{ContactChangeSet, SentContactRequestKey},
    test_support::{prelude::*, RecordingPersister},
    wallet::identity::types::dashpay::{ContactRequest, EstablishedContact},
};
use std::sync::{mpsc, OnceLock};

#[test]
fn durability_attestation_defaults_to_fail_closed() {
    struct BareMinimum;
    impl PlatformWalletPersistence for BareMinimum {
        noop_persistence!(store, flush, load);
    }
    assert!(!BareMinimum.persists_durably());
    assert!(!NoPlatformPersistence.persists_durably());
}

/// A recipient assignment writes what the backend buffered before it, so
/// one that fails for good is counted as a lost flush: a caller waiting on
/// the ledger for records it buffered earlier learns they went with it,
/// instead of trusting a later flush over an emptied buffer.
#[test]
fn should_count_an_assignment_that_failed_for_good_as_a_lost_flush() {
    struct DropsOnAssign;
    impl PlatformWalletPersistence for DropsOnAssign {
        fn assign_asset_lock_identity_recipient(
            &self,
            _wallet_id: WalletId,
            _out_point: OutPoint,
            _identity: Identifier,
        ) -> Result<(), PersistenceError> {
            Err(PersistenceError::backend("the database is corrupt"))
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
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let persister = WalletPersister::new([0; 32], Arc::new(DropsOnAssign) as _);
    let lost_before = persister.flush_ledger.lost();

    assert!(persister
        .assign_asset_lock_identity_recipient(OutPoint::null(), Identifier::from([1; 32]))
        .is_err());

    assert_eq!(persister.flush_ledger.lost(), lost_before + 1);
    assert_eq!(persister.flush_ledger.in_flight(), 0);
}

/// An assignment the backend refused after committing what it had
/// buffered (the lock was swept first, say) dropped nothing: it is not
/// counted as a failed or lost flush, so the handle's later durable
/// flushes are not refused as having lost writes. The caller gets the
/// refusal as the backend gave it.
#[test]
fn should_not_count_an_assignment_refused_after_the_buffer_committed_as_lost() {
    struct RefusesAfterCommit;
    impl PlatformWalletPersistence for RefusesAfterCommit {
        fn assign_asset_lock_identity_recipient(
            &self,
            _wallet_id: WalletId,
            _out_point: OutPoint,
            _identity: Identifier,
        ) -> Result<(), PersistenceError> {
            Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Constraint,
                "the wallet stores no asset lock at it",
            )
            .after_buffer_committed())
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
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let persister = WalletPersister::new([0; 32], Arc::new(RefusesAfterCommit) as _);
    let (lost_before, failed_before) = (
        persister.flush_ledger.lost(),
        persister.flush_ledger.failed(),
    );

    let refused = persister
        .assign_asset_lock_identity_recipient(OutPoint::null(), Identifier::from([1; 32]))
        .expect_err("refused");

    assert_eq!(refused.kind(), Some(PersistenceErrorKind::Constraint));
    assert!(refused
        .to_string()
        .contains("the wallet stores no asset lock at it"));
    assert_eq!(persister.flush_ledger.lost(), lost_before);
    assert_eq!(persister.flush_ledger.failed(), failed_before);
    assert_eq!(persister.flush_ledger.in_flight(), 0);
}

#[test]
fn should_not_answer_for_a_store_another_flush_dropped() {
    /// Buffers what is stored, and is overtaken once: a flush through the same persister, as one
    /// from another thread, takes the buffer and fails for good, right after the first store
    /// buffers (`in_store`) or as the first flush begins.
    struct Overtaken {
        persister: OnceLock<WalletPersister>,
        in_store: bool,
        overtaken: AtomicBool,
        fails_for_good: AtomicBool,
        buffered: AtomicU64,
        durable: AtomicU64,
    }
    impl Overtaken {
        fn overtake(&self) {
            if self.overtaken.swap(true, Ordering::SeqCst) {
                return;
            }
            self.fails_for_good.store(true, Ordering::SeqCst);
            let overtaking = self.persister.get().unwrap().flush();
            self.fails_for_good.store(false, Ordering::SeqCst);
            assert!(overtaking.is_err_and(|error| !error.is_transient()));
        }
    }
    impl PlatformWalletPersistence for Overtaken {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.buffered.fetch_add(1, Ordering::SeqCst);
            if self.in_store {
                self.overtake();
            }
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.fails_for_good.load(Ordering::SeqCst) {
                self.buffered.store(0, Ordering::SeqCst);
                return Err(PersistenceError::backend("the database is corrupt"));
            }
            self.overtake();
            self.durable
                .fetch_add(self.buffered.swap(0, Ordering::SeqCst), Ordering::SeqCst);
            Ok(())
        }
        noop_persistence!(load);
    }

    for in_store in [true, false] {
        let backend = Arc::new(Overtaken {
            persister: OnceLock::new(),
            in_store,
            overtaken: AtomicBool::new(false),
            fails_for_good: AtomicBool::new(false),
            buffered: AtomicU64::new(0),
            durable: AtomicU64::new(0),
        });
        let persister = fixtures::writer([0; 32], &backend);
        let _ = backend.persister.set(persister.clone());

        let stored = persister.store_durably(PlatformWalletChangeSet::default());
        assert_matches!(
            stored,
            Err(NotDurable::Lost),
            "overtaken in its store: {in_store}, {stored:?}"
        );
        assert_eq!(backend.durable.load(Ordering::SeqCst), 0);

        let later = persister.store_durably(PlatformWalletChangeSet::default());
        assert!(
            later.is_ok(),
            "overtaken in its store: {in_store}, {later:?}"
        );
        assert_eq!(backend.durable.load(Ordering::SeqCst), 1);
    }
}

/// Buffers what is stored and writes it at a flush. Every plain store is followed by a commit the
/// host makes on the backend itself, which the wallet's ledger does not see and which fails for
/// good: the buffer is dropped. A store committed in one step leaves that commit nothing to come
/// between: it runs once the step is over, and finds the buffer empty.
#[derive(Default)]
struct HostCommitsBesideTheStep {
    buffered: AtomicU64,
    written: AtomicU64,
    host_commits: AtomicU64,
}

impl HostCommitsBesideTheStep {
    fn host_commit_drops_the_buffer(&self) {
        self.buffered.store(0, Ordering::SeqCst);
        self.host_commits.fetch_add(1, Ordering::SeqCst);
    }
}

impl PlatformWalletPersistence for HostCommitsBesideTheStep {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.buffered.fetch_add(1, Ordering::SeqCst);
        self.host_commit_drops_the_buffer();
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.written
            .fetch_add(self.buffered.swap(0, Ordering::SeqCst), Ordering::SeqCst);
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
        self.buffered.fetch_add(1, Ordering::SeqCst);
        self.written
            .fetch_add(self.buffered.swap(0, Ordering::SeqCst), Ordering::SeqCst);
        self.host_commit_drops_the_buffer();
        Ok(())
    }
    noop_persistence!(load);
}

#[test]
fn should_commit_a_store_in_one_step_so_a_commit_by_the_host_cannot_drop_it() {
    let backend = Arc::new(HostCommitsBesideTheStep::default());
    let persister = fixtures::writer([0; 32], &backend);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert_eq!(backend.host_commits.load(Ordering::SeqCst), 1);
    stored.as_ref().unwrap();
    assert_eq!(backend.written.load(Ordering::SeqCst), 1);
}

/// Keeps the last state stored and writes it at a flush, each store being a newer state of one
/// record. Its flushes do not wait for one another: the first stalls with what it took, and writes
/// it after the second has written. A store committed in one step does wait, as one step with every
/// other drain: the flush in progress writes what it took and returns before the step stages
/// anything.
struct StalledFlushHoldsAnOlderState {
    stores: AtomicU64,
    flushes: AtomicU64,
    buffer: std::sync::Mutex<Option<u64>>,
    disk: std::sync::Mutex<Option<u64>>,
    entered: std::sync::Mutex<mpsc::Sender<()>>,
    release: std::sync::Mutex<mpsc::Receiver<()>>,
    let_go: std::sync::Mutex<mpsc::Sender<()>>,
    first_returned: std::sync::Mutex<mpsc::Receiver<()>>,
}

impl StalledFlushHoldsAnOlderState {
    fn write(&self, taken: Option<u64>) {
        if let Some(state) = taken {
            *self.disk.lock().unwrap() = Some(state);
        }
    }

    fn on_disk(&self) -> Option<u64> {
        *self.disk.lock().unwrap()
    }

    fn wait_for_the_stalled_flush(&self) {
        self.let_go.lock().unwrap().send(()).unwrap();
        self.first_returned
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
    }

    fn with_the_first_state_in_a_stalled_flush() -> (
        Arc<Self>,
        WalletPersister,
        std::thread::JoinHandle<Result<(), PersistenceError>>,
    ) {
        let (entered, has_entered) = mpsc::channel();
        let (let_go, release) = mpsc::channel();
        let (returned, first_returned) = mpsc::channel();
        let backend = Arc::new(Self {
            stores: AtomicU64::new(0),
            flushes: AtomicU64::new(0),
            buffer: std::sync::Mutex::new(None),
            disk: std::sync::Mutex::new(None),
            entered: std::sync::Mutex::new(entered),
            release: std::sync::Mutex::new(release),
            let_go: std::sync::Mutex::new(let_go),
            first_returned: std::sync::Mutex::new(first_returned),
        });
        let persister = fixtures::writer([0; 32], &backend);
        persister.store(PlatformWalletChangeSet::default()).unwrap();
        let stalled = {
            let persister = persister.clone();
            std::thread::spawn(move || {
                let flushed = persister.flush();
                returned.send(()).unwrap();
                flushed
            })
        };
        has_entered
            .recv_timeout(Duration::from_secs(10))
            .expect("the first flush took the first state");
        (backend, persister, stalled)
    }
}

impl PlatformWalletPersistence for StalledFlushHoldsAnOlderState {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let state = self.stores.fetch_add(1, Ordering::SeqCst) + 1;
        *self.buffer.lock().unwrap() = Some(state);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let taken = self.buffer.lock().unwrap().take();
        match self.flushes.fetch_add(1, Ordering::SeqCst) {
            0 => {
                self.entered.lock().unwrap().send(()).unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                self.write(taken);
            }
            1 => {
                self.write(taken);
                self.wait_for_the_stalled_flush();
            }
            _ => self.write(taken),
        }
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
        self.wait_for_the_stalled_flush();
        let state = self.stores.fetch_add(1, Ordering::SeqCst) + 1;
        let buffered = self.buffer.lock().unwrap().take();
        self.write(buffered);
        self.write(Some(state));
        Ok(())
    }

    noop_persistence!(load);
}

#[test]
fn should_commit_a_store_in_one_step_so_a_flush_in_progress_cannot_write_an_older_state_last() {
    let (backend, persister, stalled) =
        StalledFlushHoldsAnOlderState::with_the_first_state_in_a_stalled_flush();

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert!(stalled.join().unwrap().is_ok());
    stored.as_ref().unwrap();
    assert_eq!(backend.on_disk(), Some(2));
}

#[test]
fn should_commit_a_withdrawal_in_one_step_so_a_flush_in_progress_cannot_write_the_record_after_it()
{
    let (backend, persister, stalled) =
        StalledFlushHoldsAnOlderState::with_the_first_state_in_a_stalled_flush();

    let withdrawn = persister.withdraw_durably(PlatformWalletChangeSet::default());

    assert!(stalled.join().unwrap().is_ok());
    withdrawn.as_ref().unwrap();
    assert_eq!(backend.on_disk(), Some(2));
}

/// Commits a store in one step, answering with what `answer` holds, and
/// counts the plain stores and flushes made beside it.
#[derive(Default)]
struct InOneStep {
    answer: std::sync::Mutex<Option<StoreAndCommitError>>,
    stored_plainly: AtomicU64,
    flushed: AtomicU64,
    marker_kept: AtomicBool,
}

impl InOneStep {
    fn answering(answer: StoreAndCommitError) -> Arc<Self> {
        let backend = Arc::new(Self::default());
        *backend.answer.lock().unwrap() = Some(answer);
        backend
    }
}

impl PlatformWalletPersistence for InOneStep {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stored_plainly.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.flushed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn offers_store_and_commit(&self) -> bool {
        true
    }
    fn store_and_commit(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        let marker_kept = changeset.contacts.is_some_and(|contacts| {
            contacts
                .established
                .values()
                .any(|established| established.external_account_reference.is_some())
        });
        self.marker_kept.store(marker_kept, Ordering::SeqCst);
        self.answer.lock().unwrap().take().map_or(Ok(()), Err)
    }
    noop_persistence!(load);
}

fn busy() -> PersistenceError {
    PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "the disk is busy")
}

#[test]
fn should_report_a_refused_changeset_as_a_failed_store_and_a_failed_commit_as_a_failed_flush() {
    let refused = InOneStep::answering(StoreAndCommitError::NotStaged(busy()));
    let persister = fixtures::writer([0; 32], &refused);
    let not_durable = persister
        .store_durably(PlatformWalletChangeSet::default())
        .unwrap_err();
    assert_matches!(&not_durable, NotDurable::Store(error) if error.is_transient());
    assert!(!refused.store_transient_is_reissuable());
    let reported = persister.classify_not_durable(not_durable);
    assert_matches!(&reported, PlatformWalletError::PersisterStore(error) if error.is_transient());

    for (failure, kind) in [
        (busy(), PersistenceErrorKind::Transient),
        (
            PersistenceError::backend("the database is corrupt"),
            PersistenceErrorKind::Fatal,
        ),
    ] {
        let failed = InOneStep::answering(StoreAndCommitError::NotCommitted(failure));
        let persister = fixtures::writer([0; 32], &failed);
        let not_durable = persister
            .store_durably(PlatformWalletChangeSet::default())
            .unwrap_err();
        assert_matches!(&not_durable, NotDurable::Flush(error) if error.kind() == Some(kind));
        let reported = persister.classify_not_durable(not_durable);
        assert_matches!(&reported, PlatformWalletError::PersisterFlush(error) if error.kind() == Some(kind));
        assert_eq!(failed.stored_plainly.load(Ordering::SeqCst), 0);
        assert_eq!(failed.flushed.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn should_take_the_backends_answer_for_a_withdrawal_committed_in_one_step() {
    let backend = InOneStep::answering(StoreAndCommitError::NotCommitted(busy()));
    let persister = fixtures::writer([0; 32], &backend);

    let not_committed = persister.withdraw_durably(PlatformWalletChangeSet::default());
    assert_matches!(&not_committed, Err(NotDurable::Flush(error)) if error.is_transient());
    let committed = persister.withdraw_durably(PlatformWalletChangeSet::default());
    committed.as_ref().unwrap();

    assert_eq!(backend.stored_plainly.load(Ordering::SeqCst), 0);
    assert_eq!(backend.flushed.load(Ordering::SeqCst), 0);
}

#[test]
fn should_still_narrow_a_transient_store_failure_of_a_backend_without_the_step() {
    struct RefusesItsStore;
    impl PlatformWalletPersistence for RefusesItsStore {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Err(busy())
        }
        noop_persistence!(flush, load);
    }

    let persister = WalletPersister::new([0; 32], Arc::new(RefusesItsStore) as _);
    let not_durable = persister
        .store_durably(PlatformWalletChangeSet::default())
        .unwrap_err();
    assert_matches!(&not_durable, NotDurable::Store(error) if error.is_transient());
    let reported = persister.classify_not_durable(not_durable);
    assert_matches!(&reported, PlatformWalletError::PersisterStore(error) if !error.is_transient());
}

#[test]
fn should_tell_the_wallet_ids_other_handles_of_a_commit_in_one_step_that_dropped_the_buffer() {
    let backend = InOneStep::answering(StoreAndCommitError::NotCommitted(
        PersistenceError::backend("the database is corrupt"),
    ));
    let wallet_id: WalletId = [4; 32];
    let persister = fixtures::writer(wallet_id, &backend);
    let other = fixtures::writer(wallet_id, &backend);
    let owner = identifier(9);
    other.note_private_marker_stored(owner, Some(true));

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert_matches!(&stored, Err(NotDurable::Flush(error)) if !error.is_transient());
    assert_eq!(other.private_marker_stored(&owner), None);
    #[cfg(feature = "shielded")]
    assert_matches!(other.flush_durably(), Err(NotDurable::Lost));
}

/// A backend whose store is the commit and that commits a store in one step, as SQLite does when it
/// commits every store. Each commit it attempts, in a store, a step or a flush, fails with the next
/// of `failures` while any is left: a transient one keeps what is buffered for a later commit, as
/// the step's contract has it, and any other drops it. `during_the_step` runs inside the next step,
/// once its changeset is staged. It counts what it drops, and reports the count only while
/// `reports_its_drops` is set.
#[cfg(feature = "shielded")]
#[derive(Default)]
struct InlineInOneStep {
    buffered: AtomicU64,
    written: AtomicU64,
    dropped: AtomicU64,
    reports_its_drops: AtomicBool,
    failures: std::sync::Mutex<std::collections::VecDeque<PersistenceError>>,
    during_the_step: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[cfg(feature = "shielded")]
impl InlineInOneStep {
    fn failing_with(failures: impl IntoIterator<Item = PersistenceError>) -> Arc<Self> {
        let backend = Arc::new(Self::default());
        backend.failures.lock().unwrap().extend(failures);
        backend
    }

    fn commit(&self) -> Result<(), PersistenceError> {
        let Some(failure) = self.failures.lock().unwrap().pop_front() else {
            self.written
                .fetch_add(self.buffered.swap(0, Ordering::SeqCst), Ordering::SeqCst);
            return Ok(());
        };
        if !failure.is_transient() {
            self.buffered.store(0, Ordering::SeqCst);
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
        Err(failure)
    }

    fn buffered_and_written(&self) -> (u64, u64) {
        (
            self.buffered.load(Ordering::SeqCst),
            self.written.load(Ordering::SeqCst),
        )
    }
}

#[cfg(feature = "shielded")]
impl PlatformWalletPersistence for InlineInOneStep {
    fn store_commits_inline(&self) -> bool {
        true
    }
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.buffered.fetch_add(1, Ordering::SeqCst);
        self.commit()
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.commit()
    }
    fn offers_store_and_commit(&self) -> bool {
        true
    }
    fn store_and_commit(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        self.buffered.fetch_add(1, Ordering::SeqCst);
        let during_the_step = self.during_the_step.lock().unwrap().take();
        if let Some(run) = during_the_step {
            run();
        }
        self.commit().map_err(StoreAndCommitError::NotCommitted)
    }
    fn buffered_writes_dropped(&self, _wallet_id: WalletId) -> Option<u64> {
        self.reports_its_drops
            .load(Ordering::SeqCst)
            .then(|| self.dropped.load(Ordering::SeqCst))
    }
    noop_persistence!(load);
}

#[cfg(feature = "shielded")]
#[test]
fn should_flush_an_inline_backend_that_commits_in_one_step_before_calling_its_records_durable() {
    let backend = InlineInOneStep::failing_with([busy(), busy()]);
    let wallet_id: WalletId = [7; 32];
    let persister = fixtures::writer(wallet_id, &backend);
    let other = fixtures::writer(wallet_id, &backend);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(&stored, Err(NotDurable::Flush(error)) if error.is_transient());
    assert_eq!(backend.buffered_and_written(), (1, 0));

    let while_the_disk_is_busy = other.flush_durably();
    assert_matches!(
            &while_the_disk_is_busy,
            Err(NotDurable::Flush(error)) if error.is_transient());
    assert_eq!(backend.buffered_and_written(), (1, 0));

    let once_it_is_not = other.flush_durably();
    once_it_is_not.as_ref().unwrap();
    assert_eq!(backend.buffered_and_written(), (0, 1));
}

#[cfg(feature = "shielded")]
#[test]
fn should_report_the_loss_of_what_a_commit_in_one_step_left_buffered_on_an_inline_backend() {
    let backend = InlineInOneStep::failing_with([
        busy(),
        PersistenceError::backend("the database is corrupt"),
    ]);
    let wallet_id: WalletId = [8; 32];
    let persister = fixtures::writer(wallet_id, &backend);
    let other = fixtures::writer(wallet_id, &backend);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(&stored, Err(NotDurable::Flush(error)) if error.is_transient());
    let flushed = persister.flush();
    assert!(
        flushed.as_ref().is_err_and(|error| !error.is_transient()),
        "{flushed:?}"
    );
    assert_eq!(backend.buffered_and_written(), (0, 0));

    for handle in [&other, &persister] {
        let durable = handle.flush_durably();
        assert_matches!(durable, Err(NotDurable::Lost));
    }
}

#[cfg(feature = "shielded")]
#[test]
fn should_read_the_drops_an_inline_backend_that_commits_in_one_step_reports() {
    let backend = InlineInOneStep::failing_with([
        busy(),
        PersistenceError::backend("the database is corrupt"),
    ]);
    backend.reports_its_drops.store(true, Ordering::SeqCst);
    let wallet_id: WalletId = [10; 32];
    let persister = fixtures::writer(wallet_id, &backend);
    let other = fixtures::writer(wallet_id, &backend);
    let owner = identifier(3);
    other.note_private_marker_stored(owner, Some(true));

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(&stored, Err(NotDurable::Flush(error)) if error.is_transient());
    let plain = backend.store(wallet_id, PlatformWalletChangeSet::default());
    assert!(
        plain.as_ref().is_err_and(|error| !error.is_transient()),
        "{plain:?}"
    );
    assert_eq!(backend.buffered_and_written(), (0, 0));

    assert_eq!(other.private_marker_stored(&owner), None);
    for handle in [&other, &persister] {
        let durable = handle.flush_durably();
        assert_matches!(durable, Err(NotDurable::Lost));
    }
}

#[cfg(feature = "shielded")]
#[test]
fn should_not_answer_for_an_inline_backend_while_a_commit_in_one_step_is_in_progress() {
    let backend = Arc::new(InlineInOneStep::default());
    let wallet_id: WalletId = [9; 32];
    let persister = fixtures::writer(wallet_id, &backend);
    let other = fixtures::writer(wallet_id, &backend);
    let (asked, answered) = mpsc::channel();
    *backend.during_the_step.lock().unwrap() = Some(Box::new(move || {
        asked.send(other.flush_durably()).unwrap();
    }));

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    stored.as_ref().unwrap();
    let during_the_step = answered.try_recv().unwrap();
    assert_matches!(during_the_step, Err(NotDurable::OtherFlushUnsettled));
}

#[test]
fn should_commit_a_contact_in_one_step_without_a_marker_the_backend_cannot_keep() {
    let backend = Arc::new(InOneStep::default());
    let persister = fixtures::writer([0; 32], &backend);
    let (owner, contact) = (identifier(1), identifier(2));
    let request = |sender, recipient| {
        ContactRequest::new(sender, recipient, 1, 2, 7, vec![7u8; 96], 100_000, 0)
    };
    let mut established =
        EstablishedContact::new(contact, request(owner, contact), request(contact, owner));
    established.external_account_reference = Some(7);
    let mut contacts = ContactChangeSet::default();
    contacts.established.insert(
        SentContactRequestKey {
            owner_id: owner,
            recipient_id: contact,
        },
        established,
    );

    assert!(!persister.persists_outbound_account_markers());
    persister.store_durably(contacts.into()).unwrap();

    assert!(!backend.marker_kept.load(Ordering::SeqCst));
}

#[test]
fn should_forget_stored_markers_once_any_flush_of_the_wallet_id_fails_for_good() {
    /// A buffering backend whose flush fails, for good or not.
    struct Failing {
        for_good: AtomicBool,
    }
    impl PlatformWalletPersistence for Failing {
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Err(if self.for_good.load(Ordering::SeqCst) {
                PersistenceError::backend("the database is corrupt")
            } else {
                PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "the database is locked",
                )
            })
        }
    }

    let backend = Arc::new(Failing {
        for_good: AtomicBool::new(false),
    });
    let wallet_id: WalletId = [3; 32];
    let persister = fixtures::writer(wallet_id, &backend);
    let other = fixtures::writer(wallet_id, &backend);
    let owner = identifier(9);

    persister.note_private_marker_stored(owner, Some(true));
    assert!(other.flush().is_err_and(|error| error.is_transient()));
    assert_eq!(persister.private_marker_stored(&owner), Some(true));

    backend.for_good.store(true, Ordering::SeqCst);
    assert!(other.flush().is_err_and(|error| !error.is_transient()));
    assert_eq!(persister.private_marker_stored(&owner), None);

    persister.note_private_marker_stored(owner, Some(false));
    assert_eq!(persister.private_marker_stored(&owner), Some(false));
}

#[test]
fn should_not_note_a_marker_whose_store_another_flush_dropped() {
    /// Buffers what is stored, and once `other` is set every store is overtaken: a flush through
    /// that handle, as one from another thread, takes the buffer and fails for good before the
    /// store returns.
    struct Overtaken {
        other: OnceLock<WalletPersister>,
        fails_for_good: AtomicBool,
    }
    impl PlatformWalletPersistence for Overtaken {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if let Some(other) = self.other.get() {
                self.fails_for_good.store(true, Ordering::SeqCst);
                let overtaking = other.flush();
                self.fails_for_good.store(false, Ordering::SeqCst);
                assert!(overtaking.is_err_and(|error| !error.is_transient()));
            }
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.fails_for_good.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend("the database is corrupt"));
            }
            Ok(())
        }
        noop_persistence!(load);
    }

    let backend = Arc::new(Overtaken {
        other: OnceLock::new(),
        fails_for_good: AtomicBool::new(false),
    });
    let persister = fixtures::writer([0; 32], &backend);
    let owner = identifier(9);

    persister
        .store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
        .unwrap();
    assert_eq!(persister.private_marker_stored(&owner), Some(true));

    let _ = backend.other.set(persister.clone());
    persister
        .store_private_marker_record(owner, false, PlatformWalletChangeSet::default())
        .unwrap();
    assert_eq!(persister.private_marker_stored(&owner), None);
}

/// Buffers what is stored. Its first flush finds the buffer empty: another flush, made through the
/// same persister as one from another thread, took it before, and fails transiently while the first
/// runs, putting back what it took. Later flushes write what is buffered.
#[derive(Default)]
struct PutBack {
    persister: OnceLock<WalletPersister>,
    overlapped: AtomicBool,
    other_fails: AtomicBool,
    buffered: AtomicU64,
    durable: AtomicU64,
}

impl PutBack {
    fn persister() -> (Arc<Self>, WalletPersister) {
        let backend = Arc::new(Self::default());
        let persister = fixtures::writer([0; 32], &backend);
        let _ = backend.persister.set(persister.clone());
        (backend, persister)
    }
}

impl PlatformWalletPersistence for PutBack {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.buffered.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        if self.other_fails.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "the disk is busy",
            ));
        }
        if !self.overlapped.swap(true, Ordering::SeqCst) {
            self.other_fails.store(true, Ordering::SeqCst);
            let other = self.persister.get().unwrap().flush();
            self.other_fails.store(false, Ordering::SeqCst);
            assert!(other.is_err_and(|error| error.is_transient()));
            return Ok(());
        }
        self.durable
            .fetch_add(self.buffered.swap(0, Ordering::SeqCst), Ordering::SeqCst);
        Ok(())
    }
    noop_persistence!(load);
}

#[test]
fn should_not_answer_for_a_store_another_flush_took_and_put_back() {
    let (backend, persister) = PutBack::persister();

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(stored, Err(NotDurable::OtherFlushUnsettled));
    assert_eq!(backend.durable.load(Ordering::SeqCst), 0);

    let later = persister.store_durably(PlatformWalletChangeSet::default());
    later.as_ref().unwrap();
    assert_eq!(backend.durable.load(Ordering::SeqCst), 2);
}

#[cfg(feature = "shielded")]
#[test]
fn should_note_no_read_back_when_a_flush_puts_back_what_it_took_during_its_own() {
    let (backend, persister) = PutBack::persister();
    persister.store(PlatformWalletChangeSet::default()).unwrap();

    persister.note_read_back_once_durable([[1; 32]]);
    assert!(!persister.has_read_back_private_entries());
    assert!(persister.read_back_awaiting_flush(&[1; 32]));
    assert!(!persister.buffered_writes_lost());
    assert_eq!(backend.durable.load(Ordering::SeqCst), 0);

    persister.note_read_back_once_durable([]);
    assert!(persister.has_read_back_private_entries());
    assert_eq!(backend.durable.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "shielded")]
#[test]
fn should_answer_for_an_inline_backend_whose_flush_notification_fails() {
    struct InlineFailing;
    impl PlatformWalletPersistence for InlineFailing {
        fn store_commits_inline(&self) -> bool {
            true
        }
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Err(PersistenceError::backend("the host refused the flush"))
        }
    }

    let persister = WalletPersister::new([0; 32], Arc::new(InlineFailing) as _);
    assert!(persister.flush().is_err());

    assert!(!persister.buffered_writes_lost());
    assert!(persister.flush_durably().is_ok());
    persister.note_read_back_once_durable([[1; 32]]);
    assert!(persister.has_read_back_private_entries());
}

#[test]
fn should_not_answer_for_a_store_while_another_flush_has_not_returned() {
    struct Stalled {
        flushes: AtomicU64,
        entered: std::sync::Mutex<mpsc::Sender<()>>,
        release: std::sync::Mutex<mpsc::Receiver<()>>,
    }
    impl PlatformWalletPersistence for Stalled {
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.flushes.fetch_add(1, Ordering::SeqCst) != 0 {
                return Ok(());
            }
            self.entered.lock().unwrap().send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            Ok(())
        }
    }

    let (entered, has_entered) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let backend = Arc::new(Stalled {
        flushes: AtomicU64::new(0),
        entered: std::sync::Mutex::new(entered),
        release: std::sync::Mutex::new(released),
    });
    let persister = WalletPersister::new([0; 32], backend as _);
    let stalled = {
        let persister = persister.clone();
        std::thread::spawn(move || persister.flush())
    };
    has_entered.recv_timeout(Duration::from_secs(10)).unwrap();

    let meanwhile = persister.store_durably(PlatformWalletChangeSet::default());
    release.send(()).unwrap();
    assert!(stalled.join().unwrap().is_ok());

    assert_matches!(meanwhile, Err(NotDurable::OtherFlushUnsettled));
    let after = persister.store_durably(PlatformWalletChangeSet::default());
    after.as_ref().unwrap();
}

#[test]
fn should_not_answer_with_its_own_flush_failure_while_another_flush_has_not_returned() {
    /// The first flush stalls inside the backend. Every later one
    /// fails, for good or not as set.
    struct StalledThenFailing {
        flushes: AtomicU64,
        fails_for_good: AtomicBool,
        entered: std::sync::Mutex<mpsc::Sender<()>>,
        release: std::sync::Mutex<mpsc::Receiver<()>>,
    }
    impl PlatformWalletPersistence for StalledThenFailing {
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.flushes.fetch_add(1, Ordering::SeqCst) != 0 {
                return Err(if self.fails_for_good.load(Ordering::SeqCst) {
                    PersistenceError::backend("the database is corrupt")
                } else {
                    PersistenceError::backend_with_kind(
                        PersistenceErrorKind::Transient,
                        "the disk is busy",
                    )
                });
            }
            self.entered.lock().unwrap().send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            Ok(())
        }
    }

    let (entered, has_entered) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let backend = Arc::new(StalledThenFailing {
        flushes: AtomicU64::new(0),
        fails_for_good: AtomicBool::new(false),
        entered: std::sync::Mutex::new(entered),
        release: std::sync::Mutex::new(released),
    });
    let persister = fixtures::writer([0; 32], &backend);
    let stalled = {
        let persister = persister.clone();
        std::thread::spawn(move || persister.flush())
    };
    has_entered.recv_timeout(Duration::from_secs(10)).unwrap();

    let kept = persister.store_durably(PlatformWalletChangeSet::default());
    backend.fails_for_good.store(true, Ordering::SeqCst);
    let dropped = persister.store_durably(PlatformWalletChangeSet::default());
    release.send(()).unwrap();
    assert!(stalled.join().unwrap().is_ok());

    assert_matches!(kept, Err(NotDurable::OtherFlushUnsettled));
    assert_matches!(dropped, Err(NotDurable::Lost));

    let alone = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(&alone, Err(NotDurable::Flush(error)) if !error.is_transient());
    backend.fails_for_good.store(false, Ordering::SeqCst);
    let alone = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(&alone, Err(NotDurable::Flush(error)) if error.is_transient());
}

#[test]
fn should_not_answer_with_its_own_flush_failure_when_another_flush_returned_during_it() {
    /// Every flush fails, for good or not as set, after another, made through the same persister as
    /// one from another thread, returned inside it: that one succeeds, or fails for good, as set.
    #[derive(Default)]
    struct CrossedThenFailing {
        persister: OnceLock<WalletPersister>,
        crossing: AtomicBool,
        other_fails_for_good: AtomicBool,
        fails_for_good: AtomicBool,
    }
    impl PlatformWalletPersistence for CrossedThenFailing {
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.crossing.load(Ordering::SeqCst) {
                return if self.other_fails_for_good.load(Ordering::SeqCst) {
                    Err(PersistenceError::backend("the database is corrupt"))
                } else {
                    Ok(())
                };
            }
            self.crossing.store(true, Ordering::SeqCst);
            let _ = self.persister.get().unwrap().flush();
            self.crossing.store(false, Ordering::SeqCst);
            Err(if self.fails_for_good.load(Ordering::SeqCst) {
                PersistenceError::backend("the database is corrupt")
            } else {
                PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "the disk is busy",
                )
            })
        }
    }

    let backend = Arc::new(CrossedThenFailing::default());
    let persister = fixtures::writer([0; 32], &backend);
    let _ = backend.persister.set(persister.clone());

    let other_succeeded = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(other_succeeded, Err(NotDurable::OtherFlushUnsettled));

    backend.other_fails_for_good.store(true, Ordering::SeqCst);
    let other_dropped = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(other_dropped, Err(NotDurable::Lost));

    backend.other_fails_for_good.store(false, Ordering::SeqCst);
    backend.fails_for_good.store(true, Ordering::SeqCst);
    let own_dropped = persister.store_durably(PlatformWalletChangeSet::default());
    assert_matches!(own_dropped, Err(NotDurable::Lost));
}

#[test]
fn should_not_answer_for_a_withdrawal_stored_while_another_flush_has_not_returned() {
    /// The first flush stalls inside the backend. The second lets it
    /// go once it has written, and returns only after the first has: so
    /// no flush is in progress, and none failed, when the second returns.
    struct LateFirstFlush {
        flushes: AtomicU64,
        entered: std::sync::Mutex<mpsc::Sender<()>>,
        release: std::sync::Mutex<mpsc::Receiver<()>>,
        let_go: std::sync::Mutex<mpsc::Sender<()>>,
        first_returned: std::sync::Mutex<mpsc::Receiver<()>>,
    }
    impl PlatformWalletPersistence for LateFirstFlush {
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.flushes.fetch_add(1, Ordering::SeqCst) != 0 {
                self.let_go.lock().unwrap().send(()).unwrap();
                self.first_returned
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                return Ok(());
            }
            self.entered.lock().unwrap().send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            Ok(())
        }
    }

    let (entered, has_entered) = mpsc::channel();
    let (let_go, release) = mpsc::channel();
    let (returned, first_returned) = mpsc::channel();
    let backend = Arc::new(LateFirstFlush {
        flushes: AtomicU64::new(0),
        entered: std::sync::Mutex::new(entered),
        release: std::sync::Mutex::new(release),
        let_go: std::sync::Mutex::new(let_go),
        first_returned: std::sync::Mutex::new(first_returned),
    });
    let persister = fixtures::writer([0; 32], &backend);
    let stalled = {
        let persister = persister.clone();
        std::thread::spawn(move || {
            let flushed = persister.flush();
            returned.send(()).unwrap();
            flushed
        })
    };
    has_entered.recv_timeout(Duration::from_secs(10)).unwrap();

    let withdrawn = persister.withdraw_durably(PlatformWalletChangeSet::default());
    assert_matches!(withdrawn, Err(NotDurable::OtherFlushUnsettled));
    assert_eq!(backend.flushes.load(Ordering::SeqCst), 1);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(stalled.join().unwrap().is_ok());
    assert_matches!(stored, Err(NotDurable::OtherFlushUnsettled));
    assert_eq!(backend.flushes.load(Ordering::SeqCst), 2);
}

/// Keeps the last state stored and writes it at a flush, each store being a newer state of one
/// record. The first flush stalls with what it took. The second writes, then lets the first write,
/// and returns only after the first has.
struct WritesTheOlderStateLast {
    stores: AtomicU64,
    flushes: AtomicU64,
    buffer: std::sync::Mutex<Option<u64>>,
    disk: std::sync::Mutex<Option<u64>>,
    entered: std::sync::Mutex<mpsc::Sender<()>>,
    release: std::sync::Mutex<mpsc::Receiver<()>>,
    let_go: std::sync::Mutex<mpsc::Sender<()>>,
    first_returned: std::sync::Mutex<mpsc::Receiver<()>>,
}

impl WritesTheOlderStateLast {
    fn write(&self, taken: Option<u64>) {
        if let Some(state) = taken {
            *self.disk.lock().unwrap() = Some(state);
        }
    }

    fn on_disk(&self) -> Option<u64> {
        *self.disk.lock().unwrap()
    }

    fn with_the_first_state_in_a_stalled_flush() -> (
        Arc<Self>,
        WalletPersister,
        std::thread::JoinHandle<Result<(), PersistenceError>>,
    ) {
        let (entered, has_entered) = mpsc::channel();
        let (let_go, release) = mpsc::channel();
        let (returned, first_returned) = mpsc::channel();
        let backend = Arc::new(Self {
            stores: AtomicU64::new(0),
            flushes: AtomicU64::new(0),
            buffer: std::sync::Mutex::new(None),
            disk: std::sync::Mutex::new(None),
            entered: std::sync::Mutex::new(entered),
            release: std::sync::Mutex::new(release),
            let_go: std::sync::Mutex::new(let_go),
            first_returned: std::sync::Mutex::new(first_returned),
        });
        let persister = fixtures::writer([0; 32], &backend);
        persister.store(PlatformWalletChangeSet::default()).unwrap();
        let stalled = {
            let persister = persister.clone();
            std::thread::spawn(move || {
                let flushed = persister.flush();
                returned.send(()).unwrap();
                flushed
            })
        };
        has_entered
            .recv_timeout(Duration::from_secs(10))
            .expect("the first flush took the first state");
        (backend, persister, stalled)
    }
}

impl PlatformWalletPersistence for WritesTheOlderStateLast {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let state = self.stores.fetch_add(1, Ordering::SeqCst) + 1;
        *self.buffer.lock().unwrap() = Some(state);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let taken = self.buffer.lock().unwrap().take();
        match self.flushes.fetch_add(1, Ordering::SeqCst) {
            0 => {
                self.entered.lock().unwrap().send(()).unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                self.write(taken);
            }
            1 => {
                self.write(taken);
                self.let_go.lock().unwrap().send(()).unwrap();
                self.first_returned
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            _ => self.write(taken),
        }
        Ok(())
    }

    noop_persistence!(load);
}

#[test]
fn should_not_answer_for_a_store_when_a_flush_returned_while_it_was_made_durable() {
    let (backend, persister, stalled) =
        WritesTheOlderStateLast::with_the_first_state_in_a_stalled_flush();

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert!(stalled.join().unwrap().is_ok());
    assert_eq!(backend.on_disk(), Some(1));
    assert_matches!(stored, Err(NotDurable::OtherFlushUnsettled));

    let again = persister.store_durably(PlatformWalletChangeSet::default());
    again.as_ref().unwrap();
    assert_eq!(backend.on_disk(), Some(3));
}

#[cfg(feature = "shielded")]
#[test]
fn should_not_answer_for_the_wallets_records_when_a_flush_returned_during_the_call() {
    let (backend, persister, stalled) =
        WritesTheOlderStateLast::with_the_first_state_in_a_stalled_flush();
    persister.store(PlatformWalletChangeSet::default()).unwrap();

    let flushed = persister.flush_durably();

    assert!(stalled.join().unwrap().is_ok());
    assert_eq!(backend.on_disk(), Some(1));
    assert_matches!(flushed, Err(NotDurable::OtherFlushUnsettled));
}

/// Buffers what is stored and writes it at a flush. While `host_commit_fails` is set, each store is
/// followed by a commit the host makes on the backend, which fails for good: the buffer is dropped,
/// and the drop counted. No flush the wallet makes fails.
struct DrainedByItsHost {
    buffered: AtomicU64,
    written: AtomicU64,
    dropped: AtomicU64,
    host_commit_fails: AtomicBool,
}

impl DrainedByItsHost {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            buffered: AtomicU64::new(0),
            written: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            host_commit_fails: AtomicBool::new(true),
        })
    }

    fn host_commit_drops_the_buffer(&self) {
        self.buffered.store(0, Ordering::SeqCst);
        self.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

impl PlatformWalletPersistence for DrainedByItsHost {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.buffered.fetch_add(1, Ordering::SeqCst);
        if self.host_commit_fails.load(Ordering::SeqCst) {
            self.host_commit_drops_the_buffer();
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let taken = self.buffered.swap(0, Ordering::SeqCst);
        self.written.fetch_add(taken, Ordering::SeqCst);
        Ok(())
    }

    fn buffered_writes_dropped(&self, _wallet_id: WalletId) -> Option<u64> {
        Some(self.dropped.load(Ordering::SeqCst))
    }

    noop_persistence!(load);
}

#[test]
fn should_not_answer_for_a_store_the_backend_dropped_in_a_drain_of_its_own() {
    let backend = DrainedByItsHost::new();
    let persister = fixtures::writer([0; 32], &backend);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert_matches!(stored, Err(NotDurable::Lost));
    assert_eq!(backend.written.load(Ordering::SeqCst), 0);
    #[cfg(feature = "shielded")]
    assert_matches!(persister.flush_durably(), Err(NotDurable::Lost));

    backend.host_commit_fails.store(false, Ordering::SeqCst);
    let again = persister.store_durably(PlatformWalletChangeSet::default());
    again.as_ref().unwrap();
    assert_eq!(backend.written.load(Ordering::SeqCst), 1);
}

#[test]
fn should_forget_a_stored_marker_once_the_backend_reports_a_drop() {
    let backend = DrainedByItsHost::new();
    let persister = fixtures::writer([0; 32], &backend);
    let owner = identifier(7);

    persister
        .store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
        .unwrap();
    assert_eq!(persister.private_marker_stored(&owner), None);

    backend.host_commit_fails.store(false, Ordering::SeqCst);
    persister
        .store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
        .unwrap();
    assert_eq!(persister.private_marker_stored(&owner), Some(true));

    backend.host_commit_drops_the_buffer();
    assert_eq!(persister.private_marker_stored(&owner), None);
}

#[test]
fn should_not_answer_for_a_withdrawal_when_a_flush_returned_while_it_was_stored() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Written {
        Record,
        Withdrawal,
    }
    fn signal(sender: &std::sync::Mutex<mpsc::Sender<()>>) {
        sender.lock().unwrap().send(()).unwrap();
    }
    fn wait(receiver: &std::sync::Mutex<mpsc::Receiver<()>>) {
        receiver
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
    }
    /// Buffers what is stored and writes it at a flush, the first store being the record and every
    /// later one a withdrawal of it. The first flush stalls with what it took. The second store,
    /// before it returns, has another thread flush what it buffered, then lets the first flush
    /// write, and waits for each to return.
    struct WritesTheRecordLast {
        stores: AtomicU64,
        flushes: AtomicU64,
        buffer: std::sync::Mutex<Vec<Written>>,
        disk: std::sync::Mutex<Vec<Written>>,
        first_entered: std::sync::Mutex<mpsc::Sender<()>>,
        first_released: std::sync::Mutex<mpsc::Receiver<()>>,
        release_first: std::sync::Mutex<mpsc::Sender<()>>,
        first_returned: std::sync::Mutex<mpsc::Receiver<()>>,
        start_second: std::sync::Mutex<mpsc::Sender<()>>,
        second_returned: std::sync::Mutex<mpsc::Receiver<()>>,
    }
    impl WritesTheRecordLast {
        fn record_on_disk(&self) -> bool {
            self.disk.lock().unwrap().last() == Some(&Written::Record)
        }
    }
    impl PlatformWalletPersistence for WritesTheRecordLast {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            let nth = self.stores.fetch_add(1, Ordering::SeqCst);
            let stored = if nth == 0 {
                Written::Record
            } else {
                Written::Withdrawal
            };
            self.buffer.lock().unwrap().push(stored);
            if nth == 1 {
                signal(&self.start_second);
                wait(&self.second_returned);
                signal(&self.release_first);
                wait(&self.first_returned);
            }
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            let taken = std::mem::take(&mut *self.buffer.lock().unwrap());
            if self.flushes.fetch_add(1, Ordering::SeqCst) == 0 {
                signal(&self.first_entered);
                wait(&self.first_released);
            }
            self.disk.lock().unwrap().extend(taken);
            Ok(())
        }
        noop_persistence!(load);
    }

    let (first_entered, has_entered) = mpsc::channel();
    let (release_first, first_released) = mpsc::channel();
    let (first_done, first_returned) = mpsc::channel();
    let (start_second, second_started) = mpsc::channel();
    let (second_done, second_returned) = mpsc::channel();
    let backend = Arc::new(WritesTheRecordLast {
        stores: AtomicU64::new(0),
        flushes: AtomicU64::new(0),
        buffer: std::sync::Mutex::new(Vec::new()),
        disk: std::sync::Mutex::new(Vec::new()),
        first_entered: std::sync::Mutex::new(first_entered),
        first_released: std::sync::Mutex::new(first_released),
        release_first: std::sync::Mutex::new(release_first),
        first_returned: std::sync::Mutex::new(first_returned),
        start_second: std::sync::Mutex::new(start_second),
        second_returned: std::sync::Mutex::new(second_returned),
    });
    let persister = fixtures::writer([0; 32], &backend);
    persister.store(PlatformWalletChangeSet::default()).unwrap();
    let first = {
        let persister = persister.clone();
        std::thread::spawn(move || {
            let flushed = persister.flush();
            first_done.send(()).unwrap();
            flushed
        })
    };
    has_entered.recv_timeout(Duration::from_secs(10)).unwrap();
    let second = {
        let persister = persister.clone();
        std::thread::spawn(move || {
            second_started
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            let flushed = persister.flush();
            second_done.send(()).unwrap();
            flushed
        })
    };

    let withdrawn = persister.withdraw_durably(PlatformWalletChangeSet::default());

    assert!(first.join().unwrap().is_ok());
    assert!(second.join().unwrap().is_ok());
    assert_eq!(
        *backend.disk.lock().unwrap(),
        [Written::Withdrawal, Written::Record]
    );
    assert!(backend.record_on_disk());
    assert_matches!(withdrawn, Err(NotDurable::OtherFlushUnsettled));
    assert_eq!(backend.flushes.load(Ordering::SeqCst), 2);

    let again = persister.withdraw_durably(PlatformWalletChangeSet::default());
    again.as_ref().unwrap();
    assert!(!backend.record_on_disk());
}

#[cfg(feature = "shielded")]
#[test]
fn should_flush_read_back_notices_without_holding_their_lock() {
    struct Reentrant {
        persister: OnceLock<WalletPersister>,
        flush_fails: AtomicBool,
        reentered: AtomicBool,
    }
    impl PlatformWalletPersistence for Reentrant {
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if !self.reentered.swap(true, Ordering::SeqCst) {
                if let Some(persister) = self.persister.get() {
                    persister.note_read_back_once_durable([[2; 32]]);
                }
            }
            if self.flush_fails.load(Ordering::SeqCst) {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "the disk is busy",
                ));
            }
            Ok(())
        }
    }

    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let backend = Arc::new(Reentrant {
            persister: OnceLock::new(),
            flush_fails: AtomicBool::new(true),
            reentered: AtomicBool::new(false),
        });
        let persister = fixtures::writer([0; 32], &backend);
        let _ = backend.persister.set(persister.clone());
        persister.note_read_back_once_durable([[1; 32]]);
        let noted_on_failure = persister.has_read_back_private_entries();
        backend.flush_fails.store(false, Ordering::SeqCst);
        persister.note_read_back_once_durable([]);
        let _ = done.send((noted_on_failure, persister.take_read_back_private_entries()));
    });
    let (noted_on_failure, noted) = finished.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(!noted_on_failure);
    assert_eq!(noted, BTreeSet::from([[1; 32], [2; 32]]));
}

#[cfg(feature = "shielded")]
#[test]
fn should_note_no_read_back_when_a_flush_fails_for_good_during_its_own() {
    struct Overtaken {
        persister: OnceLock<WalletPersister>,
        flushes: AtomicU64,
    }
    impl PlatformWalletPersistence for Overtaken {
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            match self.flushes.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    let overtaking = self.persister.get().unwrap().flush();
                    assert!(overtaking.is_err_and(|error| !error.is_transient()));
                    Ok(())
                }
                1 => Err(PersistenceError::backend("the database is corrupt")),
                _ => Ok(()),
            }
        }
    }

    let backend = Arc::new(Overtaken {
        persister: OnceLock::new(),
        flushes: AtomicU64::new(0),
    });
    let persister = fixtures::writer([0; 32], &backend);
    let _ = backend.persister.set(persister.clone());
    persister.note_read_back_once_durable([[1; 32]]);
    assert!(persister.buffered_writes_lost());
    assert!(!persister.has_read_back_private_entries());
}

#[cfg(feature = "shielded")]
#[test]
fn should_note_no_read_back_while_another_flush_has_not_returned() {
    struct Stalled {
        flushes: AtomicU64,
        entered: std::sync::Mutex<mpsc::Sender<()>>,
        release: std::sync::Mutex<mpsc::Receiver<()>>,
    }
    impl PlatformWalletPersistence for Stalled {
        noop_persistence!(store, load);
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.flushes.fetch_add(1, Ordering::SeqCst) != 0 {
                return Ok(());
            }
            self.entered.lock().unwrap().send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            Err(PersistenceError::backend("the database is corrupt"))
        }
    }

    let (entered, has_entered) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let backend = Arc::new(Stalled {
        flushes: AtomicU64::new(0),
        entered: std::sync::Mutex::new(entered),
        release: std::sync::Mutex::new(released),
    });
    let persister = WalletPersister::new([0; 32], backend as _);
    let failing = {
        let persister = persister.clone();
        std::thread::spawn(move || persister.flush())
    };
    has_entered.recv_timeout(Duration::from_secs(10)).unwrap();

    persister.note_read_back_once_durable([[1; 32]]);
    let noted_meanwhile = persister.has_read_back_private_entries();
    let kept = persister.read_back_awaiting_flush(&[1; 32]);
    release.send(()).unwrap();
    let failed = failing.join().unwrap();

    assert!(failed.is_err_and(|error| !error.is_transient()));
    assert!(!noted_meanwhile);
    assert!(kept);
    persister.note_read_back_once_durable([]);
    assert!(persister.buffered_writes_lost());
    assert!(!persister.has_read_back_private_entries());
    assert!(!persister.read_back_awaiting_flush(&[1; 32]));
}

#[test]
fn should_store_nothing_once_its_registration_is_retired() {
    for backend in [
        RecordingPersister::new(),
        RecordingPersister::new().committing_inline(),
        RecordingPersister::new().offering_store_and_commit(),
    ] {
        let backend = Arc::new(backend);
        let registration = Arc::new(WalletGeneration::new());
        let persister = WalletPersister::for_registration(
            [7; 32],
            Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>,
            Arc::clone(&registration),
        );
        persister
            .store(PlatformWalletChangeSet::default())
            .expect("a live registration stores");
        persister
            .store_durably(PlatformWalletChangeSet::default())
            .expect("a live registration stores durably");
        let stored_while_registered = backend.stored().len();
        assert_ne!(stored_while_registered, 0);

        registration.retire();

        assert!(persister
            .store(PlatformWalletChangeSet::default())
            .is_err_and(|error| !error.is_transient()));
        std::assert_matches!(
            persister.store_durably(PlatformWalletChangeSet::default()),
            Err(NotDurable::Store(error)) if !error.is_transient()
        );
        std::assert_matches!(
            persister.withdraw_durably(PlatformWalletChangeSet::default()),
            Err(NotDurable::Store(error)) if !error.is_transient()
        );
        assert_eq!(backend.stored().len(), stored_while_registered);
    }
}

#[test]
fn should_never_refuse_a_handle_made_without_a_registration() {
    let backend = Arc::new(RecordingPersister::new());
    let persister = WalletPersister::new(
        [7; 32],
        Arc::clone(&backend) as Arc<dyn PlatformWalletPersistence>,
    );

    persister
        .store(PlatformWalletChangeSet::default())
        .expect("a handle a host makes stores");

    assert_eq!(backend.stored().len(), 1);
}
