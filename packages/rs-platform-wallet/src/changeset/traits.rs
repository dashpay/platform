//! Persistence traits for wallet storage backends.
//!
//! Implementors choose their own storage engine (SQLite, file, memory, remote).
//! The traits guarantee that deltas are persisted atomically.

use std::error::Error as StdError;

use crate::changeset::changeset::{DpnsNameStateEntry, PlatformWalletChangeSet};
use crate::changeset::client_start_state::ClientStartState;
use crate::changeset::persistence_capabilities::PersistenceCapabilities;
use crate::changeset::recorded_history::ReplayEvidence;
use crate::changeset::wallet_accounting::WalletAccounting;
use crate::manager::history_replay::HistoryReplayLoad;
use crate::wallet::platform_wallet::WalletId;
use dashcore::{Transaction, Txid};
use dpp::prelude::Identifier;
use key_wallet::managed_account::transaction_record::TransactionRecord;

/// One row of [`PlatformWalletPersistence::list_wallet_core_txids`]:
/// a persisted Core transaction id plus the host's per-wallet
/// ownership verdict for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListedCoreTxid {
    /// The persisted transaction's id.
    pub txid: Txid,
    /// `true` when the transaction spends at least one input funded by
    /// this wallet's own spendable accounts — i.e. the wallet actually
    /// paid out in this transaction. `false` for transactions the host
    /// persisted for other reasons: incoming payments, and third-party
    /// transactions that merely pay an address on a watch-only DashPay
    /// external (contact) account.
    pub spends_wallet_input: bool,
}

/// Retry classification for [`PersistenceError::Backend`].
///
/// The kind carries the persister's `is_transient()` contract across
/// the trait boundary so consumers can decide whether to retry, undo
/// in-memory state, or surface the failure to the user without
/// guessing from a string message.
///
/// The enum is intentionally NOT `#[non_exhaustive]`: adding a new
/// kind MUST force every consumer match to update explicitly.
///
/// **Variants are declared in ascending severity, and the derived [`Ord`] IS
/// that severity order.** Aggregators that reduce several failures to the one
/// they report (the FFI round accumulator) compare kinds directly, so a new
/// kind must be inserted at its severity position, not appended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PersistenceErrorKind {
    /// The backend reports a retryable condition (e.g. `SQLITE_BUSY`,
    /// `SQLITE_FULL`, `SQLITE_IOERR`, `SQLITE_NOMEM`).
    ///
    /// Whether and how to retry is the caller's decision, but what a retry
    /// may safely be depends on the operation. From
    /// [`flush`](PlatformWalletPersistence::flush) the implementation may
    /// keep the buffered changeset, and the retry is another `flush`. From
    /// [`store`](PlatformWalletPersistence::store) it invites re-issuing the
    /// whole changeset, which is only safe under
    /// [`store_transient_is_reissuable`](PlatformWalletPersistence::store_transient_is_reissuable)
    /// — an implementation that keeps the failed changeset must leave that
    /// attestation `false` rather than soften its classification here.
    Transient,
    /// SQL constraint / foreign-key / integrity violation. Distinct
    /// from `Fatal` so callers can distinguish "your data is wrong"
    /// (caller bug) from "the storage engine is unhappy" (operator /
    /// infrastructure problem). Not retryable.
    Constraint,
    /// The persister reports an unrecoverable failure (schema
    /// corruption, logic bug, I/O error not covered by the transient
    /// class). Not retryable — the same call will keep failing.
    Fatal,
}

/// Errors returned by a [`PlatformWalletPersistence`] backend.
///
/// Concrete (non-`Box<dyn Error>`) so callers and downstream
/// traits can compose the result types without erasing the
/// error's shape. Backends that don't fit cleanly into
/// [`Self::LockPoisoned`] route their native error through
/// [`Self::backend_with_kind`] (or [`Self::backend`] when the kind
/// isn't known) into [`Self::Backend`].
#[derive(Debug, thiserror::Error)]
pub enum PersistenceError {
    /// An internal synchronization primitive is poisoned (a
    /// previous holder panicked while mutating state). Most
    /// backends are unable to recover from this and should
    /// treat it as fatal.
    #[error("persister lock poisoned")]
    LockPoisoned,

    /// Error bubbled up from the underlying storage engine
    /// (SQLite, file I/O, FFI callback, etc.).
    ///
    /// `kind` carries the retry classification — see
    /// [`PersistenceErrorKind`]. `source` is a boxed typed error so
    /// callers that need finer detail can downcast (the canonical
    /// SQLite backend boxes `WalletStorageError`, which preserves the
    /// full typed source chain).
    #[error("persistence backend error ({kind:?}): {source}")]
    Backend {
        kind: PersistenceErrorKind,
        source: Box<dyn StdError + Send + Sync>,
    },
}

impl PersistenceError {
    /// Construct a [`Self::Backend`] from any boxable error,
    /// classified as [`PersistenceErrorKind::Fatal`].
    ///
    /// Use this when the caller does not (or cannot) classify the
    /// kind. Defaulting to `Fatal` is the conservative choice: a
    /// misclassification reads as "do not retry" rather than
    /// spuriously retrying a permanent failure.
    pub fn backend<E>(source: E) -> Self
    where
        E: Into<Box<dyn StdError + Send + Sync>>,
    {
        Self::Backend {
            kind: PersistenceErrorKind::Fatal,
            source: source.into(),
        }
    }

    /// Construct a [`Self::Backend`] with an explicit kind. Use this
    /// at the persister boundary where the kind is known (e.g.
    /// `From<WalletStorageError>` checks `is_transient()` and the
    /// constraint codes before calling this).
    pub fn backend_with_kind<E>(kind: PersistenceErrorKind, source: E) -> Self
    where
        E: Into<Box<dyn StdError + Send + Sync>>,
    {
        Self::Backend {
            kind,
            source: source.into(),
        }
    }

