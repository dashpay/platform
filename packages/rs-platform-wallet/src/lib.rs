//! Platform wallet with identity management

#![allow(clippy::result_large_err)]
#![allow(clippy::large_enum_variant)]
#![cfg_attr(test, allow(clippy::bool_assert_comparison))]
#![cfg_attr(test, allow(clippy::field_reassign_with_default))]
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
pub mod outbox;
pub mod spv;
#[cfg(any(test, feature = "test-utils"))]
pub mod test_support;
mod util;
pub mod wallet;
pub mod write_evidence;

#[cfg(feature = "spv-context")]
pub mod spv_context_provider;

pub use address_paths::{
    derivation_path_for_derived_address, derivation_path_string_for_derived_address,
};
pub use dash_sdk::platform::private_document_seal::PrivateDocumentSenderAuth;
pub(crate) type WalletResult<T> = Result<T, PlatformWalletError>;

pub use manager::pending_operations::PendingOperationsManager;
pub use outbox::conformance::check_operation_row_store;
pub use outbox::row::{host_outbox_store, OperationRow, OperationRowStore, RowInsert};
pub use outbox::view::{
    FailedAttempt, PendingOperationInfo, PendingOperationKind, PendingOperationStatus,
    PendingOperationStoreStatus,
};

pub use error::{
    handback_failure_payment_class, is_platform_refusal, panicked_payment_class,
    pending_batch_recovery_failure_payment_class, proposal_confirmation_failure_payment_class,
    refused_before_submission_payment_class, signing_material_failure_payment_class,
    PaymentDelivery, PlatformWalletError, ShieldedFreshSelection, SigningMaterialFailure,
};
pub use events::{PlatformEventHandler, PlatformEventManager};
pub use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
pub use key_wallet_manager::DerivedAddress;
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
pub use masternode::{
    aggregate_masternodes, ListMembership, MasternodeKeyRole, MasternodeRecord, MasternodeSource,
    MasternodeStatus, TrackedMasternode, TrackedMasternodeSnapshot, WalletMasternodes,
};
pub use spv::{SpvQuorumPublicKey, SpvRuntime};
pub use wallet::asset_lock::manager::AssetLockManager;
pub use wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
pub use wallet::asset_lock::{
    AssetLockBuiltObserver, AssetLockFunding, AssetLockStuckReason, UnfinishedLock,
    UnfinishedLockAction, UnfinishedLocksRefresh, UNKNOWN_REGISTRATION_SLOT,
};
pub use wallet::core::WalletBalance;
pub use wallet::core::{
    core_fee_for_size, core_fee_rate, core_transaction_builder, decode_transaction, CoreWallet,
    DecodedTransaction, DecodedTxInput, DecodedTxOutput, SignedCoreTransaction,
    ASSET_LOCK_FUNDING_SOURCES, CORE_FEE_RATE_DUFFS_PER_KB, SEND_FUNDING_SOURCES,
};
pub use wallet::core_address_key::{CoreAddressKeyError, CoreAddressPrivateKey};
#[cfg(feature = "shielded")]
pub use wallet::identity::network::AskedContactRequest;
pub use wallet::identity::network::ShownContactCode;
pub use wallet::identity::network::TokenConfigUpdateOutcome;
pub use wallet::identity::network::{
    check_signing_key, contract_fee_claim_eligibility, contract_moderation_offer,
    derive_identity_auth_keypair, fetch_dashpay_profile, fetch_identity_public_keys,
    usable_signing_key, AddableKeyType, AutoAcceptProofSource, ContactCryptoProvider,
    ContactInfoOpened, ContactInfoPublishOutcome, ContactInfoSealed, ContractDocumentDeletion,
    ContractDocumentRestore, ContractFeeClaimEligibility, ContractModerationOffer,
    ContractModeratorRole, ContractUserModerationKind, DocumentTypeModerationOffer,
    FetchedIdentityPublicKeys, IdentityKeyLimitsUpdatePreview, IdentityModerationOffer,
    ModeratorsPotTeam, OpenedPrivateDocument, PaymentStarted, PreparedDashPayPayment,
    PrivateContactReadiness, PrivateContactSyncReport, PrivateDocumentCursor,
    PrivateDocumentDirection, PrivateDocumentKeyPaths, PrivateDocumentRead,
    SeedBindingVerification, SigningBoundsCheck, SigningScope, TemporaryClassicalKeyBounds,
    IDENTITY_GAP_LIMIT, MASTER_KEY_INDEX, PLATFORM_SIGNING_KEY_TYPES, WALLET_SIGNING_KEY_TYPES,
};
pub use wallet::identity::network::{
    classical_new_identity_keys, invitation_amount_check, invitation_minimum_duffs,
    key_exchange_key, key_exchange_signing_key, new_identity_funding_minimum,
    new_identity_funding_minimum_now, new_identity_keys, new_identity_keys_now,
    new_identity_takes_classical_dashpay_keys, ClassicalDashPayKeySlot, IdentityKeySeedResolver,
    InvitationAmountCheck, KeyExchangeKeySlot, NewIdentityKey, NewIdentityKeys,
    PersistedNewIdentityKey, ProvisionedIdentity, ProvisionedIdentityKeys, RegisteredAtSlot,
    CLASSICAL_NEW_IDENTITY_KEY_COUNT,
};
pub use wallet::identity::network::{
    private_document_create_fee, private_document_create_fee_for,
    private_document_recipient_key_choices, NewPrivateDocumentEntry, PrivateDocumentEntryCreated,
    PrivateDocumentRecipientKey, SealedPrivateDocumentEntry,
    PRIVATE_DOCUMENT_CREATE_FEE_PREVIEW_ACTIONS,
};
pub use wallet::identity::network::{
    AcceptedContactRequest, ContactRequestIntent, ContactRequestOutcome, ContactRequestRoute,
    MissingShieldedAddress, ShieldedAddressChoice,
};
pub use wallet::identity::network::{
    IdentityFundingInputs, IdentityWithdrawalAmounts, PendingBatchRecoveryError,
};
pub use wallet::identity::network::{
    KeyExchangeCryptoProvider, KeyExchangeDecapsulation, KeyExchangeReadDisposition,
    KeyExchangeSent, KeyExchangeSyncReport, KeyExchangeWrappingKey,
    PrivateContactRequestV2SyncReport,
};
#[cfg(feature = "shielded")]
pub use wallet::identity::network::{KeyExchangeRequestIntent, KeyExchangeRequestOutcome};
pub use wallet::identity::network::{
    KeyExchangeSendOutcome, KeyExchangeSignature, KeyExchangeWriterCryptoProvider,
    KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS,
};
pub use wallet::identity::network::{
    LatestContactRequest, LatestContactRequests, RotationReadiness,
};
#[allow(deprecated)]
pub use wallet::identity::pubkey_binds_expected_key_data;
pub use wallet::identity::types::dashpay::profile::{
    is_post_quantum_platform_address, published_platform_address, valid_platform_payment_address,
    valid_transparent_payment_address, validated_shielded_address,
};
pub use wallet::identity::{
    calculate_account_reference, contact_code_kind, contact_code_username,
    derive_auto_accept_private_key, derive_contact_payment_address,
    derive_contact_payment_addresses, derive_contact_xpub, normalize_persisted_profile,
    unmask_account_reference, BlockTime, ContactCodeKind, ContactProfileEntry, ContactRequest,
    ContactXpubData, DashPayProfile, DashPayState, DpnsFetch, DpnsNameInfo, EstablishedContact,
    IdentityLocation, IdentityManager, IdentityStatus, KeyExchangeBook, KeyStorage,
    ManagedIdentity, PaymentAddressUpdate, PrivateContact, PrivateKeyData, ProfileUpdate,
    RegistrationIndex, StoredKeyExchange, WrappedKeyExchangeSecret, DEFAULT_CONTACT_GAP_LIMIT,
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
pub use wallet::signed_payment_registry::{
    RegisterWrongGeneration, ReservationToken, SignedPaymentError, SignedPaymentRegistry,
};
pub use wallet::PlatformAddressTag;
pub use wallet::PlatformWallet;
pub use wallet::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhAddressEntry, P2pqkhAddressHash,
    P2pqkhAddressRecord, P2pqkhAddressSlot, P2pqkhBalance, P2pqkhDiscovery, P2pqkhDiscoveryEnd,
    P2pqkhDiscoveryStop, P2pqkhSeedResolver, P2pqkhSeedSigner, WithP2pqkhSigner,
    DEFAULT_P2PQKH_KEY_TYPE, P2PQKH_DISCOVERY_PASS_LIMIT, P2PQKH_GAP_LIMIT,
};
pub use write_evidence::{
    AbsentWait, StepEvidence, StepWait, WaitResult, WriteEvidence, WriteStep, Written,
};

pub use changeset::Merge;
pub use changeset::{
    AssetLockChangeSet, AssetLockEntry, ClientStartState, ClientWalletStartState, ContactChangeSet,
    ContactRequestEntry, IdentityChangeSet, IdentityEntry, IdentityKeyEntry, IdentityKeysChangeSet,
    IdentityManagerStartState, PlatformAddressBalanceEntry, PlatformAddressChangeSet,
    PlatformAddressSyncStartState, PlatformWalletChangeSet, TokenBalanceChangeSet,
};
pub use changeset::{PersistenceCapabilities, PERSISTENCE_CAPABILITIES_VERSION};

pub use key_wallet_manager;

pub use wallet::persister::WalletPersister;

pub use wallet::identity::types::dashpay::payment_address::{
    profile_payment_address_from_string, profile_payment_address_to_string,
    ProfilePaymentAddressKind, ProfilePaymentAddressSupport,
};

#[cfg(feature = "shielded")]
pub use wallet::shielded::received_payments::{
    PaidShieldedAddress, ReceivedShieldedPayment, ReceivedShieldedPayments,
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
