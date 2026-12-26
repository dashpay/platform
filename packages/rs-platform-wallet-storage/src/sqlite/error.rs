//! Typed errors for `platform-wallet-storage`.
//!
//! Variants carry the upstream error via `#[source]`/`#[from]`, never a
//! stringified copy; the `#[error("...")]` attribute provides `Display`.
//!
//! At the `PlatformWalletPersistence` boundary this converts into
//! `PersistenceError`: `LockPoisoned` keeps its dedicated variant, and
//! everything else flows through `Backend { kind, source }` where `kind`
//! comes from [`WalletStorageError::persistence_kind`] and `source`
//! preserves the typed error for `Error::source()` walking.

use std::path::PathBuf;

use platform_wallet::changeset::{PersistenceError, PersistenceErrorKind};

use crate::sqlite::util::safe_cast::SafeCastTarget;

fn optional_height_display(height: Option<u32>) -> String {
    height.map_or_else(|| "unconfirmed".to_owned(), |height| height.to_string())
}

/// Which automatic-backup operation was attempted when the
/// configured backup directory was missing or otherwise unwritable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AutoBackupOperation {
    #[error("open (pending migration)")]
    OpenMigration,
    #[error("delete_wallet")]
    DeleteWallet,
    #[error("restore_from")]
    Restore,
}

/// Errors produced by the wallet-storage SQLite backend.
#[derive(Debug, thiserror::Error)]
pub enum WalletStorageError {
    /// File-system I/O error reaching the database or backup files.
    #[error("io error")]
    Io(#[from] std::io::Error),

    /// Error from rusqlite — covers SQL errors, busy timeouts, and
    /// schema-level failures alike. The inner `rusqlite::Error`
    /// already discriminates between them.
    #[error("sqlite error")]
    Sqlite(#[from] rusqlite::Error),

    /// Refinery migration runner failure.
    #[error("migration error")]
    Migration(#[from] refinery::Error),

    /// `PRAGMA integrity_check` ran successfully but reported a
    /// non-`ok` result. `report` carries SQLite's own diagnostic
    /// text — not a user-facing message, not a stringified source.
    /// May be multi-line (`\n`-joined): SQLite returns one row per
    /// detected problem and the helper preserves every line.
    #[error("integrity check failed: {report}")]
    IntegrityCheckFailed { report: String },

    /// Failed to even run the integrity-check pragma.
    #[error("integrity check could not run")]
    IntegrityCheckRunFailed {
        #[source]
        source: rusqlite::Error,
    },

    /// Cannot open the candidate source database file (most likely
    /// not a SQLite database at all, or bytes are torn).
    #[error("cannot open candidate source database")]
    SourceOpenFailed {
        #[source]
        source: rusqlite::Error,
    },

    /// Source backup file lacks the `refinery_schema_history` table —
    /// it isn't a wallet-storage database.
    #[error("source backup is missing schema_history (not a platform-wallet-storage database)")]
    SchemaHistoryMissing,

    /// Source backup carries a schema version beyond what this build
    /// can apply.
    #[error(
        "source backup schema version {found} is beyond the supported maximum {max_supported}"
    )]
    SchemaVersionUnsupported { found: i64, max_supported: i64 },

    /// A destructive operation needed an automatic backup but the
    /// configuration disabled them.
    #[error("auto-backup is disabled for operation: {operation}")]
    AutoBackupDisabled { operation: AutoBackupOperation },

    /// The configured auto-backup directory could not be created or
    /// written to.
    #[error("auto-backup directory {} could not be prepared", dir.display())]
    AutoBackupDirUnwritable {
        dir: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// `delete_wallet` (or another wallet-id-keyed operation) was
    /// called with an id that has no matching `wallets` row.
    #[error("wallet not found: {}", hex::encode(wallet_id))]
    WalletNotFound { wallet_id: [u8; 32] },

    /// A changeset entry named a `wallet_id` different from the wallet
    /// the flush is scoped to — writing it would mis-file the row under
    /// the wrong parent.
    #[error(
        "wallet id mismatch: entry names {} but flush is scoped to {}",
        hex::encode(found),
        hex::encode(expected)
    )]
    WalletIdMismatch { expected: [u8; 32], found: [u8; 32] },

    /// A previous holder of an internal mutex panicked. Maps to the
    /// trait-level [`PersistenceError::LockPoisoned`] so callers can
    /// still pattern-match the boundary variant cleanly.
    #[error("persister lock poisoned")]
    LockPoisoned,

    /// `restore_from` tried to take a SQLite-native `BEGIN EXCLUSIVE`
    /// on the destination and a peer (another `SqlitePersister`, a
    /// bare `rusqlite::Connection`, the CLI) is holding it busy
    /// beyond `busy_timeout`.
    #[error("restore destination is locked or in use")]
    RestoreDestinationLocked,

    /// A wallet-id hex string couldn't be parsed.
    #[error("invalid wallet id: bad hex")]
    InvalidWalletIdHex {
        #[source]
        source: hex::FromHexError,
    },

    /// A stored identifier column did not contain exactly 32 bytes.
    #[error("invalid id length in {column}: expected 32 bytes, got {actual}")]
    InvalidWalletIdLength {
        /// Schema-qualified column containing the malformed identifier.
        column: &'static str,
        /// Actual byte length read from the column.
        actual: usize,
    },

