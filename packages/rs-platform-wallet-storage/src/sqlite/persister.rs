//! [`SqlitePersister`] — the canonical `PlatformWalletPersistence` impl.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use rusqlite::{Connection, OptionalExtension};

use dashcore::{Address, OutPoint, Txid};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::AddressPoolType;
use platform_wallet::changeset::{
    ChainTruncation, ClientStartState, ClientWalletStartState, Merge, PersistenceCapabilities,
    PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use platform_wallet::outbox::store::OutboxStoreError;
use platform_wallet::wallet::identity::ManagedIdentity;
use platform_wallet::wallet::platform_wallet::WalletId;

use crate::parent_permissions::warn_on_insecure_ancestors;
use crate::sqlite::backup::{self, BackupKind};
use crate::sqlite::config::{LoadPolicy, SqlitePersisterConfig, Synchronous};
use crate::sqlite::error::{AutoBackupOperation, WalletStorageError};
use crate::sqlite::load_ctx::{LoadCtx, LoadDegradation, LoadSite};
use crate::sqlite::outbox::{self, SqliteOutboxStore};
use crate::sqlite::rehydrate::{
    apply_persisted_core_state_with_stale_contacts, build_wallet,
    extend_funding_pools_past_locks_on_chain,
};
use crate::sqlite::reports::DeleteWalletReport;
use crate::sqlite::schema;
use crate::sqlite::schema::asset_locks::IdentityRecipientAssignment;
use crate::sqlite::schema::core_pool::{StaleContact, StaleContactAddresses};
use crate::sqlite::schema::unconfirmed_sends::UnconfirmedSends;
use crate::sqlite::util::permissions::{
    apply_secure_permissions, create_owner_only_dirs, precreate_secure,
};
use crate::sqlite::util::safe_cast;

/// Persisted-but-not-rehydrated areas, surfaced in the structured
/// `tracing::info!` summary on every `load()`.
///
/// - `token_balances`: written by the `token_balances` slot but not read
///   back by `load()` (no reader wired in yet).
/// - `dashpay::overlay`: the `dashpay_profiles` /
///   `dashpay_payments_overlay` tables are a write-only indexed overlay;
///   DashPay state rehydrates from the identities blob, not these tables.
/// - `pending_contact_crypto`: the deferred contact-crypto queue is written
///   on the production path and has no production reader, so a restart
///   abandons it. Listed so the loss is at least COUNTED; wiring a reader is
///   a behaviour change, not an accounting one.
/// - `invitations`: deliberately not rehydrated — the Swift SwiftData mirror
///   is the UI's source — which is precisely what this list is for.
pub(crate) const LOAD_UNIMPLEMENTED: &[&str] = &[
    "token_balances",
    "dashpay::overlay",
    "pending_contact_crypto",
    "invitations",
];

/// Tables backing [`LOAD_UNIMPLEMENTED`], probed for a row count so a
/// `load()` can report how much persisted state it did not rehydrate.
/// Compile-time constants, never caller input, so splicing them into the
/// probe SQL is safe.
const LOAD_UNIMPLEMENTED_TABLES: &[&str] = &[
    "token_balances",
    "dashpay_profiles",
    "dashpay_payments_overlay",
    "pending_contact_crypto",
    "invitations",
];

/// The all-zero `WalletId` reserved as the storage spelling of "owned by
/// no wallet": every scope-aware reader and writer maps it to a NULL
/// `wallet_id`. It is never a real wallet id.
const UNOWNED_SCOPE: WalletId = [0u8; 32];

/// Outcome of a `prune_backups` call.
///
/// Invariant: `kept == total_eligible - removed.len()`; a file is `kept`
/// if the policy retained it OR `remove_file` failed (so `failed_removals`
/// is a subset of `kept`). Either way it's still on disk.
#[derive(Debug)]
pub struct PruneReport {
    /// Unlinked paths, oldest-first by filename timestamp.
    pub removed: Vec<PathBuf>,
    /// Count still on disk (`total_eligible - removed.len()`), including
    /// every `failed_removals` entry.
    pub kept: usize,
    /// Files we couldn't remove, paired with the `io::Error`. Returned in
    /// `Ok(report)` so the caller can re-invoke to retry the stragglers.
    pub failed_removals: Vec<(PathBuf, std::io::Error)>,
}

/// Retention policy for `prune_backups`.
///
/// `keep_last_n` is a **floor**: the N newest backups are always kept even
/// if `max_age` would evict them, so a policy setting both can never delete
/// everything. `keep_last_n = None` gives no floor (age-only may prune
/// all); `default()` (both `None`) keeps every file.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetentionPolicy {
    pub keep_last_n: Option<usize>,
    pub max_age: Option<std::time::Duration>,
}

impl RetentionPolicy {
    pub fn keep_last(n: usize) -> Self {
        Self {
            keep_last_n: Some(n),
            max_age: None,
        }
    }
    pub fn older_than(d: std::time::Duration) -> Self {
        Self {
            keep_last_n: None,
            max_age: Some(d),
        }
    }
}

/// Apply retention to a directory of backup files without opening a
/// database.
///
/// For tooling that holds no persister — the maintenance CLI's `prune`
/// subcommand is the intended caller. **This carries no recovery-mode
/// gate.** Whenever a [`SqlitePersister`] is open, call
/// [`SqlitePersister::prune_backups`] instead: it refuses in
/// [`LoadPolicy::Recovery`](crate::LoadPolicy), so a user rescuing a
/// damaged database cannot shrink their own rollback set.
///
/// # Errors
///
/// [`WalletStorageError::Io`] when `dir` cannot be read. Per-file removal
/// failures are collected into [`PruneReport::failed_removals`] instead.
pub fn prune_backups_in(
    dir: &Path,
    policy: RetentionPolicy,
) -> Result<PruneReport, WalletStorageError> {
    backup::prune(dir, policy)
}

/// Canonicalized paths held by a live [`SqlitePersister`] in this process.
/// Refusing a second in-process open ([`WalletStorageError::AlreadyOpen`])
/// keeps one connection, and so one order of writes, per database; cross-process
/// peers are handled by SQLite's own EXCLUSIVE locking.
fn open_path_registry() -> &'static Mutex<HashSet<PathBuf>> {
    static REGISTRY: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Insert `path`, returning [`WalletStorageError::AlreadyOpen`] if held.
/// Recover from a poisoned registry mutex rather than wedging every open.
fn register_open_path(path: PathBuf) -> Result<(), WalletStorageError> {
    let mut set = open_path_registry()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if set.contains(&path) {
        return Err(WalletStorageError::AlreadyOpen { path });
    }
    set.insert(path);
    Ok(())
}

/// Registry key for the database at `path`, whose parent is `parent`.
///
/// The canonical parent joined with the file name, NOT `canonicalize(path)`:
/// the claim is taken before the database is created, and `Path::canonicalize`
/// cannot resolve a path that does not exist yet, so keying on the whole path
/// would hand two spellings of one not-yet-created database two different keys.
/// Both callers verify `parent` exists first. A symlinked database is refused
/// by `precreate_secure`, so for every path that actually opens this equals
/// `canonicalize(path)`.
fn registry_key(path: &Path, parent: &Path) -> PathBuf {
    match (parent.canonicalize(), path.file_name()) {
        (Ok(dir), Some(name)) => dir.join(name),
        _ => path.to_path_buf(),
    }
}

/// A live claim in the open-path registry, released on drop unless the
/// persister takes it over.
///
/// Claiming EARLY is what closes the window in which two concurrent opens both
/// compute their pending-migration list from the same pre-migration history and
/// both apply it; releasing on drop is what keeps a failed open from leaving a
/// claim nobody will ever remove. The two properties are independent, and the
/// guard is what lets the code have both.
struct OpenPathClaim {
    path: PathBuf,
    armed: bool,
}

impl OpenPathClaim {
    /// Claim `path`, or fail with [`WalletStorageError::AlreadyOpen`].
    fn claim(path: PathBuf) -> Result<Self, WalletStorageError> {
        register_open_path(path.clone())?;
        Ok(Self { path, armed: true })
    }

    /// Hand the claimed path to the persister that will hold it; the guard
    /// stops releasing it, and the persister's `Drop` takes over.
    fn into_held_path(mut self) -> PathBuf {
        self.armed = false;
        std::mem::take(&mut self.path)
    }
}

impl Drop for OpenPathClaim {
    fn drop(&mut self) {
        if self.armed {
            release_open_path(&self.path);
        }
    }
}

/// Remove `path` from the open-path registry on persister drop.
fn release_open_path(path: &Path) {
    let mut set = open_path_registry()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    set.remove(path);
}

/// `true` if `path` is held open by a live [`SqlitePersister`] in this
/// process. Callers pass a canonicalized path (matching how `open()`
/// registers it).
fn is_path_open(path: &Path) -> bool {
    open_path_registry()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .contains(path)
}

/// SQLite-backed `PlatformWalletPersistence`.
pub struct SqlitePersister {
    config: SqlitePersisterConfig,
    /// Canonicalized DB path held in the process-wide open-path registry.
    /// Removed from the registry when this persister drops.
    registered_path: PathBuf,
    // Single connection serializes reads through the write lock —
    // acceptable for the current per-wallet workload; a read-only pool is
    // the planned follow-up if read contention becomes measurable.
    conn: Arc<Mutex<Connection>>,
    /// What the most recent `load()` tolerated. Replaced per `load()`, so
    /// a repaired database that reloads clean reports clean.
    last_load_degradation: Mutex<LoadDegradation>,
    /// The pending operation store of this database, once it was asked for.
    /// One per persister: opening it drops what was recorded and never
    /// dispatched, which a second one would do to the first one's records.
    pending_operations: Mutex<Option<Arc<SqliteOutboxStore>>>,
    /// Test-only one-shot failure of the next changeset written.
    #[cfg(any(test, feature = "__test-helpers"))]
    primed_store_error: Mutex<Option<WalletStorageError>>,
}

impl SqlitePersister {
    /// Open or create the SQLite DB at `config.path`. Applies pragmas,
    /// asserts integrity on a pre-existing DB, runs migrations,
    /// optionally takes a pre-migration auto-backup.
    ///
    /// # Errors
    ///
    /// - [`WalletStorageError::ConfigInvalid`] — rejected
    ///   [`SqlitePersisterConfig`] field (e.g. `synchronous = Off`).
    /// - [`WalletStorageError::Io`] (kind `NotFound`) — the parent of
    ///   `config.path` does not exist. The persister refuses to create
    ///   parent directories silently.
    /// - [`WalletStorageError::ForeignKeysNotEnforced`] — the linked
    ///   SQLite build silently ignores `PRAGMA foreign_keys = ON`
    ///   (no FK support compiled in).
    /// - [`WalletStorageError::SchemaVersionUnsupported`] — the DB
    ///   carries a `refinery_schema_history` row beyond what this
    ///   binary can apply. Symmetric with `restore_from`'s gate.
    /// - [`WalletStorageError::IntegrityCheckFailed`] —
    ///   `PRAGMA integrity_check` on the pre-existing DB returned a
    ///   non-`ok` report. Raised BEFORE migrations alter the file so
    ///   corruption is never silently migrated.
    /// - [`WalletStorageError::Migration`] — refinery failed mid-run.
    /// - [`WalletStorageError::AutoBackupDirUnwritable`] /
    ///   [`WalletStorageError::AutoBackupDisabled`] — the
    ///   pre-migration auto-backup couldn't materialise.
    pub fn open(config: SqlitePersisterConfig) -> Result<Self, WalletStorageError> {
        // Log every open failure where it surfaces — this is the crate's
        // highest-stakes boundary (on-disk corruption, forward-incompatible
        // schema, mid-run migration failure, in-process double-open) and the
        // caller only sees the returned `Err`, not why it happened.
        // `AlreadyOpen` is the one benign race (the loser retries once the
        // winner drops), so it warns rather than errors.
        let path = config.path.clone();
        Self::open_inner(config).inspect_err(|e| match e {
            WalletStorageError::AlreadyOpen { .. } => tracing::warn!(
                path = %path.display(),
                error_kind = e.error_kind_str(),
                "SqlitePersister open refused: database already open in this process"
            ),
            _ => tracing::error!(
                path = %path.display(),
                error_kind = e.error_kind_str(),
                error = %e,
                "SqlitePersister failed to open database"
            ),
        })
    }