    /// The same error reclassified, preserving the `source` chain.
    ///
    /// For narrowing a backend's honest classification to what a caller may
    /// safely act on. [`Self::LockPoisoned`] carries no kind and is returned
    /// unchanged.
    pub fn with_kind(self, kind: PersistenceErrorKind) -> Self {
        match self {
            Self::LockPoisoned => Self::LockPoisoned,
            Self::Backend { source, .. } => Self::Backend { kind, source },
        }
    }

    /// `true` if the error is a `Backend` whose kind is
    /// [`PersistenceErrorKind::Transient`]. `LockPoisoned`, `Fatal`, and
    /// `Constraint` all read as non-transient.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Backend {
                kind: PersistenceErrorKind::Transient,
                ..
            }
        )
    }

    /// Retry-policy classification for the error.
    ///
    /// Returns `None` for [`Self::LockPoisoned`] (which is its own
    /// trait-level variant) and the stored kind for [`Self::Backend`].
    /// Callers that always need a kind should treat `None` as
    /// [`PersistenceErrorKind::Fatal`].
    pub fn kind(&self) -> Option<PersistenceErrorKind> {
        match self {
            Self::LockPoisoned => None,
            Self::Backend { kind, .. } => Some(*kind),
        }
    }
}

/// Why [`PlatformWalletPersistence::store_and_commit`] did not make its
/// changeset durable. Each variant says where the changeset is, so a caller
/// never has to guess whether a failed call left something behind.
#[derive(Debug, thiserror::Error)]
pub enum StoreAndCommitError {
    /// The changeset was refused before it was staged: none of it is
    /// buffered and none of it is on disk, and what the wallet had buffered
    /// before the call is as it was. Also the answer of a backend that does
    /// not offer the step
    /// ([`offers_store_and_commit`](PlatformWalletPersistence::offers_store_and_commit)).
    ///
    /// A backend answers this only when the buffer is untouched. One that
    /// lost what it had buffered while refusing the changeset (a poisoned
    /// lock, say) answers [`Self::NotCommitted`] with a failure that is not
    /// transient, which is what tells the caller the buffer is gone.
    #[error("the changeset was refused before it was staged: {0}")]
    NotStaged(#[source] PersistenceError),
    /// The changeset was staged and the commit of the wallet's buffer
    /// failed, or the backend lost what it had buffered before it could
    /// stage the changeset. After a [`PersistenceErrorKind::Transient`]
    /// failure the backend keeps everything it had buffered for the wallet,
    /// this changeset included, and a later
    /// [`flush`](PlatformWalletPersistence::flush) or `store_and_commit`
    /// writes it: the retry is one of those, never the same changeset issued
    /// again. After any other failure the backend dropped everything it had
    /// buffered for the wallet, this changeset included, and none of it is
    /// on disk.
    #[error("the changeset was not committed: {0}")]
    NotCommitted(#[source] PersistenceError),
}

/// Whether a contact's outbound-account marker
/// (`EstablishedContact::external_account_reference`) can be kept on
/// `persister` and trusted after a restart.
///
/// A restored marker suppresses the cold-start rebuild of the contact's
/// outbound account, so it may only reach disk where the account it names is
/// durably written with it: a backend whose `store` is the commit
/// ([`store_commits_inline`](PlatformWalletPersistence::store_commits_inline)),
/// whose rounds are all-or-nothing
/// ([`ATOMIC_CHANGESETS`](PersistenceCapabilities::ATOMIC_CHANGESETS)), and
/// that persists account registrations and their address pools
/// ([`ACCOUNT_ADDRESS_POOLS`](PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS)).
/// On any other backend the marker is kept in memory only: contact rows are
/// written without it and a restored one is not trusted, so each launch
/// rebuilds the account once — the behaviour before the marker was persisted.
pub fn persists_outbound_account_markers<P>(persister: &P) -> bool
where
    P: PlatformWalletPersistence + ?Sized,
{
    persister.store_commits_inline()
        && persister.persistence_capabilities().contains(
            PersistenceCapabilities::ATOMIC_CHANGESETS
                .union(PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS),
        )
}

/// Storage backend for [`PlatformWalletChangeSet`] deltas.
///
/// The persister persists what the changeset carries — nothing more,
/// nothing less. See the **Scope** section below for the exact
/// boundary.
///
/// Changesets flow through a two-phase pipeline:
///
/// 1. **`store`** — merge a delta into per-wallet state. Implementations
///    MAY defer I/O until [`flush`](Self::flush) or MAY flush inline;
///    callers must not assume `store` is free of I/O. See the
///    **Nuance** section below.
/// 2. **`flush`** — ensure all buffered deltas for the given `wallet_id`
///    are durable, then clear that wallet's buffer.
///
/// A backend may also offer the two phases as one step,
/// [`store_and_commit`](Self::store_and_commit), for a caller that acts on a
/// record being on disk and so needs an answer for that record alone.
///
/// The trait uses `&self` with a `wallet_id` parameter so a single persister
/// instance can be shared across all wallets in a [`PlatformWalletManager`].
/// Implementations are responsible for internal synchronization (e.g.
/// `Mutex` / `RwLock` around staged changeset buffers).
///
/// # Scope
///
/// ## Inside scope — must be persisted via `store` / `flush`
///
/// - **Wallet-level core state**: chain height, per-account address-pool
///   watermarks (`highest_used`), UTXO set (inserts, spends, IS-lock flags),
///   per-account transaction records, and account pool state.
/// - **Asset locks**: all tracked asset-lock transactions with their funding
///   type, proof, and chain-lock state (`AssetLockChangeSet`).
/// - **Identity-level state** (`IdentityEntry` inside `IdentityChangeSet`):
///   wallet_id, wallet_index, DPNS usernames, top-up history, lifecycle
///   status, key storage, DashPay profile, and DashPay payment history.
/// - **Contact state** (`ContactChangeSet`): sent contact requests, incoming
///   (received) contact requests, and established (mutually-accepted) contacts.
///
/// ## Outside scope — persisted through other mechanisms
///
/// - **Raw `identity.data` BLOB**: the bincoded `QualifiedIdentity` record
///   (an evo-tool wrapper type around `dpp::Identity`) is currently written
///   directly by `Database::insert_local_qualified_identity` and
///   `Database::update_local_qualified_identity`, called from backend tasks.
///   Moving this blob into the persister is planned as a future evo-tool
///   change. Until then, the persister does not write or read the
///   `identity.data` column.
/// - **Platform addresses** and **token balances**: these are dropped on
///   flush; backend tasks own their persistence.
///
/// ## Nuance on `store` and I/O
///
/// The `store` method is documented as "buffer for later writing (cheap, no
/// I/O)", but implementations are free to flush inline. In particular,
/// `SqliteWalletPersister` (the canonical evo-tool implementation) flushes
/// on every `store` call — there is no deferred batch window. Callers must
/// not assume that `store` is free of I/O; treat any `store` → `flush`
/// sequence as potentially performing I/O at either point. If a caller needs
/// to guarantee a batch flush, it should call `flush` explicitly after all
/// `store` calls and treat `store` as a best-effort buffer hint.
pub trait PlatformWalletPersistence: Send + Sync {
    /// Whether a successful [`store`](Self::store) makes its changeset
    /// durable before [`flush`](Self::flush) is called.
    ///
    /// The default is conservative for buffered backends. Inline-committing
    /// implementations override this so callers do not roll back live state
    /// after a later, post-commit flush-notification failure.
    fn store_commits_inline(&self) -> bool {
        false
    }

    /// Feature-specific contracts this backend can persist and, where the
    /// capability requires it, restore after process restart.
    ///
    /// **Fail-closed:** the default is empty. Implementations must attest each
    /// bit explicitly; schema presence or a generic successful `store()` is
    /// not sufficient.
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::NONE
    }

    /// Whether a [`store`](Self::store) that failed with
    /// [`PersistenceErrorKind::Transient`] leaves the caller free to re-issue
    /// the identical changeset.
    ///
    /// Two things must both hold: the failed round applied nothing, AND the
    /// implementation retained nothing of it. Atomicity alone is not enough —
    /// a backend that buffers the changeset, fails the write transactionally
    /// and then restores the buffer for its own later `flush` satisfies
    /// "nothing was applied" while still holding a copy. Re-issuing into that
    /// copy merges the changeset twice, and changeset vectors merge by
    /// appending. Such a backend leaves this `false` and expects its retry
    /// through [`flush`](Self::flush) instead.
    ///
    /// **Fail-closed:** the default is `false`, so an implementation that has
    /// not considered the question reports its transient `store` failures as
    /// non-retryable. Withholding a retry costs one lost opportunity; granting
    /// it wrongly costs duplicated rows.
    fn store_transient_is_reissuable(&self) -> bool {
        false
    }

    /// Whether this backend persists the
    /// [`DashPayBackfillRecord`](crate::changeset::DashPayBackfillRecord) a
    /// changeset carries, and can replace one it holds.
    ///
    /// Durable backfill coverage also needs inline, atomic rounds (see
    /// [`persists_backfill_coverage`](crate::changeset::persists_backfill_coverage)).
    /// A backend that answers `false` gets session-only coverage, and a
    /// record it still hands back on load can only be invalidated through
    /// [`store`](Self::store) — so a backend that cannot write the record
    /// must fail such a store rather than acknowledge it.
    ///
    /// **Fail-closed:** the default is `false`. A backend that ignores the
    /// record keeps the pre-record behaviour: the backfill re-runs on every
    /// launch, slow but never lossy.
    fn stores_dashpay_backfill(&self) -> bool {
        false
    }

    /// Compatibility summary for older invitation callers. It is true when the
    /// backend attests atomic changesets plus durably persisted invitation rows
    /// and asset-lock funding indices. This does not attest restart hydration;
    /// new feature preflights must use [`Self::persistence_capabilities`] and
    /// require their complete feature-specific set (including `WALLET_RESTORE`
    /// where the operation needs it).
    fn persists_durably(&self) -> bool {
        let required = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES)
            .union(PersistenceCapabilities::INVITATIONS);
        self.persistence_capabilities().contains(required)
    }