    /// A `SqlitePersisterConfig` field carries an unsupported value
    /// (e.g. `synchronous = Off`). The `reason` is a compile-time
    /// `&'static str` constant naming the rejected setting.
    #[error("invalid configuration: {reason}")]
    ConfigInvalid { reason: &'static str },

    /// bincode-serde refused to encode a value (typically because
    /// the value's serde representation needs `deserialize_any`-style
    /// dispatch — see dpp's `IdentityPublicKey` workaround).
    #[error("bincode encode error")]
    BincodeEncode {
        #[source]
        source: bincode::error::EncodeError,
    },

    /// bincode-serde refused to decode a payload.
    #[error("bincode decode error")]
    BincodeDecode {
        #[source]
        source: bincode::error::DecodeError,
    },

    /// A changeset names, for a `P2pqkh` address slot the store already
    /// holds, another address than the stored one. A slot's address is
    /// derived from the wallet's seed and never changes, so the entry was
    /// derived from another seed or the row is corrupt; nothing of the
    /// changeset is written.
    #[error(
        "the P2PQKH address stored at index {address_index} of platform payment account \
         {account_index} is not the one the changeset names"
    )]
    P2pqkhAddressConflict {
        account_index: u32,
        address_index: u32,
    },

    /// A typed-column decode failed (e.g. outpoint had the wrong
    /// length, or a column held a value the schema doesn't recognise).
    #[error("blob/column decode failed: {reason}")]
    BlobDecode { reason: &'static str },

    /// A row's encoding stamp names a shape this build has no decoder for:
    /// a corrupt stamp, or one a later build wrote. `column` is the stamp
    /// column, `format` the value it held.
    #[error("{column} holds encoding {format}, which this build cannot decode")]
    UnknownBlobFormat { column: &'static str, format: i64 },

    /// A typed-column decode failed because an underlying
    /// `dashcore::hashes` deserialisation rejected the bytes.
    #[error("hash decode failed")]
    HashDecode {
        #[source]
        source: dashcore::hashes::Error,
    },

    /// A `dashcore` consensus encode/decode failed.
    #[error("dashcore consensus encoding failed")]
    ConsensusCodec {
        #[source]
        source: dashcore::consensus::encode::Error,
    },

    /// A stored `script` blob parsed as bytes but not as a
    /// [`dashcore::Address`]. Carries the upstream
    /// [`dashcore::address::Error`] (`UnrecognizedScript`,
    /// `ExcessiveScriptSize`, `NetworkValidation`, …) so *why* the script
    /// isn't an address survives instead of collapsing to a static reason.
    #[error("stored script is not a valid address")]
    AddressDecode {
        #[source]
        source: dashcore::address::Error,
    },

    /// A stored `asset_locks.platform_address_recipients` record did not
    /// decode. Carries the decoder's reason (unknown format, truncation,
    /// ordering, …) so a failed restore can be told apart.
    #[error("stored asset-lock Platform-address recipients are malformed")]
    PlatformAddressRecipientsDecode {
        #[source]
        source: platform_wallet::changeset::PlatformAddressRecipientsDecodeError,
    },

    /// The CLI's `backup` subcommand refuses to overwrite an existing
    /// destination file.
    #[error("backup destination already exists: {}", path.display())]
    BackupDestinationExists { path: PathBuf },

    /// An `identity_keys` upsert entry's `(identity_id, key_id,
    /// wallet_id)` fields disagreed with the map key / flush scope the
    /// typed columns are bound from — persisting it would leave the
    /// typed columns and the serialized blob describing different rows.
    #[error("identity key entry fields disagree with its map key / wallet scope")]
    IdentityKeyEntryMismatch,

    /// An `identity_keys` write named an identity the flush-scoped wallet does
    /// not own. The compound FK to `identities(wallet_id, identity_id)` rejects
    /// it: a key filed under a non-owning wallet is unreadable by every
    /// per-wallet loader and surfaces later as a fatal orphan.
    #[error(
        "identity key rejected: wallet {} has no owning identities row for identity {}",
        hex::encode(wallet_id),
        hex::encode(identity_id)
    )]
    IdentityKeyWalletMismatch {
        wallet_id: [u8; 32],
        identity_id: [u8; 32],
        /// The driver's own FK violation, kept walkable so callers can
        /// still reach the raw constraint text. Boxed so this variant
        /// doesn't inflate every `Result` in the crate.
        #[source]
        source: Box<rusqlite::Error>,
    },

    /// An `identities` upsert entry's `id` disagreed with the map key the
    /// `identity_id` column is bound from — persisting it would leave the
    /// typed id column and the serialized blob naming different
    /// identities.
    #[error("identity entry id disagrees with its map key")]
    IdentityEntryIdMismatch,

    /// An `identity_scan_states` row claims a complete scan while
    /// `identity_scan_failed_indices` still holds unanswered indices for it.
    /// No fold can produce that pair, so the row contradicts itself.
    #[error(
        "identity scan verdict for wallet {} claims completeness over {failed_indices} \
         unanswered index(es)",
        hex::encode(wallet_id)
    )]
    IdentityScanStateContradiction {
        /// The wallet whose verdict contradicts itself.
        wallet_id: platform_wallet::wallet::platform_wallet::WalletId,
        /// How many unanswered indices sit beside the completeness claim.
        failed_indices: usize,
    },

    /// Two different identities claimed one wallet's derivation slot.
    /// `identity_index` is an HD path component, so `(wallet_id,
    /// identity_index)` names exactly one identity; a second claim is a
    /// contradiction rather than a competition, and is refused instead
    /// of orphaning the displaced identity's keys at the next load.
    #[error(
        "identity index conflict: index {identity_index} of wallet {} is held by identity {}, cannot assign it to {}",
        hex::encode(wallet_id),
        hex::encode(existing),
        hex::encode(incoming)
    )]
    IdentityIndexConflict {
        wallet_id: [u8; 32],
        identity_index: u32,
        existing: [u8; 32],
        incoming: [u8; 32],
    },

    /// A wallet-less identity carried a derivation index. Out-of-wallet
    /// identities are keyed by identity id alone and have no derivation
    /// context, so an index on one is state that can never be honoured.
    #[error(
        "wallet-less identity {} carries derivation index {identity_index}",
        hex::encode(identity_id)
    )]
    WalletlessIdentityIndex {
        identity_id: [u8; 32],
        identity_index: u32,
    },

    /// A rehydration merge (`load_prekeyed`) found an `identity_keys` /
    /// `contacts` entry whose owner identity is not loaded for this wallet.
    /// Removing an identity sweeps its rows, so an absent owner is
    /// corruption: hard-error rather than silently drop live key / contact
    /// state. [`LoadPolicy::Recovery`](crate::LoadPolicy) downgrades it to a
    /// counted skip.
    #[error(
        "rehydration merge found an orphaned entry: owner {} is not loaded",
        hex::encode(owner)
    )]
    OrphanedIdentityEntry { owner: [u8; 32] },

    /// One wallet could not be rehydrated by `load()`'s per-wallet loop.
    ///
    /// Raised only at the loop's isolation boundary, so a failure that
    /// belongs to one wallet is attributable to it instead of ending the
    /// whole load. The cause is carried as text rather than as a source: the
    /// boundary hands the ORIGINAL error back under `LoadPolicy::Strict`, and
    /// this variant exists for the degraded path, where the load survives.
    #[error("wallet {} could not be rehydrated: {cause}", hex::encode(wallet_id))]
    WalletRehydrationFailed { wallet_id: [u8; 32], cause: String },

    /// An `account_registrations` row's typed `(account_type, account_index)`
    /// columns disagreed with the decoded `AccountRegistrationEntry` blob.
    /// Rejected at decode time so the manifest oracle never hands back an
    /// entry that names a different account type or index than the indexed
    /// columns it was selected by.
    #[error(
        "account_registrations entry fields disagree with typed columns \
         (typed columns vs blob account_type or account_index mismatch)"
    )]
    AccountRegistrationEntryMismatch,

    /// A provider key-material entry uses an incompatible account-registration
    /// path, pairs an account type with the wrong key curve, or has persisted
    /// typed columns that contradict its decoded `ProviderKeyAccountEntry`.
    /// The guards reject it on write or decode so cross-curve-confused data
    /// never enters a wallet.
    #[error(
        "provider key-material account was submitted through an incompatible \
         account-registration path, paired with the wrong key curve, or has \
         corrupted persisted data"
    )]
    ProviderKeyAccountEntryMismatch,

    /// An incoming provider key-material entry conflicts with another entry in
    /// the flush or with the account already persisted under the same label.
    /// The store cannot tell which extended public key is correct, so it fails
    /// closed instead of letting write order pick a winner.
    #[error(
        "conflicting provider key account for {account_type} \
         (extended public keys differ)"
    )]
    ProviderKeyAccountConflict { account_type: &'static str },

    /// An incoming typed address-pool row conflicts with key material already
    /// persisted at the same account, pool, and address index.
    #[error(
        "conflicting typed pool key for {account_type} at address index {address_index} \
         (public key or key type differs)"
    )]
    TypedPoolKeyConflict {
        account_type: &'static str,
        address_index: u32,
    },

    /// Account was rejected by the wallet manager (e.g. `account_type` is unknown, or
    /// `account_index` is out of range). The `cause` is a static string describing the reason.
    #[error("account rejected by wallet manager: {cause}")]
    AccountRejected { cause: String },

    /// An `account_registrations` row is missing for a given `(account_type, account_index)`.
    #[error(
        "required account information is missing for wallet {}",
        hex::encode(wallet_id)
    )]
    MissingAccount { wallet_id: [u8; 32] },

    /// Account record is invalid
    #[error("account record is corrupted or invalid: {e}")]
    AccountRecordInvalid {
        #[source]
        e: key_wallet::error::Error,
    },

    /// An `asset_locks` row's typed-column `(outpoint, account_index)`
    /// disagreed with the lifecycle blob's. Rejected at decode time rather
    /// than mis-bucketing the lock under the wrong account.
    #[error(
        "asset_lock entry fields disagree with typed columns \
         (typed outpoint={typed_outpoint}, blob outpoint={blob_outpoint}, \
          typed account_index={typed_account_index}, blob account_index={blob_account_index})"
    )]
    AssetLockEntryMismatch {
        typed_outpoint: String,
        blob_outpoint: String,
        typed_account_index: u32,
        blob_account_index: u32,
    },

    /// An `asset_locks` row's typed status disagreed with its lifecycle blob.
    #[error(
        "asset lock {outpoint} status disagrees with lifecycle blob \
         (typed status={typed_status}, blob status={blob_status})"
    )]
    AssetLockStatusMismatch {
        outpoint: String,
        typed_status: String,
        blob_status: String,
    },

    /// A `core_transactions` row's typed txid or height disagreed with its
    /// decoded transaction record.
    #[error(
        "core transaction entry fields disagree with typed columns \
         (typed txid={typed_txid}, blob txid={blob_txid}, \
          typed height={}, blob height={})",
        optional_height_display(*.typed_height),
        optional_height_display(*.blob_height)
    )]
    CoreTransactionEntryMismatch {
        typed_txid: String,
        blob_txid: String,
        typed_height: Option<u32>,
        blob_height: Option<u32>,
    },

    /// An incoming transaction record reuses a stored txid with a body whose
    /// txid-committed content differs (witness-only differences are not a
    /// conflict); neither copy is trusted to replace the other.
    #[error(
        "transaction {txid} in wallet {} arrived with a body whose txid differs from the stored one",
        hex::encode(wallet_id)
    )]
    TransactionBodyConflict {
        wallet_id: [u8; 32],
        txid: dashcore::Txid,
    },

    /// The `wallets.network` label is not one this build knows, so stored
    /// scripts cannot be turned back into addresses.
    #[error(
        "wallet {} has unknown network label {label:?}",
        hex::encode(wallet_id)
    )]
    UnknownWalletNetwork { wallet_id: [u8; 32], label: String },

    /// A transaction's net amount (owned outputs minus owned inputs) does not
    /// fit the `i64` the record stores.
    #[error(
        "net amount {value} of transaction {txid} in wallet {} does not fit i64",
        hex::encode(wallet_id)
    )]
    NetAmountOverflow {
        wallet_id: [u8; 32],
        txid: dashcore::Txid,
        value: i128,
    },

    /// A blob exceeded the decode allocation cap (default 16 MiB).
    /// Separate from [`Self::BlobDecode`] so operators can distinguish an
    /// oversize blob from a structural decode failure.
    #[error("blob exceeded decode size limit ({len_bytes} bytes > {limit_bytes} byte cap)")]
    BlobTooLarge {
        len_bytes: usize,
        limit_bytes: usize,
    },

    /// `PRAGMA foreign_keys = ON` was issued on open but the read-back
    /// reported the constraint enforcement is still off — the linked
    /// SQLite build silently ignores the pragma (no FK support compiled
    /// in). Hard-error at open rather than letting orphan rows accrue.
    #[error("SQLite foreign-key enforcement could not be enabled on this connection")]
    ForeignKeysNotEnforced,

    /// The requested `journal_mode` read back as a different mode —
    /// SQLite silently fell back (e.g. WAL→DELETE on some FUSE mounts).
    /// With `synchronous=NORMAL` that risks corruption on power loss, so
    /// open hard-errors instead of running downgraded.
    #[error("journal_mode {requested} could not be applied (SQLite reports {actual})")]
    JournalModeNotApplied {
        requested: &'static str,
        actual: String,
    },

    /// `PRAGMA secure_delete` was issued on open but read back as `0` (off).
    /// Without it SQLite leaves deleted row content readable in freed pages,
    /// and `Backup` copies those pages into every later snapshot, so a wallet
    /// the user deleted would keep propagating. Hard-error at open rather than
    /// running with an at-rest guarantee the crate documents and does not have.
    #[error("PRAGMA secure_delete could not be enabled on this connection (reports {actual})")]
    SecureDeleteNotApplied { actual: i64 },

    /// A pre-existing / restored DB passed `integrity_check` but its
    /// `refinery_schema_history` carries a malformed row (non-RFC3339
    /// `applied_on` or non-numeric `checksum`). Probed BEFORE refinery
    /// runs so a foreign or corrupted-but-integrity-valid input returns
    /// a typed error instead of refinery panicking on the parse.
    #[error("refinery_schema_history is malformed: {reason}")]
    SchemaHistoryMalformed { reason: &'static str },

    /// A restore source / opened DB carries a `refinery_schema_history`
    /// (so it is refinery-versioned) but its `application_id` header does
    /// not match the wallet-storage magic — it is a foreign SQLite DB,
    /// not a wallet database. Rejected before it can be persisted over
    /// the live wallet DB or migrated in place.
    #[error(
        "not a platform-wallet-storage database: application_id {found:#010x} != expected {expected:#010x}"
    )]
    NotAWalletDb { expected: i32, found: i32 },

    /// A second [`SqlitePersister`](crate::SqlitePersister) `open()` on a
    /// path already open in THIS process. Each handle has its own
    /// `Mutex<Connection>`, so nothing would order the writes of one with
    /// those of the other. Refused until the first persister drops.
    #[error("a SqlitePersister is already open on {} in this process", path.display())]
    AlreadyOpen { path: PathBuf },

    /// A value couldn't be cast to the database's native i64
    /// representation without losing magnitude.
    #[error("integer overflow casting `{field}` (value={value}) to {target}")]
    IntegerOverflow {
        field: &'static str,
        value: u64,
        target: SafeCastTarget,
    },

    /// Rehydration's discovery probes don't mirror the real account's
    /// address pools 1:1 (`probes.len() != pools.len()`) — a structural
    /// invariant break, not user-reachable. Fail-closed rather than apply a
    /// probe's discovered depth to the wrong pool by position.
    #[error("rehydration pool count mismatch: expected {expected} probe pool(s), found {found}")]
    RehydrationPoolMismatch { expected: usize, found: usize },

    /// Rehydration's discovery probes mirror the real account's pools by
    /// count but not by chain identity at `position` — applying the
    /// probe's discovered depth here would misattribute derivation to the
    /// wrong pool.
    #[error(
        "rehydration pool type mismatch at position {position}: expected {expected:?}, found {found:?}"
    )]
    RehydrationPoolTypeMismatch {
        position: usize,
        expected: key_wallet::managed_account::address_pool::AddressPoolType,
        found: key_wallet::managed_account::address_pool::AddressPoolType,
    },

    /// A write was attempted on a persister opened with
    /// [`LoadPolicy::Recovery`](crate::LoadPolicy). Recovery is read-only
    /// **unconditionally, by policy** — `ensure_writable` gates on the
    /// configured policy, not on whether the load actually tolerated
    /// anything, because writing back a load that turned out clean would
    /// be safe but writing back one that degraded would overwrite good
    /// rows with the tolerated view of them, and nothing at the write
    /// call site can tell the two apart. Use
    /// [`SqlitePersister::last_load_degradation`](crate::SqlitePersister::last_load_degradation)
    /// or
    /// [`SqlitePersister::is_degraded`](crate::SqlitePersister::is_degraded)
    /// to find out whether this persister's last load actually needs
    /// repair before assuming so. `operation` names the blocked entry
    /// point.
    #[error(
        "`{operation}` is blocked: the persister is open in recovery mode, which is read-only by \
         policy regardless of whether the last load tolerated anything — check \
         `last_load_degradation()` (or `is_degraded()`) to see whether a repair is actually \
         needed, then reopen under the strict load policy to write again"
    )]
    ReadOnlyRecoveryMode { operation: &'static str },

    /// A restored address could not be derived into its pool at the
    /// resolved slot, so it stays unmarked and can be re-issued as a fresh
    /// receive address (address-reuse privacy leak). `index` is the slot
    /// the discovery probe resolved from this account's own xpub, which
    /// the pool then failed to produce an address for.
    #[error(
        "a restored address at derivation index {index} could not be put back into its \
         address pool, so it may be handed out again as a fresh receive address"
    )]
    RehydrationEnsureDerivedFailed { index: u32 },

    /// A pool's gap-limit refill would derive more addresses than
    /// rehydration will spend on one pool, so the window stays short and a
    /// previously-used address inside it can be re-issued as fresh. Costed
    /// before the refill runs, so nothing is allocated on the way out.
    #[error(
        "refilling an address pool to derivation index {refill_target}, which already holds \
         {already_generated} address(es), implies {implied} new addresses, over the {cap} \
         rehydration cap; the pool's window stays short, so a previously-used address in it \
         may be handed out again as fresh"
    )]
    RehydrationGapLimitRefillTooLarge {
        refill_target: u32,
        already_generated: u32,
        implied: u32,
        cap: u32,
    },

    /// A pool's persisted state implies a gap-limit refill target that is
    /// not a derivable non-hardened child index — either the target
    /// over/underflows `u32`, or it lands at or past the BIP-32
    /// normal-child ceiling of `2^31`. Refused before the refill runs:
    /// upstream computes the same target with raw arithmetic and would
    /// panic on it, which no load policy can tolerate.
    #[error(
        "an address pool with highest used index {highest_used:?} and gap limit {gap_limit} \
         implies a refill target that is not a derivable address index; the pool's window \
         stays short, so a previously-used address in it may be handed out again as fresh"
    )]
    RehydrationGapLimitTargetOutOfRange {
        highest_used: Option<u32>,
        gap_limit: u32,
    },

    /// The upstream gap-limit refill itself failed, leaving the pool's
    /// window short — a previously-used address inside it can be re-issued
    /// as fresh.
    #[error(
        "an address pool's gap window could not be refilled, so a previously-used address \
         in it may be handed out again as a fresh receive address"
    )]
    RehydrationGapLimitFailed {
        #[source]
        source: key_wallet::error::Error,
    },

    /// One used address resolves to two different owning accounts —
    /// `core_address_pool` says one, `core_utxos` another. The store cannot
    /// tell which account may re-issue the address, so it fails closed
    /// rather than letting one source silently win.
    ///
    /// The message names neither the address nor the accounts, since it is
    /// logged; the fields carry them for a caller that has to repair the row.
    #[error(
        "a used address resolves to different owning accounts in core_address_pool and \
         core_utxos — neither is trusted, so repair whichever row is wrong before loading again"
    )]
    UsedAddressOwnerConflict {
        address: String,
        pool_owner: String,
        utxo_owner: String,
    },

    /// An identity owned by no wallet carries a registration index — a
    /// position WITHIN a wallet, so the row contradicts itself.
    #[error(
        "unowned identity {} carries wallet registration index {identity_index}, a position \
         within a wallet it belongs to none of — clear the stale index to load it strictly",
        hex::encode(identity_id)
    )]
    UnownedIdentityHasRegistrationIndex {
        identity_id: [u8; 32],
        identity_index: u32,
    },

    /// A `core_utxos` write carried an empty `script`.
    ///
    /// `load()` turns every stored script back into an address, so an empty
    /// one leaves a row that rejects the load of the entire database file —
    /// the shape migration V015 had to purge. Refused at the producer, where
    /// the write can still be reported, rather than at the reader, where the
    /// wallet is already un-loadable.
    #[error("refusing to persist a core_utxos row for {outpoint} with an empty script")]
    EmptyUtxoScript { outpoint: dashcore::OutPoint },

    /// A `core_address_pool` write carried an empty `script`.
    ///
    /// `load()` turns every stored pool script back into an address, so an
    /// empty one degrades — and under a strict policy fails — the load of
    /// the wallet that owns it. Refused at the producer, where the write can
    /// still be reported, rather than at the reader, where the row is
    /// already persisted.
    #[error(
        "refusing to persist a core_address_pool row for {account_type} at address index \
         {address_index} with an empty script"
    )]
    EmptyPoolAddressScript {
        account_type: &'static str,
        address_index: u32,
    },

    /// The configured database path is a symbolic link.
    ///
    /// Opening it would follow the link, sending both the SQLite writes and
    /// the owner-only chmod to the link's target. The path must name the
    /// database file itself.
    #[error("database path is a symlink: {}", path.display())]
    DatabasePathIsSymlink { path: PathBuf },

    /// The engine failed while it committed a transaction, after it may have
    /// written the commit to the write-ahead log. This session does not see
    /// the transaction; a restart may ([`Self::from_commit`]).
    #[error("the commit failed, and a restart may still find the transaction: {source}")]
    CommitUnsettled {
        #[source]
        source: rusqlite::Error,
    },
}

