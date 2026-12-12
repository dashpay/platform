//! Delta-based changesets, startup snapshots, and persistence traits for the platform wallet.

#[allow(clippy::module_inception)]
pub mod changeset;
pub mod core_bridge;
pub mod dashpay_backfill;
pub(crate) mod flush_ledger;
pub mod merge;
pub mod persistence_capabilities;
#[cfg(any(feature = "bls", feature = "eddsa"))]
pub mod provider_key_account;
#[cfg(feature = "serde")]
pub mod serde_adapters;
#[cfg(feature = "shielded")]
pub mod shielded_changeset;
#[cfg(not(feature = "shielded"))]
pub mod shielded_changeset_disabled;
pub mod start_state;
pub mod traits;
mod wallet_accounting;

// Source-compatible module aliases for the consolidated start-state types.
pub use start_state as client_start_state;
pub use start_state as client_wallet_start_state;
pub use start_state as identity_manager_start_state;
pub use start_state as identity_scan_state;
pub use start_state as platform_address_sync_start_state;
#[cfg(feature = "shielded")]
pub use start_state as shielded_sync_start_state;

pub(crate) use changeset::account_address_pool_entries;
pub use changeset::{
    upsert_pending_contact_crypto, AccountAddressPoolEntry, AccountRegistrationEntry,
    AssetLockChangeSet, AssetLockEntry, ContactChangeSet, ContactRequestEntry, CoreChangeSet,
    DpnsNameSaleStatus, DpnsNameStateChangeSet, DpnsNameStateEntry, HighestUsedIndexes,
    IdentityChangeSet, IdentityEntry, IdentityKeyDerivationIndices, IdentityKeyEntry,
    IdentityKeysChangeSet, InvitationChangeSet, InvitationEntry, InvitationStatus,
    KeyDerivationBreadcrumb, KeyWithBreadcrumb, PendingContactCrypto, PendingContactCryptoKey,
    PendingContactCryptoKind, PendingContactCryptoOp, PlatformAddressBalanceEntry,
    PlatformAddressChangeSet, PlatformWalletChangeSet, PrivateContactRequestsPosition,
    ProviderKeyAccountEntry, ProviderKeyExtendedPubKey, ProviderPlatformNodePubKey,
    ReceivedContactRequestKey, SentContactRequestKey, ShieldedRecipientRaw, TokenBalanceChangeSet,
    WalletMetadataEntry, SHIELDED_RECIPIENT_SIZE,
};
pub use core_bridge::{
    spawn_wallet_event_adapter, spawn_wallet_event_adapter_with_durable_cursors, DurableCursor,
    DurableCursorState, DurableCursors, RetiredBarrier,
};
pub use dashpay_backfill::{
    persists_backfill_coverage, DashPayBackfillCoveredContact, DashPayBackfillRecord,
};
pub(crate) use flush_ledger::FlushLedger;
pub use merge::Merge;
pub use persistence_capabilities::{PersistenceCapabilities, PERSISTENCE_CAPABILITIES_VERSION};
#[cfg(feature = "shielded")]
pub use shielded_changeset::ShieldedChangeSet;
#[cfg(not(feature = "shielded"))]
pub use shielded_changeset_disabled::ShieldedChangeSet;
pub use start_state::{
    ClientStartState, ClientWalletStartState, IdentityManagerStartState, IdentityScanStateEntry,
    PlatformAddressSyncStartState,
};
#[cfg(feature = "shielded")]
pub use start_state::{ShieldedSubwalletStartState, ShieldedSyncStartState};
pub use traits::{
    persists_outbound_account_markers, ListedCoreTxid, PersistenceError, PersistenceErrorKind,
    PlatformWalletPersistence, StoreAndCommitError,
};
pub use wallet_accounting::{is_owned, wallet_accounting, wallet_direction};
