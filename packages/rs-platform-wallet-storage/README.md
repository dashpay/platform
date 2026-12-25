# platform-wallet-storage

SQLite persistence for [platform-wallet](../rs-platform-wallet), a store for
wallet secrets, and a maintenance CLI. One database file holds many wallets.

**The persister never writes a plaintext private key.** Mnemonics, seeds and keys
go through `SecretStore`. [SECRETS.md](SECRETS.md) has the boundary, its
exceptions and the threat model.

```rust,no_run
use std::sync::Arc;
use platform_wallet::changeset::PlatformWalletPersistence;
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig};

let persister: Arc<dyn PlatformWalletPersistence> =
    Arc::new(SqlitePersister::open(SqlitePersisterConfig::new("/tmp/wallets.db"))?);
# Ok::<_, platform_wallet_storage::WalletStorageError>(())
```

## What a caller must handle

- **Failed writes.** After `FlushRetryable` the changeset is still buffered:
  retry the flush, do not store it again. A changeset refused before it was
  buffered (`StoreAndCommitError::NotStaged`) must be stored again. After any
  other failed commit the buffer was dropped.
- **`FlushMode::Manual`** does not flush on drop. Call `commit_writes` first.
- **A poisoned connection lock is permanent.** Drop the `SqlitePersister` and
  open a new one.
- **A corrupt row aborts `load()`.** `LoadPolicy::Recovery` loads what it can
  and refuses every write. To recover: `backup_to`, `restore_from`,
  then reopen with the default policy.

## Trust model

The database is trusted local state, owned by the user who runs the process.
Someone who can write to it can already read that process's memory, so
attacker-authored databases are out of scope. Size limits, integrity checks and
column cross-checks limit damage from bugs, crashes and bad storage. They are
not security controls.

Restore checks a backup's structure, not where it came from. Protect the backup
directory like the database.

## Schema changes

The schema is the files in [migrations/](migrations), applied on every open.
Each one says why it exists.

- Never edit a migration that a build has applied. Its checksum is stored in
  the database, and a mismatch stops that database from opening.
  `sqlite_schema_pinning.rs` pins the rendered SQL.
- Add a migration with the next version number.
- Write a `CHECK` list as a literal, never from a Rust constant, so a new enum
  variant cannot rewrite applied SQL.

## CLI

```text
platform-wallet-storage --db <path> migrate [--no-auto-backup]
platform-wallet-storage --db <path> backup --out <dir-or-file>
platform-wallet-storage --db <path> restore --from <backup.db> --yes
platform-wallet-storage prune --in <dir> [--keep-last N] [--max-age 30d]
```

Exit codes: `0` success, `1` runtime error, `2` usage error, `3` validation
failure.

## Tests

```bash
cargo test -p platform-wallet-storage --all-features
```

The Cargo features are documented in [Cargo.toml](Cargo.toml).