impl From<WalletStorageError> for PersistenceError {
    fn from(err: WalletStorageError) -> Self {
        match err {
            WalletStorageError::LockPoisoned => PersistenceError::LockPoisoned,
            other => {
                let kind = other.persistence_kind();
                PersistenceError::backend_with_kind(kind, other)
            }
        }
    }
}

impl WalletStorageError {
    /// Construct a `BlobDecode` error from a static reason. Used by schema
    /// modules on a structural decode error (wrong-length id, trailing
    /// bytes).
    pub(crate) fn blob_decode(reason: &'static str) -> Self {
        Self::BlobDecode { reason }
    }

    /// The error of a failed `COMMIT`. An I/O or memory failure there can come
    /// after the commit frame was written (a sync that fails, a log index that
    /// cannot grow), so it says nothing about what a restart finds. A busy or
    /// full database fails before that frame.
    pub(crate) fn from_commit(source: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode;
        match source.sqlite_error_code() {
            Some(ErrorCode::SystemIoFailure | ErrorCode::OutOfMemory) => {
                Self::CommitUnsettled { source }
            }
            _ => Self::Sqlite(source),
        }
    }

    /// `true` when the failure is safe to retry — the caller should
    /// preserve in-flight state and call again. Transient codes are the
    /// recoverable environmental ones: `DatabaseBusy`/`DatabaseLocked`
    /// (contention), `DiskFull`, `SystemIoFailure`, `OutOfMemory`.
    ///
    /// The OUTER match is intentionally wildcard-free so a future variant
    /// forces explicit classification here; the INNER `ErrorCode` match
    /// needs a wildcard because that enum is upstream `#[non_exhaustive]`.
    pub fn is_transient(&self) -> bool {
        use rusqlite::ErrorCode;
        match self {
            Self::Sqlite(rusqlite::Error::SqliteFailure(e, _)) => matches!(
                e.code,
                ErrorCode::DatabaseBusy
                    | ErrorCode::DatabaseLocked
                    | ErrorCode::DiskFull
                    | ErrorCode::SystemIoFailure
                    | ErrorCode::OutOfMemory
            ),
            // Every other rusqlite variant — non-`SqliteFailure` (e.g.
            // `ToSqlConversionFailure`, `InvalidColumnIndex`) — is a
            // logic bug, not a contention failure.
            Self::Sqlite(_) => false,
            Self::Io(_)
            | Self::Migration(_)
            | Self::IntegrityCheckFailed { .. }
            | Self::IntegrityCheckRunFailed { .. }
            | Self::SourceOpenFailed { .. }
            | Self::SchemaHistoryMissing
            | Self::SchemaVersionUnsupported { .. }
            | Self::AutoBackupDisabled { .. }
            | Self::AutoBackupDirUnwritable { .. }
            | Self::WalletNotFound { .. }
            | Self::WalletIdMismatch { .. }
            | Self::LockPoisoned
            | Self::RestoreDestinationLocked
            | Self::InvalidWalletIdHex { .. }
            | Self::InvalidWalletIdLength { .. }
            | Self::ConfigInvalid { .. }
            | Self::BincodeEncode { .. }
            | Self::BincodeDecode { .. }
            | Self::BlobDecode { .. }
            | Self::UnknownBlobFormat { .. }
            | Self::HashDecode { .. }
            | Self::ConsensusCodec { .. }
            | Self::AddressDecode { .. }
            | Self::PlatformAddressRecipientsDecode { .. }
            | Self::BackupDestinationExists { .. }
            | Self::ForeignKeysNotEnforced
            | Self::JournalModeNotApplied { .. }
            | Self::SecureDeleteNotApplied { .. }
            | Self::SchemaHistoryMalformed { .. }
            | Self::NotAWalletDb { .. }
            | Self::AlreadyOpen { .. }
            | Self::IdentityKeyEntryMismatch
            | Self::IdentityKeyWalletMismatch { .. }
            | Self::IdentityEntryIdMismatch
            | Self::IdentityScanStateContradiction { .. }
            | Self::IdentityIndexConflict { .. }
            | Self::WalletlessIdentityIndex { .. }
            | Self::OrphanedIdentityEntry { .. }
            | Self::WalletRehydrationFailed { .. }
            | Self::AccountRegistrationEntryMismatch
            | Self::ProviderKeyAccountEntryMismatch
            | Self::ProviderKeyAccountConflict { .. }
            | Self::TypedPoolKeyConflict { .. }
            | Self::P2pqkhAddressConflict { .. }
            | Self::AccountRecordInvalid { .. }
            | Self::MissingAccount { .. }
            | Self::AccountRejected { .. }
            | Self::AssetLockEntryMismatch { .. }
            | Self::AssetLockStatusMismatch { .. }
            | Self::CoreTransactionEntryMismatch { .. }
            | Self::TransactionBodyConflict { .. }
            | Self::UnknownWalletNetwork { .. }
            | Self::NetAmountOverflow { .. }
            | Self::BlobTooLarge { .. }
            | Self::IntegerOverflow { .. }
            | Self::RehydrationPoolMismatch { .. }
            | Self::RehydrationPoolTypeMismatch { .. }
            | Self::ReadOnlyRecoveryMode { .. }
            | Self::RehydrationEnsureDerivedFailed { .. }
            | Self::RehydrationGapLimitRefillTooLarge { .. }
            | Self::RehydrationGapLimitTargetOutOfRange { .. }
            | Self::RehydrationGapLimitFailed { .. }
            | Self::UsedAddressOwnerConflict { .. }
            | Self::UnownedIdentityHasRegistrationIndex { .. }
            | Self::EmptyUtxoScript { .. }
            | Self::EmptyPoolAddressScript { .. }
            | Self::DatabasePathIsSymlink { .. }
            | Self::CommitUnsettled { .. } => false,
        }
    }