    /// Buffer a changeset for later persistence.
    ///
    /// Implementations should merge into an internal per-wallet accumulator so
    /// that a single [`flush`](Self::flush) writes the combined delta.
    ///
    /// Returns an error if the internal accumulator cannot be accessed
    /// (e.g. mutex poisoning). Callers that use fire-and-forget
    /// semantics should log the error rather than propagating.
    ///
    /// ## Reentrancy contract (required)
    ///
    /// **A `store` implementation MUST NOT call back into any wallet-manager /
    /// platform-wallet API.** The wallet manager is guarded by a single,
    /// **non-reentrant** async `RwLock`, and many callers invoke `store`
    /// **while holding that lock's write guard** (the balance/registration/
    /// contact/payment mutation paths persist inside their critical section).
    /// A callback that re-acquired the manager lock — directly, or indirectly
    /// via a wallet-manager FFI call, an event/observer that synchronously
    /// drives one, or a read-back that queries live wallet state — would
    /// **deadlock on first execution**. Persist only the changeset you were
    /// handed; do not consult the wallet manager to enrich it.
    ///
    /// Because `store` may run under that write guard, it is also
    /// **latency-sensitive**: a slow synchronous write blocks every other
    /// wallet accessor (readers and writers) for its duration. Keep the
    /// per-call work bounded; if the backend does inline I/O (see the type
    /// doc), size it accordingly.
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError>;

