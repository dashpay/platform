//! Platform wallet with identity management

// The crate's error enum wraps several large variants (SDK errors, DPP
// consensus errors, etc.). Shrinking it (e.g. boxing variants) would be a
// broader refactor; allow the lints for now.
#![allow(clippy::result_large_err)]
#![allow(clippy::large_enum_variant)]
// Test-code-heavy lints used intentionally across this crate's unit tests.
#![cfg_attr(test, allow(clippy::bool_assert_comparison))]
#![cfg_attr(test, allow(clippy::field_reassign_with_default))]
// Doc list formatting nits from our Markdown-style bullet lists in rustdoc.
#![allow(clippy::doc_lazy_continuation)]
#![allow(clippy::doc_overindented_list_items)]

pub mod address_paths;
pub(crate) mod broadcast_outcome;
pub mod broadcaster;
pub mod changeset;
pub mod error;
pub mod events;
pub mod manager;
pub mod masternode;
pub mod spv;
#[cfg(any(test, feature = "test-utils"))]
pub mod test_support;
mod util;
pub mod wallet;

#[cfg(feature = "spv-context")]
pub mod spv_context_provider;

pub use error::{
    handback_failure_payment_class, panicked_payment_class, PaymentDelivery, PlatformWalletError,
    ShieldedFreshSelection,
};
pub use events::{PlatformEventHandler, PlatformEventManager};
pub use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
// Surface the upstream `DerivedAddress` event payload through this
// crate so downstream FFI consumers (rs-platform-wallet-ffi) can
// project `CoreChangeSet.addresses_derived` without taking an extra
// direct dependency on `key-wallet-manager`.
pub use key_wallet_manager::DerivedAddress;
// Re-export the path-rendering helpers so FFI shims and other
// consumers can render `DerivedAddress.derivation_path` without
// reimplementing the layout rules.
pub use address_paths::{
    derivation_path_for_derived_address, derivation_path_string_for_derived_address,
};
#[cfg(feature = "spv-context")]
pub use manager::claim_spv_quorum_lease;
pub use manager::dashpay_sync::{
    DashPaySyncManager, DashPaySyncSummary, WalletDashPaySyncOutcome,
    DEFAULT_SYNC_INTERVAL_SECS as DASHPAY_SYNC_DEFAULT_INTERVAL_SECS,
};
pub use manager::identity_sync::{
    IdentitySyncManager, IdentitySyncPassSummary, IdentityTokenSyncInfo, IdentityTokenSyncOutcome,
    IdentityTokenSyncState, TokenBalanceBatchOutcome, TokenBalanceReadError,
    DEFAULT_SYNC_INTERVAL_SECS as IDENTITY_SYNC_DEFAULT_INTERVAL_SECS,
    MAX_TOKENS_PER_BALANCE_BATCH as IDENTITY_SYNC_MAX_TOKENS_PER_BATCH,
};
pub use manager::platform_address_sync::{
    PlatformAddressSyncManager, PlatformAddressSyncSummary, WalletSyncOutcome,
    DEFAULT_SYNC_INTERVAL_SECS,
};
pub use manager::PlatformWalletManager;
pub use spv::{SpvQuorumPublicKey, SpvRuntime};
pub use wallet::asset_lock::manager::AssetLockManager;
pub use wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
pub use wallet::asset_lock::{AssetLockBuiltObserver, AssetLockFunding};
pub use wallet::core::WalletBalance;
pub use wallet::core::{
    core_fee_for_size, core_fee_rate, core_transaction_builder, decode_transaction, CoreWallet,
    DecodedTransaction, DecodedTxInput, DecodedTxOutput, SignedCoreTransaction,
    ASSET_LOCK_FUNDING_SOURCES, CORE_FEE_RATE_DUFFS_PER_KB, SEND_FUNDING_SOURCES,
};
pub use wallet::signed_payment_registry::{
    RegisterWrongGeneration, ReservationToken, SignedPaymentError, SignedPaymentRegistry,
};
// DashPay types + crypto helpers re-exported through the identity
// domain (they live under `identity::types::dashpay::*` and
// `identity::crypto::*` internally).
pub use dash_sdk::platform::private_document_seal::PrivateDocumentSenderAuth;
pub use masternode::{
    aggregate_masternodes, ListMembership, MasternodeKeyRole, MasternodeRecord, MasternodeSource,
    MasternodeStatus, TrackedMasternode, TrackedMasternodeSnapshot, WalletMasternodes,
};
pub use wallet::core_address_key::{CoreAddressKeyError, CoreAddressPrivateKey};
pub use wallet::identity::network::IdentityFundingInputs;
pub use wallet::identity::network::TokenConfigUpdateOutcome;
pub use wallet::identity::network::{
    check_signing_key, contract_fee_claim_eligibility, contract_moderation_offer,
    derive_identity_auth_keypair, fetch_identity_public_keys, usable_signing_key,
    AutoAcceptProofSource, ContactCryptoProvider, ContactInfoOpened, ContactInfoPublishOutcome,
    ContactInfoSealed, ContractDocumentDeletion, ContractDocumentRestore,
    ContractFeeClaimEligibility, ContractModerationOffer, ContractModeratorRole,
    ContractUserModerationKind, DocumentTypeModerationOffer, FetchedIdentityPublicKeys,
    IdentityKeyLimitsUpdatePreview, IdentityModerationOffer, ModeratorsPotTeam,
    OpenedPrivateDocument, PaymentStarted, PreparedDashPayPayment, PrivateContactReadiness,
    PrivateContactSyncReport, PrivateDocumentCursor, PrivateDocumentDirection,
    PrivateDocumentKeyPaths, PrivateDocumentRead, SeedBindingVerification, SigningBoundsCheck,
    SigningScope, IDENTITY_GAP_LIMIT, MASTER_KEY_INDEX, PLATFORM_SIGNING_KEY_TYPES,
    WALLET_SIGNING_KEY_TYPES,
};
pub use wallet::identity::network::{
    classical_new_identity_keys, key_exchange_key, key_exchange_signing_key,
    new_identity_funding_minimum, new_identity_funding_minimum_now, new_identity_keys,
    new_identity_keys_now, new_identity_takes_classical_dashpay_keys, IdentityKeySeedResolver,
    KeyExchangeKeySlot, NewIdentityKey, NewIdentityKeys, PersistedNewIdentityKey,
    CLASSICAL_NEW_IDENTITY_KEY_COUNT,
};
pub use wallet::identity::network::{
    private_document_create_fee, private_document_create_fee_for,
    private_document_recipient_key_choices, NewPrivateDocumentEntry, PrivateDocumentEntryCreated,
    PrivateDocumentRecipientKey, SealedPrivateDocumentEntry,
    PRIVATE_DOCUMENT_CREATE_FEE_PREVIEW_ACTIONS,
};
pub use wallet::identity::network::{
    KeyExchangeCryptoProvider, KeyExchangeDecapsulation, KeyExchangeSent, KeyExchangeSyncReport,
    KeyExchangeWrappingKey,
};
pub use wallet::identity::network::{
    KeyExchangeSendOutcome, KeyExchangeSignature, KeyExchangeWriterCryptoProvider,
    KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS,
};
#[allow(deprecated)]
pub use wallet::identity::pubkey_binds_expected_key_data;
pub use wallet::identity::types::dashpay::profile::{
    is_post_quantum_platform_address, published_platform_address, valid_platform_payment_address,
    valid_transparent_payment_address, validated_shielded_address,
};
pub use wallet::identity::{
    calculate_account_reference, derive_auto_accept_private_key, derive_contact_payment_address,
    derive_contact_payment_addresses, derive_contact_xpub, normalize_persisted_profile,
    unmask_account_reference, BlockTime, ContactProfileEntry, ContactRequest, ContactXpubData,
    DashPayProfile, DashPayState, DpnsFetch, DpnsNameInfo, EstablishedContact, IdentityLocation,
    IdentityManager, IdentityStatus, KeyExchangeBook, KeyStorage, ManagedIdentity,
    PaymentAddressUpdate, PrivateContact, PrivateKeyData, ProfileUpdate, RegistrationIndex,
    StoredKeyExchange, WrappedKeyExchangeSecret, DEFAULT_CONTACT_GAP_LIMIT,
    WRAPPED_KEY_EXCHANGE_SECRET_LEN,
};
pub use wallet::masternode_vote::MasternodeVotingKey;
pub use wallet::masternode_withdrawal::{
    MasternodeWithdrawalKey, MasternodeWithdrawalKeys, MasternodeWithdrawalRequest,
};
pub use wallet::mnemonic::{
    first_receive_address_for_mnemonic, master_key_for_mnemonic, parse_mnemonic_any_language,
    seed_for_mnemonic, seed_of_wallet_for_mnemonic, wallet_id_for_mnemonic,
};
pub use wallet::outpoint_locks::registered_collaterals;
pub use wallet::platform_wallet::PlatformWalletInfo;
#[cfg(feature = "shielded")]
pub use wallet::platform_wallet::{PrivateReplyPayment, ShieldedShieldPreflight};
pub use wallet::provider_key_at_index::{ProviderDerivedKey, ProviderKeyKind};
#[cfg(feature = "shielded")]
pub use wallet::shielded::operations::shield_fee_reserve_credits;
pub use wallet::PlatformAddressTag;
pub use wallet::PlatformWallet;
pub use wallet::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhAddressEntry, P2pqkhAddressHash,
    P2pqkhAddressRecord, P2pqkhAddressSlot, P2pqkhBalance, P2pqkhSeedSigner, WithP2pqkhSigner,
    DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_GAP_LIMIT,
};

