//! Schema migration plumbing.
//!
//! Embeds every Rust migration under `migrations/` at compile time
//! (see `refinery::embed_migrations!`). The `run` function applies any
//! pending migrations to the supplied connection.

use rusqlite::OptionalExtension;

use crate::sqlite::config::LoadPolicy;
use crate::sqlite::error::WalletStorageError;
use refinery_core::error::WrapMigrationError;

mod legacy_v008;
mod v022;
mod v024;
mod v032;

#[cfg(any(test, feature = "__test-helpers"))]
pub use v024::encode_legacy_contact_request;

// Generates a `migrations` module with `runner()`; path is relative to
// the crate root.
refinery::embed_migrations!("./migrations");

/// Apply every pending migration to `conn` under [`LoadPolicy::Strict`].
pub fn run(conn: &mut rusqlite::Connection) -> Result<refinery::Report, refinery::Error> {
    run_with_runner(conn, migrations::runner(), LoadPolicy::Strict)
}

/// Keep refinery's history validation, target selection and SQL/history writes
/// inside the same writer exclusion as the typed legacy conversion. Its native
/// rusqlite driver starts its own transactions, so this adapter implements the
/// supported driver traits over our outer transaction instead.
///
/// `policy` reaches the typed steps that decode stored rows: under
/// [`LoadPolicy::Strict`] a row they cannot read fails the migration, under
/// [`LoadPolicy::Recovery`] it is logged and skipped.
fn run_with_runner(
    conn: &mut rusqlite::Connection,
    runner: refinery::Runner,
    policy: LoadPolicy,
) -> Result<refinery::Report, refinery::Error> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .migration_err("begin wallet schema migration", None)?;
    let embedded = migrations::runner();
    let hook_sql = |version| {
        embedded
            .get_migrations()
            .iter()
            .find(|m| m.version() == version)
            .and_then(|m| m.sql())
            .expect("embedded typed migration must exist")
            .to_owned()
    };
    let mut driver = MigrationTransaction {
        tx,
        registration_sql: hook_sql(8),
        pool_sql: hook_sql(11),
        accounting_sql: hook_sql(22),
        contact_requests_sql: hook_sql(24),
        instant_locks_sql: hook_sql(32),
        policy,
    };
    // Grouped reports never claim that rolled-back migrations were applied.
    let report = runner.set_grouped(true).run(&mut driver)?;
    driver
        .tx
        .commit()
        .migration_err("commit wallet schema migration", None)?;
    Ok(report)
}

struct MigrationTransaction<'conn> {
    tx: rusqlite::Transaction<'conn>,
    registration_sql: String,
    pool_sql: String,
    accounting_sql: String,
    contact_requests_sql: String,
    instant_locks_sql: String,
    policy: LoadPolicy,
}

impl refinery_core::traits::sync::Transaction for MigrationTransaction<'_> {
    type Error = WalletStorageError;

    fn execute<'a, T: Iterator<Item = &'a str>>(
        &mut self,
        queries: T,
    ) -> Result<usize, Self::Error> {
        let mut count = 0;
        for query in queries {
            self.tx.execute_batch(query)?;
            if query == self.registration_sql {
                legacy_v008::backfill_registrations(&self.tx)?;
            } else if query == self.pool_sql {
                legacy_v008::convert_pools(&self.tx)?;
            } else if query == self.accounting_sql {
                v022::backfill_accounting(&self.tx, self.policy)?;
            } else if query == self.contact_requests_sql {
                v024::convert_requests(&self.tx, self.policy)?;
            } else if query == self.instant_locks_sql {
                v032::reopen_instant_send_records(&self.tx, self.policy)?;
            }
            count += 1;
        }
        Ok(count)
    }
}