    /// Trait-boundary classification for [`PersistenceError::Backend`]:
    ///
    /// - [`PersistenceErrorKind::Transient`] — [`Self::is_transient`] true; caller MAY retry.
    /// - [`PersistenceErrorKind::Unsettled`] — [`Self::CommitUnsettled`]; caller MAY retry, and a
    ///   restart may find the write.
    /// - [`PersistenceErrorKind::Constraint`] — SQL constraint/FK/CHECK violation; caller bug.
    /// - [`PersistenceErrorKind::Fatal`] — everything else.
    ///
    /// [`Self::LockPoisoned`] never reaches here; the `From` impl maps it
    /// straight to [`PersistenceError::LockPoisoned`].
    pub fn persistence_kind(&self) -> PersistenceErrorKind {
        use rusqlite::ErrorCode;
        if self.is_transient() {
            return PersistenceErrorKind::Transient;
        }
        match self {
            Self::CommitUnsettled { .. } => PersistenceErrorKind::Unsettled,
            Self::Sqlite(rusqlite::Error::SqliteFailure(e, _))
                if matches!(e.code, ErrorCode::ConstraintViolation) =>
            {
                PersistenceErrorKind::Constraint
            }
            // Uniqueness of `(wallet_id, identity_index)` is enforced in
            // Rust, not by a SQL constraint, so it has to be classified
            // here by hand — it is a caller-data violation all the same.
            Self::IdentityIndexConflict { .. } | Self::WalletlessIdentityIndex { .. } => {
                PersistenceErrorKind::Constraint
            }
            // Typed re-mapping of an FK violation — same class as the raw
            // `ConstraintViolation` above, so it reports the same kind.
            Self::IdentityKeyWalletMismatch { .. } => PersistenceErrorKind::Constraint,
            // History invariants checked in Rust on the write path: the incoming
            // record contradicts stored history, so the data is wrong, not the engine.
            Self::TransactionBodyConflict { .. } | Self::NetAmountOverflow { .. } => {
                PersistenceErrorKind::Constraint
            }
            // Refinery surfaces FK / constraint problems through rusqlite;
            // if that path leaks through here the typed variant lives in
            // `Self::Migration`, which we leave as `Fatal` since a
            // migration failure isn't a caller bug.
            //
            // Wildcard-free like `is_transient` above: a new variant must fail
            // to compile here and force a decision, rather than inheriting
            // `Fatal` — which is the wrong answer for every caller-data fault,
            // as the hand-classified `Constraint` arms above attest. The
            // transient variants are unreachable past the early return but
            // still have to be named for exhaustiveness. The list is long; that
            // is the cost of the guarantee.
            Self::Sqlite(_)
            | Self::Io(_)
            | Self::Migration(_)
            | Self::IntegrityCheckFailed { .. }
            | Self::IntegrityCheckRunFailed { .. }
            | Self::SourceOpenFailed { .. }
            | Self::SchemaHistoryMissing
            | Self::SchemaVersionUnsupported { .. }
            | Self::AutoBackupDisabled { .. }
            | Self::AutoBackupDirUnwritable { .. }
            | Self::WalletNotFound { .. }
            | Self::WalletIdMismatch { .. }
            | Self::LockPoisoned
            | Self::RestoreDestinationLocked
            | Self::InvalidWalletIdHex { .. }
            | Self::InvalidWalletIdLength { .. }
            | Self::ConfigInvalid { .. }
            | Self::BincodeEncode { .. }
            | Self::BincodeDecode { .. }
            | Self::BlobDecode { .. }
            | Self::UnknownBlobFormat { .. }
            | Self::HashDecode { .. }
            | Self::ConsensusCodec { .. }
            | Self::AddressDecode { .. }
            | Self::PlatformAddressRecipientsDecode { .. }
            | Self::BackupDestinationExists { .. }
            | Self::ForeignKeysNotEnforced
            | Self::JournalModeNotApplied { .. }
            | Self::SecureDeleteNotApplied { .. }
            | Self::SchemaHistoryMalformed { .. }
            | Self::NotAWalletDb { .. }
            | Self::AlreadyOpen { .. }
            | Self::IdentityKeyEntryMismatch
            | Self::IdentityEntryIdMismatch
            | Self::IdentityScanStateContradiction { .. }
            | Self::OrphanedIdentityEntry { .. }
            | Self::WalletRehydrationFailed { .. }
            | Self::AccountRegistrationEntryMismatch
            | Self::ProviderKeyAccountEntryMismatch
            | Self::ProviderKeyAccountConflict { .. }
            | Self::TypedPoolKeyConflict { .. }
            | Self::P2pqkhAddressConflict { .. }
            | Self::AccountRecordInvalid { .. }
            | Self::MissingAccount { .. }
            | Self::AccountRejected { .. }
            | Self::AssetLockEntryMismatch { .. }
            | Self::AssetLockStatusMismatch { .. }
            | Self::CoreTransactionEntryMismatch { .. }
            | Self::UnknownWalletNetwork { .. }
            | Self::BlobTooLarge { .. }
            | Self::IntegerOverflow { .. }
            | Self::RehydrationPoolMismatch { .. }
            | Self::RehydrationPoolTypeMismatch { .. }
            | Self::ReadOnlyRecoveryMode { .. }
            | Self::RehydrationEnsureDerivedFailed { .. }
            | Self::RehydrationGapLimitRefillTooLarge { .. }
            | Self::RehydrationGapLimitTargetOutOfRange { .. }
            | Self::RehydrationGapLimitFailed { .. }
            | Self::UsedAddressOwnerConflict { .. }
            | Self::UnownedIdentityHasRegistrationIndex { .. }
            | Self::EmptyUtxoScript { .. }
            | Self::EmptyPoolAddressScript { .. }
            | Self::DatabasePathIsSymlink { .. } => PersistenceErrorKind::Fatal,
        }
    }

