//! Single connection-open choke-point.
//!
//! `PRAGMA foreign_keys` is per-connection, defaults to OFF on every open,
//! and silently no-ops on a SQLite built without FK support — so every
//! writer connection must enable it and read it back to prove it took.
//! All library opens route through [`open_conn`]; the CLI's read-only
//! `peek_schema_version` probe opens directly (no mutations, and
//! `open_conn` is `pub(crate)`, unreachable from the bin target).

use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

use crate::sqlite::error::WalletStorageError;

/// Global per-connection BLOB / string length ceiling applied to every
/// connection opened by this crate via [`open_conn`].
///
/// Value: **2 × [`crate::SIZE_LIMIT_BYTES`]** (= 32 MiB), giving one stop
/// of headroom above the typed per-column cap so that per-column gates (which
/// fire at 16 MiB via [`check_size`](crate::sqlite::schema::blob::check_size))
/// still take precedence on explicitly gated columns while this backstop caps
/// ALL other columns — `script`, `outpoint`, `wallet_id`, `txid`,
/// `identity_id`, etc. — that carry no individual `length()` pre-read gate.
/// SQLite's compile-time default is ~1 GiB per string/BLOB/row; this reduces
/// it to 32 MiB for every connection opened by this crate, blocking a
/// tampered wallet DB from forcing multi-hundred-MiB heap allocations on
/// ungated columns.
pub(crate) const SQLITE_MAX_BLOB_BYTES: i32 = (crate::SIZE_LIMIT_BYTES * 2) as i32;

// Compile-time guard: the `as i32` cast above is lossless only while
// SIZE_LIMIT_BYTES ≤ i32::MAX / 2 (~1 GiB). Widening SIZE_LIMIT_BYTES
// beyond that would silently truncate the limit, turning the backstop into
// a no-op. This assertion makes such a change a compile error instead.
const _: () = assert!(
    crate::SIZE_LIMIT_BYTES <= (i32::MAX as usize) / 2,
    "SQLITE_MAX_BLOB_BYTES would overflow i32 — lower SIZE_LIMIT_BYTES or widen the limit type",
);

/// Magic stamped into the SQLite header `application_id` (offset 68) by
/// `V008__rehydration_base_schema`. ASCII `"PLWT"` (Platform Wallet)
/// big-endian. A
/// refinery-versioned DB whose `application_id` does not equal this is a
/// foreign SQLite database, not a wallet-storage DB.
pub(crate) const APPLICATION_ID: i32 = 0x504C_5754;

/// Read the header `application_id` and assert it equals
/// [`APPLICATION_ID`]. Returns [`WalletStorageError::NotAWalletDb`] on
/// mismatch. The caller decides WHEN to run this — `open()` runs it
/// pre-migration on a refinery-versioned DB; `restore_from` runs it on
/// the staged copy. A brand-new (unmigrated) DB reports `0` and is the
/// caller's responsibility to skip (V008 stamps the real value).
pub(crate) fn assert_wallet_application_id(conn: &Connection) -> Result<(), WalletStorageError> {
    let found: i32 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if found != APPLICATION_ID {
        return Err(WalletStorageError::NotAWalletDb {
            expected: APPLICATION_ID,
            found,
        });
    }
    Ok(())
}

/// SQLite's default `application_id` for a file nobody stamped. A database
/// created before `V008` carries this, so it cannot be told from a stamped
/// wallet database by the header alone.
const UNSTAMPED_APPLICATION_ID: i32 = 0;

/// Accept a stamped wallet database, or a LEGACY one predating the stamp.
///
/// `V008` introduced `PRAGMA application_id`, so every database created by a
/// `v4.2-dev` build reports `0` and [`assert_wallet_application_id`] alone
/// would refuse it as foreign — before refinery ever runs, and with no way for
/// the caller to tell that apart from a genuinely foreign file.
///
/// An unstamped file is admitted only when its `refinery_schema_history` names
/// migrations this binary embeds, at the same versions. That is a positive
/// identification rather than a relaxation: a foreign SQLite database does not
/// carry our migration names, and one carrying no history at all is refused.
/// Callers that have NOT established schema history must keep using
/// [`assert_wallet_application_id`].
pub(crate) fn assert_wallet_application_id_or_legacy(
    conn: &Connection,
) -> Result<(), WalletStorageError> {
    let found: i32 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if found == APPLICATION_ID {
        return Ok(());
    }
    if found == UNSTAMPED_APPLICATION_ID
        && crate::sqlite::migrations::applied_history_matches_embedded(conn)?
    {
        return Ok(());
    }
    Err(WalletStorageError::NotAWalletDb {
        expected: APPLICATION_ID,
        found,
    })
}

/// How the opened connection will be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// Read-write writer connection. Enables `foreign_keys` and asserts
    /// the read-back equals 1.
    ReadWrite,
    /// Read-only handle (backup source, restore probe, CLI peek). FK
    /// enforcement is irrelevant — no mutations flow through it — so the
    /// pragma + read-back are skipped.
    ReadOnly,
}