    /// Write all buffered changesets atomically for the given wallet, then
    /// clear that wallet's buffer.
    ///
    /// ## Order of concurrent flushes (required)
    ///
    /// What a flush took from the buffer MUST reach the disk before anything
    /// a later flush takes. Two flushes of one wallet that run at once must
    /// not write in the other order: the older state of a record would land
    /// over the newer, and a restart would load it. Holding one lock across
    /// the take and the write, as the SQLite backend does, is enough; a
    /// backend whose `store` is the commit has nothing to order.
    ///
    /// The wallet refuses a store it makes durable when another flush
    /// returned while it did (`WalletPersister::store_durably`), so those do
    /// not rest on this. Everything else that is stored and then flushed
    /// does.
    ///
    /// # Errors
    ///
    /// Implementations classify failures via
    /// [`PersistenceErrorKind`] on the returned
    /// [`PersistenceError::Backend`] so callers can drive retry policy
    /// off [`PersistenceError::is_transient`]:
    ///
    /// - **[`PersistenceErrorKind::Transient`]** — a retryable condition;
    ///   for the canonical SQLite backend `SQLITE_BUSY` / `SQLITE_LOCKED`
    ///   plus the I/O-class codes `SQLITE_FULL` / `SQLITE_IOERR` /
    ///   `SQLITE_NOMEM`, where the buffered changeset is preserved
    ///   (re-merged via the buffer's `restore` path so any `store` that
    ///   landed during the failed flush wins on LWW fields). The retry is
    ///   another `flush`: an implementation that keeps the buffer must NOT
    ///   also attest
    ///   [`store_transient_is_reissuable`](Self::store_transient_is_reissuable),
    ///   or a caller re-issuing the changeset merges it into the copy the
    ///   implementation kept.
    /// - **[`PersistenceErrorKind::Constraint`]** — SQL
    ///   constraint / FK / integrity violation. Caller bug; the data
    ///   is rejected by the schema. MUST NOT retry without changing
    ///   the data.
    /// - **[`PersistenceErrorKind::Fatal`]** — everything else
    ///   (schema corruption, logic bugs, I/O outside the transient
    ///   class): the buffer is dropped, the staged changeset is gone,
    ///   and the backend logs a structured `tracing::error!`. The
    ///   caller MUST NOT retry — the data is not recoverable through
    ///   this trait.
    ///
    /// [`PersistenceError::LockPoisoned`] is fatal but distinguished
    /// at the variant level so callers can pattern-match on it.
    ///
    // TODO: wallet-less / global objects (the `WalletId::default()` /
    // `[0u8; 32]` sentinel scope for parentless or global metadata) are
    // not yet expressible through `flush`. Hosts call `flush` per wallet;
    // a sentinel-scope flush path is still to be designed.
    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError>;