    /// Short, lowercase, snake-case tag for tracing fields. One tag
    /// per variant family — readers grep for these in production
    /// logs.
    pub fn error_kind_str(&self) -> &'static str {
        use rusqlite::ErrorCode;
        match self {
            Self::Sqlite(rusqlite::Error::SqliteFailure(e, _)) => match e.code {
                ErrorCode::DatabaseBusy => "sqlite_busy",
                ErrorCode::DatabaseLocked => "sqlite_locked",
                ErrorCode::DiskFull => "sqlite_disk_full",
                ErrorCode::SystemIoFailure => "sqlite_io_failure",
                ErrorCode::OutOfMemory => "sqlite_out_of_memory",
                _ => "sqlite_other",
            },
            Self::Sqlite(_) => "sqlite_other",
            Self::CommitUnsettled { .. } => "sqlite_commit_unsettled",
            Self::Io(_) => "io",
            Self::Migration(_) => "migration",
            Self::IntegrityCheckFailed { .. } => "integrity_check_failed",
            Self::IntegrityCheckRunFailed { .. } => "integrity_check_run_failed",
            Self::SourceOpenFailed { .. } => "source_open_failed",
            Self::SchemaHistoryMissing => "schema_history_missing",
            Self::SchemaVersionUnsupported { .. } => "schema_version_unsupported",
            Self::AutoBackupDisabled { .. } => "auto_backup_disabled",
            Self::AutoBackupDirUnwritable { .. } => "auto_backup_dir_unwritable",
            Self::WalletNotFound { .. } => "wallet_not_found",
            Self::WalletIdMismatch { .. } => "wallet_id_mismatch",
            Self::LockPoisoned => "lock_poisoned",
            Self::RestoreDestinationLocked => "restore_destination_locked",
            Self::InvalidWalletIdHex { .. } => "invalid_wallet_id_hex",
            Self::InvalidWalletIdLength { .. } => "invalid_wallet_id_length",
            Self::ConfigInvalid { .. } => "config_invalid",
            Self::BincodeEncode { .. } => "bincode_encode",
            Self::BincodeDecode { .. } => "bincode_decode",
            Self::BlobDecode { .. } => "blob_decode",
            Self::UnknownBlobFormat { .. } => "unknown_blob_format",
            Self::HashDecode { .. } => "hash_decode",
            Self::ConsensusCodec { .. } => "consensus_codec",
            Self::AddressDecode { .. } => "address_decode",
            Self::PlatformAddressRecipientsDecode { .. } => "platform_address_recipients_decode",
            Self::WalletRehydrationFailed { .. } => "wallet_rehydration_failed",
            Self::BackupDestinationExists { .. } => "backup_destination_exists",
            Self::ForeignKeysNotEnforced => "foreign_keys_not_enforced",
            Self::JournalModeNotApplied { .. } => "journal_mode_not_applied",
            Self::SecureDeleteNotApplied { .. } => "secure_delete_not_applied",
            Self::SchemaHistoryMalformed { .. } => "schema_history_malformed",
            Self::NotAWalletDb { .. } => "not_a_wallet_db",
            Self::AlreadyOpen { .. } => "already_open",
            Self::IdentityKeyEntryMismatch => "identity_key_entry_mismatch",
            Self::IdentityKeyWalletMismatch { .. } => "identity_key_wallet_mismatch",
            Self::IdentityEntryIdMismatch => "identity_entry_id_mismatch",
            Self::IdentityScanStateContradiction { .. } => "identity_scan_state_contradiction",
            Self::IdentityIndexConflict { .. } => "identity_index_conflict",
            Self::WalletlessIdentityIndex { .. } => "walletless_identity_index",
            Self::OrphanedIdentityEntry { .. } => "orphaned_identity_entry",
            Self::AccountRecordInvalid { .. } => "account_record_invalid",
            Self::MissingAccount { .. } => "missing_account_registration_entry",
            Self::AccountRejected { .. } => "account_rejected",
            Self::AccountRegistrationEntryMismatch => "account_registration_entry_mismatch",
            Self::ProviderKeyAccountEntryMismatch => "provider_key_account_entry_mismatch",
            Self::ProviderKeyAccountConflict { .. } => "provider_key_account_conflict",
            Self::TypedPoolKeyConflict { .. } => "typed_pool_key_conflict",
            Self::P2pqkhAddressConflict { .. } => "p2pqkh_address_conflict",
            Self::AssetLockEntryMismatch { .. } => "asset_lock_entry_mismatch",
            Self::AssetLockStatusMismatch { .. } => "asset_lock_status_mismatch",
            Self::CoreTransactionEntryMismatch { .. } => "core_transaction_entry_mismatch",
            Self::TransactionBodyConflict { .. } => "transaction_body_conflict",
            Self::UnknownWalletNetwork { .. } => "unknown_wallet_network",
            Self::NetAmountOverflow { .. } => "net_amount_overflow",
            Self::BlobTooLarge { .. } => "blob_too_large",
            Self::IntegerOverflow { .. } => "integer_overflow",
            Self::RehydrationPoolMismatch { .. } => "rehydration_pool_mismatch",
            Self::RehydrationPoolTypeMismatch { .. } => "rehydration_pool_type_mismatch",
            Self::ReadOnlyRecoveryMode { .. } => "read_only_recovery_mode",
            Self::RehydrationEnsureDerivedFailed { .. } => "rehydration_ensure_derived_failed",
            Self::RehydrationGapLimitRefillTooLarge { .. } => {
                "rehydration_gap_limit_refill_too_large"
            }
            Self::RehydrationGapLimitTargetOutOfRange { .. } => {
                "rehydration_gap_limit_target_out_of_range"
            }
            Self::RehydrationGapLimitFailed { .. } => "rehydration_gap_limit_failed",
            Self::UsedAddressOwnerConflict { .. } => "used_address_owner_conflict",
            Self::UnownedIdentityHasRegistrationIndex { .. } => {
                "unowned_identity_has_registration_index"
            }
            Self::EmptyUtxoScript { .. } => "empty_utxo_script",
            Self::EmptyPoolAddressScript { .. } => "empty_pool_address_script",
            Self::DatabasePathIsSymlink { .. } => "database_path_is_symlink",
        }
    }
}