/// Open a SQLite connection through the crate's single choke-point.
///
/// For [`Access::ReadWrite`], enables `PRAGMA foreign_keys = ON` and
/// reads it back, returning [`WalletStorageError::ForeignKeysNotEnforced`]
/// if the result is not `1`, and syncs WAL checkpoints through to the drive
/// (`checkpoint_fullfsync`). For [`Access::ReadOnly`], opens with
/// `SQLITE_OPEN_READ_ONLY` and performs no pragma. URI-like filenames are
/// rejected and `SQLITE_OPEN_URI` is omitted so a path can't smuggle query
/// parameters (e.g. `?mode=rwc`) that defeat the read-only intent.
pub(crate) fn open_conn(path: &Path, access: Access) -> Result<Connection, WalletStorageError> {
    // Bundled SQLite enables URI parsing globally, independently of open flags.
    if path.as_os_str().as_encoded_bytes().starts_with(b"file:") {
        return Err(rusqlite::Error::InvalidPath(path.to_path_buf()).into());
    }
    let conn = match access {
        Access::ReadWrite => Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?,
        Access::ReadOnly => Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
    };
    // Hard-cap every string/BLOB column at SQLITE_MAX_BLOB_BYTES (32 MiB).
    // The per-column `check_size` gate still fires first on explicitly gated
    // columns because its cap (16 MiB) is smaller.
    // This backstop covers the rest without requiring individual `length()`
    // pre-reads on every column in every reader.
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, SQLITE_MAX_BLOB_BYTES)?;
    if access == Access::ReadWrite {
        enforce_foreign_keys(&conn)?;
        // A checkpoint copies commits out of the WAL, and the last close then
        // deletes it. On Apple platforms a plain `fsync` leaves the copy in
        // the drive's cache, so a power loss there could take a pending
        // operation that was synced through to the drive when it committed.
        // `F_FULLFSYNC` for checkpoints alone costs ordinary commits nothing.
        conn.pragma_update(None, "checkpoint_fullfsync", "ON")?;
        let on: i64 = conn.pragma_query_value(None, "checkpoint_fullfsync", |r| r.get(0))?;
        if on != 1 {
            // Not refused: a wallet that cannot be opened is worse off than
            // one whose checkpoints a power loss may undo.
            tracing::warn!("checkpoint_fullfsync did not take; a power loss may undo a checkpoint");
        }
    }
    Ok(conn)
}

/// Enable `foreign_keys` and assert via read-back. Separated so the
/// writer can call it after re-opening through other paths if needed.
pub(crate) fn enforce_foreign_keys(conn: &Connection) -> Result<(), WalletStorageError> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let on: i64 = conn.pragma_query_value(None, "foreign_keys", |r| r.get(0))?;
    if on != 1 {
        return Err(WalletStorageError::ForeignKeysNotEnforced);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_write_open_does_not_interpret_uri_filenames() {
        let path = Path::new("file:probe.db?mode=ro");
        let result = open_conn(path, Access::ReadWrite);

        assert!(matches!(
            result,
            Err(WalletStorageError::Sqlite(rusqlite::Error::InvalidPath(found)))
                if found == path
        ));
    }

    /// A read-write open enables FK and the read-back confirms it — the
    /// assertion path that guards against a silently no-op pragma.
    #[test]
    fn read_write_open_enforces_and_reads_back_foreign_keys() {
        let conn = Connection::open_in_memory().expect("in-memory open");
        enforce_foreign_keys(&conn).expect("FK enforcement");
        let on: i64 = conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .expect("read-back");
        assert_eq!(on, 1, "read-back must observe FK enforcement is on");
    }

    #[test]
    fn should_sync_checkpoints_through_to_the_drive_on_a_read_write_open() {
        let directory = tempfile::tempdir().expect("tempdir");
        let conn = open_conn(&directory.path().join("wallet.db"), Access::ReadWrite)
            .expect("read-write open");

        let on: i64 = conn
            .pragma_query_value(None, "checkpoint_fullfsync", |r| r.get(0))
            .expect("read-back");

        assert_eq!(on, 1);
    }

    /// `.cargo/config.toml` builds the bundled SQLite without its memory
    /// statistics, because they put one process-wide mutex around every
    /// allocation in every connection. Losing that setting changes no result,
    /// so only this test notices.
    #[test]
    fn should_build_sqlite_without_its_process_wide_statistics_locks() {
        let conn = Connection::open_in_memory().expect("in-memory open");

        for option in ["DEFAULT_MEMSTATUS=0", "DISABLE_PAGECACHE_OVERFLOW_STATS"] {
            let used: bool = conn
                .query_row("SELECT sqlite_compileoption_used(?1)", [option], |r| {
                    r.get(0)
                })
                .expect("compile option lookup");
            assert!(
                used,
                "SQLite was built without {option}: `LIBSQLITE3_FLAGS` in the \
                 workspace `.cargo/config.toml` sets it, so run cargo from inside \
                 the repository and unset any `LIBSQLITE3_FLAGS` in the environment"
            );
        }
    }

    /// The bundled build can't produce a FK-less SQLite, so assert the
    /// read-back error variant at least renders its intended message.
    #[test]
    fn foreign_keys_not_enforced_variant_renders() {
        let err = WalletStorageError::ForeignKeysNotEnforced;
        assert!(format!("{err}").contains("foreign-key enforcement"));
    }
}
