//! Persistence traits and error types for wallet storage backends.

use std::error::Error as StdError;

use dashcore::{Network, Txid};
use dpp::prelude::Identifier;
use key_wallet::managed_account::transaction_record::TransactionRecord;

use crate::changeset::changeset::{DpnsNameStateEntry, PlatformWalletChangeSet};
use crate::changeset::persistence_capabilities::PersistenceCapabilities;
use crate::changeset::start_state::ClientStartState;
use crate::masternode::TrackedMasternode;
use crate::wallet::platform_wallet::WalletId;

/// One row of [`PlatformWalletPersistence::list_wallet_core_txids`]: a persisted Core txid
/// tagged with whether the transaction spends at least one input funded by this wallet's own
/// spendable accounts (excluding watch-only DashPay external contact accounts).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListedCoreTxid {
    pub txid: Txid,
    pub spends_wallet_input: bool,
}

/// Retry classification for [`PersistenceError::Backend`].
///
/// Intentionally NOT `#[non_exhaustive]` so consumers update explicitly.
/// **Declaration order IS ascending severity** (`Transient < Constraint < Fatal`); aggregators
/// compare variants directly via derived `Ord`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PersistenceErrorKind {
    /// Retryable backend condition (e.g. `SQLITE_BUSY`, `SQLITE_FULL`, `SQLITE_IOERR`).
    Transient,
    /// Schema constraint / foreign-key / integrity violation (caller bug, non-retryable).
    Constraint,
    /// Unrecoverable storage failure (non-retryable).
    Fatal,
}

/// Errors returned by a [`PlatformWalletPersistence`] backend.
#[derive(Debug, thiserror::Error)]
pub enum PersistenceError {
    /// An internal synchronization primitive is poisoned.
    #[error("persister lock poisoned")]
    LockPoisoned,

    /// Storage engine error carrying retry classification and typed source.
    #[error("persistence backend error ({kind:?}): {source}")]
    Backend {
        kind: PersistenceErrorKind,
        source: Box<dyn StdError + Send + Sync>,
    },
}

impl PersistenceError {
    /// Construct a [`Self::Backend`] classified conservatively as [`PersistenceErrorKind::Fatal`].
    pub fn backend<E>(source: E) -> Self
    where
        E: Into<Box<dyn StdError + Send + Sync>>,
    {
        Self::Backend {
            kind: PersistenceErrorKind::Fatal,
            source: source.into(),
        }
    }

    /// Construct a [`Self::Backend`] with an explicit retry classification.
    pub fn backend_with_kind<E>(kind: PersistenceErrorKind, source: E) -> Self
    where
        E: Into<Box<dyn StdError + Send + Sync>>,
    {
        Self::Backend {
            kind,
            source: source.into(),
        }
    }

    /// Reclassify `kind` while preserving the `source` chain (`LockPoisoned` unchanged).
    pub fn with_kind(self, kind: PersistenceErrorKind) -> Self {
        match self {
            Self::LockPoisoned => Self::LockPoisoned,
            Self::Backend { source, .. } => Self::Backend { kind, source },
        }
    }

    /// `true` iff this is `Backend { kind: Transient, .. }`.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Backend {
                kind: PersistenceErrorKind::Transient,
                ..
            }
        )
    }

    /// Retry classification (`None` for `LockPoisoned`).
    pub fn kind(&self) -> Option<PersistenceErrorKind> {
        match self {
            Self::LockPoisoned => None,
            Self::Backend { kind, .. } => Some(*kind),
        }
    }
}

