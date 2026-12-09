# platform-wallet-storage

## Why this crate exists

A wallet on Dash Platform carries a lot of **public** state — UTXOs,
transactions, account registrations, address pools, identities and their
public keys, contacts, asset locks, token balances, DashPay overlays, and
platform-address sync snapshots. A client needs all of it on disk so it
can restart and pick up where it left off instead of re-scanning the chain
from genesis. Until now every integrator built that storage themselves.

`platform-wallet-storage` is the ready-to-use, embeddable answer: a SQLite
persistence backend for [`platform-wallet`](../rs-platform-wallet), plus a
small set of operational tools around it. One `.db` file holds many
wallets, durable across restarts, with online backup, restore, and
migration handled for you — and a contract you can lean on: **no
private-key material is ever written to that file.**

## What integrators get

- **Durable multi-wallet storage** in a single SQLite file. Every
  per-wallet row is keyed by `wallet_id`, so one file is the home for as
  many wallets as the host app manages. Writers use `prepare_cached` and
  the database runs WAL journaling by default.
- **The private-key boundary, in writing.** Mnemonics, seeds, and raw
  private keys never touch this file. Public-only material goes to SQLite;
  signing material stays in the OS keyring or the encrypted vault. See
  [SECRETS.md](./SECRETS.md).
- **Backup, restore, and migration handled for you.** Backups use
  SQLite's online backup API (safe under a concurrent writer); restores
  use SQLite exclusive locking plus `BEGIN EXCLUSIVE` so peers back off
  instead of racing the swap; schema migrations apply automatically on every
  open.
- **A flush contract you can build retries on.** Transient SQLite
  failures return a *retryable* error with the buffered changeset intact;
  fatal and constraint failures are reported distinctly and drop the
  buffer. A corrupt database surfaces as a typed error on load rather than
  silently losing rows.
- **Crypto on by default.** The `secrets` backends ship in the default
  feature set, so `Cargo.lock` unconditionally pins the reviewed crypto
  stack.

## Features

### SQLite persister

The flagship: an implementation of `platform-wallet`'s
`PlatformWalletPersistence` over a single SQLite file. One database, many
wallets, every per-wallet row carrying a `wallet_id BLOB` primary-key
component. The persister is `Send + Sync` and usable behind
`Arc<dyn PlatformWalletPersistence>`. Wallet removal
([`SqlitePersister::delete_wallet`]) and explicit Manual-mode commit
([`SqlitePersister::commit_writes`]) are inherent methods on the persister,
not part of the trait.

### Strict loading and recovery mode

`load()` is **strict by default**: any persisted row that fails to decode,
contradicts its typed columns, or cannot be routed back to its account
aborts the load. A corrupted wallet is never handed back half-formed —
which matters most in the address pools, where a swallowed failure leaves a
previously-used address unmarked and lets it be handed out again as a fresh
receive address.

`SqlitePersisterConfig::with_load_policy(LoadPolicy::Recovery)` opts into a
best-effort load for diagnosis and rescue: those failures are logged and
counted on `SqlitePersister::last_load_degradation()` instead of returned.
Recovery makes the persister **read-only** — `store`, `flush`,
`commit_writes`, `delete_wallet`, `prune_backups`, and the KV `put` /
`delete` all return `ReadOnlyRecoveryMode` — so a degraded projection can
never be written back over good rows. `backup_to` stays available, and
snapshot → `restore_from` → reopen strict is the intended way out.

Recovery introduces no new tolerance: anything fatal today (an oversize
blob, an unusable schema version, a failed `PRAGMA integrity_check`) stays
fatal. The open-time gates in particular are unconditional, because `open()`
runs migrations and migrating a structurally corrupt file only deepens the
damage. Recovery also refuses `auto_backup_dir = None`, so the rescue
attempt always keeps a rollback point.

Both policies report unavailable address owners
(`OrphanedUtxoOwner`), addresses unresolved by the bounded funds-account
search (`UnresolvedUtxoAddress`), pool rows above their derivation budget
(`PoolRowBeyondDerivationBudget`), and stored reservations no restored pool
took back (`UnrestoredPoolReservation`). A used or reserved one-time funding
key above that budget or without a matching restored pool instead fails
the wallet: Strict aborts the load; Recovery drops that wallet and reports
`WalletRehydration`. A live standard (BIP44 or BIP32) reservation under a
nonzero key class also fails its wallet; the check runs once the wallet has a
restored account.