    /// Drop what the store holds of `wallet_id`'s platform address state,
    /// in one step that either happens whole or not at all: the wallet's
    /// `P2pkh` balance rows, its sync watermark, and the proven state
    /// (balance, nonce, height) of each of its `P2pqkh` addresses. The
    /// `P2pqkh` addresses themselves and their used markers stay: they
    /// cannot be derived again from what a stored wallet holds.
    ///
    /// The wallet calls this when its platform address state is reset
    /// (`PlatformAddressWallet::reset_sync_state`), before it clears what
    /// it holds in memory, and clears memory only on `Ok`.
    ///
    /// # Contract
    ///
    /// - `Ok`: the reset is durable. Every platform address write handed to
    ///   this backend before the call is either on disk under the reset or
    ///   gone; none can reach the disk after it.
    /// - `Err`: no part of the reset was applied and none of it is kept for
    ///   later, so the wallet keeps what it holds in memory and the caller
    ///   may ask again. That is all it says. Writes that were pending in the
    ///   backend when the call was made follow the backend's own rules for
    ///   a flush: an implementation may have committed them before it
    ///   attempted the reset, or dropped them when committing them failed
    ///   for good (the SQLite store does both), so the store need not be
    ///   byte for byte what it was. The error's kind is the backend's: a
    ///   transient one means the same call can succeed later.
    ///
    /// It is not a changeset on purpose. A changeset that fails to commit
    /// may stay in a backend's write buffer and be written later, and a
    /// reset that may or may not land later cannot be ordered with the
    /// writes that follow it.
    ///
    /// # Default
    ///
    /// Does nothing and answers `Ok`: for a backend that keeps no such
    /// rows, or whose host clears its own rows (the FFI callbacks carry no
    /// reset; a host that stores through them clears its rows after the
    /// wallet's reset returns). With the default, a wallet's reset is what
    /// it was before this method existed: it clears memory.
    ///
    /// Like `store`, it can run under the wallet-manager write lock and
    /// must not call back into the wallet.
    fn reset_platform_address_state(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    /// Whether this backend offers [`store_and_commit`](Self::store_and_commit).
    ///
    /// **Fail-closed:** the default is `false`. A caller that needs a record
    /// on disk before it acts then stores, flushes, and has to work out from
    /// what it can observe of the wallet's other flushes whether the two
    /// calls covered the same changeset. An implementation attests this only
    /// when its `store_and_commit` keeps the whole contract below.
    fn offers_store_and_commit(&self) -> bool {
        false
    }

    /// Stage `changeset` behind whatever is buffered for `wallet_id` and
    /// commit that buffer, as one step per wallet, and answer for exactly
    /// what the call staged.
    ///
    /// [`store`](Self::store) followed by [`flush`](Self::flush) is two
    /// calls, and anything that drains the wallet's buffer can run between
    /// them: another flush, a commit or a discard the host calls on the
    /// backend, the wallet's deletion. Such a drain can take the changeset
    /// and drop it, or put it back, and the caller's own flush then succeeds
    /// over a buffer that no longer holds it. This is the same work with
    /// nothing in between.
    ///
    /// ## Contract (required of an implementation that offers it)
    ///
    /// - **One step.** From before the changeset is staged until its commit
    ///   has succeeded, or failed and been dealt with, nothing else drains
    ///   the wallet's buffer: no `flush`, no other `store_and_commit`, and
    ///   nothing the host can call on the backend itself. A drain that began
    ///   earlier has finished by then: what it took is written, put back or
    ///   dropped. A plain `store` may still add to the buffer meanwhile: what
    ///   it adds shares the fate of this commit or waits for a later flush.
    /// - **In order.** The commit writes what was buffered before the
    ///   changeset together with it, in the order it was stored, the
    ///   changeset after all of it. Nothing a drain took before the step
    ///   reaches the disk after it, so an older state of a record never lands
    ///   over the one this call committed.
    /// - **All or nothing.** A commit that fails leaves nothing of the
    ///   changeset on disk. A backend that applies a changeset in parts and
    ///   cannot take the parts back does not offer the step.
    /// - **An exact answer.** `Ok(())` means the changeset is on disk. Each
    ///   [`StoreAndCommitError`] variant says where it is instead. The answer
    ///   holds whatever else was running, so the caller compares nothing
    ///   around the call.
    ///
    /// The step is one step with the wallet's deletion too: it runs wholly
    /// before it or wholly after. A deletion that follows removes what the
    /// step committed, as it removes everything else of the wallet's.
    ///
    /// ## Scope: one backend instance
    ///
    /// Everything above is about this backend instance and the buffer it
    /// keeps. It orders nothing against another instance over the same
    /// storage, such as another process that has the same database open:
    /// that one is a writer of its own, with a buffer of its own, and what
    /// it writes later lands later, through this step or through `store`
    /// and `flush` alike. A wallet's records go through one backend
    /// instance, and whoever lets a second one write them serializes the
    /// two.
    ///
    /// The reentrancy contract of [`store`](Self::store) applies, and the
    /// call does the I/O of a `flush`.
    ///
    /// The default refuses every changeset, staging nothing: a backend that
    /// attests [`offers_store_and_commit`](Self::offers_store_and_commit)
    /// without implementing this fails loudly instead of being trusted.
    fn store_and_commit(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), StoreAndCommitError> {
        let _ = (wallet_id, changeset);
        Err(StoreAndCommitError::NotStaged(PersistenceError::backend(
            "this backend does not offer an atomic store and commit",
        )))
    }

    /// How many times this backend has dropped what it had buffered for
    /// `wallet_id` without writing it, by whatever drained the buffer, or
    /// wrote it only to delete it again with the wallet's records. It only
    /// grows. `None`, the default, when the backend does not count them.
    ///
    /// The wallet counts the flushes it makes itself, and so learns of a
    /// drop only when one of those fails. A backend whose buffer can be
    /// drained any other way (a commit the host calls on the backend, a
    /// `flush` the host calls directly, a discard) MUST count every
    /// changeset it drops here, and count it before a later flush of the
    /// wallet can begin: the wallet then refuses to trust a record that such
    /// a drain may have taken. Without the count, a record stored and then
    /// flushed by the wallet is trusted even when the host's own commit took
    /// it first and failed for good.
    ///
    /// Not read for a backend that keeps no buffer, which is one whose
    /// `store` is the commit ([`Self::store_commits_inline`]) and that does
    /// not commit a store in one step
    /// ([`Self::offers_store_and_commit`]): it buffers nothing a flush could
    /// drop. A backend that offers the step is read whatever its `store`
    /// does, as it keeps a changeset whose commit failed transiently.
    fn buffered_writes_dropped(&self, wallet_id: WalletId) -> Option<u64> {
        let _ = wallet_id;
        None
    }

    /// Replace the persisted tracked-masternode set for `network` with
    /// `records` (whole-set write; the set is user-curated and small).
    ///
    /// Default: a successful no-op — tracking then works but is
    /// session-scoped. Backends that persist AND restore the rows attest
    /// [`PersistenceCapabilities::TRACKED_MASTERNODES`] so hosts can tell
    /// the difference; the default deliberately does not.
    ///
    /// The same reentrancy contract as [`Self::store`] applies.
    fn persist_tracked_masternodes(
        &self,
        network: dashcore::Network,
        records: &[crate::masternode::TrackedMasternode],
    ) -> Result<(), PersistenceError> {
        let _ = (network, records);
        Ok(())
    }

    /// Load the persisted tracked-masternode set for `network`. Default:
    /// empty (see [`Self::persist_tracked_masternodes`]).
    fn load_tracked_masternodes(
        &self,
        network: dashcore::Network,
    ) -> Result<Vec<crate::masternode::TrackedMasternode>, PersistenceError> {
        let _ = network;
        Ok(Vec::new())
    }

    /// Load the full client state from storage.
    ///
    /// Returns a [`ClientStartState`] — a ready-to-boot snapshot covering
    /// every wallet the persister knows about. It mirrors
    /// [`PlatformWalletChangeSet`] for most sub-areas, but platform-address
    /// state comes back as
    /// [`PlatformAddressSyncStartState`](crate::changeset::PlatformAddressSyncStartState)
    /// so the caller can hand it straight to
    /// `PlatformPaymentAddressProvider::from_persisted` instead of
    /// replaying an accumulated changeset.
    ///
    /// Called once at startup — this is a whole-client operation, not a
    /// per-wallet one, because `ClientStartState::platform_addresses` is
    /// already keyed by wallet id and the sub-changesets carry their own
    /// wallet attribution where needed. A registration reads it too, for the
    /// wallet it registers: the cursors and backfill record of a wallet the
    /// backend already holds, and the private contact request scan state
    /// records it kept marked for that id
    /// (`ClientStartState::retained_private_contact_scan_states`, see
    /// [`PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE`]).
    ///
    /// A reload of a running wallet (`PlatformWallet::load_and_apply_persisted`)
    /// calls this while it holds that wallet's platform address state
    /// exclusively, so that nothing changes it between the read and the load. An
    /// implementation must not wait, inside `load`, for wallet work that
    /// reads or writes that wallet's platform address state (its sync
    /// watermark, its balances, a sync pass): that work waits for the
    /// reload, and the reload for `load`.
    fn load(&self) -> Result<ClientStartState, PersistenceError>;

    /// Read startup data without settling history; active wallets may share this backend.
    fn load_read_snapshot(&self) -> Result<ClientStartState, PersistenceError> {
        self.load()
    }

    /// Restore with prefetched evidence inside the backend's atomic scope.
    ///
    /// The default supplies raw history for the common owner; it does not claim
    /// that replay effects were committed. Backends override this only when
    /// reading and applying effects share one transaction.
    fn load_with_replay(
        &self,
        _evidence: &ReplayEvidence,
    ) -> Result<HistoryReplayLoad, PersistenceError> {
        Ok(HistoryReplayLoad {
            state: self.load()?,
            outcomes: Default::default(),
        })
    }

    /// Restore one wallet under the manager's publication fence, including explicit retries.
    ///
    /// The default reads raw history without applying effects. The manager rejects
    /// histories requiring durable repair unless this method returns a committed outcome.
    /// Transactional backends override this method as well as `load_with_replay`.
    fn load_wallet_with_replay(
        &self,
        wallet_id: WalletId,
        _evidence: &ReplayEvidence,
    ) -> Result<HistoryReplayLoad, PersistenceError> {
        let mut state = self.load_read_snapshot()?;
        state.wallets.retain(|id, _| *id == wallet_id);
        state.platform_addresses.retain(|id, _| *id == wallet_id);
        Ok(HistoryReplayLoad {
            state,
            outcomes: Default::default(),
        })
    }

    /// Advisory lock candidates; callers must rebind verified proof in a fresh snapshot.
    fn replay_lock_candidates(&self) -> Result<Vec<dashcore::InstantLock>, PersistenceError> {
        Ok(self
            .load_read_snapshot()?
            .wallets
            .values()
            .flat_map(super::recorded_history::replay_lock_candidates)
            .collect())
    }

    /// Look up a single core transaction record by `txid` for `wallet_id`.
    ///
    /// Used by the asset-lock proof flow to recover records that the
    /// in-memory `transactions()` map has evicted. Upstream's
    /// `keep-finalized-transactions` Cargo feature is OFF by default —
    /// chainlocked records are dropped from the in-memory map and only
    /// their txids are retained in `finalized_txids` for dedup. The
    /// chain-lock height / block hash that an asset-lock proof needs is
    /// no longer reachable through the wallet-info API, but the
    /// persister received the full record on the last `store` call
    /// before eviction, so it can answer this lookup.
    ///
    /// The default implementation returns `Ok(None)` — backwards
    /// compatible for persisters that don't index records by txid (e.g.
    /// [`NoPlatformPersistence`]). The asset-lock proof flow's hot path
    /// (mempool / `InBlock` window) hits the in-memory map first, so a
    /// `None` response from this method only matters for the rare race
    /// where the first lookup happens after the chainlock-eviction
    /// window. Persisters whose backing store keys records by txid
    /// (`SqliteWalletPersister`, the SwiftData iOS persister) should
    /// override.
    ///
    /// **Field contract.** Implementations must populate `txid`,
    /// `context` (with the `BlockInfo` inside `InChainLockedBlock` /
    /// `InBlock` carrying real height + block hash + timestamp) and
    /// `transaction` — the real consensus-decoded transaction, never a
    /// synthetic body. A backend that cannot produce the real
    /// transaction for a txid must return `Ok(None)` instead;
    /// DashPay sent-payment reconstruction walks
    /// `record.transaction.output` and treats a miss on a txid the
    /// backend itself enumerated (via
    /// [`Self::list_wallet_core_txids`]) as "not available yet", so a
    /// placeholder body would silently corrupt reconstruction where a
    /// miss is retried safely. The remaining fields (`input_details`,
    /// `output_details`, `account_type`, `transaction_type`,
    /// `direction`, `net_amount`, `fee`, `label`) MAY be returned as
    /// best-effort placeholders and MUST NOT be relied upon by callers
    /// — the asset-lock proof flow reads only `context` and `height()`
    /// (which is `context.block_info().map(|b| b.height)`).
    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        Ok(None)
    }

