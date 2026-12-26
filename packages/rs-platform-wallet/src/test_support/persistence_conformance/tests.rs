use super::*;
use crate::changeset::PersistenceError;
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
        persister.fail_next_store(kind);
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

/// A [`RecordingPersister`] behind an open gate.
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

mod recording {
    use super::*;
    crate::persistence_conformance_tests!(Recording::shaped(|persister| persister));
}

mod gated {
    use super::*;
    crate::persistence_conformance_tests!(Gated(Recording::shaped(|persister| persister)));
}

/// A persister that answers `Ok` and writes only with the next store: the kit has to catch it, or
/// it checks nothing.
struct Buffers {
    inner: RecordingPersister,
    held: std::sync::Mutex<Option<(WalletId, PlatformWalletChangeSet)>>,
}

impl PlatformWalletPersistence for Buffers {
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        match self.held.lock().unwrap().replace((wallet_id, changeset)) {
            Some((wallet_id, held)) => self.inner.store(wallet_id, held),
            None => Ok(()),
        }
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.inner.load()
    }
}

struct Lying(Arc<RecordingStore>);

impl ConformanceBackend for Lying {
    type Persister = Buffers;

    fn open(&self) -> Buffers {
        Buffers {
            inner: RecordingPersister::over(Arc::clone(&self.0)),
            held: Default::default(),
        }
    }

    fn durable_cursor(&self, persister: &Buffers, wallet_id: &WalletId) -> Option<Cursor> {
        cursor_of(&persister.inner.committed(wallet_id))
    }
}

#[test]
#[should_panic(expected = "a store that succeeded is durable")]
fn should_fail_a_backend_that_buffers_a_store_it_answered() {
    should_make_a_store_durable(&Lying(Arc::default()));
}

#[test]
#[should_panic(expected = "TrackedMasternodes restored after a restart")]
fn should_fail_a_backend_that_attests_a_kind_it_does_not_restore() {
    should_restore_the_tracked_masternodes_when_it_attests_them(&Recording::shaped(|persister| {
        persister.attesting(PersistenceCapabilities::TRACKED_MASTERNODES)
    }));
}