impl refinery_core::traits::sync::Query<Vec<refinery::Migration>> for MigrationTransaction<'_> {
    fn query(&mut self, query: &str) -> Result<Vec<refinery::Migration>, Self::Error> {
        let mut stmt = self.tx.prepare(query)?;
        let mut rows = stmt.query([])?;
        let mut applied = Vec::new();
        while let Some(row) = rows.next()? {
            let timestamp: String = row.get(2)?;
            let applied_on = time::OffsetDateTime::parse(
                &timestamp,
                &time::format_description::well_known::Rfc3339,
            )
            .map_err(|_| WalletStorageError::SchemaHistoryMalformed {
                reason: "applied_on is not a valid RFC3339 timestamp",
            })?;
            let checksum: String = row.get(3)?;
            let checksum =
                checksum
                    .parse()
                    .map_err(|_| WalletStorageError::SchemaHistoryMalformed {
                        reason: "checksum is not a valid u64",
                    })?;
            applied.push(refinery::Migration::applied(
                row.get(0)?,
                row.get(1)?,
                applied_on,
                checksum,
            ));
        }
        Ok(applied)
    }
}

impl refinery_core::traits::sync::Migrate for MigrationTransaction<'_> {}

/// Apply migrations on behalf of [`crate::sqlite::persister::SqlitePersister::open`].
///
/// A typed-error chokepoint: a single entry point for any future
/// migration that needs to re-classify a refinery error.
pub(crate) fn run_for_open(
    conn: &mut rusqlite::Connection,
    policy: LoadPolicy,
) -> Result<refinery::Report, WalletStorageError> {
    run_with_runner(conn, migrations::runner(), policy).map_err(WalletStorageError::Migration)
}

/// Return a fresh atomic migration runner seeded with the embedded list.
/// Tests can apply a subset via [`MigrationRunner::set_target`].
#[cfg(any(test, feature = "__test-helpers"))]
pub fn runner() -> MigrationRunner {
    MigrationRunner(migrations::runner())
}

/// Test runner using the same atomic conversion path as production open.
#[cfg(any(test, feature = "__test-helpers"))]
pub struct MigrationRunner(refinery::Runner);

#[cfg(any(test, feature = "__test-helpers"))]
impl MigrationRunner {
    /// Stop after the selected migration, retaining staged legacy rows.
    pub fn set_target(self, target: refinery::Target) -> Self {
        Self(self.0.set_target(target))
    }

    /// Apply the selected migration set and typed conversions atomically.
    pub fn run(self, conn: &mut rusqlite::Connection) -> Result<refinery::Report, refinery::Error> {
        run_with_runner(conn, self.0, LoadPolicy::Strict)
    }
}

/// Highest migration version this binary knows how to apply. Used by
/// both `SqlitePersister::open` and `backup::restore_from` to refuse
/// forward-version databases.
pub fn max_supported_version() -> i64 {
    embedded_migrations()
        .iter()
        .map(|(v, _)| *v as i64)
        .max()
        .unwrap_or(0)
}

/// Returns true if the `refinery_schema_history` table exists on this
/// connection. Used by `open`, `restore_from`, and `count_pending` to
/// distinguish "fresh DB" (no migrations applied yet) from
/// "pre-existing DB" (carries refinery history).
pub(crate) fn has_schema_history(conn: &rusqlite::Connection) -> Result<bool, WalletStorageError> {
    let exists = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'refinery_schema_history'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok(exists)
}

/// Returns true if the database already carries any schema object (table,
/// index, view, or trigger). `open` uses it to tell a brand-new empty DB
/// apart from a pre-existing NON-wallet SQLite file that lacks
/// `refinery_schema_history`: the former is migrated, the latter rejected
/// rather than silently grafting wallet tables onto a foreign schema.
pub(crate) fn db_has_objects(conn: &rusqlite::Connection) -> Result<bool, WalletStorageError> {
    let exists = conn
        .query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |_| Ok(()))
        .optional()?
        .is_some();
    Ok(exists)
}