    /// The body of a stored Core transaction, for the accounting backfill.
    ///
    /// Stricter than [`Self::get_core_tx_record`], whose policy suits the
    /// asset-lock and DashPay callers that retry a miss anyway: here
    /// `Ok(None)` must mean only "this backend does not store `txid`". A
    /// stored transaction is returned in any context, InstantSend included,
    /// and a stored one that cannot be read (a failing backend, an
    /// undecodable body) is an `Err`. The backfill then fails its round and
    /// runs again at the next load, rather than reading a wallet-owned input
    /// as someone else's.
    ///
    /// The default delegates to [`Self::get_core_tx_record`].
    fn get_core_transaction(
        &self,
        wallet_id: WalletId,
        txid: &Txid,
    ) -> Result<Option<Transaction>, PersistenceError> {
        Ok(self
            .get_core_tx_record(wallet_id, txid)?
            .map(|record| record.transaction))
    }

    /// Enumerate the persisted Core transaction ids that belong to
    /// `wallet_id`, each tagged with whether the transaction spends an
    /// input this wallet funded.
    ///
    /// Used by DashPay sent-payment reconstruction to walk the
    /// wallet's locally persisted transaction history without relying
    /// on the optional in-memory `transactions()` map.
    ///
    /// Returns `Ok(None)` when the backend does not index wallet-scoped
    /// transaction history at all — the default, kept by backends that
    /// never wire the capability (e.g. the Android vtable leaves the
    /// enumeration callbacks unset). `None` is NOT an empty table: an
    /// empty table (`Some(vec![])`) means "supported, nothing persisted
    /// yet" and reconstruction keeps retrying until rows appear, while
    /// `None` tells the caller to skip reconstruction entirely instead
    /// of re-deriving candidate windows against a table that will never
    /// materialize.
    ///
    /// `spends_wallet_input` must be `true` only when at least one of
    /// the transaction's inputs spends an output owned by one of this
    /// wallet's own spendable accounts. Watch-only mirrors — a DashPay
    /// external account tracking a *contact's* addresses — do NOT
    /// count: a third party paying that contact produces a transaction
    /// the host persists as wallet-involved, but nothing in it was
    /// funded by this wallet. Reconstruction only considers
    /// wallet-funded transactions, so an over-broad `true` here turns
    /// other people's payments into fabricated `Sent` history.
    fn list_wallet_core_txids(
        &self,
        _wallet_id: WalletId,
    ) -> Result<Option<Vec<ListedCoreTxid>>, PersistenceError> {
        Ok(None)
    }

