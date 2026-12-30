//! Delta-based changesets for the platform wallet.

pub mod chain_fork_plan;
#[allow(clippy::module_inception)]
pub mod changeset;
pub mod client_start_state;
pub mod client_wallet_start_state;
pub(crate) mod commit_queue;
pub mod core_bridge;
pub mod dashpay_backfill;
pub mod identity_manager_start_state;
pub mod identity_scan_state;
pub mod incoming_credits;
pub mod key_exchange;
pub mod merge;
pub mod persistence_capabilities;
pub mod platform_address_recipients;
pub mod platform_address_sync_start_state;
#[cfg(any(feature = "bls", feature = "eddsa"))]
pub mod provider_key_account;
#[cfg(feature = "serde")]
pub mod serde_adapters;
pub mod shared_transaction;
#[cfg(feature = "shielded")]
pub mod shielded_changeset;
#[cfg(not(feature = "shielded"))]
pub mod shielded_changeset_disabled;
#[cfg(feature = "shielded")]
pub mod shielded_sync_start_state;
pub mod traits;
mod wallet_accounting;

pub use chain_fork_plan::{
    ChainForkPlan, ChainForkPlanner, ReplacedTransaction, SpenderTransaction, StoredLock,
    StoredSpender,
};
pub(crate) use changeset::account_address_pool_entries;
pub use changeset::{
    upsert_pending_contact_crypto, AccountAddressPoolEntry, AccountRegistrationEntry,
    AssetLockChangeSet, AssetLockEntry, AssetLockRecipient, ChainTruncation, ContactChangeSet,
    ContactRequestEntry, CoreChangeSet, DpnsNameSaleStatus, DpnsNameStateChangeSet,
    DpnsNameStateEntry, DpnsNameStateKey, HighestUsedIndexes, IdentityChangeSet, IdentityEntry,
    IdentityKeyDerivationIndices, IdentityKeyEntry, IdentityKeysChangeSet, InvitationChangeSet,
    InvitationEntry, InvitationStatus, KeyDerivationBreadcrumb, KeyWithBreadcrumb,
    PendingContactCrypto, PendingContactCryptoKey, PendingContactCryptoKind,
    PendingContactCryptoOp, PlatformAddressBalanceEntry, PlatformAddressChangeSet,
    PlatformWalletChangeSet, PrivateContactRequestsPosition, ProviderKeyAccountEntry,
    ProviderKeyExtendedPubKey, ProviderPlatformNodePubKey, ReceivedContactRequestKey,
    SentContactRequestKey, ShieldedRecipientRaw, TokenBalanceChangeSet, WalletMetadataEntry,
    SHIELDED_RECIPIENT_SIZE,
};
pub use client_start_state::ClientStartState;
pub use client_wallet_start_state::ClientWalletStartState;
pub(crate) use commit_queue::{CommitQueue, Settlement, WalletCommits};
pub(crate) use core_bridge::spawn_wallet_event_adapter_with_durable_cursors;
pub use core_bridge::{
    spawn_wallet_event_adapter, DurableCursor, DurableCursorState, DurableCursors, RetiredBarrier,
};
pub use dashpay_backfill::{
    persists_backfill_coverage, DashPayBackfillCoveredContact, DashPayBackfillRecord,
};
pub use identity_manager_start_state::IdentityManagerStartState;
pub use identity_scan_state::IdentityScanStateEntry;
pub use incoming_credits::{IncomingCreditChangeSet, IncomingCreditEntry, IncomingCreditGap};
pub use key_exchange::{
    ExchangeDocumentCursorEntry, KeyExchangeChangeSet, KeyExchangeChannelCounterEntry,
    KeyExchangeCursorEntry, KeyExchangeReadToEntry, KeyExchangeRecord, KeyExchangeRewrap,
    KeyExchangeTagKeyEntry, PrivateContactRequestV2Record,
};
pub use merge::Merge;
pub use persistence_capabilities::{PersistenceCapabilities, PERSISTENCE_CAPABILITIES_VERSION};
pub use platform_address_recipients::{
    PlatformAddressRecipients, PlatformAddressRecipientsDecodeError,
    PlatformAddressRecipientsEncodeError, PLATFORM_ADDRESS_RECIPIENTS_MAX_SIZE,
};
pub use platform_address_sync_start_state::PlatformAddressSyncStartState;
pub use shared_transaction::{
    shared_row_keeps_block, SharedTransaction, StoredContext, SweepWinner,
};
#[cfg(feature = "shielded")]
pub use shielded_changeset::ShieldedChangeSet;
#[cfg(not(feature = "shielded"))]
pub use shielded_changeset_disabled::ShieldedChangeSet;
#[cfg(feature = "shielded")]
pub use shielded_sync_start_state::{ShieldedSubwalletStartState, ShieldedSyncStartState};
pub use traits::{
    persists_outbound_account_markers, ListedCoreTxid, PersistenceError, PersistenceErrorKind,
    PlatformWalletPersistence,
};
pub use wallet_accounting::{
    funding_txids, history_accounting, is_owned, record_accounting, wallet_accounting,
    wallet_direction, wallet_fee, HistoryAccounting, UnaccountedHistory, WalletAccounting,
};
