//! Persistence traits for wallet storage backends.

use std::error::Error as StdError;

use crate::changeset::changeset::{ChainTruncation, DpnsNameStateEntry, PlatformWalletChangeSet};
use crate::changeset::client_start_state::ClientStartState;
use crate::changeset::pending_broadcast::StoredPendingBroadcasts;
use crate::changeset::persistence_capabilities::PersistenceCapabilities;
use crate::changeset::wallet_accounting::{UnaccountedHistory, WalletAccounting};
use crate::wallet::platform_wallet::WalletId;
use dashcore::{Address, OutPoint, Transaction, Txid};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::managed_account::transaction_record::TransactionRecord;

/// One row of [`PlatformWalletPersistence::list_wallet_core_txids`]: a persisted Core transaction
/// id plus the host's per-wallet ownership verdict for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListedCoreTxid {
    /// The persisted transaction's id.
    pub txid: Txid,
    /// `true` when the transaction spends at least one input funded by this wallet's own spendable
    /// accounts — i.e. the wallet actually paid out in this transaction. `false` for transactions
    /// the host persisted for other reasons: incoming payments, and third-party transactions that
    /// merely pay an address on a watch-only DashPay external (contact) account.
    pub spends_wallet_input: bool,
}

/// Retry classification for [`PersistenceError::Backend`].
///
/// The kind carries the persister's `is_transient()` contract across the trait boundary so
/// consumers can decide whether to retry, undo in-memory state, or surface the failure to the user
/// without guessing from a string message.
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
    /// `SQLITE_FULL`; `SQLITE_IOERR` or `SQLITE_NOMEM` before the commit).
    ///
    /// Nothing of the refused operation was applied and nothing of it was kept, so issuing the same
    /// one again is safe. A backend that may have applied part of it reports another kind.
    Transient,
    /// The backend cannot say whether the operation was applied: the commit itself failed (e.g. a
    /// failed disk sync). It may not be visible now and still be found by a restart, whole, until
    /// something else is written. Issuing the same one again is safe and settles it.
    Unsettled,
    /// SQL constraint / foreign-key / integrity violation. Distinct from `Fatal` so callers can
    /// distinguish "your data is wrong" (caller bug) from "the storage engine is unhappy" (operator
    /// / infrastructure problem). Not retryable.
    Constraint,
    /// The persister reports an unrecoverable failure (schema corruption, logic bug, I/O error not
    /// covered by the transient class). Not retryable — the same call will keep failing.
    Fatal,
}

/// Errors returned by a [`PlatformWalletPersistence`] backend.
///
/// Concrete (non-`Box<dyn Error>`) so callers and downstream traits can compose the result types
/// without erasing the error's shape. Backends that don't fit cleanly into [`Self::LockPoisoned`]
/// route their native error through [`Self::backend_with_kind`] (or [`Self::backend`] when the kind
/// isn't known) into [`Self::Backend`].
#[derive(Debug, thiserror::Error)]
pub enum PersistenceError {
    /// An internal synchronization primitive is poisoned (a previous holder panicked while mutating
    /// state). Most backends are unable to recover from this and should treat it as fatal.
    #[error("persister lock poisoned")]
    LockPoisoned,

    /// Error bubbled up from the underlying storage engine
    /// (SQLite, file I/O, FFI callback, etc.).
    ///
    /// `kind` carries the retry classification — see [`PersistenceErrorKind`]. `source` is a boxed
    /// typed error so callers that need finer detail can downcast (the canonical SQLite backend
    /// boxes `WalletStorageError`, which preserves the full typed source chain).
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
    /// Use this when the caller does not (or cannot) classify the kind. Defaulting to `Fatal` is
    /// the conservative choice: a misclassification reads as "do not retry" rather than spuriously
    /// retrying a permanent failure.
    pub fn backend<E>(source: E) -> Self
    where
        E: Into<Box<dyn StdError + Send + Sync>>,
    {
        Self::Backend {
            kind: PersistenceErrorKind::Fatal,
            source: source.into(),
        }
    }