    /// The wallet's stored Core transactions that have no
    /// [`WalletAccounting`] yet, or `None` once this wallet's history
    /// backfill has completed (see [`Self::store_history_accounting`]).
    ///
    /// Read at every load of the wallet until the backfill completes. The
    /// manager computes the missing rows with
    /// [`history_accounting`](crate::changeset::history_accounting),
    /// fetching the funding transactions it needs through
    /// [`Self::get_core_transaction`] itself, and hands them back through
    /// [`Self::store_history_accounting`]. Any subset is safe: a transaction
    /// left out only stays without a row.
    ///
    /// A transaction without a row is "not yet accounted", never "accounted
    /// as nothing": the host displays it without an amount or direction
    /// until a backfill or a live update writes the row.
    ///
    /// The default (`None`) suits backends that never stored rows without
    /// accounting, such as the SQLite store, whose own migration repairs
    /// history.
    fn load_core_history_for_accounting(
        &self,
        _wallet_id: WalletId,
    ) -> Result<Option<Vec<Transaction>>, PersistenceError> {
        Ok(None)
    }

    /// Persist the backfilled rows (upsert keyed by `(txid, wallet_id)`)
    /// and, when `complete`, record that this wallet's history backfill is
    /// done, as one atomic write; `rows` may be empty. After a complete
    /// write, [`Self::load_core_history_for_accounting`] returns `None` for
    /// the wallet. An incomplete one (some transaction could not be
    /// accounted yet) leaves the backfill open, so the next load reads the
    /// transactions still without a row and tries again. The default drops
    /// both.
    fn store_history_accounting(
        &self,
        _wallet_id: WalletId,
        _rows: &[WalletAccounting],
        _complete: bool,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    /// Look up the persisted DPNS marketplace row for one
    /// `(wallet_id, wallet_identity_id, normalized_label)` triple.
    ///
    /// Used by the DPNS marketplace sync pass to recover a departed
    /// name's `document_id` when the in-memory working set cannot
    /// supply it.
    ///
    /// ## Why this read has to exist
    ///
    /// `PlatformWalletInfo::dpns_name_states` — the map the sync pass
    /// diffs against — is **session-scoped**: the load path initializes
    /// it EMPTY on every process start and nothing rehydrates it
    /// ([`PersistenceCapabilities::WALLET_RESTORE`](crate::changeset::PersistenceCapabilities)
    /// attests the Core wallet snapshot, which does not include this
    /// map). The durable copy is the host mirror this trait feeds — Swift
    /// `PersistentDPNSName`, the Android Room `dpns_names` table.
    ///
    /// Marketplace rows are keyed by `document_id`, but a departure is
    /// only ever *detected* by label: the sync pass notices a label on
    /// the identity's list that the ownership scan no longer returns.
    /// Turning that label back into the `document_id` the removal delta
    /// must carry is precisely what the in-memory map was doing — so
    /// when a name departs during the FIRST sync pass after a restart,
    /// the map is empty, the id is unknown, and no removal is emitted.
    /// The label is dropped locally all the same, so the departure never
    /// comes back around on a later pass: the host mirror keeps a stale
    /// owned/listed row for a name the wallet no longer holds, forever.
    /// This lookup closes that hole by asking the mirror itself.
    ///
    /// ## Contract
    ///
    /// - `normalized_label` is the homograph-normalized label
    ///   (`convert_to_homograph_safe_chars`), matching
    ///   [`DpnsNameStateEntry::normalized_label`] as written through
    ///   [`Self::store`]. Implementations MUST compare against the
    ///   stored normalized column, never the display label.
    /// - The returned row MUST belong to `wallet_id` AND carry
    ///   `wallet_identity_id == wallet_identity_id`. Rows for a name
    ///   that already left the wallet are retained (`Sold` /
    ///   `Transferred`), so an implementation that dropped the identity
    ///   filter could hand back another identity's row and remove the
    ///   wrong document.
    /// - Several rows CAN match, and WHICH one is returned matters. A
    ///   name can be deleted and re-registered under a fresh
    ///   `document_id`, while rows for names that already left are
    ///   retained, so one identity may hold a historical row and the
    ///   current row under the same normalized label. Implementations
    ///   MUST return the CURRENT row, chosen deterministically:
    ///   [`Owned`](crate::changeset::DpnsNameSaleStatus::Owned) ahead of
    ///   any retained
    ///   [`Sold`](crate::changeset::DpnsNameSaleStatus::Sold) /
    ///   [`Transferred`](crate::changeset::DpnsNameSaleStatus::Transferred)
    ///   row, then the greatest
    ///   [`DpnsNameStateEntry::last_synced_at_ms`], then the
    ///   greatest `document_id` as a final tie-break. Returning an
    ///   arbitrary match is NOT acceptable: a historical row makes the
    ///   caller delete that row and drop the identity's label, leaving
    ///   the current row permanently orphaned — the very failure this
    ///   lookup exists to prevent, just aimed at the wrong row. The
    ///   SQLite backend implements exactly this order; see
    ///   `schema::dpns_name_states::get_by_identity_and_label`.
    /// - Returning `Ok(None)` while a matching row exists is likewise
    ///   not acceptable — that reintroduces the orphan.
    ///
    /// ## Default
    ///
    /// `Ok(None)` — "this backend does not index DPNS rows by label".
    /// Backends without the lookup keep the default and the caller
    /// degrades to exactly the pre-fallback behaviour: the departure is
    /// still classified and the label still removed, only the removal
    /// delta is skipped — the restart orphan described above remains.
    /// `Ok(None)` is therefore never an error condition — it means "no
    /// better answer than the in-memory map already gave".
    ///
    /// ## Who actually implements this
    ///
    /// Today: `SqlitePersister` only.
    /// [`NoPlatformPersistence`](crate::wallet::persister::NoPlatformPersistence)
    /// keeps the default by design. So does the FFI persister — and not
    /// as a host choice: the persistence vtable has NO read slot for
    /// this lookup, so there is no callback a host could set. The
    /// mobile mirrors that persist
    /// [`DpnsNameStateChangeSet`](crate::changeset::DpnsNameStateChangeSet)
    /// rows (the Android Room `dpns_names` table, the iOS SwiftData
    /// `PersistentDPNSName`) hold exactly the row this method asks for,
    /// but cannot be asked for it until a `get_dpns_name_state` read
    /// callback is added to the vtable — planned with the other batched
    /// vtable/ABI additions, deliberately not part of the change that
    /// introduced this method. Until then the restart orphan is closed
    /// on SQLite-backed hosts only and is still live on FFI hosts.
    fn get_dpns_name_state(
        &self,
        _wallet_id: WalletId,
        _wallet_identity_id: &Identifier,
        _normalized_label: &str,
    ) -> Result<Option<DpnsNameStateEntry>, PersistenceError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A backend that does not implement the store-side platform address
    /// reset answers `Ok` and is asked nothing else: no store, no flush.
    #[test]
    fn should_do_nothing_for_a_platform_address_reset_by_default() {
        #[derive(Default)]
        struct CountingBackend {
            calls: std::sync::atomic::AtomicUsize,
        }
        impl PlatformWalletPersistence for CountingBackend {
            fn store(
                &self,
                _wallet_id: WalletId,
                _changeset: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }

            fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }

            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(ClientStartState::default())
            }
        }
        let backend = CountingBackend::default();