/// Refuse to operate on a DB whose `refinery_schema_history` MAX(version)
/// exceeds [`max_supported_version`], returning
/// [`WalletStorageError::SchemaVersionUnsupported`]. This is a forward-only
/// gate — it refuses a newer DB but never migrates it down (SQLite
/// migrations are one-directional).
///
/// Quietly succeeds when the table is absent; the caller decides what a
/// missing schema-history means (`restore_from` rejects it, `open` treats
/// it as a brand-new DB).
pub fn assert_schema_version_supported(
    conn: &rusqlite::Connection,
) -> Result<(), WalletStorageError> {
    if !has_schema_history(conn)? {
        return Ok(());
    }
    let source_version: Option<i64> = conn
        .query_row(
            "SELECT MAX(version) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let max_supported = max_supported_version();
    if let Some(v) = source_version {
        if v > max_supported {
            return Err(WalletStorageError::SchemaVersionUnsupported {
                found: v,
                max_supported,
            });
        }
    }
    Ok(())
}

fn refinery_timestamp_is_valid(value: &str) -> bool {
    let bytes = value.as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    let shape_is_valid = bytes.len() >= 20
        && bytes.len() <= 30
        && digits(0..4)
        && bytes[4] == b'-'
        && digits(5..7)
        && bytes[7] == b'-'
        && digits(8..10)
        && bytes[10] == b'T'
        && digits(11..13)
        && bytes[13] == b':'
        && digits(14..16)
        && bytes[16] == b':'
        && digits(17..19)
        && bytes[17] <= b'5'
        && bytes[bytes.len() - 1] == b'Z'
        && (bytes.len() == 20 || (bytes[19] == b'.' && digits(20..bytes.len().saturating_sub(1))));

    shape_is_valid && chrono::DateTime::parse_from_rfc3339(value).is_ok()
}

/// Probe `refinery_schema_history` rows BEFORE handing the connection to
/// refinery, which parses `applied_on` (RFC3339) and `checksum` (`u64`)
/// with `unwrap()` — a malformed value would abort the process. Surfaces
/// a typed [`WalletStorageError::SchemaHistoryMalformed`] instead.
/// Quietly succeeds when the table is absent.
pub(crate) fn assert_schema_history_well_formed(
    conn: &rusqlite::Connection,
) -> Result<(), WalletStorageError> {
    if !has_schema_history(conn)? {
        return Ok(());
    }
    let mut stmt = conn.prepare("SELECT applied_on, checksum FROM refinery_schema_history")?;
    let rows = stmt.query_map([], |row| {
        let applied_on: String = row.get(0)?;
        let checksum: String = row.get(1)?;
        Ok((applied_on, checksum))
    })?;
    for row in rows {
        let (applied_on, checksum) = row?;
        // Deliberately NARROWER than refinery's own reader, which accepts any
        // RFC3339 value (`drivers/rusqlite.rs` parses with `time::Rfc3339`).
        // We can be narrower because refinery only ever WRITES the canonical
        // UTC shape: `runner.rs` stamps `OffsetDateTime::now_utc()` and
        // `traits/mod.rs` formats it with `time::Rfc3339`, which emits a
        // trailing `Z` for a UTC offset rather than `+00:00`. So every value
        // refinery produced passes this gate, while a hand-written `+00:00`
        // is refused — a typed error, which is the point: the panic this
        // guard replaces is unrecoverable.
        if !refinery_timestamp_is_valid(&applied_on) {
            return Err(WalletStorageError::SchemaHistoryMalformed {
                reason: "applied_on is not a valid RFC3339 timestamp",
            });
        }
        if checksum.parse::<u64>().is_err() {
            return Err(WalletStorageError::SchemaHistoryMalformed {
                reason: "checksum is not a valid u64",
            });
        }
    }
    Ok(())
}

/// True when `refinery_schema_history` is non-empty and every applied
/// `(version, name)` pair names a migration this binary embeds at that same
/// version.
///
/// This is the positive identification behind
/// [`crate::sqlite::conn::assert_wallet_application_id_or_legacy`]: a foreign
/// SQLite database does not carry our migration names, so an unstamped file
/// that passes here is a wallet database created before the header stamp
/// existed. Deliberately name-only — a checksum comparison is refinery's job
/// moments later, and doing it here would report a divergent body as
/// "not a wallet database", which is the wrong diagnosis.
pub(crate) fn applied_history_matches_embedded(
    conn: &rusqlite::Connection,
) -> Result<bool, WalletStorageError> {
    let embedded: std::collections::HashMap<i32, String> =
        embedded_migrations().into_iter().collect();
    let mut stmt = conn.prepare("SELECT version, name FROM refinery_schema_history")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut saw_row = false;
    for row in rows {
        let (version, name) = row?;
        saw_row = true;
        let Ok(version) = i32::try_from(version) else {
            return Ok(false);
        };
        if embedded.get(&version) != Some(&name) {
            return Ok(false);
        }
    }
    Ok(saw_row)
}

/// List `(version, name)` of every embedded migration. Used by tests and
/// the migration-drift hash check.
pub fn embedded_migrations() -> Vec<(i32, String)> {
    migrations::runner()
        .get_migrations()
        .iter()
        .map(|m| (m.version(), m.name().to_string()))
        .collect()
}

/// SHA-256 over `(version, name)` of every embedded migration in version
/// order. Deliberately content-blind: it hashes the migration set's
/// identity, not the SQL bodies, so it catches an added/removed/renamed
/// migration but ignores in-place DDL edits (a content-pinning guard
/// belongs with the schema freeze at release).
#[cfg(any(test, feature = "__test-helpers"))]
pub fn embedded_migrations_fingerprint() -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut entries = embedded_migrations();
    entries.sort_by_key(|(v, _)| *v);
    let mut hasher = Sha256::new();
    for (v, name) in entries {
        hasher.update(v.to_be_bytes());
        hasher.update([0u8]);
        hasher.update(name.as_bytes());
        hasher.update([0u8]);
    }
    hasher.finalize().into()
}

