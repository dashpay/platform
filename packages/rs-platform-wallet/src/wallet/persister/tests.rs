use super::*;
use crate::changeset::{ContactChangeSet, PersistenceErrorKind, SentContactRequestKey};
use crate::wallet::identity::types::dashpay::{ContactRequest, EstablishedContact};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

/// `persists_durably` is a fail-closed security capability: an
/// implementation that does NOT explicitly attest durability must read as
/// non-durable, so a backend author who forgets the override gets a loud
/// "requires durable persistence" refusal from the invitation flow
/// instead of being silently trusted with a re-exportable bearer key.
#[test]
fn durability_attestation_defaults_to_fail_closed() {
    struct BareMinimum;
    impl PlatformWalletPersistence for BareMinimum {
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

/// A store is not answered for on the strength of a flush that succeeded
/// after another took what the store buffered and failed for good,
/// whether that one ran between the store and its flush or during the
/// flush: the record never reached disk. A later store is answered for,
/// as the flush that failed dropped nothing of it.
#[test]
fn should_not_answer_for_a_store_another_flush_dropped() {
    /// Buffers what is stored, and is overtaken once: a flush through the
    /// same persister, as one from another thread, takes the buffer and
    /// fails for good, right after the first store buffers
    /// (`in_store`) or as the first flush begins.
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
            let overtaking = self.persister.get().expect("set").flush();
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
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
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
        let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        let _ = backend.persister.set(persister.clone());

        let stored = persister.store_durably(PlatformWalletChangeSet::default());
        assert!(
            matches!(stored, Err(NotDurable::Lost)),
            "overtaken in its store: {in_store}, {stored:?}"
        );
        assert_eq!(backend.durable.load(Ordering::SeqCst), 0, "never on disk");

        let later = persister.store_durably(PlatformWalletChangeSet::default());
        assert!(
            later.is_ok(),
            "overtaken in its store: {in_store}, {later:?}"
        );
        assert_eq!(backend.durable.load(Ordering::SeqCst), 1, "on disk");
    }
}

/// Buffers what is stored and writes it at a flush. Every plain store is
/// followed by a commit the host makes on the backend itself, which the
/// wallet's ledger does not see and which fails for good: the buffer is
/// dropped. A store committed in one step leaves that commit nothing to
/// come between: it runs once the step is over, and finds the buffer
/// empty.
#[derive(Default)]
struct HostCommitsBesideTheStep {
    buffered: AtomicU64,
    written: AtomicU64,
    host_commits: AtomicU64,
}

impl HostCommitsBesideTheStep {
    /// A commit the host makes on the backend, failing for good.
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
        // Staged and committed, with nothing in between.
        self.buffered.fetch_add(1, Ordering::SeqCst);
        self.written
            .fetch_add(self.buffered.swap(0, Ordering::SeqCst), Ordering::SeqCst);
        // The host's commit, held out until the step is over.
        self.host_commit_drops_the_buffer();
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// A store made durable is committed in one step where the backend
/// offers it, so a commit the host makes on the backend itself cannot
/// take the record between its store and its flush: stored and flushed
/// in two calls, the record is dropped in between by a drain the ledger
/// never sees and this backend does not count, the flush succeeds over
/// an empty buffer, and the store is answered for with nothing on disk.
#[test]
fn should_commit_a_store_in_one_step_so_a_commit_by_the_host_cannot_drop_it() {
    let backend = Arc::new(HostCommitsBesideTheStep::default());
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert_eq!(
        backend.host_commits.load(Ordering::SeqCst),
        1,
        "the host did commit"
    );
    assert!(stored.is_ok(), "{stored:?}");
    assert_eq!(
        backend.written.load(Ordering::SeqCst),
        1,
        "what was answered for is on disk"
    );
}

/// Keeps the last state stored and writes it at a flush, each store
/// being a newer state of one record. Its flushes do not wait for one
/// another: the first stalls with what it took, and writes it after the
/// second has written. A store committed in one step does wait, as one
/// step with every other drain: the flush in progress writes what it
/// took and returns before the step stages anything.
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
            *self.disk.lock().expect("disk") = Some(state);
        }
    }

    fn on_disk(&self) -> Option<u64> {
        *self.disk.lock().expect("disk")
    }

    /// Let the stalled flush write what it took, and wait for it to
    /// return.
    fn wait_for_the_stalled_flush(&self) {
        self.let_go
            .lock()
            .expect("let go")
            .send(())
            .expect("the first flush waits");
        self.first_returned
            .lock()
            .expect("first returned")
            .recv_timeout(Duration::from_secs(10))
            .expect("the first flush returns");
    }

    /// A persister over this backend whose first flush, made on the
    /// thread returned, has taken the first state stored and stalled.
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
        let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        persister
            .store(PlatformWalletChangeSet::default())
            .expect("the first state is buffered");
        let stalled = {
            let persister = persister.clone();
            std::thread::spawn(move || {
                let flushed = persister.flush();
                returned.send(()).expect("the store made durable waits");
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
        *self.buffer.lock().expect("buffer") = Some(state);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let taken = self.buffer.lock().expect("buffer").take();
        match self.flushes.fetch_add(1, Ordering::SeqCst) {
            0 => {
                self.entered
                    .lock()
                    .expect("entered")
                    .send(())
                    .expect("the test waits");
                self.release
                    .lock()
                    .expect("release")
                    .recv_timeout(Duration::from_secs(10))
                    .expect("released");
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
        // One step with every other drain: the one in progress is over,
        // what it took written, before anything is staged.
        self.wait_for_the_stalled_flush();
        let state = self.stores.fetch_add(1, Ordering::SeqCst) + 1;
        let buffered = self.buffer.lock().expect("buffer").take();
        self.write(buffered);
        self.write(Some(state));
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// A store made durable is committed in one step where the backend
/// offers it, so a flush that took an older state of the record before
/// the store cannot write it over the newer: stored and flushed in two
/// calls, the older state lands last behind a flush that succeeded and
/// returned, and all the wallet can do is refuse to answer, for the
/// record to be stored again. In one step that flush is over before
/// anything is staged, and the store is answered for with the newer
/// state on disk.
#[test]
fn should_commit_a_store_in_one_step_so_a_flush_in_progress_cannot_write_an_older_state_last() {
    let (backend, persister, stalled) =
        StalledFlushHoldsAnOlderState::with_the_first_state_in_a_stalled_flush();

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert!(stalled.join().expect("the first flush returns").is_ok());
    assert!(stored.is_ok(), "{stored:?}");
    assert_eq!(
        backend.on_disk(),
        Some(2),
        "the state answered for is the one on disk"
    );
}

/// A withdrawal made durable is committed in one step too where the
/// backend offers it. Stored and flushed in two calls it is refused
/// while a flush that took the record is in progress, as that flush may
/// write the record after it. The step is one step with every other
/// drain: that flush is over, what it took written, before the
/// withdrawal is staged, so the withdrawal is what is written last and
/// is answered for.
#[test]
fn should_commit_a_withdrawal_in_one_step_so_a_flush_in_progress_cannot_write_the_record_after_it()
{
    let (backend, persister, stalled) =
        StalledFlushHoldsAnOlderState::with_the_first_state_in_a_stalled_flush();

    let withdrawn = persister.withdraw_durably(PlatformWalletChangeSet::default());

    assert!(stalled.join().expect("the first flush returns").is_ok());
    assert!(withdrawn.is_ok(), "{withdrawn:?}");
    assert_eq!(
        backend.on_disk(),
        Some(2),
        "the withdrawal is what was written last"
    );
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
        *backend.answer.lock().expect("answer") = Some(answer);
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
        self.answer
            .lock()
            .expect("answer")
            .take()
            .map_or(Ok(()), Err)
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

fn busy() -> PersistenceError {
    PersistenceError::backend_with_kind(PersistenceErrorKind::Transient, "the disk is busy")
}

/// The answer of a store committed in one step is the answer, and the
/// two ways it fails stay apart for the callers that report them
/// differently. A changeset refused before it was staged is the store's
/// failure: nothing of it is buffered or written, so a transient one
/// stays transient and may be issued again, though the backend does not
/// attest that for its plain `store`. A commit that failed is the
/// flush's failure, with the backend's own kind: buffered still when
/// transient, dropped otherwise. The backend is neither stored to nor
/// flushed beside the step.
#[test]
fn should_report_a_refused_changeset_as_a_failed_store_and_a_failed_commit_as_a_failed_flush() {
    let refused = InOneStep::answering(StoreAndCommitError::NotStaged(busy()));
    let persister = WalletPersister::new([0; 32], Arc::clone(&refused) as _);
    let not_durable = persister
        .store_durably(PlatformWalletChangeSet::default())
        .expect_err("refused");
    assert!(
        matches!(&not_durable, NotDurable::Store(error) if error.is_transient()),
        "{not_durable:?}"
    );
    assert!(
        !refused.store_transient_is_reissuable(),
        "the backend says nothing of its plain store"
    );
    let reported = persister.classify_not_durable(not_durable);
    assert!(
        matches!(&reported, PlatformWalletError::PersisterStore(error) if error.is_transient()),
        "nothing was staged, so it may be issued again: {reported:?}"
    );

    for (failure, kind) in [
        (busy(), PersistenceErrorKind::Transient),
        (
            PersistenceError::backend("the database is corrupt"),
            PersistenceErrorKind::Fatal,
        ),
    ] {
        let failed = InOneStep::answering(StoreAndCommitError::NotCommitted(failure));
        let persister = WalletPersister::new([0; 32], Arc::clone(&failed) as _);
        let not_durable = persister
            .store_durably(PlatformWalletChangeSet::default())
            .expect_err("not committed");
        assert!(
            matches!(&not_durable, NotDurable::Flush(error) if error.kind() == Some(kind)),
            "{not_durable:?}"
        );
        let reported = persister.classify_not_durable(not_durable);
        assert!(
            matches!(&reported, PlatformWalletError::PersisterFlush(error) if error.kind() == Some(kind)),
            "{reported:?}"
        );
        assert_eq!(failed.stored_plainly.load(Ordering::SeqCst), 0);
        assert_eq!(failed.flushed.load(Ordering::SeqCst), 0);
    }
}

/// A withdrawal committed in one step is answered for as any store made
/// durable that way is: with the backend's answer, and with the backend
/// neither stored to nor flushed beside the step.
#[test]
fn should_take_the_backends_answer_for_a_withdrawal_committed_in_one_step() {
    let backend = InOneStep::answering(StoreAndCommitError::NotCommitted(busy()));
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);

    let not_committed = persister.withdraw_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(&not_committed, Err(NotDurable::Flush(error)) if error.is_transient()),
        "{not_committed:?}"
    );
    let committed = persister.withdraw_durably(PlatformWalletChangeSet::default());
    assert!(committed.is_ok(), "{committed:?}");

    assert_eq!(backend.stored_plainly.load(Ordering::SeqCst), 0);
    assert_eq!(backend.flushed.load(Ordering::SeqCst), 0);
}

/// A plain store that fails transiently on a backend without the step is
/// still narrowed to a failure for good, unless the backend attests that
/// it kept nothing of the changeset: only the step's own answer says
/// that by itself.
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
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let persister = WalletPersister::new([0; 32], Arc::new(RefusesItsStore) as _);
    let not_durable = persister
        .store_durably(PlatformWalletChangeSet::default())
        .expect_err("refused");
    assert!(
        matches!(&not_durable, NotDurable::Store(error) if error.is_transient()),
        "{not_durable:?}"
    );
    let reported = persister.classify_not_durable(not_durable);
    assert!(
        matches!(&reported, PlatformWalletError::PersisterStore(error) if !error.is_transient()),
        "{reported:?}"
    );
}

/// A commit made in one step that fails for good dropped the wallet's
/// whole buffer, what other handles of the wallet id stored plainly
/// included. They learn of it as they learn of a flush that failed for
/// good: the step is counted in the wallet id's ledger, so a marker
/// noted as stored is forgotten, and nothing is answered for as durable
/// on the strength of what was tracked before.
#[test]
fn should_tell_the_wallet_ids_other_handles_of_a_commit_in_one_step_that_dropped_the_buffer() {
    let backend = InOneStep::answering(StoreAndCommitError::NotCommitted(
        PersistenceError::backend("the database is corrupt"),
    ));
    let wallet_id: WalletId = [4; 32];
    let persister = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let other = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let owner = Identifier::from([9; 32]);
    other.note_private_marker_stored(owner, Some(true));

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert!(
        matches!(&stored, Err(NotDurable::Flush(error)) if !error.is_transient()),
        "{stored:?}"
    );
    assert_eq!(
        other.private_marker_stored(&owner),
        None,
        "its record may have been in the buffer the commit dropped"
    );
    #[cfg(feature = "shielded")]
    assert!(
        matches!(other.flush_durably(), Err(NotDurable::Lost)),
        "what the other handle stored before may not be on disk"
    );
}

/// A backend whose store is the commit and that commits a store in one
/// step, as SQLite does when it commits every store. Each commit it
/// attempts, in a store, a step or a flush, fails with the next of
/// `failures` while any is left: a transient one keeps what is buffered
/// for a later commit, as the step's contract has it, and any other
/// drops it. `during_the_step` runs inside the next step, once its
/// changeset is staged. It counts what it drops, and reports the count
/// only while `reports_its_drops` is set.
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
        backend.failures.lock().expect("failures").extend(failures);
        backend
    }

    fn commit(&self) -> Result<(), PersistenceError> {
        let Some(failure) = self.failures.lock().expect("failures").pop_front() else {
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

    /// How many records are in the buffer, and how many on disk.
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
        let during_the_step = self.during_the_step.lock().expect("during the step").take();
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
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// On a backend whose store is the commit, a store committed in one step
/// that fails transiently is still buffered, and its caller is told so.
/// Asked whether what was stored is durable, the wallet flushes such a
/// backend as it does one that buffers every store: answering at once,
/// on the strength of its `store` being the commit, would call durable a
/// record that is in the buffer only.
#[cfg(feature = "shielded")]
#[test]
fn should_flush_an_inline_backend_that_commits_in_one_step_before_calling_its_records_durable() {
    let backend = InlineInOneStep::failing_with([busy(), busy()]);
    let wallet_id: WalletId = [7; 32];
    let persister = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let other = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(&stored, Err(NotDurable::Flush(error)) if error.is_transient()),
        "{stored:?}"
    );
    assert_eq!(backend.buffered_and_written(), (1, 0), "left in the buffer");

    let while_the_disk_is_busy = other.flush_durably();
    assert!(
        matches!(
            &while_the_disk_is_busy,
            Err(NotDurable::Flush(error)) if error.is_transient()
        ),
        "the record is in the buffer only: {while_the_disk_is_busy:?}"
    );
    assert_eq!(backend.buffered_and_written(), (1, 0), "still buffered");

    let once_it_is_not = other.flush_durably();
    assert!(once_it_is_not.is_ok(), "{once_it_is_not:?}");
    assert_eq!(backend.buffered_and_written(), (0, 1), "on disk");
}

/// What such a commit left buffered is gone once a flush of that backend
/// fails for good, whoever made the flush. The flush is counted as a
/// loss, though the backend's store is the commit, so no handle of the
/// wallet id calls durable what was stored before it.
#[cfg(feature = "shielded")]
#[test]
fn should_report_the_loss_of_what_a_commit_in_one_step_left_buffered_on_an_inline_backend() {
    let backend = InlineInOneStep::failing_with([
        busy(),
        PersistenceError::backend("the database is corrupt"),
    ]);
    let wallet_id: WalletId = [8; 32];
    let persister = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let other = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(&stored, Err(NotDurable::Flush(error)) if error.is_transient()),
        "{stored:?}"
    );
    let flushed = persister.flush();
    assert!(
        flushed.as_ref().is_err_and(|error| !error.is_transient()),
        "{flushed:?}"
    );
    assert_eq!(backend.buffered_and_written(), (0, 0), "dropped");

    for handle in [&other, &persister] {
        let durable = handle.flush_durably();
        assert!(
            matches!(durable, Err(NotDurable::Lost)),
            "the record never reached the disk: {durable:?}"
        );
    }
}

/// What such a commit left buffered also goes with a plain `store` that
/// fails for good: on a backend whose store is the commit that store
/// commits the same buffer, and it is counted in no ledger. Only the
/// backend's own count tells of it
/// ([`PlatformWalletPersistence::buffered_writes_dropped`]), and it is
/// read for every backend that keeps a buffer, its store being the
/// commit or not. So no handle of the wallet id calls the record
/// durable, and a marker noted as stored before the drop is forgotten.
#[cfg(feature = "shielded")]
#[test]
fn should_read_the_drops_an_inline_backend_that_commits_in_one_step_reports() {
    let backend = InlineInOneStep::failing_with([
        busy(),
        PersistenceError::backend("the database is corrupt"),
    ]);
    backend.reports_its_drops.store(true, Ordering::SeqCst);
    let wallet_id: WalletId = [10; 32];
    let persister = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let other = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let owner = Identifier::from([3; 32]);
    other.note_private_marker_stored(owner, Some(true));

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(&stored, Err(NotDurable::Flush(error)) if error.is_transient()),
        "{stored:?}"
    );
    // Made on the backend itself, as every plain store is: no ledger
    // counts it.
    let plain = backend.store(wallet_id, PlatformWalletChangeSet::default());
    assert!(
        plain.as_ref().is_err_and(|error| !error.is_transient()),
        "{plain:?}"
    );
    assert_eq!(backend.buffered_and_written(), (0, 0), "dropped");

    assert_eq!(
        other.private_marker_stored(&owner),
        None,
        "its record may have been in the buffer that store dropped"
    );
    for handle in [&other, &persister] {
        let durable = handle.flush_durably();
        assert!(
            matches!(durable, Err(NotDurable::Lost)),
            "the record never reached the disk: {durable:?}"
        );
    }
}

/// While a store is being committed in one step on such a backend, its
/// outcome is not known, and nothing is answered for: the commit may yet
/// fail and drop what the wallet stored before.
#[cfg(feature = "shielded")]
#[test]
fn should_not_answer_for_an_inline_backend_while_a_commit_in_one_step_is_in_progress() {
    let backend = Arc::new(InlineInOneStep::default());
    let wallet_id: WalletId = [9; 32];
    let persister = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let other = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let (asked, answered) = mpsc::channel();
    *backend.during_the_step.lock().expect("during the step") = Some(Box::new(move || {
        asked
            .send(other.flush_durably())
            .expect("the test reads the answer");
    }));

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert!(stored.is_ok(), "{stored:?}");
    let during_the_step = answered.try_recv().expect("asked during the step");
    assert!(
        matches!(during_the_step, Err(NotDurable::OtherFlushUnsettled)),
        "{during_the_step:?}"
    );
}

/// A store committed in one step is handed to the backend as a plain
/// store is: on a backend that cannot keep an established contact's
/// outbound-account marker durably, without it.
#[test]
fn should_commit_a_contact_in_one_step_without_a_marker_the_backend_cannot_keep() {
    let backend = Arc::new(InOneStep::default());
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
    let (owner, contact) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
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
    persister
        .store_durably(contacts.into())
        .expect("committed in one step");

    assert!(
        !backend.marker_kept.load(Ordering::SeqCst),
        "the marker did not reach the backend"
    );
}

/// A marker noted as stored is forgotten once a flush of the wallet id's
/// records fails for good, whoever made it: the store it was noted for
/// may still have been in the buffer that flush dropped, so the next
/// comparison stores the marker again. A flush that fails keeping what it
/// took forgets nothing, and a marker noted after the loss is kept.
#[test]
fn should_forget_stored_markers_once_any_flush_of_the_wallet_id_fails_for_good() {
    /// A buffering backend whose flush fails, for good or not.
    struct Failing {
        for_good: AtomicBool,
    }
    impl PlatformWalletPersistence for Failing {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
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
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let backend = Arc::new(Failing {
        for_good: AtomicBool::new(false),
    });
    let wallet_id: WalletId = [3; 32];
    let persister = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    // A handle of a wallet removed, or created since, under the id.
    let other = WalletPersister::new(wallet_id, Arc::clone(&backend) as _);
    let owner = Identifier::from([9; 32]);

    persister.note_private_marker_stored(owner, Some(true));
    assert!(other.flush().is_err_and(|error| error.is_transient()));
    assert_eq!(
        persister.private_marker_stored(&owner),
        Some(true),
        "a flush that kept what it took dropped no store"
    );

    backend.for_good.store(true, Ordering::SeqCst);
    assert!(other.flush().is_err_and(|error| !error.is_transient()));
    assert_eq!(
        persister.private_marker_stored(&owner),
        None,
        "not known stored once the buffer was dropped"
    );

    persister.note_private_marker_stored(owner, Some(false));
    assert_eq!(
        persister.private_marker_stored(&owner),
        Some(false),
        "noted after the loss"
    );
}

/// A marker is not noted as stored when a flush of the wallet id's
/// records failed for good between its record's store and the note: the
/// record may have been in the buffer that flush dropped, so the next
/// comparison stores it again. One whose store nothing overtook is noted.
#[test]
fn should_not_note_a_marker_whose_store_another_flush_dropped() {
    /// Buffers what is stored, and once `other` is set every store is
    /// overtaken: a flush through that handle, as one from another
    /// thread, takes the buffer and fails for good before the store
    /// returns.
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
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let backend = Arc::new(Overtaken {
        other: OnceLock::new(),
        fails_for_good: AtomicBool::new(false),
    });
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
    let owner = Identifier::from([9; 32]);

    persister
        .store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
        .expect("stored");
    assert_eq!(
        persister.private_marker_stored(&owner),
        Some(true),
        "nothing overtook its store"
    );

    let _ = backend.other.set(persister.clone());
    persister
        .store_private_marker_record(owner, false, PlatformWalletChangeSet::default())
        .expect("the store itself succeeds");
    assert_eq!(
        persister.private_marker_stored(&owner),
        None,
        "its record may have been in the buffer the other flush dropped"
    );
}

/// Buffers what is stored. Its first flush finds the buffer empty:
/// another flush, made through the same persister as one from another
/// thread, took it before, and fails transiently while the first runs,
/// putting back what it took. Later flushes write what is buffered.
#[derive(Default)]
struct PutBack {
    persister: OnceLock<WalletPersister>,
    overlapped: AtomicBool,
    other_fails: AtomicBool,
    buffered: AtomicU64,
    durable: AtomicU64,
}

impl PutBack {
    /// A persister over a new one, which its first flush overlaps
    /// through.
    fn persister() -> (Arc<Self>, WalletPersister) {
        let backend = Arc::new(Self::default());
        let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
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
            // The other flush: what it took is buffered again.
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "the disk is busy",
            ));
        }
        if !self.overlapped.swap(true, Ordering::SeqCst) {
            self.other_fails.store(true, Ordering::SeqCst);
            let other = self.persister.get().expect("set").flush();
            self.other_fails.store(false, Ordering::SeqCst);
            assert!(other.is_err_and(|error| error.is_transient()));
            // The buffer was empty when this flush took it: nothing
            // written.
            return Ok(());
        }
        self.durable
            .fetch_add(self.buffered.swap(0, Ordering::SeqCst), Ordering::SeqCst);
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// A store is not answered for on the strength of a flush that succeeded
/// while another held what the store buffered, and then failed
/// transiently and put it back: the record is buffered still. The next
/// flush writes it, and a store made then is answered for.
#[test]
fn should_not_answer_for_a_store_another_flush_took_and_put_back() {
    let (backend, persister) = PutBack::persister();

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(stored, Err(NotDurable::OtherFlushUnsettled)),
        "{stored:?}"
    );
    assert_eq!(backend.durable.load(Ordering::SeqCst), 0, "buffered still");

    let later = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(later.is_ok(), "{later:?}");
    assert_eq!(backend.durable.load(Ordering::SeqCst), 2, "both on disk");
}