impl From<bincode::error::EncodeError> for WalletStorageError {
    fn from(source: bincode::error::EncodeError) -> Self {
        Self::BincodeEncode { source }
    }
}

impl From<bincode::error::DecodeError> for WalletStorageError {
    fn from(source: bincode::error::DecodeError) -> Self {
        Self::BincodeDecode { source }
    }
}

impl From<dashcore::hashes::Error> for WalletStorageError {
    fn from(source: dashcore::hashes::Error) -> Self {
        Self::HashDecode { source }
    }
}

impl From<dashcore::consensus::encode::Error> for WalletStorageError {
    fn from(source: dashcore::consensus::encode::Error) -> Self {
        Self::ConsensusCodec { source }
    }
}

impl From<dashcore::address::Error> for WalletStorageError {
    fn from(source: dashcore::address::Error) -> Self {
        Self::AddressDecode { source }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a commit that failed before its frame was written may be called
    /// transient: callers take that for proof that nothing is stored.
    #[test]
    fn should_not_call_a_commit_transient_that_a_restart_may_find() {
        use rusqlite::ErrorCode;

        for (code, extended_code, settled) in [
            (ErrorCode::DatabaseBusy, rusqlite::ffi::SQLITE_BUSY, true),
            (ErrorCode::DiskFull, rusqlite::ffi::SQLITE_FULL, true),
            (
                ErrorCode::SystemIoFailure,
                rusqlite::ffi::SQLITE_IOERR_FSYNC,
                false,
            ),
            (ErrorCode::OutOfMemory, rusqlite::ffi::SQLITE_NOMEM, false),
        ] {
            let error = WalletStorageError::from_commit(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error {
                    code,
                    extended_code,
                },
                None,
            ));
            let kind = if settled {
                PersistenceErrorKind::Transient
            } else {
                PersistenceErrorKind::Unsettled
            };
            assert_eq!(error.persistence_kind(), kind, "{code:?}");
        }
    }