    /// Construct a [`Self::Backend`] with an explicit kind. Use this at the persister boundary
    /// where the kind is known (e.g. `From<WalletStorageError>` checks `is_transient()` and the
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
    /// For narrowing a backend's honest classification to what a caller may safely act on.
    /// [`Self::LockPoisoned`] carries no kind and is returned unchanged.
    pub fn with_kind(self, kind: PersistenceErrorKind) -> Self {
        match self {
            Self::LockPoisoned => Self::LockPoisoned,
            Self::Backend { source, .. } => Self::Backend { kind, source },
        }
    }

    /// `true` if the error is a `Backend` whose kind is [`PersistenceErrorKind::Transient`].
    /// Every other error reads as non-transient; only this one says that nothing was kept.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Backend {
                kind: PersistenceErrorKind::Transient,
                ..
            }
        )
    }

    /// Whether issuing the same operation again is safe and may succeed: it kept nothing
    /// ([`PersistenceErrorKind::Transient`]), or nobody knows what it kept
    /// ([`PersistenceErrorKind::Unsettled`]).
    pub fn is_reissuable(&self) -> bool {
        matches!(
            self.kind(),
            Some(PersistenceErrorKind::Transient | PersistenceErrorKind::Unsettled)
        )
    }

    /// Retry-policy classification for the error.
    ///
    /// Returns `None` for [`Self::LockPoisoned`] (which is its own trait-level variant) and the
    /// stored kind for [`Self::Backend`]. Callers that always need a kind should treat `None` as
    /// [`PersistenceErrorKind::Fatal`].
    pub fn kind(&self) -> Option<PersistenceErrorKind> {
        match self {
            Self::LockPoisoned => None,
            Self::Backend { kind, .. } => Some(*kind),
        }
    }
}

/// Whether a contact's outbound-account marker (`EstablishedContact::external_account_reference`)
/// can be kept on `persister` and trusted after a restart.
///
/// A restored marker suppresses the cold-start rebuild of the contact's outbound account, so it may
/// only reach disk where the account it names is written with it: a backend whose rounds are
/// all-or-nothing ([`ATOMIC_CHANGESETS`](PersistenceCapabilities::ATOMIC_CHANGESETS)) and that
/// persists account registrations and their address pools
/// ([`ACCOUNT_ADDRESS_POOLS`](PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS)). On any other
/// backend the marker is kept in memory only: contact rows are written without it and a restored
/// one is not trusted, so each launch rebuilds the account once — the behaviour before the marker
/// was persisted.
pub fn persists_outbound_account_markers<P>(persister: &P) -> bool
where
    P: PlatformWalletPersistence + ?Sized,
{
    persister.persistence_capabilities().contains(
        PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::ACCOUNT_ADDRESS_POOLS),
    )
}

/// Storage backend for [`PlatformWalletChangeSet`] deltas.
///
/// The persister persists what the changeset carries — nothing more, nothing less. See the
/// **Scope** section below for the exact boundary.
///
/// [`store`](Self::store) commits a changeset or keeps nothing of it. There is no buffer behind it
/// and nothing to flush: a change the backend refuses for now is the wallet's to issue again
/// (`CommitQueue`).
///
/// The trait uses `&self` with a `wallet_id` parameter so a single persister instance can be shared
/// across all wallets in a [`PlatformWalletManager`]. Implementations are responsible for internal
/// synchronization.
///
/// # Scope
///
/// ## Inside scope — must be persisted via `store`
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
/// - **Platform addresses** and **token balances**: backend
///   tasks own their persistence.
pub trait PlatformWalletPersistence: Send + Sync {
    /// Record `identity` as the recipient of `wallet_id`'s unbound identity
    /// top-up lock at `out_point`, by itself and at once.
    ///
    /// Only the recipient is written, never the row around it: a lock that
    /// sync advanced (a proof attached, a status moved) or removed (a sweep)
    /// since the wallet read it keeps what the backend holds. It applies only
    /// to a stored row that records no recipient, or already records this
    /// one (`Ok`, nothing changed, on a consumed row too). A missing row, one
    /// recording another identity, or a consumed one recording none is
    /// refused with
    /// [`PersistenceErrorKind::Constraint`].
    ///
    /// `Ok` means the recipient is committed. Any `Err` means it was not
    /// applied and nothing of it is kept to be applied later, so the caller
    /// may assign any identity afterwards. The one exception is
    /// [`PersistenceErrorKind::Unsettled`]: a restart may then find it.
    ///
    /// Required of a backend that attests
    /// [`PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS`]; the default
    /// refuses.
    fn assign_asset_lock_identity_recipient(
        &self,
        wallet_id: WalletId,
        out_point: OutPoint,
        identity: Identifier,
    ) -> Result<(), PersistenceError> {
        let _ = (wallet_id, out_point, identity);
        Err(PersistenceError::backend(
            "this backend cannot assign an asset-lock identity recipient",
        ))
    }