/// A read-back is not noted on the strength of a flush that succeeded
/// while another held the record it rests on, and then failed transiently
/// and put it back: the record is buffered still. The notice is kept,
/// and noted by the next call, whose flush writes the record.
#[cfg(feature = "shielded")]
#[test]
fn should_note_no_read_back_when_a_flush_puts_back_what_it_took_during_its_own() {
    let (backend, persister) = PutBack::persister();
    persister
        .store(PlatformWalletChangeSet::default())
        .expect("buffered");

    persister.note_read_back_once_durable([[1; 32]]);
    assert!(
        !persister.has_read_back_private_entries(),
        "its flush wrote nothing of what the other put back"
    );
    assert!(persister.read_back_awaiting_flush(&[1; 32]), "kept");
    assert!(!persister.buffered_writes_lost(), "nothing was dropped");
    assert_eq!(backend.durable.load(Ordering::SeqCst), 0, "buffered still");

    persister.note_read_back_once_durable([]);
    assert!(persister.has_read_back_private_entries(), "noted");
    assert_eq!(backend.durable.load(Ordering::SeqCst), 1, "on disk");
}

/// A backend whose store is the commit answers for what was stored
/// whatever its flush notification answers: a flush of it that fails took
/// nothing back, so the handle does not count its records as lost, and a
/// read-back is still noted.
#[cfg(feature = "shielded")]
#[test]
fn should_answer_for_an_inline_backend_whose_flush_notification_fails() {
    struct InlineFailing;
    impl PlatformWalletPersistence for InlineFailing {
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
            Err(PersistenceError::backend("the host refused the flush"))
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let persister = WalletPersister::new([0; 32], Arc::new(InlineFailing) as _);
    assert!(persister.flush().is_err(), "the notification fails");

    assert!(
        !persister.buffered_writes_lost(),
        "nothing was buffered to lose"
    );
    assert!(persister.flush_durably().is_ok());
    persister.note_read_back_once_durable([[1; 32]]);
    assert!(
        persister.has_read_back_private_entries(),
        "the read-back is noted"
    );
}

/// A store is not answered for while another flush of the wallet's
/// records is still inside the backend: that one may have taken what the
/// store buffered, and its failure is recorded only once it returns.
#[test]
fn should_not_answer_for_a_store_while_another_flush_has_not_returned() {
    struct Stalled {
        flushes: AtomicU64,
        entered: std::sync::Mutex<mpsc::Sender<()>>,
        release: std::sync::Mutex<mpsc::Receiver<()>>,
    }
    impl PlatformWalletPersistence for Stalled {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.flushes.fetch_add(1, Ordering::SeqCst) != 0 {
                return Ok(());
            }
            // The first flush has not returned yet.
            self.entered
                .lock()
                .expect("entered")
                .send(())
                .expect("the test waits");
            self.release
                .lock()
                .expect("release")
                .recv_timeout(Duration::from_secs(10))
                .expect("released");
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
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
    has_entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the first flush is inside the backend");

    let meanwhile = persister.store_durably(PlatformWalletChangeSet::default());
    release.send(()).expect("the first flush waits");
    assert!(stalled.join().expect("the first flush returns").is_ok());

    assert!(
        matches!(meanwhile, Err(NotDurable::OtherFlushUnsettled)),
        "{meanwhile:?}"
    );
    let after = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(after.is_ok(), "{after:?}");
}

/// A store whose own flush fails is not answered for with that failure
/// while another flush of the wallet's records is inside the backend:
/// that one may hold what the store buffered, and may drop it later, so
/// a flush that failed over nothing says nothing of the record. The
/// answer is the one a caller stores its record again on. With no other
/// flush across the call, the failure is the answer, as it was.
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
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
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
            // The first flush has not returned yet.
            self.entered
                .lock()
                .expect("entered")
                .send(())
                .expect("the test waits");
            self.release
                .lock()
                .expect("release")
                .recv_timeout(Duration::from_secs(10))
                .expect("released");
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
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
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
    let stalled = {
        let persister = persister.clone();
        std::thread::spawn(move || persister.flush())
    };
    has_entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the first flush is inside the backend");

    let kept = persister.store_durably(PlatformWalletChangeSet::default());
    backend.fails_for_good.store(true, Ordering::SeqCst);
    let dropped = persister.store_durably(PlatformWalletChangeSet::default());
    release.send(()).expect("the first flush waits");
    assert!(stalled.join().expect("the first flush returns").is_ok());

    assert!(
        matches!(kept, Err(NotDurable::OtherFlushUnsettled)),
        "its flush failed transiently: {kept:?}"
    );
    assert!(
        matches!(dropped, Err(NotDurable::Lost)),
        "its flush failed for good: {dropped:?}"
    );

    let alone = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(&alone, Err(NotDurable::Flush(error)) if !error.is_transient()),
        "{alone:?}"
    );
    backend.fails_for_good.store(false, Ordering::SeqCst);
    let alone = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(&alone, Err(NotDurable::Flush(error)) if error.is_transient()),
        "{alone:?}"
    );
}