    fn open_inner(config: SqlitePersisterConfig) -> Result<Self, WalletStorageError> {
        validate_config(&config)?;
        let parent = config
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !parent.exists() {
            return Err(WalletStorageError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("database parent directory not found: {}", parent.display()),
            )));
        }
        warn_on_insecure_ancestors("database", parent);

        // Claim the path BEFORE anything touches the file. The registry exists
        // to stop two handles diverging, and the most destructive thing an
        // unguarded second open does is re-run migrations the first has not
        // committed yet. The guard releases the claim on every error path out
        // of this function, so a failed open still leaves no stale claim.
        let claim = OpenPathClaim::claim(registry_key(&config.path, parent))?;

        // Pre-create owner-only (0600) with O_EXCL before rusqlite opens:
        // no umask window, and a planted symlink makes the create fail
        // rather than redirect (no chmod-by-path TOCTOU). No-op if it
        // already exists.
        precreate_secure(&config.path)?;

        // Open + apply pragmas before checking pending migrations so the
        // integrity probe sees the configured journal mode / busy timeout.
        let mut conn =
            crate::sqlite::conn::open_conn(&config.path, crate::sqlite::conn::Access::ReadWrite)?;
        // Re-tighten to 0600 and sweep the WAL/SHM sidecars SQLite created.
        apply_secure_permissions(&config.path)?;
        apply_pragmas(&mut conn, &config)?;

        // `schema_history` presence is the pre-existing-vs-brand-new
        // signal; query errors propagate rather than masking as "none".
        let had_schema_history = crate::sqlite::migrations::has_schema_history(&conn)?;
        // Integrity-check a pre-existing DB BEFORE migrations alter it,
        // else a corrupt DB gets backed up and migrated in one pass,
        // making the pre-migration auto-backup useless for rollback.
        if had_schema_history {
            crate::sqlite::backup::run_integrity_check(&conn, |report| {
                WalletStorageError::IntegrityCheckFailed { report }
            })?;
        }
        // Refuse a newer-binary DB: refinery's run() no-ops at
        // pending==0, after which blob decoders would read forward-schema
        // bytes. Then assert the wallet application_id and a well-formed
        // schema_history BEFORE refinery, so a foreign or
        // corrupted-but-integrity-valid DB fails typed instead of being
        // migrated in place or panicking the runner.
        if had_schema_history {
            crate::sqlite::migrations::assert_schema_version_supported(&conn)?;
            crate::sqlite::conn::assert_wallet_application_id_or_legacy(&conn)?;
            crate::sqlite::migrations::assert_schema_history_well_formed(&conn)?;
        } else if crate::sqlite::migrations::db_has_objects(&conn)? {
            // A pre-existing file with schema objects but NO refinery history is
            // a foreign (non-wallet) SQLite DB. Migrating it in place would graft
            // wallet tables onto someone else's schema; reject via the
            // application_id gate (a foreign DB never carries our magic) instead.
            crate::sqlite::conn::assert_wallet_application_id(&conn)?;
        }
        let pending = crate::sqlite::migrations::embedded_migrations();
        let pending_count = if had_schema_history {
            count_pending(&mut conn, &pending)?
        } else {
            pending.len()
        };

        if pending_count > 0 && had_schema_history {
            let from = current_schema_version(&conn)?.unwrap_or(0);
            let to = pending.iter().map(|(v, _)| *v).max().unwrap_or(from);
            let db_stem = backup::sanitize_db_stem(&config.path);
            run_auto_backup(
                &conn,
                config.auto_backup_dir.as_deref(),
                BackupKind::PreMigration {
                    db_stem: &db_stem,
                    from,
                    to,
                },
                AutoBackupOperation::OpenMigration,
            )?;
        }

        let _report = crate::sqlite::migrations::run_for_open(&mut conn, config.load_policy)?;

        // The open succeeded, so the claim passes to the persister, whose
        // `Drop` releases it.
        let registered_path = claim.into_held_path();

        Ok(Self {
            config,
            registered_path,
            conn: Arc::new(Mutex::new(conn)),
            last_load_degradation: Mutex::new(LoadDegradation::default()),
            pending_operations: Mutex::new(None),
            #[cfg(any(test, feature = "__test-helpers"))]
            primed_store_error: Mutex::new(None),
        })
    }

    /// Refuse a mutating `operation` while this persister is in
    /// [`LoadPolicy::Recovery`].
    ///
    /// Recovery serves a degraded projection of the persisted rows, so
    /// every write would risk committing the tolerated view over the good
    /// data. The exit from recovery mode is
    /// [`restore_from`](Self::restore_from) followed by a reopen under
    /// [`LoadPolicy::Strict`], not a write from inside it.
    ///
    /// # Errors
    ///
    /// [`WalletStorageError::ReadOnlyRecoveryMode`] naming `operation`.
    pub(crate) fn ensure_writable(
        &self,
        operation: &'static str,
    ) -> Result<(), WalletStorageError> {
        // One predicate for enforcement and for the capability the manager
        // reads before its own housekeeping writes.
        if self.refuses_writes() {
            return Err(WalletStorageError::ReadOnlyRecoveryMode { operation });
        }
        Ok(())
    }

    /// The pending operation store of this database: where a wallet manager
    /// built over this persister keeps the operations it sent and does not
    /// know the outcome of
    /// (`PlatformWalletManager::with_pending_operation_store`), so that they
    /// are still known after a restart.
    ///
    /// Every call returns the same store. The first one opens it, which
    /// drops the operations an earlier process recorded and never
    /// dispatched and the closed ones past their retention. Its writes are
    /// synced to disk before they return, whatever
    /// [`SqlitePersisterConfig::synchronous`] is. [`delete_wallet`] removes
    /// the wallet's pending operations with the rest of its rows.
    ///
    /// The store uses this persister's connection and does not keep the
    /// database open: once the persister is dropped, every call of the store
    /// answers [`OutboxStoreError::Storage`].
    ///
    /// # Errors
    ///
    /// [`OutboxStoreError::Storage`] in [`LoadPolicy::Recovery`], which
    /// writes nothing, and when the database refuses the opening write.
    ///
    /// [`delete_wallet`]: Self::delete_wallet
    pub fn pending_operation_store(&self) -> Result<Arc<SqliteOutboxStore>, OutboxStoreError> {
        let refused = |error: WalletStorageError| OutboxStoreError::Storage(error.to_string());
        self.ensure_writable("pending_operation_store")
            .map_err(refused)?;
        let mut opened = self
            .pending_operations
            .lock()
            .map_err(|_| refused(WalletStorageError::LockPoisoned))?;
        if let Some(store) = opened.as_ref() {
            return Ok(Arc::clone(store));
        }
        let store = Arc::new(SqliteOutboxStore::open(
            Arc::downgrade(&self.conn),
            self.config.synchronous,
        )?);
        *opened = Some(Arc::clone(&store));
        Ok(store)
    }

    /// What the most recent [`load`](PlatformWalletPersistence::load)
    /// tolerated instead of returning as an error.
    ///
    /// Per-load, not cumulative: each `load()` replaces the snapshot, so a
    /// database restored from a backup and reloaded clean reports clean. A
    /// `load()` that returns `Err` leaves it empty — the error is the
    /// verdict there, not a partial tally.
    /// [`load_unowned_identities`](Self::load_unowned_identities) and
    /// [`asset_lock_status`](Self::asset_lock_status) *add* into the current
    /// snapshot, so their counts read as "since the last `load()`". Reading
    /// does not clear. The point read
    /// [`get_core_tx_record`](PlatformWalletPersistence::get_core_tx_record)
    /// is the exception: its tolerated drift is logged and never tallied,
    /// because one read per transaction folded into a per-load snapshot
    /// would grow without bound and say nothing about the load.
    ///
    /// Under [`LoadPolicy::Strict`] a non-empty snapshot means only the
    /// never-fatal sites fired — anything else would have failed the load.
    ///
    /// Reachable on the concrete type only: a caller holding
    /// `Arc<dyn PlatformWalletPersistence>` cannot get here, since the
    /// degradation surface is deliberately storage-specific rather than
    /// part of the persistence trait.
    pub fn last_load_degradation(&self) -> LoadDegradation {
        self.last_load_degradation
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Overwrite the degradation snapshot. `load()` calls this twice: once
    /// to clear at entry, once with the finished tally.
    fn replace_load_degradation(&self, degradation: LoadDegradation) {
        *self
            .last_load_degradation
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = degradation;
    }

    /// Fold another read's tally into the current snapshot, for the reads
    /// that run outside `load()` and so must not reset it.
    fn merge_load_degradation(&self, degradation: LoadDegradation) {
        self.last_load_degradation
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .merge(degradation);
    }

    /// `true` when the last `load()` tolerated at least one inconsistency.
    pub fn is_degraded(&self) -> bool {
        self.last_load_degradation
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .degraded
    }

    /// Take a manual online backup. `dest` may be a directory (auto-
    /// named `wallet-<ts>.db`) or a full file path (must not pre-exist).
    ///
    /// Allowed in [`LoadPolicy::Recovery`]: it only reads the source
    /// database, and snapshotting before touching anything is the most
    /// valuable thing a recovery-mode user can do.
    pub fn backup_to(&self, dest: &Path) -> Result<PathBuf, WalletStorageError> {
        let resolved = if dest.is_dir() {
            dest.join(backup::manual_backup_filename())
        } else {
            if dest.exists() {
                return Err(WalletStorageError::BackupDestinationExists {
                    path: dest.to_path_buf(),
                });
            }
            dest.to_path_buf()
        };
        let conn = self.conn()?;
        backup::run_to(&conn, &resolved)?;
        Ok(resolved.canonicalize().unwrap_or(resolved))
    }

    /// Restore a backup over `dest_db_path`. Destination must not be
    /// open in this process. Associated function — no `&self`.
    ///
    /// Takes a pre-restore auto-backup of the live destination
    /// database (when `auto_backup_dir` is `Some`) before persisting
    /// the staged source. Refuses with
    /// [`WalletStorageError::AutoBackupDisabled`] when the directory
    /// is `None`; pass `auto_backup_dir = None` only via the CLI's
    /// `--no-auto-backup` flag (or directly through
    /// [`restore_from_skip_backup`](Self::restore_from_skip_backup)).
    ///
    /// # Cross-process rollback caveat
    ///
    /// The pre-restore auto-backup is taken BEFORE the restore body's
    /// exclusive SQLite lock, so under concurrent cross-process access the
    /// rollback point may miss writes a peer committed in between. Callers
    /// must serialize restore intent across processes.
    ///
    /// # Source trust
    ///
    /// Restore verifies SQLite integrity, wallet application identity, and
    /// schema compatibility, but not backup provenance — and not content
    /// invariants: a source holding two identities in one wallet's derivation
    /// slot is restored as-is and surfaces as a failed `load()` afterwards,
    /// because `store`'s write-path check never sees these bytes. Restore
    /// trusts a valid source file as much as the live database; protect the
    /// backup directory from untrusted replacement or modification.
    pub fn restore_from(
        dest_db_path: &Path,
        src_backup: &Path,
        auto_backup_dir: Option<&Path>,
    ) -> Result<(), WalletStorageError> {
        Self::restore_from_inner(dest_db_path, src_backup, auto_backup_dir, false)
    }

    /// Restore a backup over `dest_db_path` WITHOUT taking a
    /// pre-restore auto-backup.
    ///
    /// Library consumers should prefer [`restore_from`](Self::restore_from)
    /// — it's safe by default. This entry point exists so the CLI's
    /// `--no-auto-backup` flag can deliver on its name regardless of
    /// `auto_backup_dir`. Source validation does not authenticate backup
    /// provenance; the source-trust warning on [`restore_from`](Self::restore_from)
    /// applies here equally.
    pub fn restore_from_skip_backup(
        dest_db_path: &Path,
        src_backup: &Path,
    ) -> Result<(), WalletStorageError> {
        Self::restore_from_inner(dest_db_path, src_backup, None, true)
    }

    fn restore_from_inner(
        dest_db_path: &Path,
        src_backup: &Path,
        auto_backup_dir: Option<&Path>,
        skip_backup: bool,
    ) -> Result<(), WalletStorageError> {
        let parent = dest_db_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        // Refuse to overwrite a database a live persister in this process is
        // still holding open: that handle's connection would silently
        // diverge from the restored bytes. Canonicalize to match how `open()`
        // registers the path (symlinks / `.`-segments resolve to one key); a
        // not-yet-existing dest can't be open, so the fallback path is fine.
        let dest_canonical = registry_key(dest_db_path, parent);
        if is_path_open(&dest_canonical) {
            return Err(WalletStorageError::AlreadyOpen {
                path: dest_canonical,
            });
        }
        if !skip_backup && dest_db_path.exists() {
            let dir = auto_backup_dir.ok_or(WalletStorageError::AutoBackupDisabled {
                operation: AutoBackupOperation::Restore,
            })?;
            // Open read-only just long enough to snapshot under auto_backup_dir.
            let dest_conn = crate::sqlite::conn::open_conn(
                dest_db_path,
                crate::sqlite::conn::Access::ReadOnly,
            )?;
            let db_stem = backup::sanitize_db_stem(dest_db_path);
            run_auto_backup(
                &dest_conn,
                Some(dir),
                BackupKind::PreRestore { db_stem: &db_stem },
                AutoBackupOperation::Restore,
            )?;
            drop(dest_conn);
        }
        // No row-count fingerprint guards the snapshot→EXCLUSIVE window:
        // `backup::restore_from`'s exclusive SQLite lock covers the body, and a
        // count would miss in-place UPDATEs and give false confidence.
        // Callers needing a quiesced point serialize restore intent.
        backup::restore_from(dest_db_path, src_backup)
    }

    /// Apply retention to a directory of `wallet-*.db` (and/or
    /// `pre-*-*.db`) files.
    ///
    /// Blocked in [`LoadPolicy::Recovery`]: a user rescuing a damaged
    /// database must not be shrinking their rollback set.
    pub fn prune_backups(
        &self,
        dir: &Path,
        policy: RetentionPolicy,
    ) -> Result<PruneReport, WalletStorageError> {
        self.ensure_writable("prune_backups")?;
        prune_backups_in(dir, policy)
    }

    /// One asset lock's persisted status by outpoint, `Consumed` rows
    /// included, or `None` when `wallet_id` stored none for it.
    ///
    /// `load()` leaves out a consumed lock without an operation ID or a
    /// recorded recipient once its transaction is in a block, so a lock
    /// missing from the live wallet after a reopen may have been spent or
    /// never stored here; this read tells them apart. A wallet delete removes
    /// every row, so a re-imported wallet reads `None` for locks it held
    /// before.
    ///
    /// Status drift between the typed column and the lifecycle blob follows
    /// the load policy: under [`LoadPolicy::Strict`] it is
    /// [`WalletStorageError::AssetLockStatusMismatch`]; under
    /// [`LoadPolicy::Recovery`] the read returns the reconciled status
    /// (consumption is sticky) and *adds* one `AssetLockStatusDrift` to
    /// [`last_load_degradation`](Self::last_load_degradation). The tally
    /// counts reads, not rows: reading the same drifted lock again counts it
    /// again.
    pub fn asset_lock_status(
        &self,
        wallet_id: &WalletId,
        outpoint: &dashcore::OutPoint,
    ) -> Result<
        Option<platform_wallet::wallet::asset_lock::tracked::AssetLockStatus>,
        WalletStorageError,
    > {
        let conn = self.conn()?;
        let ctx = LoadCtx::new(self.config.load_policy);
        let status = schema::asset_locks::status_of(&conn, wallet_id, outpoint, &ctx)?;
        self.merge_load_degradation(ctx.degradation());
        Ok(status)
    }

    /// Read every identity that belongs to NO wallet, each already
    /// carrying its own persisted public keys.
    ///
    /// # This is NOT delivered by `load()`
    ///
    /// [`load`](platform_wallet::changeset::PlatformWalletPersistence::load)
    /// enumerates registered wallets and returns per-wallet state, so an
    /// identity with no owning wallet appears in none of it. A host that
    /// wants these must call this method explicitly — they are reachable
    /// only here. On a store with no wallets at all, `load()` returns
    /// nothing while this may still return identities.
    ///
    /// Deliberately inherent rather than part of
    /// `PlatformWalletPersistence`: unowned identities are not wallet
    /// state, so they get their own door instead of being folded into
    /// some wallet's bucket. That also keeps them out of any
    /// wallet-scoped changeset, which matters — an unowned identity that
    /// entered a wallet's changeset would be claimed by that wallet on
    /// the next store via the `identities` orphan-promotion upsert.
    ///
    /// Write these back through a persister scoped to the all-zero
    /// sentinel, the write counterpart of this read; storing them under
    /// a real wallet's scope is what promotes them.
    ///
    /// Keys are folded in exactly as `load()` does for wallet-owned
    /// identities, so a returned `ManagedIdentity` is usable without a
    /// second call.
    ///
    /// # Errors
    ///
    /// [`WalletStorageError::UnownedIdentityHasRegistrationIndex`] when a
    /// row claims both "no owning wallet" and a position within one. Under
    /// [`LoadPolicy::Recovery`](crate::LoadPolicy) it is counted and the
    /// identity is returned anyway.
    ///
    /// Its tally is *added* to the snapshot from the last `load()` rather
    /// than replacing it, so [`last_load_degradation`](Self::last_load_degradation)
    /// reads as "since the last `load()`".
    pub fn load_unowned_identities(
        &self,
    ) -> Result<BTreeMap<Identifier, ManagedIdentity>, WalletStorageError> {
        let conn = self.conn()?;
        let ctx = LoadCtx::new(self.config.load_policy);
        // The all-zero sentinel is the unowned scope: every reader it
        // reaches maps it to a NULL `wallet_id` match.
        let state = schema::identities::load_prekeyed(&conn, &UNOWNED_SCOPE, &ctx)?;
        // An unowned identity carries no registration index, so it lands
        // in `out_of_wallet_identities`. A row that somehow holds one is
        // self-contradictory (an index is a position WITHIN a wallet).
        use dpp::identity::accessors::IdentityGettersV0;
        let mut unowned = state.out_of_wallet_identities;
        if let Some(indexed) = state.wallet_identities.get(&UNOWNED_SCOPE) {
            for (identity_index, managed) in indexed {
                ctx.tolerate(
                    LoadSite::UnownedIdentityHasRegistrationIndex,
                    WalletStorageError::UnownedIdentityHasRegistrationIndex {
                        identity_id: managed.identity.id().to_buffer(),
                        identity_index: *identity_index,
                    },
                )?;
                unowned.insert(managed.identity.id(), managed.clone());
            }
        }
        self.merge_load_degradation(ctx.degradation());
        Ok(unowned)
    }

    /// Cascade-delete every row owned by `wallet_id`. Takes a
    /// pre-delete auto-backup before the cascade and refuses if
    /// `auto_backup_dir` is `None`. The library-API, safe-by-default
    /// route.
    ///
    /// To skip the auto-backup explicitly — wired up by the CLI's
    /// `--no-auto-backup` — call
    /// [`delete_wallet_skip_backup`](Self::delete_wallet_skip_backup).
    ///
    /// # What "deleted" guarantees on disk
    ///
    /// The cascade runs under `PRAGMA secure_delete = ON`, so the pages it
    /// frees are zeroed rather than merely unlinked and the wallet's row
    /// content does not remain readable in the `.db`. Two limits are NOT
    /// covered and are real:
    ///
    /// - Backups taken **before** this call still contain the wallet, by
    ///   design — including the pre-delete auto-backup this call takes.
    ///   Erasing a wallet from the live database does not erase it from a
    ///   rollback snapshot; remove those separately.
    /// - The database file does not shrink. Zeroed pages stay in the file on
    ///   the freelist and are reused by later writes.
    ///
    /// # Cross-process rollback caveat
    ///
    /// The pre-delete auto-backup is taken BEFORE the cascade's
    /// `BEGIN EXCLUSIVE`, so under concurrent cross-process access the
    /// rollback point may miss writes a peer committed in between. Callers
    /// must serialize delete intent across processes.
    pub fn delete_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<DeleteWalletReport, WalletStorageError> {
        self.delete_wallet_inner(wallet_id, false)
    }

    /// Cascade-delete every row owned by `wallet_id` WITHOUT taking
    /// an auto-backup.
    ///
    /// Library consumers should prefer [`delete_wallet`](Self::delete_wallet)
    /// — it's safe by default. This entry point exists so the CLI's
    /// `--no-auto-backup` flag can deliver on its name regardless of
    /// `auto_backup_dir`. Returns `DeleteWalletReport.backup_path =
    /// None` to signal the backup was intentionally skipped.
    pub fn delete_wallet_skip_backup(
        &self,
        wallet_id: WalletId,
    ) -> Result<DeleteWalletReport, WalletStorageError> {
        self.delete_wallet_inner(wallet_id, true)
    }

    fn delete_wallet_inner(
        &self,
        wallet_id: WalletId,
        skip_backup: bool,
    ) -> Result<DeleteWalletReport, WalletStorageError> {
        self.ensure_writable("delete_wallet")?;
        // Take the conn mutex first so in-process `store()` blocks;
        // cross-process peers are excluded by `BEGIN EXCLUSIVE` below.
        let mut conn = self.conn()?;

        // Erase rather than merely unlink for the whole delete window. The
        // cascade releases whole pages to the freelist, and the steady-state
        // `FAST` setting does not clear those — only `ON` does. Raised here
        // rather than around the cascade alone so no path out of the closure
        // can skip the restore below.
        raise_secure_delete_for_erase(&conn, wallet_id);

        let result: Result<DeleteWalletReport, WalletStorageError> = (|| {
            // Existence check before backup so we don't snapshot for an
            // unknown wallet.
            let exists = conn
                .query_row(
                    "SELECT 1 FROM wallets WHERE wallet_id = ?1",
                    rusqlite::params![wallet_id.as_slice()],
                    |_| Ok(()),
                )
                .optional()?
                .is_some();
            // A wallet whose row never reached the disk can still have
            // pending operations.
            if !exists && !outbox::wallet_has_rows(&conn, wallet_id)? {
                return Err(WalletStorageError::WalletNotFound { wallet_id });
            }

            let backup_path = if skip_backup {
                None
            } else {
                run_auto_backup(
                    &conn,
                    self.config.auto_backup_dir.as_deref(),
                    BackupKind::PreDelete { wallet_id },
                    AutoBackupOperation::DeleteWallet,
                )?
            };

            // EXCLUSIVE for the cascade window excludes cross-process peers
            // that the in-process conn mutex can't; they back off via
            // `busy_timeout`.
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)?;

            // Confirm the erasing mode is in force HERE, inside the transaction
            // the cascade actually runs in — not merely where it was set. A
            // pragma that failed to survive into this context fails silently,
            // and the result would be a delete that reports success while
            // leaving the wallet's pages legible.
            match secure_delete_mode(&tx) {
                Ok(SECURE_DELETE_ERASING_VALUE) => {}
                other => tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    observed = ?other,
                    "the wallet cascade is running without the erasing secure_delete mode; \
                     freed pages will retain deleted row content"
                ),
            }

            // Deleting the parent `wallets` row drives all cleanup: native
            // `ON DELETE CASCADE` clears FK-bearing tables and AFTER DELETE
            // triggers reap the `meta_*` rows (the completeness test
            // asserts nothing survives).
            crate::sqlite::schema::wallets::delete(&tx, &wallet_id)?;
            // The trigger on the wallet's row removes its pending
            // operations; a wallet with no row has them removed here.
            outbox::purge_wallet_rows(&tx, wallet_id)?;
            tx.commit().map_err(WalletStorageError::from_commit)?;
            Ok(DeleteWalletReport {
                wallet_id,
                backup_path,
            })
        })();

        restore_secure_delete_steady_state(&conn, wallet_id);
        result
    }

    pub(crate) fn conn(&self) -> Result<MutexGuard<'_, Connection>, WalletStorageError> {
        self.conn
            .lock()
            .map_err(|_| WalletStorageError::LockPoisoned)
    }

    // The `__test-helpers` feature uses Cargo's `__` prefix convention:
    // not public API, downstream MUST NOT enable it.
    /// Test-only: borrow the write connection to seed rows or probe
    /// non-public tables/pragmas. Downstream MUST NOT enable the feature.
    #[doc(hidden)]
    #[cfg(any(test, feature = "__test-helpers"))]
    pub fn lock_conn_for_test(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().expect("conn mutex poisoned")
    }

    /// Test-only: read the resolved config. Same visibility rules as
    /// [`lock_conn_for_test`](Self::lock_conn_for_test).
    #[doc(hidden)]
    #[cfg(any(test, feature = "__test-helpers"))]
    pub fn config_for_test(&self) -> &SqlitePersisterConfig {
        &self.config
    }

    /// Test-only: fail the next changeset written, before it touches SQL.
    /// Same visibility rules as
    /// [`lock_conn_for_test`](Self::lock_conn_for_test).
    #[doc(hidden)]
    #[cfg(any(test, feature = "__test-helpers"))]
    pub fn force_next_store_to_fail(&self, err: WalletStorageError) {
        *self.primed_store_error.lock().expect("primed_store_error") = Some(err);
    }
}