An external DashPay pool row that no longer matches the contact's current
key is reported as `StaleContactPoolRow`. An address known at a different
index in that contact pool fails validation, as does a typed row whose key
does not produce its script. If no funds account derives the stale address
within the bounded search, the loader reports its unspent outputs as
`StaleContactUtxo` and excludes them from the balance while the stale row
survives. The load derives the contact pool through its highest stored index,
so the next payment to that contact persists the whole pool and overwrites
every stale row within the derivation budget. On the next load, `fallback_account`
places the old coin in the first funds account and the loader reports
`UnresolvedUtxoAddress`. The balance then includes a coin the wallet cannot
sign for. [Pool restore rules and known limitation](SCHEMA.md#core_address_pool)

`LoadDegradation` also reports `unimplemented_rows`: rows sitting in tables
`load()` has no reader for. Those are intact, merely unread, so they never
set the `degraded` flag.

### KV / ObjectId metadata

The `kv` feature adds a per-object key/value store ([`KvStore`](src/kv.rs))
for stashing app-managed metadata — aliases, flags, notes, sync hints,
ordering — alongside wallet objects. It is independent of
`PlatformWalletPersistence`: reads and writes go straight to the store
without flowing through the wallet changeset buffer. A no-foreign-key soft
cascade means metadata can be attached *ahead* of sync and still gets
cleaned up when its wallet is deleted.

### Secrets

The `secrets` module ([SECRETS.md](./SECRETS.md)) is where signing material
that the persister refuses to touch actually lives. One `SecretStore` front
door fronts two backends: an in-house encrypted-file vault (Argon2id +
XChaCha20-Poly1305) and the OS keyring. Wrappers zeroize on drop and the
error surface is typed and secret-free. It is fully implemented and **on by
default.**

### Maintenance CLI

The `cli` feature ships the `platform-wallet-storage` binary with four
subcommands — `migrate`, `backup`, `restore`, `prune` — for operating the
database without writing custom code.

---

## Testing

Run `cargo test -p platform-wallet-storage --all-features` for complete
crate coverage. A plain package test leaves the default-off `serde` feature
disabled, so it exercises the *absence* of `SecretString: Deserialize`
instead of the impl; every other test runs in both configurations.

---

## Technical details

### Library usage

```rust,no_run
use std::sync::Arc;
use platform_wallet::changeset::PlatformWalletPersistence;
use platform_wallet_storage::{SqlitePersister, SqlitePersisterConfig};

let config = SqlitePersisterConfig::new("/tmp/wallets.db");
let persister: Arc<dyn PlatformWalletPersistence> =
    Arc::new(SqlitePersister::open(config)?);
# Ok::<_, platform_wallet_storage::WalletStorageError>(())
```

The same types are also reachable via their canonical submodule path —
`platform_wallet_storage::sqlite::SqlitePersister` — for callers that want
to be explicit about the backend.

`SqlitePersisterConfig::new(path)` produces sensible defaults: `Immediate`
flush, 5 s busy timeout, WAL journal, `NORMAL` synchronous, and an
auto-backup dir at `<db_dir>/backups/auto/`.

Schema migrations are versioned Rust files under `migrations/`, applied via
[`refinery`](https://github.com/rust-db/refinery) on every `open`. The current
migrations V001-V007 have already been published on `v4.2-dev`: their bodies
are frozen byte-for-byte and their versions are never reassigned to different
DDL. Later migrations are append-only once published. A `CHECK` domain inside
any migration is a frozen literal, never
interpolated from a live Rust const, so adding an enum variant cannot rewrite
an applied migration's SQL. Both rules exist because refinery validates an
applied migration's checksum against the embedded migration of the same
version, and a mismatch means the database never opens again.

An upgrade applies its pending SQL, typed legacy-state conversion, and schema
history in one transaction. The V008-V011 conversion recovers registration
discriminators from their blobs and preserves legacy pool ownership, used and
reserved states, public keys, and separately recorded derived addresses.
Malformed state belonging to an existing wallet fails the upgrade and leaves
the original schema, data, history, and pre-migration backup intact. Legacy
pool tables remain available when stopping at V008-V010 and are retired only
after their conversion succeeds.

#### Flush semantics (store / flush)

`flush()` and `Immediate`-mode `store()` succeed-or-restore: on a transient
SQLite failure (`SQLITE_BUSY` / `SQLITE_LOCKED`) the buffered changeset is
merged back into the per-wallet buffer (LWW with anything `store()`-d during
the failed transaction) and the call returns a
`PersistenceError::Backend { kind: Transient, source }` whose source carries
the marker `flush failed transiently`. **Retry the call** — do not discard
state. Fatal failures (integrity check, encode error, mutex poison, …)
return `kind: Fatal` (or `kind: Constraint` for SQL constraint violations)
and drop the buffer.

##### Connection mutex poison is permanent

A `LockPoisoned` result means a panic occurred while the persister held its
SQLite connection lock. The connection is never recovered because it may
still contain a transaction interrupted by that panic. Drop the
`SqlitePersister` and construct a fresh instance with `SqlitePersister::open`
on the same path before attempting more work; the same-path open guard is
released when the poisoned instance is dropped.

Every later `store()`, `flush()`, `commit_writes()`, `load()`, and
`delete_wallet()` call returns `LockPoisoned`. Detection also discards every
buffered changeset because none can be made durable through the poisoned
connection.

The full classification lives on
[`WalletStorageError::is_transient`](src/sqlite/error.rs) and the companion
[`WalletStorageError::persistence_kind`](src/sqlite/error.rs) that selects
the trait-side kind. The `source` field is a
`Box<dyn Error + Send + Sync>` over the original `WalletStorageError` —
operators can walk `Error::source()` for the full typed chain; the outer
`Display` carries the variant marker + hex wallet id so production-log greps
still work.

##### One changeset, one answer (`store_and_commit`)

`store()` followed by `flush()` is two calls, and in `Manual` mode anything
that drains the wallet's buffer can run between them: a `commit_writes()`,
another `flush()`. If that drain takes the changeset and fails for good, the
caller's own `flush()` then succeeds over an empty buffer and reports nothing.
A caller that acts on a record being on disk uses
`PlatformWalletPersistence::store_and_commit` instead. It merges the changeset
and commits the wallet's buffer under the one connection guard every drain
takes, in either flush mode, so its result is for exactly what it staged:

- `Ok(())`: the changeset is on disk, behind everything that was buffered
  for the wallet before it.
- `StoreAndCommitError::NotStaged`: refused before it reached the buffer
  (recovery mode, an identity-slot conflict). The buffer is as it was and
  nothing was written.
- `StoreAndCommitError::NotCommitted`: merged, and the transaction failed.
  After a transient failure the changeset is back in the buffer for a later
  `flush()`, `commit_writes()` or `store_and_commit`; **do not issue it
  again**. After any other failure it was dropped with the rest of the buffer.
  A poisoned lock is reported this way too (`LockPoisoned`): detection
  discards every buffered changeset, so the buffer is not as it was.

That holds in `Immediate` mode as well. `store_commits_inline()` is `true`
there because a `store()` that returns `Ok` is on disk, not because the buffer
is always empty: a changeset whose commit failed transiently stays in it until
the next `store()`, `flush()`, `commit_writes()` or `store_and_commit` writes
it or drops it. A caller that asks whether everything stored is on disk
flushes in either mode, which is what the wallet does for a backend that
offers `store_and_commit`.

A `SqlitePersister` configured with [`FlushMode::Manual`] does NOT
auto-flush from `Drop`; it emits a `tracing::error!` on drop if the buffer
still holds uncommitted writes (with `dirty_wallets` and `total_fields`
fields). Call [`SqlitePersister::commit_writes`] (or per-wallet `flush`)
before drop to make Manual-mode writes durable.
[`SqlitePersister::commit_writes`] returns a `CommitReport` whose
`succeeded` / `failed` / `still_pending` vectors classify each dirty wallet
so one failed wallet does not hide its siblings.

A wallet that makes a record durable before acting on it counts only the
flushes it makes itself. A commit made here, or a `flush` called on the
persister directly, is not one of them, so the persister counts every
changeset it drops without writing, whichever call drained the buffer, and
reports the count through `PlatformWalletPersistence::buffered_writes_dropped`.
The wallet then refuses to trust a record such a commit may have taken.

#### load() reconstruction

`SqlitePersister::load()` returns a fully-rehydrated `ClientStartState`
(plain struct — no `#[non_exhaustive]`). Both slots are populated:

| Slot | Reader | Status |
|---|---|---|
| `platform_addresses` | `schema::platform_addrs::load_all` (a fixed set of grouped scans over `platform_address_sync`, `platform_addresses`, and `account_registrations`, driven by the `wallets::list_ids` wallet universe) | populated |
| `wallets`            | per-wallet `schema::<area>` readers (see below) | populated |

Each `ClientStartState::wallets` entry is a **keyless** `ClientWalletStartState`
reconstructed from these per-area readers:

| Field | Reader |
|---|---|
| `network` / `birth_height` | `schema::wallets::fetch` |
| `account_manifest` | `schema::accounts::load_state` |
| `core_state` | `schema::core_state::load_state` |
| `identity_manager` | `schema::identities::load_prekeyed` (folds persisted identities, public identity keys, and contacts into each `ManagedIdentity`) |
| `unused_asset_locks` | `schema::asset_locks::load_unconsumed` (`Consumed`-filtered — spent locks stay on disk but are never resurrected) |
| `contacts` | folded into `identity_manager` by `load_prekeyed`; the standalone field stays empty |
| `identity_keys` | folded into `identity_manager` by `load_prekeyed`; the standalone field stays empty |

The persisted payload stores **no** `Wallet` and no key material. `load()`
reconstructs the full keyless payload, rebuilding each wallet
external-signable (`Wallet::new_external_signable` from the manifest) with
on-demand signing-key derivation through the `sign_with_mnemonic_resolver`
path. `PlatformWalletManager::load_from_persistor` then rehydrates the
manager's wallet maps from that payload, reconstructing and registering
every persisted wallet.

What a failed decode or an inconsistent row does to the call is the load
contract, stated once in [Strict loading and recovery
mode](#strict-loading-and-recovery-mode) above — read it there. Failures
that abort surface as a typed
[`WalletStorageError`](src/sqlite/error.rs); the variants are documented on
the enum rather than listed a second time here, where the list would go
stale the next time one is added.

The summary `tracing::info!` reports the per-call counts plus the
degradation snapshot. Its fields are the `info!` call in
`SqlitePersister::load` and are deliberately not enumerated here — an
exhaustive field list in a README drifts on the first addition.
Persisted-but-unread areas are named in `LOAD_UNIMPLEMENTED` and
row-counted from `LOAD_UNIMPLEMENTED_TABLES`.

### KV metadata API

Each [`ObjectId`](src/kv.rs) variant addresses a dedicated `meta_*` table
across six scopes:

| `ObjectId` | Table | Scope |
|---|---|---|
| `Global` | `meta_global` | App-wide; no parent, survives wallet deletion |
| `Wallet(wid)` | `meta_wallet` | Per wallet |
| `Identity(id)` | `meta_identity` | Per identity |
| `Token { identity_id, token_id }` | `meta_token` | Per token balance |
| `Contact { wallet_id, owner_id, contact_id }` | `meta_contact` | Per contact (any lifecycle state) |
| `PlatformAddress { wallet_id, address }` | `meta_platform_address` | Per platform address |

**No-FK soft cascade.** Except for `Global`, a `put` does NOT require the
parent object to exist yet — metadata may be attached ahead of sync. When a
wallet is deleted, `AFTER DELETE` triggers broom every `meta_*` row keyed to
that wallet (by `wallet_id`, or by `identity_id` via the identity cascade) —
including rows whose typed parent was never written. `Global` is the only
scope that survives a wallet delete. Values are opaque `Vec<u8>` (the app
picks its own serialization); keys are 1..=128 chars and values are capped
at 16 MiB (`MAX_VALUE_LEN`), enforced by `put` before the write. For the
orphan-metadata limitation and future garbage-collection semantics, see
[SCHEMA.md](./SCHEMA.md#orphan-metadata-and-future-garbage-collection).

The four `KvStore` methods:

```rust,ignore
fn get(&self, scope: &ObjectId, key: &str) -> Result<Option<Vec<u8>>, KvError>;
fn put(&self, scope: &ObjectId, key: &str, value: &[u8]) -> Result<(), KvError>;
fn delete(&self, scope: &ObjectId, key: &str) -> Result<(), KvError>; // idempotent
fn list_keys(&self, scope: &ObjectId, prefix: Option<&str>) -> Result<Vec<String>, KvError>;
```

```rust,no_run
use platform_wallet_storage::{KvStore, ObjectId, SqlitePersister, SqlitePersisterConfig};

let persister = SqlitePersister::open(SqlitePersisterConfig::new("/tmp/wallets.db"))?;
persister.put(&ObjectId::Global, "ui.theme", b"dark")?;
let theme: Option<Vec<u8>> = persister.get(&ObjectId::Global, "ui.theme")?;
let keys = persister.list_keys(&ObjectId::Global, Some("ui."))?;
# Ok::<_, Box<dyn std::error::Error>>(())
```

### CLI usage

```text
platform-wallet-storage --db <path> migrate [--no-auto-backup]
platform-wallet-storage --db <path> backup --out <dir-or-file>
platform-wallet-storage --db <path> restore --from <backup.db> --yes
platform-wallet-storage prune --in <dir> [--keep-last N] [--max-age 30d]
```

Destructive subcommands (`restore`) REQUIRE `--yes` — invoking them without
it exits 2 with a usage error. `--no-auto-backup` opts out of the
pre-restore (or pre-migration) auto-backup; it is the only supported way to
disable auto-backup.

Wallet removal is a library-only API
([`SqlitePersister::delete_wallet`] / `delete_wallet_skip_backup`); no CLI
subcommand exposes it. `delete_wallet` returns a `DeleteWalletReport`
carrying the deleted `wallet_id` and the pre-delete `backup_path` — the
rows themselves are removed by the native FK cascade plus the `meta_*`
soft-cascade triggers, so there is no per-table receipt.

Logging: `-v` / `-vv` / `-vvv` enable `info` / `debug` / `trace`
respectively on stderr; `-q` suppresses non-error output.

Exit codes: `0` success, `1` runtime error, `2` usage error, `3` validation
failure (e.g. corrupt backup source).

**Restore exclusion.** `restore` opens a short-lived writer connection on
the destination DB in exclusive locking mode and holds a `BEGIN EXCLUSIVE`
transaction through validation and staging. This interlocks with every other
SQLite peer — sibling `SqlitePersister` handles, bare `rusqlite::Connection`
instances, the CLI — so concurrent reads and writes back off via SQLite's
`busy_timeout` instead of racing the staged work. If a peer holds the
destination busy for longer than the timeout, `restore` returns
`WalletStorageError::RestoreDestinationLocked`. The lock conn is released
BEFORE the rename so SQLite's file handle on the old inode goes away before
the new DB takes its place.

Restore validation establishes structure, not provenance: a valid backup is
trusted as much as the live database. Protect backup directories from
untrusted replacement or modification.

### Cargo features

`default = ["sqlite", "cli", "secrets", "kv"]`

| Feature | Default | What it brings |
|---|---|---|
| `sqlite` | yes | SQLite persister (`platform_wallet_storage::sqlite`) and all of its native deps (`rusqlite`, `refinery`, `dpp`, `dash-sdk`, `key-wallet`, etc.) |
| `cli` | yes | Maintenance binary `platform-wallet-storage`. Implies `sqlite`. |
| `secrets` | yes | `platform_wallet_storage::secrets` submodule — zeroizing secret wrappers (`SecretBytes`, `SecretString`), the `EncryptedFileStore` Argon2id + XChaCha20-Poly1305 vault backend, and the `default_credential_store()` OS-keyring constructor. Implements the upstream `keyring_core::api::{CredentialApi, CredentialStoreApi}` SPI. |
| `kv` | yes | Per-object-type key/value metadata API (`KvStore`, `KvError`, `ObjectId`) plus its SQLite-backed impl on `SqlitePersister`. Implies `sqlite`. The `meta_*` tables are always created by V001 so DB files stay interoperable across feature combos; this gate only controls the Rust API surface. |
| `serde` | no | `Deserialize` for `SecretString`, so a config struct can carry a vault passphrase or object password straight into guarded memory. Gates the IMPL only — `secrets` compiles the serde dep regardless — and there is deliberately no `Serialize` under any combination. |
| `shielded` | no | Persists and restores Orchard viewing keys from `PlatformWalletChangeSet::shielded`. Implies `sqlite` and enables `platform-wallet/shielded`; the rest of the shielded state stays in the host-provided `ShieldedStore`. |
| `test-util` | no | `SecretStore::file_mock` / `EncryptedFileStore::open_mock` — vault constructors that use the Argon2id floor instead of the 64 MiB target, so a downstream suite does not pay a production KDF per call. `[dev-dependencies]` ONLY: the constructors panic outside debug builds. |
| `__test-helpers` | no | Crate-private `lock_conn_for_test` / `config_for_test` accessors. The double-underscore prefix follows Cargo's "do not enable from downstream" convention; the methods are also `#[doc(hidden)]`. |

`cargo build -p platform-wallet-storage --no-default-features` builds a
minimal core with neither the SQLite backend, the CLI, nor the secrets
submodule. `--no-default-features --features sqlite,cli` is the
"persister-only" build mode (no crypto dependencies).

### Persistence error model

A failed write tells the caller exactly what to do next via
`PersistenceErrorKind`:

```rust,ignore
pub enum PersistenceErrorKind {
    Transient,   // not committed, buffer preserved — caller MAY retry
    Fatal,       // unrecoverable — caller MUST NOT retry, buffer dropped
    Constraint,  // SQL constraint violation — buffer dropped (fatal for retry)
}
```

`PersistenceErrorKind` is intentionally **not** `#[non_exhaustive]`: a
future variant must force every consumer `match` to update explicitly. The
SQLite side classifies its native errors through
`WalletStorageError::persistence_kind` and exposes the retry decision
directly via `WalletStorageError::is_transient`.

### Database trust model

The wallet `.db` is **trusted local state**, not untrusted input. It is
expected to sit under the host application's own private directory, owned
by the same user at the same privilege level as the process reading it. An
adversary who can write arbitrary rows into the `.db` has already achieved
same-privilege local code execution, at which point the process's own
memory, its keyring entries, and its vault passphrase prompt are all
equally reachable — so hardening the read path against that adversary buys
nothing. **Threat models premised on an attacker-authored database are out
of scope for this crate.**

The read path is nonetheless defensive, and deliberately so — against
*corruption*, not against attack:

- Layered size limits (16 MiB per-value cap, bounded bincode decode,
  32 MiB connection backstop) keep a truncated or bit-rotted blob from
  becoming an allocation the process cannot survive.
- Typed columns are cross-checked against their decoded BLOB counterparts
  on every read, so a partially-applied write is caught rather than
  silently trusted.
- Key/identity co-ownership is structurally enforced (compound FK plus a
  trigger fallback where SQLite's own FK check goes dormant on NULL
  columns), so a half-written relation fails closed.
- `PRAGMA integrity_check` and `PRAGMA foreign_key_check` run
  unconditionally at open in both load policies.

Read every one of those as bounding the blast radius of a bug, a crash
mid-write, or failing storage hardware. None of them is a security control,
and none should be cited as one. Where a bound exists only to keep work
finite — the rehydration derivation caps, for instance — its documentation
says so in those terms rather than claiming to stop an attacker.

Backups inherit the same model: restore validation establishes structure,
not provenance. Protect backup directories as you protect the live DB.

### Schema

The schema is defined by the complete [`migrations/`](./migrations/) set.
`V001` creates the 23-table base schema; later
migrations add tables and columns for address pools, metadata versions,
invitations, typed public keys, and reservation timestamps. Foreign-key
enforcement is enabled and
read-back-asserted on every connection open. For the full table reference,
the cascade triggers, the no-FK `meta_*` soft cascade, the orphan-metadata
limitation, and the enum-domain CHECK constraints, see
[SCHEMA.md](./SCHEMA.md).

### Secrets

The crate writes no secrets to SQLite. Signing material lives in the
`secrets` backends instead. For the private-key boundary, the Argon2id +
XChaCha20-Poly1305 vault, the OS-keyring arm, the `SecretStore` API, the
error surface, and the threat model, see [SECRETS.md](./SECRETS.md).