/// A store whose own flush fails is not answered for with that failure
/// when another flush of the wallet's records returned while it ran:
/// that one may have taken what the store buffered, so its outcome is
/// the record's. One that failed for good, or a flush of the call's own
/// that did, is a loss; one that succeeded leaves it unsettled.
#[test]
fn should_not_answer_with_its_own_flush_failure_when_another_flush_returned_during_it() {
    /// Every flush fails, for good or not as set, after another, made
    /// through the same persister as one from another thread, returned
    /// inside it: that one succeeds, or fails for good, as set.
    #[derive(Default)]
    struct CrossedThenFailing {
        persister: OnceLock<WalletPersister>,
        crossing: AtomicBool,
        other_fails_for_good: AtomicBool,
        fails_for_good: AtomicBool,
    }
    impl PlatformWalletPersistence for CrossedThenFailing {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.crossing.load(Ordering::SeqCst) {
                // The other flush.
                return if self.other_fails_for_good.load(Ordering::SeqCst) {
                    Err(PersistenceError::backend("the database is corrupt"))
                } else {
                    Ok(())
                };
            }
            self.crossing.store(true, Ordering::SeqCst);
            let _ = self.persister.get().expect("set").flush();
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
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let backend = Arc::new(CrossedThenFailing::default());
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
    let _ = backend.persister.set(persister.clone());

    let other_succeeded = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(other_succeeded, Err(NotDurable::OtherFlushUnsettled)),
        "{other_succeeded:?}"
    );

    backend.other_fails_for_good.store(true, Ordering::SeqCst);
    let other_dropped = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(other_dropped, Err(NotDurable::Lost)),
        "{other_dropped:?}"
    );

    backend.other_fails_for_good.store(false, Ordering::SeqCst);
    backend.fails_for_good.store(true, Ordering::SeqCst);
    let own_dropped = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(own_dropped, Err(NotDurable::Lost)),
        "{own_dropped:?}"
    );
}

