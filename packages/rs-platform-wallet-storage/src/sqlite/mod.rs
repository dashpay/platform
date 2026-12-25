//! SQLite-backed persistence for `platform-wallet`.
//!
//! Implements [`PlatformWalletPersistence`](platform_wallet::changeset::PlatformWalletPersistence)
//! with a per-wallet in-memory buffer, atomic per-wallet flushes, online
//! backup, retention, and a maintenance CLI. The submodules form the
//! internal layout — most callers reach for the re-exports at the crate
//! root instead.

pub mod backup;
pub(crate) mod buffer;
pub mod config;
pub(crate) mod conn;
pub mod error;
#[cfg(feature = "kv")]
pub mod kv;
pub mod persister;
mod provider_accounts;
pub mod rehydrate;
pub mod reports;
pub mod util;

// `schema` and `migrations` exist only to support the persister. They are
// `pub(crate)` in production builds; the `__test-helpers` feature widens
// them to `pub` so this crate's integration tests can drive the
// per-area readers/writers directly.
#[cfg(any(test, feature = "__test-helpers"))]
pub mod migrations;
#[cfg(not(any(test, feature = "__test-helpers")))]
pub(crate) mod migrations;
#[cfg(any(test, feature = "__test-helpers"))]
pub mod schema;
#[cfg(not(any(test, feature = "__test-helpers")))]
pub(crate) mod schema;

// `LoadCtx` is the policy input every core-state reader takes, and
// `rehydrate::apply_persisted_core_state` — the crate's public rehydration
// entry point — takes one too, so it is public unconditionally.
pub mod load_ctx;

// The pending operation store of the database: the `OutboxStore` a wallet
// manager built over a `SqlitePersister` is given.
pub mod outbox;

pub use config::{
    default_auto_backup_dir, FlushMode, JournalMode, LoadPolicy, SqlitePersisterConfig, Synchronous,
};
pub use error::{AutoBackupOperation, WalletStorageError};
pub use load_ctx::{LoadCtx, LoadDegradation, LoadSite};
pub use outbox::SqliteOutboxStore;
// `OwningAccount` names two of `rehydrate::apply_persisted_core_state`'s
// parameters, and `schema` is `pub(crate)` unless `__test-helpers` is on — a
// feature downstream MUST NOT enable. Re-exported for the same reason
// `load_ctx` is public: a public entry point whose parameter types cannot be
// named from a default build is not callable from one.
pub use persister::{prune_backups_in, PruneReport, RetentionPolicy, SqlitePersister};
pub use reports::{CommitReport, DeleteWalletReport};
#[doc(inline)]
pub use schema::core_pool::OwningAccount;

// Versioned blob readers are useful to hosts inspecting pre-migration backups.
pub use schema::{dashpay::decode_profile, identities::decode_identity};