    /// Clear the used mark of `wallet_id`'s address `address`, at `index` of
    /// `account_type`'s `pool_type` pool, by itself and at once.
    ///
    /// Only for an address that provably never reached the network: the
    /// funding key of an asset lock that was never sent and whose row is
    /// durably gone. Kept used, it would push the next lock of that account
    /// past the addresses a restore from the seed scans, and a lock there
    /// would not be found again. The wallet hands it back in memory and calls
    /// this while it still holds the wallet, so nothing marks the address
    /// used in between.
    ///
    /// No stored row for that address is `Ok`, nothing changed.
    ///
    /// The default does nothing, for a backend that keeps no used mark the
    /// wallet's own state does not overwrite. A backend that only ever raises
    /// a stored mark implements it.
    fn release_unsent_pool_address(
        &self,
        wallet_id: WalletId,
        account_type: &AccountType,
        pool_type: AddressPoolType,
        index: u32,
        address: &Address,
    ) -> Result<(), PersistenceError> {
        let _ = (wallet_id, account_type, pool_type, index, address);
        Ok(())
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

    /// Whether this backend persists the
    /// [`DashPayBackfillRecord`](crate::changeset::DashPayBackfillRecord) a
    /// changeset carries, and can replace one it holds.
    ///
    /// Durable backfill coverage also needs atomic rounds (see
    /// [`persists_backfill_coverage`](crate::changeset::persists_backfill_coverage)). A backend
    /// that answers `false` gets session-only coverage, and a record it still hands back on load
    /// can only be invalidated through [`store`](Self::store) — so a backend that cannot write the
    /// record must fail such a store rather than acknowledge it.
    ///
    /// **Fail-closed:** the default is `false`. A backend that ignores the
    /// record keeps the pre-record behaviour: the backfill re-runs on every
    /// launch, slow but never lossy.
    fn stores_dashpay_backfill(&self) -> bool {
        false
    }

    /// Whether this backend serves a read-only view and refuses every
    /// [`store`](Self::store) — a storage backend opened to recover a damaged database, for example.
    ///
    /// Loading such a backend must not need a write to succeed: housekeeping
    /// a load would otherwise write back (replacing a stale backfill record)
    /// is applied in memory only and left on the host for a writable load.
    ///
    /// The default is `false`: a backend that accepts writes.
    fn refuses_writes(&self) -> bool {
        false
    }

    /// Compatibility summary for older invitation callers. It is true when the backend attests
    /// atomic changesets plus durably persisted invitation rows and asset-lock funding indices.
    /// This does not attest restart hydration; new feature preflights must use
    /// [`Self::persistence_capabilities`] and require their complete feature-specific set
    /// (including `WALLET_RESTORE` where the operation needs it).
    fn persists_durably(&self) -> bool {
        let required = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES)
            .union(PersistenceCapabilities::INVITATIONS);
        self.persistence_capabilities().contains(required)
    }

    /// Commit a changeset.
    ///
    /// `Ok` means all of it is durable. `Err` means none of it is and nothing of it is kept: the
    /// backend never writes it later by itself. The kind says what may follow
    /// ([`PersistenceErrorKind`]): after [`PersistenceErrorKind::Transient`] the same changeset may
    /// be issued again, after any other kind it would be refused again. A backend that cannot take
    /// a partly applied changeset back does not attest
    /// [`PersistenceCapabilities::ATOMIC_CHANGESETS`] and never reports such a failure as
    /// transient. The one exception to `Err` is [`PersistenceErrorKind::Unsettled`]: a restart may
    /// find that changeset, whole, and storing it again settles it.
    ///
    /// Changesets of one wallet are durable in the order they are stored.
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
    /// per-call work bounded.
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError>;