        backend
            .reset_platform_address_state([7u8; 32])
            .expect("the default has nothing to refuse");

        assert_eq!(backend.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// The severity ranking is the enum's declaration order, and the FFI round
    /// accumulator reduces a round's failures by comparing kinds directly. A
    /// re-sort would silently let a transient verdict mask a fatal sibling.
    #[test]
    fn kind_ordering_is_ascending_severity() {
        assert!(PersistenceErrorKind::Transient < PersistenceErrorKind::Constraint);
        assert!(PersistenceErrorKind::Constraint < PersistenceErrorKind::Fatal);
    }

    /// Fail-closed: an implementation that never considered re-issuability
    /// must not have its transient `store` failures read as retryable.
    #[test]
    fn reissue_attestation_defaults_to_fail_closed() {
        struct BareMinimum;
        impl PlatformWalletPersistence for BareMinimum {
            fn store(
                &self,
                _wallet_id: WalletId,
                _changeset: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                Ok(())
            }
            fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
                Ok(())
            }
            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                Ok(ClientStartState::default())
            }
        }
        assert!(!BareMinimum.store_transient_is_reissuable());
    }

    /// Fail-closed: a backend that says nothing about the atomic step does
    /// not offer it, and its default refuses a changeset as not staged, so a
    /// caller that used it anyway is told nothing was written.
    #[test]
    fn should_not_offer_the_atomic_step_unless_the_backend_attests_it() {
        struct BareMinimum;
        impl PlatformWalletPersistence for BareMinimum {
            fn store(
                &self,
                _wallet_id: WalletId,
                _changeset: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                Ok(())
            }
            fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
                Ok(())
            }
            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                Ok(ClientStartState::default())
            }
        }
        assert!(!BareMinimum.offers_store_and_commit());
        let refused = BareMinimum.store_and_commit([0; 32], PlatformWalletChangeSet::default());
        assert!(
            matches!(&refused, Err(StoreAndCommitError::NotStaged(error)) if !error.is_transient()),
            "{refused:?}"
        );
    }

    /// Both ways the atomic step fails carry the backend's error as their
    /// source, so a caller that walks the chain reaches the typed
    /// persistence error and, behind it, the backend's own cause.
    #[test]
    fn should_keep_the_persistence_error_as_the_source_of_a_failed_atomic_step() {
        let cause = || {
            PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "simulated SQLITE_BUSY",
            )
        };
        for failed in [
            StoreAndCommitError::NotStaged(cause()),
            StoreAndCommitError::NotCommitted(cause()),
        ] {
            let source = StdError::source(&failed)
                .and_then(|source| source.downcast_ref::<PersistenceError>())
                .unwrap_or_else(|| panic!("{failed:?} has no persistence error as its source"));
            assert!(source.is_transient(), "{failed:?}");
            assert!(
                StdError::source(source)
                    .is_some_and(|backend| backend.to_string() == "simulated SQLITE_BUSY"),
                "the backend's own cause is behind it: {failed:?}"
            );
        }
    }

    /// Narrowing a verdict must not cost the caller the detail it needs to
    /// report or downcast.
    #[test]
    fn with_kind_reclassifies_and_keeps_the_source() {
        let narrowed = PersistenceError::backend_with_kind(
            PersistenceErrorKind::Transient,
            "simulated SQLITE_BUSY",
        )
        .with_kind(PersistenceErrorKind::Fatal);
        assert_eq!(narrowed.kind(), Some(PersistenceErrorKind::Fatal));
        assert!(narrowed.to_string().contains("simulated SQLITE_BUSY"));
        assert!(PersistenceError::LockPoisoned
            .with_kind(PersistenceErrorKind::Fatal)
            .kind()
            .is_none());
    }
}