impl Drop for SqlitePersister {
    fn drop(&mut self) {
        // Close the pending operation store before the path is free again:
        // under the connection's lock, so a call of it in flight is over,
        // and no later one runs on this connection.
        {
            let _conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
            let store = self
                .pending_operations
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(store) = store.as_ref() {
                store.close();
            }
        }
        release_open_path(&self.registered_path);
    }
}

impl PlatformWalletPersistence for SqlitePersister {
    /// Every `store` writes the record in the same transaction as the cursor
    /// it travels with (`core_sync_state` and `account_registrations`
    /// columns, see `schema::dashpay_backfill`), and an empty record clears
    /// the stored one.
    fn stores_dashpay_backfill(&self) -> bool {
        true
    }

    /// [`LoadPolicy::Recovery`] serves a degraded projection and refuses
    /// every write ([`ensure_writable`](Self::ensure_writable)).
    fn refuses_writes(&self) -> bool {
        self.config.load_policy == LoadPolicy::Recovery
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        // Every `store` applies the complete changeset in one SQLite
        // transaction. The current schema also has lossless token balances,
        // invitations, account pools, tracked asset locks,
        // deferred-contact-crypto queue rows, and locked outpoints (applied
        // by `core_state::apply`, handed back by `load_state`).
        // WALLET_RESTORE covers the Core snapshot; auxiliary token, profile,
        // invitation, and deferred-contact readback remains separate.
        // Conflict cleanup can remove asset-lock operation evidence. Until it
        // preserves that evidence, do not attest ASSET_LOCK_OPERATION_IDS:
        // absence cannot safely mean NotSent, so wallet draining stays disabled.
        let capabilities = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::WALLET_RESTORE)
            .union(PersistenceCapabilities::INVITATIONS)
            .union(PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES)
            .union(PersistenceCapabilities::UNSIGNED_TOKEN_STORAGE)
            .union(PersistenceCapabilities::PENDING_CONTACT_CRYPTO)
            .union(PersistenceCapabilities::DPNS_NAME_STATES)
            .union(PersistenceCapabilities::TRACKED_ASSET_LOCKS)
            .union(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS)
            .union(PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS)
            .union(PersistenceCapabilities::ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS)
            .union(PersistenceCapabilities::TRACKED_MASTERNODES)
            .union(PersistenceCapabilities::CORE_SWEEP_REMOVAL)
            .union(PersistenceCapabilities::DASHPAY_PAYMENTS)
            .union(PersistenceCapabilities::OUTPOINT_LOCKS)
            // `platform_addrs::apply` writes the `P2pqkh` entries and
            // `platform_addrs::load_entry` hands every row back.
            .union(PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES);
        #[cfg(feature = "shielded")]
        {
            capabilities.union(PersistenceCapabilities::SHIELDED_VIEWING_KEYS)
        }
        #[cfg(not(feature = "shielded"))]
        {
            capabilities
        }
    }

    fn persist_tracked_masternodes(
        &self,
        network: dashcore::Network,
        records: &[platform_wallet::masternode::TrackedMasternode],
    ) -> Result<(), PersistenceError> {
        // Whole-set semantics: `replace_all` DELETEs the network's rows
        // before re-inserting, so an ungated call from a degraded
        // in-memory view zeroes the set on the database being rescued.
        self.ensure_writable("persist_tracked_masternodes")
            .map_err(PersistenceError::from)?;
        let mut conn = self.conn().map_err(PersistenceError::from)?;
        let tx = conn
            .transaction()
            .map_err(|e| PersistenceError::from(WalletStorageError::from(e)))?;
        schema::tracked_masternodes::replace_all(&tx, network, records)
            .map_err(PersistenceError::from)?;
        tx.commit()
            .map_err(|e| PersistenceError::from(WalletStorageError::from_commit(e)))
    }

    fn load_tracked_masternodes(
        &self,
        network: dashcore::Network,
    ) -> Result<Vec<platform_wallet::masternode::TrackedMasternode>, PersistenceError> {
        let conn = self.conn().map_err(PersistenceError::from)?;
        let ctx = LoadCtx::new(self.config.load_policy);
        schema::tracked_masternodes::load_all(&conn, network, &ctx).map_err(PersistenceError::from)
    }

    /// Commit `changeset` in one transaction.
    ///
    /// Durable across an application crash (WAL + `synchronous=NORMAL`); use
    /// [`Synchronous::Full`](crate::Synchronous) for power-loss durability.
    ///
    /// # Errors
    ///
    /// Nothing of the changeset is on disk after any error but
    /// [`WalletStorageError::CommitUnsettled`]. Refused with
    /// [`WalletStorageError::IdentityIndexConflict`] or
    /// [`WalletStorageError::WalletlessIdentityIndex`] when it would put two
    /// identities in one wallet's derivation slot, and under
    /// [`LoadPolicy::Recovery`](crate::LoadPolicy) always.
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.ensure_writable("store")
            .map_err(PersistenceError::from)?;
        let mut conn = self.conn().map_err(PersistenceError::from)?;
        if changeset.is_empty() {
            return Ok(());
        }
        #[cfg(any(test, feature = "__test-helpers"))]
        if let Some(injected) = self
            .primed_store_error
            .lock()
            .expect("primed_store_error")
            .take()
        {
            return Err(PersistenceError::from(injected));
        }
        write_changeset_in_one_tx(&mut conn, &wallet_id, &changeset).map_err(|error| {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error_kind = error.error_kind_str(),
                transient = error.is_transient(),
                field_count = schema::versions::touched_domains(&changeset).len(),
                "changeset not stored"
            );
            PersistenceError::from(error)
        })
    }

    /// In a transaction of its own ([`schema::core_state::apply_truncation`]).
    fn store_chain_truncation(
        &self,
        wallet_id: WalletId,
        truncation: &ChainTruncation,
    ) -> Result<Option<Vec<Txid>>, PersistenceError> {
        self.ensure_writable("store_chain_truncation")
            .map_err(PersistenceError::from)?;
        let mut conn = self.conn().map_err(PersistenceError::from)?;
        truncate_chain_in_one_tx(&mut conn, &wallet_id, truncation)
            .map(Some)
            .map_err(PersistenceError::from)
    }

    /// The recipient alone is set, in a transaction of its own
    /// ([`schema::asset_locks::assign_identity_recipient`]).
    fn assign_asset_lock_identity_recipient(
        &self,
        wallet_id: WalletId,
        out_point: OutPoint,
        identity: Identifier,
    ) -> Result<(), PersistenceError> {
        self.ensure_writable("assign_asset_lock_identity_recipient")
            .map_err(PersistenceError::from)?;
        let mut conn = self.conn().map_err(PersistenceError::from)?;
        let refusal = match schema::asset_locks::assign_identity_recipient(
            &mut conn, &wallet_id, &out_point, &identity,
        )
        .map_err(PersistenceError::from)?
        {
            IdentityRecipientAssignment::Assigned
            | IdentityRecipientAssignment::AlreadyRecorded => return Ok(()),
            IdentityRecipientAssignment::NoRow => "the wallet stores no asset lock at it",
            IdentityRecipientAssignment::RecordsAnother => {
                "its asset lock already records another identity recipient"
            }
            IdentityRecipientAssignment::Consumed => "its asset lock is consumed",
        };
        Err(PersistenceError::backend_with_kind(
            PersistenceErrorKind::Constraint,
            format!("identity recipient not assigned at {out_point}: {refusal}"),
        ))
    }

    /// The mark alone is cleared, in a transaction of its own
    /// ([`schema::core_pool::release_unsent_address`]).
    fn release_unsent_pool_address(
        &self,
        wallet_id: WalletId,
        account_type: &AccountType,
        pool_type: AddressPoolType,
        index: u32,
        address: &Address,
    ) -> Result<(), PersistenceError> {
        self.ensure_writable("release_unsent_pool_address")
            .map_err(PersistenceError::from)?;
        let conn = self.conn().map_err(PersistenceError::from)?;
        schema::core_pool::release_unsent_address(
            &conn,
            &wallet_id,
            account_type,
            pool_type,
            index,
            address.script_pubkey().as_bytes(),
        )
        .map_err(PersistenceError::from)
    }

    /// Drops the wallet's platform address balance rows and sync watermark
    /// and blanks the proven state of its `P2pqkh` rows, in one transaction.
    fn reset_platform_address_state(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.ensure_writable("reset_platform_address_state")
            .map_err(PersistenceError::from)?;
        let mut conn = self.conn().map_err(PersistenceError::from)?;
        reset_platform_address_state_in_one_tx(&mut conn, &wallet_id)
            .map_err(PersistenceError::from)
    }

    /// Load every wallet's start-state from disk.
    ///
    /// Populates `platform_addresses` and the keyless per-wallet `wallets`
    /// payload (network, birth height, account manifest, core state,
    /// identities, `Consumed`-filtered asset locks). Carries **no** `Wallet`
    /// or key material — the manager rebuilds each wallet watch-only and
    /// signs later on demand.
    /// The `tracing::info!` summary reports `wallets_rehydrated`.
    ///
    /// The coins and balances of a wallet are right only once the payments in its
    /// `unconfirmed_outgoing_txs` are applied to it, as `PlatformWalletManager` does: until then
    /// the coins they spend are unspent here, beside the change of the same payments.
    ///
    /// # Load policy
    ///
    /// Under [`LoadPolicy::Strict`](crate::LoadPolicy) — the default — any
    /// row that fails to decode, contradicts its typed columns, or cannot be
    /// routed back to its account aborts the whole load: a corrupted wallet
    /// is never handed back half-formed. Under
    /// [`LoadPolicy::Recovery`](crate::LoadPolicy) those failures are logged
    /// and counted on [`last_load_degradation`](Self::last_load_degradation)
    /// instead, and the persister is read-only for the rest of its life.
    ///
    /// Sites that degrade in **both** policies include `OrphanedUtxoOwner` for
    /// unavailable owners, `UnresolvedUtxoAddress` for addresses unresolved
    /// against funding accounts, `PoolRowBeyondDerivationBudget` for pool
    /// rows above the bounded derivation range, and `UnrestoredPoolReservation`
    /// for reservations no restored pool took back. External contact rows and coins
    /// outside the current key are reported and left on disk. Used or reserved
    /// one-time funding keys that cannot be restored instead fail the wallet
    /// (abort under Strict, drop the wallet under Recovery), preventing reuse.
    ///
    /// **Query budget.** Platform addresses load via grouped bulk scans
    /// (constant), but the keyless per-wallet payload is a fan-out: one
    /// id-list `SELECT` plus a fixed set of per-wallet reads for each wallet
    /// (core state, identities, asset locks, contacts, identity keys, used
    /// addresses). O(wallets) queries overall — acceptable for one-shot
    /// startup, not the hot path.
    ///
    /// # Concurrency
    ///
    /// Holds the connection mutex for the whole read, so concurrent
    /// `store` / `delete_wallet` block until it returns. Intended
    /// for one-shot startup use, not the hot write path.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use std::sync::Arc;
    /// use platform_wallet::changeset::PlatformWalletPersistence;
    /// use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig};
    ///
    /// # fn main() -> Result<(), platform_wallet_storage::WalletStorageError> {
    /// // Per-test isolated path — no shared state, no real wallet data.
    /// let dir = std::env::temp_dir().join(format!(
    ///     "platform-wallet-storage-doctest-{}-{}",
    ///     std::process::id(),
    ///     std::time::SystemTime::now()
    ///         .duration_since(std::time::UNIX_EPOCH)
    ///         .unwrap()
    ///         .as_nanos()
    /// ));
    /// std::fs::create_dir_all(&dir).unwrap();
    /// #[cfg(unix)]
    /// {
    ///     use std::os::unix::fs::PermissionsExt;
    ///     std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    /// }
    /// let db_path = dir.join("wallets.db");
    ///
    /// let config = SqlitePersisterConfig::new(&db_path);
    /// let persister: Arc<dyn PlatformWalletPersistence> =
    ///     Arc::new(SqlitePersister::open(config)?);
    ///
    /// // Empty database → empty start-state, no error.
    /// let state = persister.load().expect("load");
    /// assert!(state.platform_addresses.is_empty());
    /// assert!(state.wallets.is_empty());
    ///
    /// // Cleanup — the doctest owns the directory.
    /// drop(persister);
    /// let _ = std::fs::remove_dir_all(&dir);
    /// # Ok(())
    /// # }
    /// ```
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let mut conn = self.conn().map_err(PersistenceError::from)?;
        let ctx = LoadCtx::new(self.config.load_policy);
        // Cleared up front so a failed load never leaves the previous load's
        // snapshot behind, masquerading as this one's verdict.
        self.replace_load_degradation(LoadDegradation::default());
        let mut state = ClientStartState::default();

        #[cfg(feature = "shielded")]
        {
            state.shielded.viewing_keys = schema::shielded_viewing_keys::load_all(&conn, &ctx)
                .map_err(PersistenceError::from)?;
        }

        schema::platform_addrs::validate_wallet_ids(&conn).map_err(PersistenceError::from)?;
        let mut addresses_loaded: usize = 0;

        // Per-wallet keyless rehydration payload; the manager rebuilds each
        // wallet watch-only and derives signing keys later on demand.
        let wallet_ids = schema::wallets::list_ids(&conn).map_err(PersistenceError::from)?;
        let wallets_seen = wallet_ids.len();
        for wallet_id in wallet_ids {
            match load_one_wallet(&mut conn, wallet_id, &ctx) {
                Ok((wallet_state, (addrs, count))) => {
                    // Publish both halves only after the wallet's transaction succeeds.
                    if count > 0
                        || !addrs.per_account.is_empty()
                        || addrs.sync_height > 0
                        || addrs.sync_timestamp > 0
                        || addrs.last_known_recent_block > 0
                    {
                        addresses_loaded += count;
                        state.platform_addresses.insert(wallet_id, addrs);
                    }
                    state.wallets.insert(wallet_id, wallet_state);
                }
                // The isolation boundary. One wallet's failure is recorded
                // against that wallet and the walk continues; under Strict
                // `tolerate_at` returns, and the ORIGINAL error propagates
                // rather than the boundary's own wrapper, so a caller
                // matching on a specific cause still sees it.
                Err(original) => {
                    let cause = wallet_storage_kind(&original);
                    record_wallet_degradation(&ctx, wallet_id, cause, &original)
                        .map_err(|_| original)?;
                }
            }
        }
        let wallets_rehydrated = state.wallets.len();
        #[cfg(feature = "shielded")]
        let shielded_viewing_keys_loaded = state.shielded.viewing_keys.len();
        #[cfg(not(feature = "shielded"))]
        let shielded_viewing_keys_loaded = 0usize;

        ctx.add_unimplemented_rows(
            count_unimplemented_rows(&conn).map_err(PersistenceError::from)?,
        );
        let degradation = ctx.degradation();
        tracing::info!(
            wallets_seen,
            addresses_loaded,
            wallets_rehydrated,
            shielded_viewing_keys_loaded,
            wallets_pending_rehydration = 0usize,
            degraded = degradation.degraded,
            degraded_total = degradation.total,
            degraded_by_site = ?degradation.by_site,
            unimplemented = ?LOAD_UNIMPLEMENTED,
            unimplemented_rows = degradation.unimplemented_rows,
            "load() summary"
        );
        self.replace_load_degradation(degradation);
        Ok(state)
    }

    fn get_core_tx_record(
        &self,
        wallet_id: WalletId,
        txid: &dashcore::Txid,
    ) -> Result<
        Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
        PersistenceError,
    > {
        let conn = self.conn().map_err(PersistenceError::from)?;
        // Tally deliberately dropped — see `last_load_degradation`. The
        // policy still decides whether drift is fatal, and `tolerate` still
        // logs it.
        let ctx = LoadCtx::new(self.config.load_policy);
        schema::core_state::get_tx_record(&conn, &wallet_id, txid, &ctx)
            .map_err(PersistenceError::from)
    }

    /// Served from the `dpns_name_states` table this persister already
    /// writes (`DPNS_NAME_STATES` is attested above), so the marketplace
    /// sync pass can recover a departed name's `document_id` after a
    /// restart instead of orphaning the row.
    fn get_dpns_name_state(
        &self,
        wallet_id: WalletId,
        wallet_identity_id: &dpp::prelude::Identifier,
        normalized_label: &str,
    ) -> Result<Option<platform_wallet::changeset::DpnsNameStateEntry>, PersistenceError> {
        let conn = self.conn().map_err(PersistenceError::from)?;
        schema::dpns_name_states::get_by_identity_and_label(
            &conn,
            &wallet_id,
            wallet_identity_id,
            normalized_label,
        )
        .map_err(PersistenceError::from)
    }
}