/// A withdrawal is not answered for while another flush of the wallet's
/// records is inside the backend when it is stored: that flush may have
/// taken the record being withdrawn, and may write it after the
/// withdrawal. Nothing is flushed for it. A plain store made durable in
/// the same place is flushed, and not answered for either: the other
/// flush returned, without failing, after this one wrote.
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
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.flushes.fetch_add(1, Ordering::SeqCst) != 0 {
                self.let_go
                    .lock()
                    .expect("let go")
                    .send(())
                    .expect("the first flush waits");
                self.first_returned
                    .lock()
                    .expect("first returned")
                    .recv_timeout(Duration::from_secs(10))
                    .expect("the first flush returns");
                return Ok(());
            }
            self.entered
                .lock()
                .expect("entered")
                .send(())
                .expect("the test waits");
            self.release
                .lock()
                .expect("release")
                .recv_timeout(Duration::from_secs(10))
                .expect("released");
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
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
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
    let stalled = {
        let persister = persister.clone();
        std::thread::spawn(move || {
            let flushed = persister.flush();
            returned.send(()).expect("the second flush waits");
            flushed
        })
    };
    has_entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the first flush is inside the backend");

    let withdrawn = persister.withdraw_durably(PlatformWalletChangeSet::default());
    assert!(
        matches!(withdrawn, Err(NotDurable::OtherFlushUnsettled)),
        "{withdrawn:?}"
    );
    assert_eq!(
        backend.flushes.load(Ordering::SeqCst),
        1,
        "nothing was flushed for the withdrawal"
    );

    let stored = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(stalled.join().expect("the first flush returns").is_ok());
    assert!(
        matches!(stored, Err(NotDurable::OtherFlushUnsettled)),
        "{stored:?}"
    );
    assert_eq!(
        backend.flushes.load(Ordering::SeqCst),
        2,
        "the store was flushed"
    );
}

