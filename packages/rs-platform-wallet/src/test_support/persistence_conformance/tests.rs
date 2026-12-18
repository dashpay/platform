use super::*;
use crate::test_support::{GatedPersister, RecordingPersister, RecordingStore};

/// A [`RecordingPersister`] shaped by `shape`, over one store for the
/// life of the backend.
struct Recording {
    store: Arc<RecordingStore>,
    shape: fn(RecordingPersister) -> RecordingPersister,
}

impl Recording {
    fn shaped(shape: fn(RecordingPersister) -> RecordingPersister) -> Self {
        Self {
            store: Arc::default(),
            shape,
        }
    }
}

impl ConformanceBackend for Recording {
    type Persister = RecordingPersister;

    fn open(&self) -> RecordingPersister {
        (self.shape)(RecordingPersister::over(Arc::clone(&self.store)))
    }

    fn fail_next_write(&self, persister: &RecordingPersister, kind: PersistenceErrorKind) -> bool {
        persister.fail_next_write(kind);
        true
    }

    fn durable_cursor(
        &self,
        persister: &RecordingPersister,
        wallet_id: &WalletId,
    ) -> Option<Cursor> {
        cursor_of(&persister.committed(wallet_id))
    }
}

/// A buffering [`RecordingPersister`] behind an open gate.
struct Gated(Recording);

impl ConformanceBackend for Gated {
    type Persister = GatedPersister<RecordingPersister>;

    fn open(&self) -> Self::Persister {
        GatedPersister::new(self.0.open())
    }

    fn fail_next_write(&self, persister: &Self::Persister, kind: PersistenceErrorKind) -> bool {
        self.0.fail_next_write(persister.inner(), kind)
    }

    fn durable_cursor(&self, persister: &Self::Persister, wallet_id: &WalletId) -> Option<Cursor> {
        self.0.durable_cursor(persister.inner(), wallet_id)
    }
}

mod buffering {
    use super::*;
    crate::persistence_conformance_tests!(Recording::shaped(|persister| persister));
}

mod committing_inline {
    use super::*;
    crate::persistence_conformance_tests!(Recording::shaped(RecordingPersister::committing_inline));
}

mod offering_the_one_step_commit {
    use super::*;
    crate::persistence_conformance_tests!(Recording::shaped(
        RecordingPersister::offering_store_and_commit
    ));
}

mod committing_inline_and_offering_the_step {
    use super::*;
    crate::persistence_conformance_tests!(Recording::shaped(|persister| persister
        .committing_inline()
        .offering_store_and_commit()));
}

mod reissuing_a_store_after_a_transient_failure {
    use super::*;
    crate::persistence_conformance_tests!(Recording::shaped(
        RecordingPersister::reissuing_a_store_after_a_transient_failure
    ));
}

mod gated {
    use super::*;
    crate::persistence_conformance_tests!(Gated(Recording::shaped(|persister| persister)));
}

/// A persister that says its stores commit inline and buffers them: the
/// kit has to catch it, or it checks nothing.
struct ClaimsInline(RecordingPersister);

impl PlatformWalletPersistence for ClaimsInline {
    fn store_commits_inline(&self) -> bool {
        true
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.0.store(wallet_id, changeset)
    }

    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.0.flush(wallet_id)
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.0.load()
    }
}

struct Lying(Arc<RecordingStore>);

impl ConformanceBackend for Lying {
    type Persister = ClaimsInline;

    fn open(&self) -> ClaimsInline {
        ClaimsInline(RecordingPersister::over(Arc::clone(&self.0)))
    }

    fn durable_cursor(&self, persister: &ClaimsInline, wallet_id: &WalletId) -> Option<Cursor> {
        cursor_of(&persister.0.committed(wallet_id))
    }
}

#[test]
#[should_panic(expected = "a store that commits inline is durable without a flush")]
fn should_fail_a_backend_that_buffers_a_store_it_says_it_commits() {
    should_make_a_store_durable_when_it_says_it_does(&Lying(Arc::default()));
}

#[test]
#[should_panic(expected = "TrackedMasternodes restored after a restart")]
fn should_fail_a_backend_that_attests_a_kind_it_does_not_restore() {
    should_restore_the_tracked_masternodes_when_it_attests_them(&Recording::shaped(|persister| {
        persister.attesting(PersistenceCapabilities::TRACKED_MASTERNODES)
    }));
}