    /// Follow a fork: take the blocks above `truncation.height` out of what the store holds of
    /// `wallet_id`, in one step that either happens whole or not at all.
    ///
    /// - A transaction stored above the height goes, with every coin it created. It stays as
    ///   unconfirmed, with its coins, when [`ChainTruncation::unconfirmed_txids`] names it, or when
    ///   the wallet does not name it at all and the store holds its InstantSend lock. The wallet's
    ///   own word comes first: one in [`ChainTruncation::txids`] goes even if the store holds a
    ///   lock of it, because the wallet has taken back the coins it spent.
    /// - [`ChainTruncation::restored_outpoints`] become unspent. No other coin does: the wallet
    ///   does not hold it, so it would not see it spent again.
    /// - A sent DashPay payment stored as confirmed is pending again when its transaction goes
    ///   ([`PaymentEntry::unconfirm`](crate::wallet::identity::PaymentEntry::unconfirm)): nothing
    ///   later would tell that its confirmation is gone.
    /// - The stored `synced_height` and `last_processed_height` come down to the height when they
    ///   are above it.
    ///
    /// A fork is a write of its own and is never merged into a changeset: what is stored before it
    /// belongs to the replaced blocks and what is stored after it to the new ones. Applying the
    /// same truncation twice in a row changes nothing more.
    ///
    /// The wallet may have been removed from the manager since. The fork comes all the same, for
    /// whoever loads its rows next.
    ///
    /// Which transactions go or stay and which coins come back is decided by
    /// [`ChainForkPlanner`](crate::changeset::ChainForkPlanner), from what the store holds.
    ///
    /// `Ok(Some(removed))` means the store follows the fork, and names every transaction it
    /// removed, the wallet's own list included: after a restart the wallet cannot name them.
    /// `Ok(None)` means this backend cannot follow forks and keeps the replaced blocks until a
    /// rescan, which is the default. Otherwise the contract of [`store`](Self::store) holds: for
    /// `Err` and its kinds, for the order of a wallet's writes and for reentrancy.
    fn store_chain_truncation(
        &self,
        wallet_id: WalletId,
        truncation: &ChainTruncation,
    ) -> Result<Option<Vec<Txid>>, PersistenceError> {
        let _ = (wallet_id, truncation);
        Ok(None)
    }