/// Total rows sitting in the tables `load()` has no reader for.
///
/// Informational, not a degradation: the data is intact and a future
/// reader can pick it up — it simply is not in this `ClientStartState`.
/// One statement, not one per table: `tc_p4_012` holds `load()`'s
/// wallet-count-independent statement count to a small constant.
/// Rehydrate one wallet, or fail without touching any other.
///
/// Extracted from `load()`'s loop so the loop has somewhere to put a
/// boundary: every `?` in here ends this wallet, not the file.
fn load_one_wallet(
    conn: &mut Connection,
    wallet_id: WalletId,
    ctx: &LoadCtx,
) -> Result<(ClientWalletStartState, schema::platform_addrs::LoadAllEntry), PersistenceError> {
    let tx = conn
        .transaction()
        .map_err(WalletStorageError::from)
        .map_err(PersistenceError::from)?;
    let platform_state =
        schema::platform_addrs::load_entry(&tx, &wallet_id).map_err(PersistenceError::from)?;
    let state = load_wallet_snapshot(&tx, wallet_id, ctx)?;
    tx.commit()
        .map_err(WalletStorageError::from)
        .map_err(PersistenceError::from)?;
    Ok((state, platform_state))
}

fn load_wallet_snapshot(
    conn: &Connection,
    wallet_id: WalletId,
    ctx: &LoadCtx,
) -> Result<platform_wallet::changeset::ClientWalletStartState, PersistenceError> {
    let (network_str, birth_height) = schema::wallets::fetch(conn, &wallet_id)
        .map_err(PersistenceError::from)?
        .ok_or_else(|| {
            PersistenceError::backend(format!(
                "wallets row vanished mid-load for {}",
                hex::encode(wallet_id)
            ))
        })?;
    let network = schema::wallets::parse_network(&network_str).ok_or_else(|| {
        PersistenceError::backend(format!(
            "unknown persisted network {:?} for wallet {}",
            network_str,
            hex::encode(wallet_id)
        ))
    })?;

    let account_manifest =
        schema::accounts::load_state(conn, &wallet_id, ctx).map_err(PersistenceError::from)?;
    let (mut core_state, mut utxo_accounts) =
        schema::core_state::load_state(conn, &wallet_id, network, ctx)
            .map_err(PersistenceError::from)?;
    // Pre-keyed rehydration: each `ManagedIdentity` leaves the loader
    // already carrying its own public keys + contact state (matching
    // the FFI persister), so signing works immediately post-load
    // without a key sync. `ClientWalletStartState.contacts` /
    // `.identity_keys` stay empty — nothing is layered on afterwards.
    let identity_manager =
        schema::identities::load_prekeyed(conn, &wallet_id, ctx).map_err(PersistenceError::from)?;
    let unused_asset_locks = schema::asset_locks::load_unconsumed(conn, &wallet_id, ctx)
        .map_err(PersistenceError::from)?;
    let unconfirmed_sends = UnconfirmedSends::load(
        conn,
        &wallet_id,
        network,
        &mut core_state,
        &mut utxo_accounts,
        &unused_asset_locks,
    )
    .map_err(PersistenceError::from)?;
    // Used addresses drive the reuse guard: a used-then-emptied
    // address must never be handed back as a fresh receive address,
    // and must come back used on ITS OWN account so it is never
    // re-issued as a fresh receive address from that account. Union
    // the verbatim `core_address_pool` used-set (known owner) with the
    // `core_utxos`-derived set (spent + unspent; owner resolved per
    // script, `None` when no pool row covers it). The guard is
    // monotonic, so a mixed store — historical UTXOs plus a later
    // partial pool snapshot that never enumerates them — must surface
    // both; neither source may shadow the other. Keyed by address; the
    // pool source is authoritative on owner, so a `None` from the
    // `core_utxos` source never overrides a resolved pool owner. Two
    // resolved-but-disagreeing owners for one script means the store
    // cannot say which account may re-issue the address, so the
    // policy decides: strict aborts, recovery keeps the pool owner.
    // Decode before restoring pools so malformed used scripts keep their original error.
    // Merge after restore, when the excluded external contact addresses are known.
    let pool = schema::core_pool::load_used_addresses_with_ctx(conn, &wallet_id, network, ctx)?;
    let utxo = schema::core_state::load_used_addresses_with_ctx(conn, &wallet_id, network, ctx)?;
    let merge_used = |excluded: &StaleContactAddresses| {
        let mut union: std::collections::HashMap<
            dashcore::Address,
            Option<schema::core_pool::OwningAccount>,
        > = std::collections::HashMap::new();
        for (addr, owner) in pool {
            let owner = (!excluded.contains_key(&addr)).then_some(owner);
            union.entry(addr).or_insert(owner);
        }
        for (addr, owner) in utxo {
            if excluded.contains_key(&addr) {
                union.insert(addr, None);
                continue;
            }
            match union.entry(addr) {
                std::collections::hash_map::Entry::Occupied(existing) => {
                    if let (Some(pool_owner), Some(utxo_owner)) = (existing.get(), &owner) {
                        if pool_owner != utxo_owner {
                            let conflict = WalletStorageError::UsedAddressOwnerConflict {
                                address: existing.key().to_string(),
                                pool_owner: format!(
                                    "{}[{}]",
                                    pool_owner.account_type, pool_owner.account_index
                                ),
                                utxo_owner: format!(
                                    "{}[{}]",
                                    utxo_owner.account_type, utxo_owner.account_index
                                ),
                            };
                            ctx.tolerate(LoadSite::UsedAddressOwnerConflict, conflict)
                                .map_err(PersistenceError::from)?;
                        }
                    }
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(owner);
                }
            }
        }
        Ok::<_, PersistenceError>(union)
    };

    // Reconstruct a populated `ManagedWalletInfo` from typed rows:
    // rebuild the wallet watch-only from the manifest, then layer the
    // persisted core-state projection (UTXOs, sync watermarks,
    // chainlock, used-address pool depth) onto it. The manager consumes
    // this directly — the old skeleton + core_state replay fallback is
    // gone.
    let wallet = if account_manifest.is_empty() {
        // No accounts of any kind for this wallet. An empty manifest
        // is NOT necessarily an orphaned row: a platform-only wallet — a
        // Platform identity plus contacts, with no core accounts —
        // legitimately has one. Register it as an external-signable
        // placeholder (empty AccountCollection) that still carries its
        // platform-side state (identities, contacts); the manager
        // registers it like any other wallet. The genuinely-orphaned
        // case (a crash between the wallet-row write and the first
        // account write) also lands here and is harmless — it rehydrates
        // as an empty wallet.
        //
        // TODO(product decision needed, task #14): the orphaned variant
        // leaves a permanently empty manifest. It is not corrupted or
        // lost, but there is no recovery path today: no re-registration
        // flow, no eviction, no surfacing to the user. Open question:
        // does this need one (a TTL-based cleanup, a re-registration
        // entry point, or a surfaced "orphaned wallet" diagnostic), or is
        // register-empty-forever acceptable? Awaiting product decision;
        // not addressed here.
        key_wallet::wallet::Wallet::new_external_signable(
            network,
            wallet_id,
            key_wallet::account::account_collection::AccountCollection::new(),
        )
    } else {
        build_wallet(network, wallet_id, &account_manifest).map_err(PersistenceError::from)?
    };
    // TODO(insert-wallet-id-recompute): confirm whether key_wallet's
    // insert_wallet recomputes wallet_id — see PR's existing Deferred
    // #3992 note. Both construction paths above hand it the persisted
    // id; if the manager derives its own instead, a rehydrated wallet
    // could be filed under an id that no longer matches its rows.
    // Answering it needs the key-wallet crate, not this repo.
    let mut wallet_info = key_wallet::wallet::managed_wallet_info::ManagedWalletInfo::from_wallet(
        &wallet,
        birth_height,
    );
    // Pools come back first, so the used-address projection below marks the
    // restored entries too: a stored row can still say "available" for an
    // address that has since been funded.
    let mut excluded =
        schema::core_pool::restore_pools(conn, &wallet_id, &wallet, &mut wallet_info, ctx)?;
    let retired = schema::core_pool::load_retired_addresses(conn, &wallet_id, network, ctx)
        .map_err(PersistenceError::from)?;
    excluded.extend(
        retired
            .iter()
            .map(|(address, _)| (address.clone(), StaleContact::Retired)),
    );
    let mut used_core_addresses = merge_used(&excluded)?;
    // A receiving account of this wallet can derive the same address, and must not hand it out.
    for (address, _) in retired.into_iter().filter(|(_, used)| *used) {
        used_core_addresses.entry(address).or_insert(None);
    }
    // A stale row cannot identify the owner: the bounded funds-account search places
    // these coins, and one it does not reach is withheld instead of falling back.
    for coin in &core_state.new_utxos {
        if excluded.contains_key(&coin.address) {
            utxo_accounts.remove(&coin.outpoint);
        }
    }
    // Provider key-material accounts hold no funds, so only the ECDSA
    // half feeds the UTXO/balance projection here.
    apply_persisted_core_state_with_stale_contacts(
        &mut wallet_info,
        &account_manifest.ecdsa,
        &core_state,
        &utxo_accounts,
        &used_core_addresses,
        &excluded,
        ctx,
    )
    .map_err(PersistenceError::from)?;
    extend_funding_pools_past_locks_on_chain(
        &wallet,
        &mut wallet_info,
        &core_state.records,
        &wallet_id,
        ctx,
    )
    .map_err(PersistenceError::from)?;
    let dashpay_backfill = schema::dashpay_backfill::load_for_wallet(conn, &wallet_id)
        .map_err(PersistenceError::from)?;
    let mut state = platform_wallet::changeset::ClientWalletStartState {
        wallet,
        wallet_info,
        identity_manager,
        unused_asset_locks,
        unconfirmed_outgoing_txs: Vec::new(),
        dashpay_backfill,
        // `core_pool::restore_pools` fails the wallet on unreachable used or
        // reserved one-time funding rows, so no issuance floor is needed.
        funding_issuance_floors: Default::default(),
    };
    unconfirmed_sends.hand_over(&mut state);
    Ok(state)
}