/// Outcome of a failed [`PlatformWalletPersistence::store_and_commit`], making buffer state
/// explicit.
#[derive(Debug, thiserror::Error)]
pub enum StoreAndCommitError {
    /// Refused before staging; nothing of this changeset is buffered or on disk, and the prior
    /// buffer is untouched. Also returned when `offers_store_and_commit()` is `false`.
    #[error("the changeset was refused before it was staged: {0}")]
    NotStaged(#[source] PersistenceError),
    /// Staged and commit failed, or prior buffer was lost. On `Transient` the wallet's buffer
    /// (including this changeset) is retained for a later `flush` / `store_and_commit`; on any
    /// other error the wallet's buffer was dropped and nothing reached disk.
    #[error("the changeset was not committed: {0}")]
    NotCommitted(#[source] PersistenceError),
}

/// Whether a contact's outbound-account marker (`EstablishedContact::external_account_reference`)
/// can be persisted and trusted across restarts: requires inline commits, atomic changesets, and
/// `ACCOUNT_ADDRESS_POOLS`.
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

/// Storage backend for atomic [`PlatformWalletChangeSet`] deltas.
///
/// Two-phase pipeline (`store` -> `flush`), plus an optional atomic `store_and_commit`.
/// Shared across wallets via `&self` + `wallet_id`; backends manage their own internal locking.
///
/// **Reentrancy contract:** `store`, `store_and_commit`, `reset_platform_address_state`, and
/// `persist_tracked_masternodes` may run while holding the wallet manager's non-reentrant write
/// lock and MUST NOT call back into any wallet-manager / platform-wallet API.
pub trait PlatformWalletPersistence: Send + Sync {
    /// Whether a successful [`store`](Self::store) commits durably before [`flush`](Self::flush).
    fn store_commits_inline(&self) -> bool {
        false
    }

    /// Feature-specific contracts this backend genuinely round-trips (fail-closed default: `NONE`).
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::NONE
    }

    /// Whether a `Transient` failure from [`store`](Self::store) applied nothing AND retained
    /// nothing in a buffer, making re-issuing the identical changeset safe (fail-closed: `false`).
    fn store_transient_is_reissuable(&self) -> bool {
        false
    }

    /// Whether this backend persists and replaces [`DashPayBackfillRecord`](crate::changeset::DashPayBackfillRecord)
    /// (fail-closed: `false`).
    fn stores_dashpay_backfill(&self) -> bool {
        false
    }

    /// Compatibility summary: `ATOMIC_CHANGESETS | ASSET_LOCK_FUNDING_INDICES | INVITATIONS`.
    /// New preflights should query [`Self::persistence_capabilities`] directly.
    fn persists_durably(&self) -> bool {
        let required = PersistenceCapabilities::ATOMIC_CHANGESETS
            .union(PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES)
            .union(PersistenceCapabilities::INVITATIONS);
        self.persistence_capabilities().contains(required)
    }

    /// Stage (or inline-commit) a changeset delta for `wallet_id`. Must not re-enter the wallet.
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError>;

    /// Atomically commit all buffered changesets for `wallet_id` in FIFO order, then clear the
    /// buffer. Concurrent flushes of the same wallet must serialize their take+write so older
    /// state never lands over newer state. On `Transient` errors, preserve the buffer; on
    /// `Constraint`/`Fatal`, drop it.
    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError>;

    /// Atomically clear stored platform-address balances, sync cursor, and `P2pqkh` proven states
    /// for `wallet_id` (keeping `P2pqkh` addresses and used markers). Default: no-op `Ok(())`.
    fn reset_platform_address_state(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    /// Whether this backend implements [`store_and_commit`](Self::store_and_commit) (fail-closed).
    fn offers_store_and_commit(&self) -> bool {
        false
    }

    /// Stage `changeset` behind `wallet_id`'s buffer and commit atomically in one serialized step.
    /// Default refuses with `NotStaged` (non-transient).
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

    /// Monotonic count of buffered writes dropped (or committed then deleted with the wallet) for
    /// `wallet_id`, across all drains including host-initiated ones. `None` if uncounted.
    fn buffered_writes_dropped(&self, wallet_id: WalletId) -> Option<u64> {
        let _ = wallet_id;
        None
    }

    /// Replace persisted tracked masternodes for `network`. Default: session-only no-op.
    fn persist_tracked_masternodes(
        &self,
        network: Network,
        records: &[TrackedMasternode],
    ) -> Result<(), PersistenceError> {
        let _ = (network, records);
        Ok(())
    }

    /// Load persisted tracked masternodes for `network`. Default: empty.
    fn load_tracked_masternodes(
        &self,
        network: Network,
    ) -> Result<Vec<TrackedMasternode>, PersistenceError> {
        let _ = network;
        Ok(Vec::new())
    }

    /// Load the full client boot snapshot. Must not block on wallet platform-address locks.
    fn load(&self) -> Result<ClientStartState, PersistenceError>;

    /// Look up a persisted Core transaction record by `(wallet_id, txid)` (must carry real
    /// `txid`, `context`, and decoded `transaction`, or return `Ok(None)`).
    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        Ok(None)
    }

    /// Enumerate persisted Core txids for `wallet_id`. `Ok(None)` = indexing unsupported;
    /// `Ok(Some(vec![]))` = supported but empty.
    fn list_wallet_core_txids(
        &self,
        _wallet_id: WalletId,
    ) -> Result<Option<Vec<ListedCoreTxid>>, PersistenceError> {
        Ok(None)
    }

    /// Look up the current persisted DPNS marketplace row for
    /// `(wallet_id, wallet_identity_id, normalized_label)`. If multiple rows match, prefer
    /// `Owned` over `Sold`/`Transferred`, then greatest `last_synced_at_ms`, then greatest
    /// `document_id`. Default: `Ok(None)` (unsupported).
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[derive(Default)]
    struct BareMinimum {
        calls: AtomicUsize,
    }

    impl PlatformWalletPersistence for BareMinimum {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ClientStartState::default())
        }
    }

    #[test]
    fn default_trait_methods_are_fail_closed_and_inert() {
        let backend = BareMinimum::default();
        backend
            .reset_platform_address_state([7u8; 32])
            .expect("default reset succeeds");
        assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
        assert!(!backend.store_transient_is_reissuable());
        assert!(!backend.offers_store_and_commit());
        let refused = backend.store_and_commit([0; 32], PlatformWalletChangeSet::default());
        assert!(
            matches!(&refused, Err(StoreAndCommitError::NotStaged(e)) if !e.is_transient()),
            "{refused:?}"
        );
    }

    #[test]
    fn kind_ordering_and_error_source_chains_hold() {
        assert!(PersistenceErrorKind::Transient < PersistenceErrorKind::Constraint);
        assert!(PersistenceErrorKind::Constraint < PersistenceErrorKind::Fatal);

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
                .and_then(|s| s.downcast_ref::<PersistenceError>())
                .expect("PersistenceError source");
            assert!(source.is_transient());
            assert!(
                StdError::source(source).is_some_and(|b| b.to_string() == "simulated SQLITE_BUSY")
            );
        }

        let narrowed = cause().with_kind(PersistenceErrorKind::Fatal);
        assert_eq!(narrowed.kind(), Some(PersistenceErrorKind::Fatal));
        assert!(narrowed.to_string().contains("simulated SQLITE_BUSY"));
        assert!(PersistenceError::LockPoisoned
            .with_kind(PersistenceErrorKind::Fatal)
            .kind()
            .is_none());
    }
}