    /// Invariant: `MissingAccount` must hex-encode `wallet_id` like every
    /// other wallet-id-bearing variant, not `Debug`-print it as thirty-two
    /// bracketed decimal integers.
    #[test]
    fn missing_account_hex_encodes_the_wallet_id() {
        let err = WalletStorageError::MissingAccount {
            wallet_id: [0xa1; 32],
        };
        assert_eq!(
            err.to_string(),
            "required account information is missing for wallet a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1"
        );
    }

    /// Invariant: the message must not assert that something was tolerated
    /// — `ensure_writable` gates on policy alone, so a clean Recovery load
    /// hits this same text. It should point at `last_load_degradation`/
    /// `is_degraded` instead of instructing a repair that may not be needed.
    #[test]
    fn read_only_recovery_mode_points_at_the_degradation_query_instead_of_asserting_repair() {
        let err = WalletStorageError::ReadOnlyRecoveryMode { operation: "flush" };
        let message = err.to_string();
        assert!(message.contains("`flush` is blocked"));
        assert!(message.contains("read-only by policy"));
        assert!(message.contains("last_load_degradation()"));
        assert!(message.contains("is_degraded()"));
        assert!(
            !message.contains("repair the database"),
            "message must not tell the operator to repair a database that may be healthy: {message}"
        );
    }
}