/// Count one wallet's whole loss and attribute it, or return so the caller
/// can propagate its own error under `Strict`.
///
/// The returned error is discarded by every caller: it exists only to say
/// "Strict", because the caller holds a better error than this one — the
/// original cause, in the type its own signature promises.
fn record_wallet_degradation(
    ctx: &LoadCtx,
    wallet_id: WalletId,
    cause: &'static str,
    original: &dyn std::fmt::Display,
) -> Result<(), WalletStorageError> {
    ctx.tolerate_at(
        LoadSite::WalletRehydration,
        crate::sqlite::load_ctx::SiteCoords {
            wallet_id: Some(wallet_id),
            account_type: &"wallet",
            contact: None,
            affected: 1,
            detail: Some(&cause),
        },
        WalletStorageError::WalletRehydrationFailed {
            wallet_id,
            cause: original.to_string(),
        },
    )
    // Strict: the caller propagates its original error, and a typed cause
    // rarely names the wallet it came from, so this is where it is named.
    // The error text is left out: a cause can name addresses and accounts.
    .inspect_err(|_| {
        tracing::error!(
            wallet_id = %hex::encode(wallet_id),
            error_kind = cause,
            "strict load: a wallet could not be rebuilt, so the load fails"
        );
    })?;
    ctx.note_wallet_degraded(wallet_id, cause);
    Ok(())
}