/// Keeps the last state stored and writes it at a flush, each store being
/// a newer state of one record. The first flush stalls with what it
/// took. The second writes, then lets the first write, and returns only
/// after the first has.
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
            *self.disk.lock().expect("disk") = Some(state);
        }
    }

    fn on_disk(&self) -> Option<u64> {
        *self.disk.lock().expect("disk")
    }

    /// A persister over this backend whose first flush, made on the
    /// thread returned, has taken the first state stored and stalled.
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
        let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        persister
            .store(PlatformWalletChangeSet::default())
            .expect("the first state is buffered");
        let stalled = {
            let persister = persister.clone();
            std::thread::spawn(move || {
                let flushed = persister.flush();
                returned.send(()).expect("the second flush waits");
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
        *self.buffer.lock().expect("buffer") = Some(state);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let taken = self.buffer.lock().expect("buffer").take();
        match self.flushes.fetch_add(1, Ordering::SeqCst) {
            0 => {
                self.entered
                    .lock()
                    .expect("entered")
                    .send(())
                    .expect("the test waits");
                self.release
                    .lock()
                    .expect("release")
                    .recv_timeout(Duration::from_secs(10))
                    .expect("released");
                self.write(taken);
            }
            1 => {
                self.write(taken);
                self.let_go
                    .lock()
                    .expect("let go")
                    .send(())
                    .expect("the first flush waits");
                self.first_returned
                    .lock()
                    .expect("first returned")
                    .recv_timeout(Duration::from_secs(10))
                    .expect("the first flush returns");
            }
            _ => self.write(taken),
        }
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// A store is not answered for when another flush of the wallet's
/// records returned while it was made durable, though none is in
/// progress afterwards and none failed. Here a flush that took an older
/// state of the record before the store writes it after this call's
/// flush wrote the newer, and returns first: a restart would find the
/// older state. A store made durable afterwards, with no flush about, is
/// answered for, and its state is the one on disk.
#[test]
fn should_not_answer_for_a_store_when_a_flush_returned_while_it_was_made_durable() {
    let (backend, persister, stalled) =
        WritesTheOlderStateLast::with_the_first_state_in_a_stalled_flush();

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert!(stalled.join().expect("the first flush returns").is_ok());
    assert_eq!(
        backend.on_disk(),
        Some(1),
        "the older state was written last"
    );
    assert!(
        matches!(stored, Err(NotDurable::OtherFlushUnsettled)),
        "{stored:?}"
    );

    let again = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(again.is_ok(), "{again:?}");
    assert_eq!(backend.on_disk(), Some(3), "the state stored last");
}

/// The wallet's records are not answered for as durable when another
/// flush returned during the call, though none is in progress afterwards
/// and none failed: the same flush as above, holding the older state,
/// writes it after this call's flush wrote the newer.
#[cfg(feature = "shielded")]
#[test]
fn should_not_answer_for_the_wallets_records_when_a_flush_returned_during_the_call() {
    let (backend, persister, stalled) =
        WritesTheOlderStateLast::with_the_first_state_in_a_stalled_flush();
    persister
        .store(PlatformWalletChangeSet::default())
        .expect("the newer state is buffered");

    let flushed = persister.flush_durably();

    assert!(stalled.join().expect("the first flush returns").is_ok());
    assert_eq!(
        backend.on_disk(),
        Some(1),
        "the older state was written last"
    );
    assert!(
        matches!(flushed, Err(NotDurable::OtherFlushUnsettled)),
        "{flushed:?}"
    );
}

/// Buffers what is stored and writes it at a flush. While
/// `host_commit_fails` is set, each store is followed by a commit the
/// host makes on the backend, which fails for good: the buffer is
/// dropped, and the drop counted. No flush the wallet makes fails.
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

    /// A commit the host makes on the backend, failing for good.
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

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// A store is not answered for when the backend dropped what it had
/// buffered in a drain the ledger does not see, here a commit the host
/// made on the backend itself: the wallet's flush then succeeds over an
/// empty buffer, no flush the wallet made failed, and only the backend's
/// own count says what happened
/// ([`PlatformWalletPersistence::buffered_writes_dropped`]). A store
/// made durable once the host's commits succeed is answered for.
#[test]
fn should_not_answer_for_a_store_the_backend_dropped_in_a_drain_of_its_own() {
    let backend = DrainedByItsHost::new();
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);

    let stored = persister.store_durably(PlatformWalletChangeSet::default());

    assert!(matches!(stored, Err(NotDurable::Lost)), "{stored:?}");
    assert_eq!(
        backend.written.load(Ordering::SeqCst),
        0,
        "nothing reached the disk"
    );
    #[cfg(feature = "shielded")]
    assert!(
        matches!(persister.flush_durably(), Err(NotDurable::Lost)),
        "what the handle stored before may not be on disk either"
    );

    backend.host_commit_fails.store(false, Ordering::SeqCst);
    let again = persister.store_durably(PlatformWalletChangeSet::default());
    assert!(again.is_ok(), "{again:?}");
    assert_eq!(backend.written.load(Ordering::SeqCst), 1);
}

/// A marker noted as stored is forgotten once the backend reports a drop
/// the ledger did not see: not noted at all when the drop came between
/// its store and the note, and forgotten at the next read when it came
/// later. So the note never keeps a record from being stored again after
/// a drain that may have dropped it.
#[test]
fn should_forget_a_stored_marker_once_the_backend_reports_a_drop() {
    let backend = DrainedByItsHost::new();
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
    let owner = Identifier::from([7; 32]);

    persister
        .store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
        .expect("the store itself succeeds");
    assert_eq!(
        persister.private_marker_stored(&owner),
        None,
        "its record was in the buffer the host's commit dropped"
    );

    backend.host_commit_fails.store(false, Ordering::SeqCst);
    persister
        .store_private_marker_record(owner, true, PlatformWalletChangeSet::default())
        .expect("stored");
    assert_eq!(persister.private_marker_stored(&owner), Some(true));

    backend.host_commit_drops_the_buffer();
    assert_eq!(
        persister.private_marker_stored(&owner),
        None,
        "forgotten at the next read, so the next comparison stores it again"
    );
}

/// A withdrawal is not answered for when a flush of the wallet's records
/// returned while it was stored, though none is in progress afterwards
/// and none failed. Here a flush that took the record before the
/// withdrawal was stored writes it after another flush wrote the
/// withdrawal, and both return before the ledger is read: the record is
/// on disk, and the buffer is empty. Nothing is flushed for the
/// withdrawal. One stored afterwards, with no flush about, is answered
/// for, and is behind the record on disk.
#[test]
fn should_not_answer_for_a_withdrawal_when_a_flush_returned_while_it_was_stored() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Written {
        Record,
        Withdrawal,
    }
    fn signal(sender: &std::sync::Mutex<mpsc::Sender<()>>) {
        sender
            .lock()
            .expect("sender")
            .send(())
            .expect("the other side waits");
    }
    fn wait(receiver: &std::sync::Mutex<mpsc::Receiver<()>>) {
        receiver
            .lock()
            .expect("receiver")
            .recv_timeout(Duration::from_secs(10))
            .expect("the other side signals");
    }
    /// Buffers what is stored and writes it at a flush, the first store
    /// being the record and every later one a withdrawal of it. The
    /// first flush stalls with what it took. The second store, before it
    /// returns, has another thread flush what it buffered, then lets the
    /// first flush write, and waits for each to return.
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
        /// Whether a restart would find the record: it was written, and
        /// no withdrawal after it.
        fn record_on_disk(&self) -> bool {
            self.disk.lock().expect("disk").last() == Some(&Written::Record)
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
            self.buffer.lock().expect("buffer").push(stored);
            if nth == 1 {
                signal(&self.start_second);
                wait(&self.second_returned);
                signal(&self.release_first);
                wait(&self.first_returned);
            }
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            let taken = std::mem::take(&mut *self.buffer.lock().expect("buffer"));
            if self.flushes.fetch_add(1, Ordering::SeqCst) == 0 {
                signal(&self.first_entered);
                wait(&self.first_released);
            }
            self.disk.lock().expect("disk").extend(taken);
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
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
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
    persister
        .store(PlatformWalletChangeSet::default())
        .expect("the record is buffered");
    let first = {
        let persister = persister.clone();
        std::thread::spawn(move || {
            let flushed = persister.flush();
            first_done.send(()).expect("the store waits");
            flushed
        })
    };
    has_entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the first flush took the record");
    let second = {
        let persister = persister.clone();
        std::thread::spawn(move || {
            second_started
                .recv_timeout(Duration::from_secs(10))
                .expect("the withdrawal is stored");
            let flushed = persister.flush();
            second_done.send(()).expect("the store waits");
            flushed
        })
    };

    let withdrawn = persister.withdraw_durably(PlatformWalletChangeSet::default());

    assert!(first.join().expect("the first flush returns").is_ok());
    assert!(second.join().expect("the second flush returns").is_ok());
    assert_eq!(
        *backend.disk.lock().expect("disk"),
        [Written::Withdrawal, Written::Record],
        "the record was written after its withdrawal"
    );
    assert!(backend.record_on_disk());
    assert!(
        matches!(withdrawn, Err(NotDurable::OtherFlushUnsettled)),
        "{withdrawn:?}"
    );
    assert_eq!(
        backend.flushes.load(Ordering::SeqCst),
        2,
        "nothing was flushed for the withdrawal"
    );

    let again = persister.withdraw_durably(PlatformWalletChangeSet::default());
    assert!(again.is_ok(), "{again:?}");
    assert!(
        !backend.record_on_disk(),
        "the later withdrawal is behind the record"
    );
}

/// The host's flush runs with no lock of the persister held: a flush that
/// notes another read-back commitment through the same persister, as a
/// reentrant backend or another thread would, completes, and nothing a
/// failed flush was given is lost: the next flush that succeeds notes
/// them all.
#[cfg(feature = "shielded")]
#[test]
fn should_flush_read_back_notices_without_holding_their_lock() {
    struct Reentrant {
        persister: OnceLock<WalletPersister>,
        flush_fails: AtomicBool,
        reentered: AtomicBool,
    }
    impl PlatformWalletPersistence for Reentrant {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            // The first flush notes another commitment before it ends.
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
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let backend = Arc::new(Reentrant {
            persister: OnceLock::new(),
            flush_fails: AtomicBool::new(true),
            reentered: AtomicBool::new(false),
        });
        let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
        let _ = backend.persister.set(persister.clone());
        persister.note_read_back_once_durable([[1; 32]]);
        let noted_on_failure = persister.has_read_back_private_entries();
        backend.flush_fails.store(false, Ordering::SeqCst);
        persister.note_read_back_once_durable([]);
        let _ = done.send((noted_on_failure, persister.take_read_back_private_entries()));
    });
    let (noted_on_failure, noted) = finished
        .recv_timeout(Duration::from_secs(10))
        .expect("the flushes complete");
    assert!(!noted_on_failure, "a failed flush notes nothing");
    assert_eq!(noted, BTreeSet::from([[1; 32], [2; 32]]), "nothing lost");
}

/// A read-back is not noted on the strength of a flush that succeeded
/// after another failed for good, also when that failure came while this
/// call's own flush ran, after it read that nothing was lost: the one
/// that failed dropped the buffer, so the one here succeeded over records
/// that never reached disk.
#[cfg(feature = "shielded")]
#[test]
fn should_note_no_read_back_when_a_flush_fails_for_good_during_its_own() {
    struct Overtaken {
        persister: OnceLock<WalletPersister>,
        flushes: AtomicU64,
    }
    impl PlatformWalletPersistence for Overtaken {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            match self.flushes.fetch_add(1, Ordering::SeqCst) {
                // The flush under test: before it ends, another, as from
                // another thread, fails for good.
                0 => {
                    let overtaking = self.persister.get().expect("set").flush();
                    assert!(overtaking.is_err_and(|error| !error.is_transient()));
                    Ok(())
                }
                1 => Err(PersistenceError::backend("the database is corrupt")),
                _ => Ok(()),
            }
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    let backend = Arc::new(Overtaken {
        persister: OnceLock::new(),
        flushes: AtomicU64::new(0),
    });
    let persister = WalletPersister::new([0; 32], Arc::clone(&backend) as _);
    let _ = backend.persister.set(persister.clone());
    persister.note_read_back_once_durable([[1; 32]]);
    assert!(persister.buffered_writes_lost());
    assert!(
        !persister.has_read_back_private_entries(),
        "its flush succeeded over a buffer the other one dropped"
    );
}

/// A read-back is not noted while another flush of the wallet's records
/// is still inside the backend: that one may have dropped what was
/// buffered already, and its failure is recorded only once it returns.
/// The notice is kept, and dropped once the failure shows.
#[cfg(feature = "shielded")]
#[test]
fn should_note_no_read_back_while_another_flush_has_not_returned() {
    struct Stalled {
        flushes: AtomicU64,
        entered: std::sync::Mutex<mpsc::Sender<()>>,
        release: std::sync::Mutex<mpsc::Receiver<()>>,
    }
    impl PlatformWalletPersistence for Stalled {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            if self.flushes.fetch_add(1, Ordering::SeqCst) != 0 {
                return Ok(());
            }
            // The first flush dropped what was buffered, and has not
            // returned yet.
            self.entered
                .lock()
                .expect("entered")
                .send(())
                .expect("the test waits");
            self.release
                .lock()
                .expect("release")
                .recv_timeout(Duration::from_secs(10))
                .expect("released");
            Err(PersistenceError::backend("the database is corrupt"))
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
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
    has_entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the first flush is inside the backend");

    persister.note_read_back_once_durable([[1; 32]]);
    let noted_meanwhile = persister.has_read_back_private_entries();
    let kept = persister.read_back_awaiting_flush(&[1; 32]);
    release.send(()).expect("the first flush waits");
    let failed = failing.join().expect("the first flush returns");

    assert!(failed.is_err_and(|error| !error.is_transient()));
    assert!(!noted_meanwhile, "its own flush proves nothing yet");
    assert!(kept, "kept for a later call");
    persister.note_read_back_once_durable([]);
    assert!(persister.buffered_writes_lost());
    assert!(
        !persister.has_read_back_private_entries(),
        "the buffer was lost"
    );
    assert!(!persister.read_back_awaiting_flush(&[1; 32]));
}