// Re-export changeset types for caller-level staging.
pub use changeset::Merge;
pub use changeset::{
    AssetLockChangeSet, AssetLockEntry, ClientStartState, ClientWalletStartState, ContactChangeSet,
    ContactRequestEntry, IdentityChangeSet, IdentityEntry, IdentityKeyEntry, IdentityKeysChangeSet,
    IdentityManagerStartState, PlatformAddressBalanceEntry, PlatformAddressChangeSet,
    PlatformAddressSyncStartState, PlatformWalletChangeSet, TokenBalanceChangeSet,
};
pub use changeset::{PersistenceCapabilities, PERSISTENCE_CAPABILITIES_VERSION};

pub use key_wallet_manager;

// Re-export the per-wallet persistence handle so callers outside
// the crate can pass it to `ManagedIdentity` mutation methods
// (`set_dashpay_profile`, `record_dashpay_payment`, `add_identity`, …).
pub use wallet::persister::WalletPersister;

pub use wallet::identity::types::dashpay::payment_address::{
    profile_payment_address_from_string, profile_payment_address_to_string,
    ProfilePaymentAddressKind, ProfilePaymentAddressSupport,
};

#[cfg(feature = "shielded")]
pub use wallet::shielded::tip_payment::{
    parse_shielded_tip_amount, ShieldedIdentityBalance, ShieldedTipAdmission, ShieldedTipRecipient,
    ShieldedTipRecipientChange, ShieldedTipReview, ShieldedTipSource,
    SHIELDED_IDENTITY_BALANCE_WAIT,
};
#[cfg(feature = "shielded")]
pub use wallet::shielded::tips::{
    is_shielded_identity_account, shielded_identity_account_index, SHIELDED_IDENTITY_ACCOUNT_BASE,
};