/// The kind tag of the typed storage error inside a persistence error.
///
/// The boundary attributes a dropped wallet to its cause, and the cause is
/// more useful than the boundary's own name: a caller wants `address_decode`,
/// not `wallet_rehydration_failed`.
fn wallet_storage_kind(err: &PersistenceError) -> &'static str {
    match err {
        PersistenceError::Backend { source, .. } => source
            .downcast_ref::<WalletStorageError>()
            .map(WalletStorageError::error_kind_str)
            .unwrap_or("backend"),
        PersistenceError::LockPoisoned => "lock_poisoned",
    }
}

fn count_unimplemented_rows(conn: &Connection) -> Result<u32, WalletStorageError> {
    let sum = LOAD_UNIMPLEMENTED_TABLES
        .iter()
        .map(|table| format!("(SELECT COUNT(*) FROM {table})"))
        .collect::<Vec<_>>()
        .join(" + ");
    let rows: i64 = conn.query_row(&format!("SELECT {sum}"), [], |row| row.get(0))?;
    // Saturating rather than `safe_cast`: a cosmetic row count must never
    // fail the load it is only describing.
    Ok(u32::try_from(rows).unwrap_or(u32::MAX))
}

fn validate_config(config: &SqlitePersisterConfig) -> Result<(), WalletStorageError> {
    if config.synchronous == Synchronous::Off {
        return Err(WalletStorageError::ConfigInvalid {
            reason: "synchronous=Off is rejected (data-loss footgun)",
        });
    }
    // `journal_mode` Memory/Off keeps no on-disk rollback journal, making
    // a wallet DB crash-unsafe — reject loudly.
    match config.journal_mode {
        crate::sqlite::config::JournalMode::Memory => {
            return Err(WalletStorageError::ConfigInvalid {
                reason: "journal_mode=Memory is rejected (crash-unsafe)",
            });
        }
        crate::sqlite::config::JournalMode::Off => {
            return Err(WalletStorageError::ConfigInvalid {
                reason: "journal_mode=Off is rejected (crash-unsafe)",
            });
        }
        _ => {}
    }
    // Recovery mode is for damaged databases, and `open()` still migrates.
    // Without a pre-migration auto-backup there is nothing to roll back to
    // when the migration makes the damage worse, so refuse the combination
    // instead of letting the rescue attempt burn the only copy.
    if config.load_policy == LoadPolicy::Recovery && config.auto_backup_dir.is_none() {
        return Err(WalletStorageError::AutoBackupDisabled {
            operation: AutoBackupOperation::OpenMigration,
        });
    }
    // `busy_timeout=0` makes contended writers fail-fast with BUSY;
    // warn (not reject) since a few tests legitimately want that.
    if config.busy_timeout.is_zero() {
        tracing::warn!(
            "SqlitePersisterConfig.busy_timeout=0; contended writers will return BUSY \
             instead of waiting — set a non-zero timeout (default 5s) unless this is intentional"
        );
    }
    Ok(())
}