/// SHA-256 over `(version, name, rendered SQL)` of every embedded migration
/// in version order. Unlike [`embedded_migrations_fingerprint`] this is
/// content-level: it pins each migration's SQL body, so an in-place DDL edit
/// (e.g. renaming a table inside a same-named file) breaks the golden test.
/// This is the guard the D0 schema freeze relies on; the identity-only
/// fingerprint cannot catch a same-name body edit.
///
/// The SQL *text* is deterministic even where a value is generated at run
/// time (`randomblob(16)`): the literal string is hashed, not the runtime
/// bytes.
#[cfg(any(test, feature = "__test-helpers"))]
pub fn embedded_migrations_sql_fingerprint() -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut migrations = migrations::runner().get_migrations().clone();
    migrations.sort_by_key(|m| m.version());
    let mut hasher = Sha256::new();
    for m in &migrations {
        hasher.update((m.version() as u32).to_be_bytes());
        hasher.update([0u8]);
        hasher.update(m.name().as_bytes());
        hasher.update([0u8]);
        let sql = m
            .sql()
            .expect("embedded migrations always carry rendered SQL");
        hasher.update(sql.as_bytes());
        hasher.update([0u8]);
    }
    hasher.finalize().into()
}

/// Rendered SQL of every embedded migration paired with its version, in
/// version order. The retired-name guard needs the version to skip the
/// pre-rename history, where a retired table name is correct.
#[cfg(any(test, feature = "__test-helpers"))]
pub fn embedded_migrations_sql_by_version() -> Vec<(i32, String)> {
    let mut migrations = migrations::runner().get_migrations().clone();
    migrations.sort_by_key(|m| m.version());
    migrations
        .iter()
        .map(|m| {
            (
                m.version(),
                m.sql()
                    .expect("embedded migrations always carry rendered SQL")
                    .to_string(),
            )
        })
        .collect()
}

/// Rendered SQL of every embedded migration, in version order. Used by the
/// schema-freeze grep guard to scan for retired table names.
#[cfg(any(test, feature = "__test-helpers"))]
pub fn embedded_migrations_sql() -> Vec<String> {
    let mut migrations = migrations::runner().get_migrations().clone();
    migrations.sort_by_key(|m| m.version());
    migrations
        .iter()
        .map(|m| {
            m.sql()
                .expect("embedded migrations always carry rendered SQL")
                .to_string()
        })
        .collect()
}

