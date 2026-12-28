//! The persistence conformance kit of `platform-wallet`, run against a real
//! SQLite store. The kit holds the obligations; this file
//! only opens the store and makes its next write fail. The store keeps every
//! obligation the kit checks, so it pins no known difference.

use std::path::PathBuf;

use platform_wallet::changeset::PersistenceErrorKind;
use platform_wallet::test_support::persistence_conformance::ConformanceBackend;
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig, WalletStorageError};
use rusqlite::ErrorCode;

use crate::common::secure_tempdir;

/// One database file, opened again by every [`ConformanceBackend::open`].
struct Sqlite {
    path: PathBuf,
    // Declared last: the kit drops its persister before the backend, and the
    // directory goes after both.
    _directory: tempfile::TempDir,
}

impl Sqlite {
    fn new() -> Self {
        let directory = secure_tempdir().expect("a directory for the store");
        Self {
            path: directory.path().join("wallet.db"),
            _directory: directory,
        }
    }
}

impl ConformanceBackend for Sqlite {
    type Persister = SqlitePersister;

    fn open(&self) -> SqlitePersister {
        SqlitePersister::open(SqlitePersisterConfig::new(&self.path)).expect("the store opens")
    }

    fn fail_next_write(&self, persister: &SqlitePersister, kind: PersistenceErrorKind) -> bool {
        let failure = match kind {
            PersistenceErrorKind::Transient => {
                WalletStorageError::Sqlite(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error {
                        code: ErrorCode::DatabaseBusy,
                        extended_code: rusqlite::ffi::SQLITE_BUSY,
                    },
                    Some("database is busy".into()),
                ))
            }
            PersistenceErrorKind::Unsettled => WalletStorageError::CommitUnsettled {
                source: rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error {
                        code: ErrorCode::SystemIoFailure,
                        extended_code: rusqlite::ffi::SQLITE_IOERR_FSYNC,
                    },
                    None,
                ),
            },
            PersistenceErrorKind::Fatal => WalletStorageError::IntegrityCheckFailed {
                report: "simulated".into(),
            },
            // The store has no injected failure that maps to this kind.
            PersistenceErrorKind::Constraint => return false,
        };
        persister.force_next_store_to_fail(failure);
        true
    }
}

platform_wallet::persistence_conformance_tests!(Sqlite::new());