/// Switch `conn` to the erasing `secure_delete` mode for a wallet cascade.
///
/// A failure is logged and tolerated rather than aborting the delete: the user
/// asked for the wallet to be gone, and refusing to remove it because the file
/// cannot be scrubbed leaves them strictly worse off. The residue that survives
/// is the same residue the steady-state mode already leaves.
pub(crate) fn raise_secure_delete_for_erase(conn: &Connection, wallet_id: WalletId) {
    set_secure_delete(
        conn,
        wallet_id,
        SECURE_DELETE_ERASING,
        SECURE_DELETE_ERASING_VALUE,
        "could not raise secure_delete for the wallet cascade; freed pages may retain deleted row content",
    );
}

/// Return `conn` to the steady-state `secure_delete` mode after a cascade.
///
/// A failure here leaves the connection MORE aggressive than configured, never
/// less, so it costs I/O rather than confidentiality — logged and tolerated.
pub(crate) fn restore_secure_delete_steady_state(conn: &Connection, wallet_id: WalletId) {
    set_secure_delete(
        conn,
        wallet_id,
        SECURE_DELETE_STEADY_STATE,
        SECURE_DELETE_STEADY_STATE_VALUE,
        "could not restore secure_delete after the wallet cascade; later writes pay full erase cost",
    );
}

/// Set `secure_delete` to `mode` and confirm it reads back as `expected`.
///
/// `pragma_update` does not error when a setting fails to take, so the
/// read-back is the only thing standing between a silent no-op and a guarantee
/// the crate believes it has. It compares the exact value rather than "not
/// off": `ON` and `FAST` are distinct modes, and accepting either would let a
/// failed restore look like a successful one.
///
/// Logged and tolerated rather than fatal. Both callers bracket a delete the
/// user asked for, and refusing to remove a wallet because the file cannot be
/// scrubbed leaves them strictly worse off than removing it imperfectly.
fn set_secure_delete(
    conn: &Connection,
    wallet_id: WalletId,
    mode: &str,
    expected: i64,
    failure_message: &'static str,
) {
    let outcome = conn
        .pragma_update(None, "secure_delete", mode)
        .map_err(WalletStorageError::Sqlite)
        .and_then(|()| secure_delete_mode(conn));
    match outcome {
        Ok(actual) if actual == expected => {}
        Ok(actual) => tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            requested = mode,
            actual,
            failure_message
        ),
        Err(e) => tracing::warn!(
            wallet_id = %hex::encode(wallet_id),
            requested = mode,
            error = %e,
            failure_message
        ),
    }
}

/// Steady-state `secure_delete` mode: zero freed row content within pages that
/// are being rewritten anyway, without paying to scrub pages released to the
/// freelist on every ordinary write.
const SECURE_DELETE_STEADY_STATE: &str = "FAST";
/// What [`SECURE_DELETE_STEADY_STATE`] reads back as. SQLite reports the mode
/// numerically and the three values are distinct — `0` off, `1` ON, `2` FAST —
/// so a read-back that only checked for nonzero would accept `ON` where `FAST`
/// was asked for, and, worse, would accept a failed restore after a cascade.
const SECURE_DELETE_STEADY_STATE_VALUE: i64 = 2;
/// `secure_delete` mode for a wallet cascade, which releases whole pages that
/// `FAST` leaves intact. Deletion is rare, explicit and user-initiated, so it
/// can afford the I/O that every ordinary write cannot.
///
/// Measured on this schema: deleting a wallet whose rows span whole pages
/// leaves the row content fully legible under `off`, PARTLY legible under
/// `FAST` (it clears only the part of a page it was rewriting anyway), and not
/// at all under `ON`.
const SECURE_DELETE_ERASING: &str = "ON";
/// What [`SECURE_DELETE_ERASING`] reads back as.
const SECURE_DELETE_ERASING_VALUE: i64 = 1;

/// Read the connection's `secure_delete` mode back.
///
/// Must be issued on the connection that set it: the setting is per-connection,
/// and a fresh handle reports the build default rather than any value another
/// handle put in force.
fn secure_delete_mode(conn: &Connection) -> Result<i64, WalletStorageError> {
    Ok(conn.pragma_query_value(None, "secure_delete", |row| row.get(0))?)
}

fn apply_pragmas(
    conn: &mut Connection,
    config: &SqlitePersisterConfig,
) -> Result<(), WalletStorageError> {
    // `foreign_keys` is enabled + read-back-asserted in `open_conn`.
    conn.pragma_update(None, "journal_mode", config.journal_mode.pragma_value())?;
    // Read `journal_mode` back: `pragma_update` doesn't error when SQLite
    // silently falls back (e.g. WAL→DELETE on FUSE), which with
    // synchronous=NORMAL risks corruption on power loss.
    let applied_journal: String =
        conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    if !applied_journal.eq_ignore_ascii_case(config.journal_mode.pragma_value()) {
        return Err(WalletStorageError::JournalModeNotApplied {
            requested: config.journal_mode.pragma_value(),
            actual: applied_journal,
        });
    }
    conn.pragma_update(None, "synchronous", config.synchronous.pragma_value())?;
    // Freed pages otherwise keep their content, so a deleted wallet's
    // addresses, scripts, keys and contact data stay readable in the file — and
    // `Backup` copies pages, freelist included, into every later snapshot.
    // `FAST` zeroes freed content within a page already being rewritten, which
    // is the right steady-state cost; `delete_wallet` raises it to `ON` for the
    // cascade, where whole pages are released and only `ON` clears them.
    conn.pragma_update(None, "secure_delete", SECURE_DELETE_STEADY_STATE)?;
    // Read back like `journal_mode`: `pragma_update` does not error when the
    // setting does not take, and a silent `0` here is an at-rest guarantee the
    // crate documents and does not have.
    let applied_secure_delete = secure_delete_mode(conn)?;
    if applied_secure_delete != SECURE_DELETE_STEADY_STATE_VALUE {
        return Err(WalletStorageError::SecureDeleteNotApplied {
            actual: applied_secure_delete,
        });
    }
    let ms = safe_cast::u64_to_i64(
        "busy_timeout_ms",
        u64::try_from(config.busy_timeout.as_millis()).unwrap_or(i64::MAX as u64),
    )?;
    conn.pragma_update(None, "busy_timeout", ms)?;
    Ok(())
}

/// Apply every populated sub-changeset under one transaction and
/// commit. Returned `Err` is the per-area / commit failure verbatim —
/// classification + buffer restore happen one level up. Takes the
/// already-locked connection so the caller can span the take/write
/// window with a single lock.
/// The platform address reset of `wallet_id`, in one transaction: committed
/// whole, or rolled back when the transaction is dropped on an error.
fn reset_platform_address_state_in_one_tx(
    conn: &mut Connection,
    wallet_id: &WalletId,
) -> Result<(), WalletStorageError> {
    let tx = conn.transaction()?;
    schema::platform_addrs::reset(&tx, wallet_id)?;
    tx.commit().map_err(WalletStorageError::from_commit)?;
    Ok(())
}

fn truncate_chain_in_one_tx(
    conn: &mut Connection,
    wallet_id: &WalletId,
    truncation: &ChainTruncation,
) -> Result<Vec<Txid>, WalletStorageError> {
    let tx = conn.transaction()?;
    let removed = schema::core_state::apply_truncation(&tx, wallet_id, truncation)?;
    schema::versions::bump_domain(&tx, wallet_id, schema::versions::Domain::Core)?;
    if schema::dashpay::unconfirm_payments(&tx, wallet_id, &removed)? {
        let domain = schema::versions::Domain::DashpayPaymentsOverlay;
        schema::versions::bump_domain(&tx, wallet_id, domain)?;
    }
    tx.commit().map_err(WalletStorageError::from_commit)?;
    Ok(removed)
}

fn write_changeset_in_one_tx(
    conn: &mut Connection,
    wallet_id: &WalletId,
    cs: &PlatformWalletChangeSet,
) -> Result<(), WalletStorageError> {
    let tx = conn.transaction()?;
    apply_changeset_to_tx(&tx, wallet_id, cs)?;
    tx.commit().map_err(WalletStorageError::from_commit)?;
    Ok(())
}