/// Undo V022 and the migrations after it, so the next [`run`] replays them
/// over the current rows. That includes every request column of `contacts`
/// (V024 and whatever later migration added one); the requests in them are
/// lost, so only a database with no contact requests rewinds without loss.
/// The `P2pqkh` addresses of V025, the key exchange books of V026 and the
/// pending operations of V029 are lost with their tables too, along with the
/// asset lock recipient and minimum payout columns, V031's DashPay
/// backfill, outbound-account marker and contact shielded address columns,
/// V033's Platform-address recipient column, V035's retired contact pools and
/// V037's first-seen times.
#[cfg(test)]
pub(crate) fn rewind_to_v021(conn: &rusqlite::Connection) {
    use crate::sqlite::schema::contacts::RequestSide;
    use rusqlite::limits::Limit;

    let request_columns: String = [RequestSide::Outgoing, RequestSide::Incoming]
        .iter()
        .flat_map(|side| side.columns().iter())
        .map(|column| format!("ALTER TABLE contacts DROP COLUMN {column}; "))
        .collect();
    // Dropping a column rewrites every row, also one over the limit that a test set.
    let limit = conn
        .set_limit(Limit::SQLITE_LIMIT_LENGTH, i32::MAX)
        .unwrap();
    conn.execute_batch(&format!(
        "ALTER TABLE core_transactions DROP COLUMN first_seen; \
         DROP TABLE core_address_pool_retired; \
         DROP TABLE core_transaction_inputs; DROP TABLE core_transaction_record_originals; \
         ALTER TABLE asset_locks DROP COLUMN minimum_recipient_credits; \
         DROP TRIGGER asset_locks_identity_recipient_immutable; \
         ALTER TABLE asset_locks DROP COLUMN identity_recipient; \
         DROP TABLE core_locked_outpoints; \
         DROP TRIGGER asset_locks_platform_address_recipients_immutable; \
         ALTER TABLE asset_locks DROP COLUMN platform_address_recipients; \
         DROP TABLE platform_p2pqkh_addresses; \
         DROP TABLE private_contact_requests_v2; DROP TABLE key_exchange_channel_counters; \
         DROP TABLE key_exchange_tag_keys; DROP TABLE exchange_document_cursors; \
         DROP TABLE key_exchange_read_heights; \
         DROP TABLE key_exchange_cursors; DROP TABLE key_exchanges; \
         DROP TRIGGER cascade_outbox_on_wallet_delete; \
         DROP TABLE outbox_attempts; DROP TABLE outbox_gates; DROP TABLE outbox_operations; \
         ALTER TABLE core_sync_state DROP COLUMN dashpay_backfill_rewound_from; \
         ALTER TABLE core_sync_state DROP COLUMN dashpay_backfill_floor; \
         ALTER TABLE account_registrations DROP COLUMN dashpay_covered_from; \
         ALTER TABLE contacts DROP COLUMN external_account_reference; \
         ALTER TABLE contacts DROP COLUMN contact_shielded_address; \
         {request_columns}\
         DELETE FROM refinery_schema_history WHERE version >= 22;",
    ))
    .unwrap();
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, limit).unwrap();
}

/// A migrated in-memory database holding one testnet wallet born at 0.
#[cfg(test)]
pub(crate) fn wallet_db(wallet_id: &[u8; 32]) -> rusqlite::Connection {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    run(&mut conn).unwrap();
    insert_test_wallet(&conn, wallet_id, 0);
    conn
}

/// A [`wallet_db`] whose one unspent row has a script over the connection's
/// length cap, so reading the column itself fails: only a length-only
/// pre-read reports it as oversize. Returns the row's outpoint.
#[cfg(test)]
pub(crate) fn oversize_script_db(
    wallet_id: &[u8; 32],
) -> (rusqlite::Connection, dashcore::OutPoint) {
    use crate::sqlite::conn::SQLITE_MAX_BLOB_BYTES;

    let conn = wallet_db(wallet_id);
    let outpoint = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([0x42; 32]), 0);
    conn.execute(
        "INSERT INTO core_utxos (wallet_id, outpoint, value, script, spent) \
         VALUES (?1, ?2, 0, ?3, 0)",
        rusqlite::params![
            &wallet_id[..],
            crate::sqlite::schema::blob::encode_outpoint(&outpoint).unwrap(),
            vec![0u8; SQLITE_MAX_BLOB_BYTES as usize + 1]
        ],
    )
    .unwrap();
    conn.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
        SQLITE_MAX_BLOB_BYTES,
    )
    .unwrap();
    (conn, outpoint)
}