    /// Drop what the store holds of `wallet_id`'s platform address state, in one step that either
    /// happens whole or not at all: the wallet's `P2pkh` balance rows, its sync watermark, and the
    /// proven state (balance, nonce, height) of each of its `P2pqkh` addresses. The `P2pqkh`
    /// addresses themselves and their used markers stay: they cannot be derived again from what a
    /// stored wallet holds.
    ///
    /// The wallet calls this when its platform address state is reset
    /// (`PlatformAddressWallet::reset_sync_state`), before it clears what
    /// it holds in memory, and clears memory only on `Ok`.
    ///
    /// # Contract
    ///
    /// - `Ok`: the reset is durable.
    /// - `Err`: no part of the reset was applied and none of it is kept for
    ///   later, so the wallet keeps what it holds in memory and the caller
    ///   may ask again. A transient kind means the same call can succeed
    ///   later. The one exception is [`PersistenceErrorKind::Unsettled`]: a
    ///   restart may find the reset done.
    ///
    /// # Default
    ///
    /// Does nothing and answers `Ok`: for a backend that keeps no such rows, or whose host clears
    /// its own rows (the FFI callbacks carry no reset; a host that stores through them clears its
    /// rows after the wallet's reset returns). With the default, a wallet's reset is what it was
    /// before this method existed: it clears memory.
    ///
    /// Like `store`, it can run under the wallet-manager write lock and
    /// must not call back into the wallet.
    fn reset_platform_address_state(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    /// Replace the persisted tracked-masternode set for `network` with
    /// `records` (whole-set write; the set is user-curated and small).
    ///
    /// Default: a successful no-op — tracking then works but is session-scoped. Backends that
    /// persist AND restore the rows attest [`PersistenceCapabilities::TRACKED_MASTERNODES`] so
    /// hosts can tell the difference; the default deliberately does not.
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
    /// Returns a [`ClientStartState`] — a ready-to-boot snapshot covering every wallet the
    /// persister knows about. It mirrors [`PlatformWalletChangeSet`] for most sub-areas, but
    /// platform-address state comes back as
    /// [`PlatformAddressSyncStartState`](crate::changeset::PlatformAddressSyncStartState) so the
    /// caller can hand it straight to `PlatformPaymentAddressProvider::from_persisted` instead of
    /// replaying an accumulated changeset.
    ///
    /// Called once at startup — this is a whole-client operation, not a per-wallet one, because
    /// `ClientStartState::platform_addresses` is already keyed by wallet id and the sub-changesets
    /// carry their own wallet attribution where needed. A registration reads it too, for the wallet
    /// it registers: the cursors and backfill record of a wallet the backend already holds, and the
    /// private contact request scan state records it kept marked for that id
    /// (`ClientStartState::retained_private_contact_scan_states`, see
    /// [`PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE`]).
    ///
    /// A reload of a running wallet (`PlatformWallet::load_and_apply_persisted`) calls this while
    /// it holds that wallet's platform address state exclusively, so that nothing changes it
    /// between the read and the load. An implementation must not wait, inside `load`, for wallet
    /// work that reads or writes that wallet's platform address state (its sync watermark, its
    /// balances, a sync pass): that work waits for the reload, and the reload for `load`.
    fn load(&self) -> Result<ClientStartState, PersistenceError>;

    /// The signed transactions of `wallet_id` that were stored before they were sent
    /// (`CoreChangeSet::pending_broadcasts`) and whose row is still there.
    ///
    /// Read once for every wallet a load brings back, and for one that is created or imported,
    /// before anything of it is stored: for a wallet the backend does not know, the answer is the
    /// rows it has under that id, or none, and not an error. The wallet decides what becomes of each
    /// row and deletes it through [`store`](Self::store); the backend keeps and returns all of them,
    /// the unreadable ones by their txid. They go with the wallet when its rows are deleted.
    ///
    /// Required of a backend that attests [`PersistenceCapabilities::PENDING_BROADCASTS`]: the
    /// default fails for one, because "none" would forget the payments it was given. For every
    /// other backend, which is never given one, the default is empty.
    fn load_pending_broadcasts(
        &self,
        _wallet_id: WalletId,
    ) -> Result<StoredPendingBroadcasts, PersistenceError> {
        if self
            .persistence_capabilities()
            .contains(PersistenceCapabilities::PENDING_BROADCASTS)
        {
            return Err(PersistenceError::backend(
                "the backend attests PENDING_BROADCASTS but does not load the stored transactions",
            ));
        }
        Ok(StoredPendingBroadcasts::default())
    }

    /// Look up a single core transaction record by `txid` for `wallet_id`.
    ///
    /// Used by the asset-lock proof flow to recover records that the in-memory `transactions()` map
    /// has evicted. Upstream's `keep-finalized-transactions` Cargo feature is OFF by default —
    /// chainlocked records are dropped from the in-memory map and only their txids are retained in
    /// `finalized_txids` for dedup. The chain-lock height / block hash that an asset-lock proof
    /// needs is no longer reachable through the wallet-info API, but the persister received the
    /// full record on the last `store` call before eviction, so it can answer this lookup.
    ///
    /// The default implementation returns `Ok(None)` — backwards compatible for persisters that
    /// don't index records by txid (e.g. [`NoPlatformPersistence`]). The asset-lock proof flow's
    /// hot path (mempool / `InBlock` window) hits the in-memory map first, so a `None` response
    /// from this method only matters for the rare race where the first lookup happens after the
    /// chainlock-eviction window. Persisters whose backing store keys records by txid
    /// (`SqliteWalletPersister`, the SwiftData iOS persister) should override.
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

    /// Enumerate the persisted Core transaction ids that belong to `wallet_id`, each tagged with
    /// whether the transaction spends an input this wallet funded.
    ///
    /// Used by DashPay sent-payment reconstruction to walk the wallet's locally persisted
    /// transaction history without relying on the optional in-memory `transactions()` map.
    ///
    /// Returns `Ok(None)` when the backend does not index wallet-scoped transaction history at all
    /// — the default, kept by backends that never wire the capability (e.g. the Android vtable
    /// leaves the enumeration callbacks unset). `None` is NOT an empty table: an empty table
    /// (`Some(vec![])`) means "supported, nothing persisted yet" and reconstruction keeps retrying
    /// until rows appear, while `None` tells the caller to skip reconstruction entirely instead of
    /// re-deriving candidate windows against a table that will never materialize.
    ///
    /// `spends_wallet_input` must be `true` only when at least one of the transaction's inputs
    /// spends an output owned by one of this wallet's own spendable accounts. Watch-only mirrors —
    /// a DashPay external account tracking a *contact's* addresses — do NOT count: a third party
    /// paying that contact produces a transaction the host persists as wallet-involved, but nothing
    /// in it was funded by this wallet. Reconstruction only considers wallet-funded transactions,
    /// so an over-broad `true` here turns other people's payments into fabricated `Sent` history.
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
    /// [`Self::store_history_accounting`]. A transaction whose stored body
    /// does not decode is counted in
    /// [`UnaccountedHistory::undecodable`] rather than dropped silently: it
    /// keeps the backfill open, so a stub that receives its body later is
    /// accounted for at a later load. Any other subset is safe: a
    /// transaction left out only stays without a row.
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
    ) -> Result<Option<UnaccountedHistory>, PersistenceError> {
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

    /// Find the current marketplace row for a departing name. A restart can leave the wallet with
    /// the label but not its document ID; sync needs the ID to remove the correct row from the host
    /// mirror.
    ///
    /// ## Contract
    ///
    /// Match `wallet_id`, `wallet_identity_id` and the stored homograph-normalized label, **not**
    /// its display spelling. A name may have been sold, transferred and registered again. Prefer
    /// `Owned` over historical rows, then greatest `last_synced_at_ms`, then greatest
    /// `document_id`. An indexed backend must not return an arbitrary match or `Ok(None)` when a
    /// match exists.
    ///
    /// ## Default
    ///
    /// `Ok(None)` means the backend provides no better answer than the in-memory map. Sync still
    /// classifies the departure and drops the label; without a document ID it cannot remove the
    /// marketplace row. SQLite implements the lookup. The no-op and FFI backends have no such index
    /// or read callback, so a departure on the first sync after restart can leave a stale host row.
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

    /// Implements only what the trait requires.
    struct MinimalBackend {
        attests: PersistenceCapabilities,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl MinimalBackend {
        fn attesting(attests: PersistenceCapabilities) -> Self {
            Self {
                attests,
                calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl PlatformWalletPersistence for MinimalBackend {
        fn persistence_capabilities(&self) -> PersistenceCapabilities {
            self.attests
        }

        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(ClientStartState::default())
        }
    }

    #[test]
    fn should_do_nothing_for_a_platform_address_reset_by_default() {
        let backend = MinimalBackend::attesting(PersistenceCapabilities::NONE);

        backend
            .reset_platform_address_state([7u8; 32])
            .expect("the default has nothing to refuse");

        assert_eq!(backend.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn should_fail_to_load_the_payments_of_a_backend_that_attests_them_without_a_loader() {
        let attested = MinimalBackend::attesting(PersistenceCapabilities::DURABLE_SENDS);
        assert!(attested.load_pending_broadcasts([7u8; 32]).is_err());

        let other = MinimalBackend::attesting(PersistenceCapabilities::ATOMIC_CHANGESETS);
        let stored = other.load_pending_broadcasts([7u8; 32]).unwrap();
        assert!(stored.rows.is_empty() && stored.unreadable.is_empty());
    }

    #[test]
    fn kind_ordering_is_ascending_severity() {
        assert!(PersistenceErrorKind::Transient < PersistenceErrorKind::Unsettled);
        assert!(PersistenceErrorKind::Unsettled < PersistenceErrorKind::Constraint);
        assert!(PersistenceErrorKind::Constraint < PersistenceErrorKind::Fatal);
    }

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