/// Apply every populated sub-changeset of `cs` against `tx` without
/// committing (caller owns the tx).
fn apply_changeset_to_tx(
    tx: &rusqlite::Transaction<'_>,
    wallet_id: &WalletId,
    cs: &PlatformWalletChangeSet,
) -> Result<(), WalletStorageError> {
    if let Some(meta) = cs.wallet_metadata.as_ref() {
        schema::wallets::upsert(tx, wallet_id, meta)?;
    }
    if !cs.account_pool_resets.is_empty() {
        schema::core_pool::retire_replaced_pools(
            tx,
            wallet_id,
            &cs.account_pool_resets,
            &cs.account_registrations,
        )?;
    }
    if !cs.account_registrations.is_empty() {
        schema::accounts::apply_registrations(tx, wallet_id, &cs.account_registrations)?;
    }
    if !cs.provider_key_account_registrations.is_empty() {
        schema::accounts::apply_provider_registrations(
            tx,
            wallet_id,
            &cs.provider_key_account_registrations,
        )?;
    }
    // Pools land before core so the UTXO writer can attribute each outpoint
    // to its owning account by matching the outpoint's script against a
    // freshly-written `core_address_pool` row.
    if !cs.account_address_pools.is_empty() {
        schema::core_pool::apply_pools(tx, wallet_id, &cs.account_address_pools)?;
    }
    if !cs.pending_contact_crypto_added.is_empty() || !cs.pending_contact_crypto_cleared.is_empty()
    {
        schema::pending_contact_crypto::apply_pending_contact_crypto(
            tx,
            wallet_id,
            &cs.pending_contact_crypto_added,
            &cs.pending_contact_crypto_cleared,
        )?;
    }
    if let Some(core) = cs.core.as_ref() {
        schema::core_state::apply(tx, wallet_id, core)?;
    }
    #[cfg(feature = "shielded")]
    if let Some(shielded) = cs.shielded.as_ref() {
        schema::shielded_viewing_keys::apply(tx, wallet_id, shielded)?;
    }
    if let Some(identities) = cs.identities.as_ref() {
        schema::identities::apply_upserts(tx, wallet_id, identities)?;
    }
    if let Some(keys) = cs.identity_keys.as_ref() {
        schema::identity_keys::apply(tx, wallet_id, keys)?;
    }
    if let Some(contacts) = cs.contacts.as_ref() {
        schema::contacts::apply(tx, wallet_id, contacts)?;
    }
    if let Some(addrs) = cs.platform_addresses.as_ref() {
        schema::platform_addrs::apply(tx, wallet_id, addrs)?;
    }
    if let Some(locks) = cs.asset_locks.as_ref() {
        schema::asset_locks::apply(tx, wallet_id, locks)?;
    }
    if let Some(invitations) = cs.invitations.as_ref() {
        schema::invitations::apply(tx, wallet_id, invitations)?;
    }
    if let Some(dpns_name_states) = cs.dpns_name_states.as_ref() {
        schema::dpns_name_states::apply(tx, wallet_id, dpns_name_states)?;
    }
    if let Some(scan_state) = cs.identity_scan_state.as_ref() {
        schema::identity_scan_states::apply(tx, wallet_id, scan_state)?;
    }
    if let Some(key_exchanges) = cs.key_exchanges.as_ref() {
        schema::key_exchanges::apply(tx, wallet_id, key_exchanges)?;
    }
    if let Some(record) = cs.dashpay_backfill.as_ref() {
        schema::dashpay_backfill::apply(tx, wallet_id, record)?;
    }
    if let Some(balances) = cs.token_balances.as_ref() {
        schema::token_balances::apply(tx, wallet_id, balances)?;
    }
    if cs.dashpay_profiles.is_some() || cs.dashpay_payments_overlay.is_some() {
        schema::dashpay::apply(
            tx,
            wallet_id,
            cs.dashpay_profiles.as_ref(),
            cs.dashpay_payments_overlay.as_ref(),
        )?;
    }
    // Identity removals land LAST: the delete cascades every identity-scoped
    // child row, so running it before the writers above would instead pull
    // the FK parent out from under their inserts and fail the whole store.
    // See `schema::identities::apply_removals`.
    if let Some(identities) = cs.identities.as_ref() {
        schema::identities::apply_removals(tx, wallet_id, identities)?;
    }
    // Bump each touched domain's version inside this same tx so a domain's
    // cache-invalidation marker commits atomically with its data.
    schema::versions::bump_touched_domains(tx, wallet_id, cs)?;
    Ok(())
}

/// Take a single auto-backup. Shared code path for open-time
/// (pre-migration), pre-restore, and pre-delete invocations. Returns
/// the absolute path written, or [`WalletStorageError::AutoBackupDisabled`]
/// when `auto_backup_dir` is `None`.
pub(crate) fn run_auto_backup(
    src_conn: &Connection,
    auto_backup_dir: Option<&Path>,
    kind: BackupKind<'_>,
    operation: AutoBackupOperation,
) -> Result<Option<PathBuf>, WalletStorageError> {
    let Some(dir) = auto_backup_dir else {
        return Err(WalletStorageError::AutoBackupDisabled { operation });
    };
    ensure_dir(dir)?;
    let dest = dir.join(backup::auto_backup_filename(kind));
    backup::run_to(src_conn, &dest)?;
    Ok(Some(dest))
}

fn ensure_dir(dir: &Path) -> Result<(), WalletStorageError> {
    create_owner_only_dirs(dir).map_err(|source| WalletStorageError::AutoBackupDirUnwritable {
        dir: dir.to_path_buf(),
        source,
    })?;
    // Fast-fail writability probe. TOCTOU by construction (the dir can flip
    // before `run_to`), but the real write has its own error path, so the
    // worst case is a later typed error instead of this early one.
    match tempfile::NamedTempFile::new_in(dir) {
        Ok(_probe) => Ok(()),
        Err(source) => Err(WalletStorageError::AutoBackupDirUnwritable {
            dir: dir.to_path_buf(),
            source,
        }),
    }
}

fn count_pending(
    conn: &mut Connection,
    embedded: &[(i32, String)],
) -> Result<usize, WalletStorageError> {
    if !crate::sqlite::migrations::has_schema_history(conn)? {
        return Ok(embedded.len());
    }
    let applied: std::collections::HashSet<i64> = {
        let mut stmt = conn.prepare("SELECT version FROM refinery_schema_history")?;
        let rows: Result<std::collections::HashSet<i64>, _> =
            stmt.query_map([], |row| row.get::<_, i64>(0))?.collect();
        rows?
    };
    Ok(embedded
        .iter()
        .filter(|(v, _)| !applied.contains(&(*v as i64)))
        .count())
}

fn current_schema_version(conn: &Connection) -> Result<Option<i32>, WalletStorageError> {
    let row = conn
        .query_row(
            "SELECT MAX(version) FROM refinery_schema_history",
            [],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten();
    Ok(row.map(|v| v as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every table in the migrated schema is accounted for: rehydrated by
    /// `load()`, reachable through a dedicated production API, listed as
    /// unimplemented, or schema infrastructure. A table in none of those
    /// lists is state this crate persists and never reports — which is
    /// exactly how `pending_contact_crypto` and `invitations` stayed
    /// invisible while `unimplemented_rows` reported zero.
    ///
    /// The catalogue is read from `sqlite_master` rather than scanned out of
    /// the migration text, because DDL text lies about `RENAME` and `DROP`
    /// and this schema does several of both.
    #[test]
    fn every_table_in_the_schema_is_accounted_for() {
        // Rehydrated into `ClientStartState` by `load()`.
        const REHYDRATED_BY_LOAD: &[&str] = &[
            "account_registrations",
            "asset_locks",
            "contacts",
            "core_address_pool",
            "core_address_pool_retired",
            "core_instant_locks",
            "core_locked_outpoints",
            "core_sync_state",
            "core_transactions",
            "core_utxos",
            "exchange_document_cursors",
            "identities",
            "identity_keys",
            "identity_scan_failed_indices",
            "identity_scan_states",
            "ignored_senders",
            "key_exchange_channel_counters",
            "key_exchange_cursors",
            "key_exchange_read_heights",
            "key_exchange_tag_keys",
            "key_exchanges",
            "platform_address_sync",
            "platform_addresses",
            "platform_p2pqkh_addresses",
            "private_contact_requests_v2",
            "wallets",
        ];
        // Not rehydrated by `load()`, but read on demand by a production
        // entry point, so the state is reachable rather than abandoned.
        const READ_BY_A_DEDICATED_API: &[&str] = &[
            "core_transaction_inputs", // core_history::apply
            "dpns_name_states",        // get_dpns_name_state
            "meta_contact",            // the kv object store
            "meta_data_versions",      // schema::versions
            "meta_global",             // the kv object store
            "meta_identity",           // the kv object store
            "meta_platform_address",   // the kv object store
            "meta_store_generation",   // schema::versions
            "meta_token",              // the kv object store
            "meta_wallet",             // the kv object store
            "outbox_attempts",         // pending_operation_store
            "outbox_gates",            // pending_operation_store
            "outbox_operations",       // pending_operation_store
            "tracked_masternodes",     // load_tracked_masternodes
        ];
        const INFRASTRUCTURE: &[&str] = &["refinery_schema_history"];
        // First pre-repair bytes, retained for recovery.
        const RETAINED_FOR_RECOVERY: &[&str] = &["core_transaction_record_originals"];
        // `load()` rehydrates these only with the `shielded` feature on, so
        // the classification follows the build rather than claiming one.
        #[cfg(feature = "shielded")]
        const FEATURE_GATED: &[&str] = &["shielded_viewing_keys"];
        #[cfg(not(feature = "shielded"))]
        const FEATURE_GATED: &[&str] = &[];
        #[cfg(feature = "shielded")]
        const NOT_REHYDRATED_WITHOUT_FEATURE: &[&str] = &[];
        #[cfg(not(feature = "shielded"))]
        const NOT_REHYDRATED_WITHOUT_FEATURE: &[&str] = &["shielded_viewing_keys"];

        let mut conn = Connection::open_in_memory().expect("in-memory db");
        crate::sqlite::migrations::run(&mut conn).expect("migrate");
        let tables: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'table' \
                       AND name NOT LIKE 'sqlite_%' ORDER BY name",
                )
                .expect("read the catalogue");
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .expect("read the catalogue")
                .collect::<Result<Vec<_>, _>>()
                .expect("read the catalogue");
            rows
        };
        assert!(
            tables.len() > 20,
            "the catalogue probe returned {} tables, which cannot be right — \
             a probe that finds nothing proves nothing",
            tables.len()
        );

        let unaccounted: Vec<&String> = tables
            .iter()
            .filter(|table| {
                !REHYDRATED_BY_LOAD.contains(&table.as_str())
                    && !READ_BY_A_DEDICATED_API.contains(&table.as_str())
                    && !LOAD_UNIMPLEMENTED_TABLES.contains(&table.as_str())
                    && !INFRASTRUCTURE.contains(&table.as_str())
                    && !RETAINED_FOR_RECOVERY.contains(&table.as_str())
                    && !FEATURE_GATED.contains(&table.as_str())
                    && !NOT_REHYDRATED_WITHOUT_FEATURE.contains(&table.as_str())
            })
            .collect();
        assert!(
            unaccounted.is_empty(),
            "unaccounted tables: {unaccounted:?}. A new table must join one of \
             this test's lists. If `load()` does not read it and no other entry \
             point does, it belongs in LOAD_UNIMPLEMENTED_TABLES so its rows are \
             COUNTED — do not add it here to silence the test."
        );
    }

    /// `LOAD_UNIMPLEMENTED_TABLES` is hand-maintained beside the logical
    /// `LOAD_UNIMPLEMENTED` list, so a table renamed in a migration would
    /// otherwise surface as a failing probe on a user's database.
    #[test]
    fn every_unimplemented_table_exists_in_the_migrated_schema() {
        let mut conn = Connection::open_in_memory().expect("in-memory db");
        crate::sqlite::migrations::run(&mut conn).expect("migrate");
        for table in LOAD_UNIMPLEMENTED_TABLES {
            let found: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .expect("probe sqlite_master");
            assert_eq!(found, 1, "{table} is missing from the migrated schema");
        }
        assert_eq!(
            count_unimplemented_rows(&conn).expect("the probe must run against the real schema"),
            0,
            "a freshly migrated database holds no unread rows"
        );
    }
}