#[cfg(test)]
pub(crate) fn insert_test_wallet(conn: &rusqlite::Connection, wallet_id: &[u8; 32], birth: i64) {
    conn.execute(
        "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', ?2)",
        rusqlite::params![&wallet_id[..], birth],
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params, Connection};

    /// Refinery orders migrations by integer version and, with the default
    /// `abort_missing`, refuses to open a database whose history already
    /// holds a higher version than an unapplied embedded one. CI only
    /// migrates fresh databases, so neither a reused number nor a migration
    /// slotted below an already-shipped one fails there. Requiring the
    /// versions to be exactly `1..=N` forces every new migration to take
    /// "highest on the base branch + 1", which turns both mistakes into a
    /// failure as soon as the branch is merged with its base.
    #[test]
    fn embedded_migration_versions_are_unique_and_contiguous() {
        let mut versions: Vec<i32> = embedded_migrations().into_iter().map(|(v, _)| v).collect();
        versions.sort_unstable();
        let expected: Vec<i32> = (1..=versions.len() as i32).collect();
        assert_eq!(
            versions, expected,
            "migration versions must be unique and contiguous from V001; \
             renumber the new migration to the highest version on the base branch + 1"
        );
    }

    #[test]
    fn should_migrate_existing_asset_locks_without_a_recipient_minimum() {
        let mut conn = Connection::open_in_memory().unwrap();
        runner()
            .set_target(refinery::Target::Version(27))
            .run(&mut conn)
            .unwrap();
        let wallet = [1u8; 32];
        insert_test_wallet(&conn, &wallet, 0);
        conn.execute(
            "INSERT INTO asset_locks (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, lifecycle_blob)
             VALUES (?1, zeroblob(36), 'built', 0, 0, 220112, X'CAFE')",
            params![wallet.as_slice()],
        ).unwrap();
        run(&mut conn).unwrap();
        let row: (Option<i64>, Vec<u8>) = conn
            .query_row(
                "SELECT minimum_recipient_credits, lifecycle_blob FROM asset_locks",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(row, (None, vec![0xca, 0xfe]));
    }

    /// V033 over a populated V032 database: the row reads back with no
    /// recipients and keeps what the earlier columns hold; the column then
    /// takes only a 1..=8192-byte blob, and a stored record never changes.
    #[test]
    fn should_migrate_existing_asset_locks_without_platform_address_recipients() {
        let mut conn = Connection::open_in_memory().unwrap();
        runner()
            .set_target(refinery::Target::Version(32))
            .run(&mut conn)
            .unwrap();
        let wallet = [1u8; 32];
        insert_test_wallet(&conn, &wallet, 0);
        conn.execute(
            "INSERT INTO asset_locks (wallet_id, outpoint, status, account_index, identity_index, amount_duffs, lifecycle_blob, minimum_recipient_credits)
             VALUES (?1, zeroblob(36), 'built', 0, 0, 220112, X'CAFE', 7000)",
            params![wallet.as_slice()],
        ).unwrap();
        run(&mut conn).unwrap();
        let row: (Option<Vec<u8>>, Option<i64>, Vec<u8>) = conn
            .query_row(
                "SELECT platform_address_recipients, minimum_recipient_credits, lifecycle_blob FROM asset_locks",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, (None, Some(7000), vec![0xca, 0xfe]));

        let set = |value: &str| {
            conn.execute(
                &format!("UPDATE asset_locks SET platform_address_recipients = {value}"),
                [],
            )
        };
        for refused in ["zeroblob(0)", "zeroblob(8193)", "'text'", "7"] {
            assert!(set(refused).is_err(), "{refused} must be refused");
        }
        set("zeroblob(8192)").unwrap();
        set("zeroblob(8192)").unwrap();
        assert!(set("X'01'").is_err(), "a stored record must not change");
        assert!(set("NULL").is_err(), "a stored record must not be cleared");
    }

    /// V034 over a populated V033 database: every row of a wallet survives
    /// unchanged, a second identity can then hold the same document, and
    /// deleting the wallet still deletes its rows.
    #[test]
    fn should_keep_every_dpns_name_row_when_keying_them_by_identity() {
        let mut conn = Connection::open_in_memory().unwrap();
        runner()
            .set_target(refinery::Target::Version(33))
            .run(&mut conn)
            .unwrap();
        let wallet = [1u8; 32];
        insert_test_wallet(&conn, &wallet, 0);
        let insert = |conn: &Connection, document: u8, identity: u8, sold_to: Option<u8>| {
            conn.execute(
                "INSERT INTO dpns_name_states
                     (wallet_id, document_id, identity_id, label, normalized_label,
                      normalized_parent_domain, price, status, counterparty_id, created_at_ms,
                      updated_at_ms, transferred_at_ms, last_synced_at_ms)
                 VALUES (?1, ?2, ?3, 'Alice', 'a11ce', 'dash', 5, ?4, ?5, 11, 12, 13, 14)",
                params![
                    wallet.as_slice(),
                    [document; 32].as_slice(),
                    [identity; 32].as_slice(),
                    if sold_to.is_some() { "sold" } else { "owned" },
                    sold_to.map(|buyer| [buyer; 32].to_vec()),
                ],
            )
        };
        insert(&conn, 2, 7, None).unwrap();
        insert(&conn, 3, 7, Some(9)).unwrap();
        assert!(insert(&conn, 3, 9, None).is_err(), "the old key");
        let rows = |conn: &Connection| -> Vec<Vec<rusqlite::types::Value>> {
            conn.prepare(
                "SELECT wallet_id, document_id, identity_id, label, normalized_label,
                        normalized_parent_domain, price, status, counterparty_id, created_at_ms,
                        updated_at_ms, transferred_at_ms, last_synced_at_ms
                 FROM dpns_name_states ORDER BY document_id, identity_id",
            )
            .unwrap()
            .query_map([], |row| (0..13).map(|column| row.get(column)).collect())
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        };
        let before = rows(&conn);

        run(&mut conn).unwrap();

        assert_eq!(rows(&conn), before);
        insert(&conn, 3, 9, None).unwrap();
        assert_eq!(rows(&conn).len(), 3);
        assert!(insert(&conn, 3, 9, None).is_err(), "one row per identity");
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        conn.execute("DELETE FROM wallets", []).unwrap();
        assert!(rows(&conn).is_empty());
    }

    /// V035 over a file whose downstream build already made the table: it is
    /// the same table, and its rows stay.
    #[test]
    fn should_adopt_an_existing_table_of_retired_contact_pools() {
        let schema = |conn: &Connection| -> Vec<String> {
            conn.prepare(
                "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL
                 AND tbl_name = 'core_address_pool_retired' ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        };
        let mut fresh = Connection::open_in_memory().unwrap();
        run(&mut fresh).unwrap();
        let made = schema(&fresh);
        assert_eq!(made.len(), 2, "the table and its index");

        let mut conn = Connection::open_in_memory().unwrap();
        runner()
            .set_target(refinery::Target::Version(34))
            .run(&mut conn)
            .unwrap();
        let wallet = [1u8; 32];
        insert_test_wallet(&conn, &wallet, 0);
        for sql in &made {
            conn.execute_batch(sql).unwrap();
        }
        conn.execute(
            "INSERT INTO core_address_pool_retired
                 (wallet_id, account_type, account_index, account_xpub, pool_type,
                  address_index, script, used)
             VALUES (?1, 'dashpay_external', 0, X'01', 2, 0, X'02', 1)",
            params![wallet.as_slice()],
        )
        .unwrap();

        run(&mut conn).unwrap();

        assert_eq!(schema(&conn), made);
        let used: bool = conn
            .query_row("SELECT used FROM core_address_pool_retired", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!(used);
    }

    /// V036 over stored contact requests, which have no salt to tell the identity's own by: they
    /// go, with where their reading had got to, so that the next sync reads them again. What was
    /// read of the exchanges and of other types stays. No request is stored without both columns.
    #[test]
    fn should_have_contact_requests_through_key_exchanges_read_again() {
        let mut conn = Connection::open_in_memory().unwrap();
        runner()
            .set_target(refinery::Target::Version(35))
            .run(&mut conn)
            .unwrap();
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute_batch(
            "INSERT INTO key_exchanges
                 (owner_id, initiator_id, exchange_id, recipient_id, initiator_key_id,
                  recipient_key_id, bucket, position, block_height, block_time_ms, wrapped_secret)
             VALUES (zeroblob(32), zeroblob(32), zeroblob(32), randomblob(32), 1, 5, 7, 0, 10, 11,
                 zeroblob(61));",
        )
        .unwrap();
        let dashpay = dpp::system_data_contracts::SystemDataContract::Dashpay
            .id()
            .to_buffer();
        // Another contract may name a type the same
        let kept = [(dashpay, "note"), ([7; 32], "privateContactRequestV2")];
        let read = [(dashpay, "privateContactRequestV2"), kept[0], kept[1]];
        for (contract_id, type_name) in read {
            conn.execute(
                "INSERT INTO key_exchange_channel_counters
                     (owner_id, initiator_id, exchange_id, contract_id, document_type_name,
                      writer_id, bucket, highest_opened)
                 VALUES (zeroblob(32), zeroblob(32), zeroblob(32), ?1, ?2, zeroblob(32), 7, 3)",
                params![contract_id, type_name],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO exchange_document_cursors
                     (owner_id, contract_id, document_type_name, bucket, next_position)
                 VALUES (zeroblob(32), ?1, ?2, 7, 4)",
                params![contract_id, type_name],
            )
            .unwrap();
        }
        let insert = |conn: &Connection, columns: &str, values: &str| {
            conn.execute(
                &format!(
                    "INSERT INTO private_contact_requests_v2
                         (owner_id, bucket, position, initiator_id, exchange_id, writer_id,
                          counter, block_height, block_time_ms, rejected_reason, entry_hash
                          {columns})
                     VALUES (zeroblob(32), 7, 0, zeroblob(32), zeroblob(32), zeroblob(32), 0, 10,
                         11, 'not a request', zeroblob(32) {values})"
                ),
                [],
            )
        };
        insert(&conn, "", "").unwrap();

        run(&mut conn).unwrap();

        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        };
        assert_eq!(count("private_contact_requests_v2"), 0);
        assert_eq!(count("key_exchanges"), 1);
        for table in ["key_exchange_channel_counters", "exchange_document_cursors"] {
            assert_eq!(count(table), 2, "{table}");
            for (contract_id, type_name) in kept {
                let rows: i64 = conn
                    .query_row(
                        &format!(
                            "SELECT count(*) FROM {table}
                                 WHERE contract_id = ?1 AND document_type_name = ?2"
                        ),
                        params![contract_id, type_name],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(rows, 1, "{type_name} in {table}");
            }
        }
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        assert!(insert(&conn, "", "").is_err());
        assert!(insert(&conn, ", entry_salt", ", zeroblob(16)").is_err());
        insert(
            &conn,
            ", entry_salt, payload_hash",
            ", zeroblob(16), zeroblob(32)",
        )
        .unwrap();
    }

    #[test]
    fn schema_history_guard_rejects_timestamps_refinery_rejects() {
        for applied_on in ["2024-01-01T00:00:00−00:00", "2024-01-01T00:00:60Z"] {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(
                "CREATE TABLE refinery_schema_history (
                    applied_on TEXT NOT NULL,
                    checksum TEXT NOT NULL
                )",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO refinery_schema_history (applied_on, checksum) VALUES (?1, '0')",
                params![applied_on],
            )
            .unwrap();

            assert!(matches!(
                assert_schema_history_well_formed(&conn),
                Err(WalletStorageError::SchemaHistoryMalformed { .. })
            ));
        }
    }

    /// The helper returns false on a brand-new in-memory DB (no
    /// `refinery_schema_history`), and true after the table is created.
    #[test]
    fn has_schema_history_distinguishes_fresh_vs_migrated() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(
            !has_schema_history(&conn).unwrap(),
            "fresh in-memory DB has no schema-history table"
        );
        conn.execute(
            "CREATE TABLE refinery_schema_history (version INTEGER PRIMARY KEY)",
            [],
        )
        .unwrap();
        assert!(
            has_schema_history(&conn).unwrap(),
            "schema-history table is present after creation"
        );
    }

    fn table_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |_| Ok(()),
        )
        .is_ok()
    }

    fn column_exists(conn: &Connection, table: &str, column: &str) -> bool {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        cols.iter().any(|c| c == column)
    }

    /// The initial schema (V001) creates the DashPay sync-correctness
    /// objects directly — the `contacts.payment_channel_broken` column and
    /// the `ignored_senders` table. V001-V007 are published and immutable;
    /// this test pins that these objects survive the full migration set.
    #[test]
    fn v001_creates_dashpay_sync_schema() {
        let mut conn = Connection::open_in_memory().unwrap();
        run(&mut conn).unwrap();

        assert!(
            table_exists(&conn, "ignored_senders"),
            "V001 must create the ignored-senders table"
        );
        assert!(
            column_exists(&conn, "contacts", "payment_channel_broken"),
            "V001 must create the contacts.payment_channel_broken column"
        );
    }
}
