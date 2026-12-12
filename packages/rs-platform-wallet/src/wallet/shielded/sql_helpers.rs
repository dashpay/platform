//! Shared SQLite type-conversion and declarative column-migration helpers for
//! the shielded store and token pool tables.

use rusqlite::Connection;

use crate::error::PlatformWalletError;

/// Convert a `u64` into SQLite's signed 64-bit integer with a contextual error.
pub(crate) fn to_sql_u64(value: u64, what: &str) -> Result<i64, PlatformWalletError> {
    i64::try_from(value).map_err(|_| {
        PlatformWalletError::ShieldedStoreError(format!(
            "token pool {what} {value} is past SQLite's integers"
        ))
    })
}

/// Convert a SQLite `i64` into a non-negative `u64` with a contextual error.
pub(crate) fn from_sql_u64(value: i64, what: &str) -> Result<u64, PlatformWalletError> {
    u64::try_from(value).map_err(|_| {
        PlatformWalletError::ShieldedStoreError(format!("token pool {what} {value} is negative"))
    })
}

/// Convert a 32-byte SQLite BLOB into `[u8; 32]` with a contextual error.
pub(crate) fn bytes32(bytes: Vec<u8>, what: &str) -> Result<[u8; 32], PlatformWalletError> {
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| {
        PlatformWalletError::ShieldedStoreError(format!(
            "token pool {what} is {} bytes, not 32",
            bytes.len()
        ))
    })
}

/// Idempotently add any missing `(column_name, column_definition)` columns to `table`.
///
/// `table` and each column name/definition must be trusted static SQL identifiers.
pub(crate) fn ensure_columns(
    conn: &Connection,
    table: &str,
    columns: &[(&str, &str)],
) -> rusqlite::Result<()> {
    let existing = conn
        .prepare(&format!("PRAGMA table_info({table})"))?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (name, definition) in columns {
        if !existing.iter().any(|col| col == name) {
            conn.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {name} {definition}"),
                [],
            )?;
        }
    }
    Ok(())
}
