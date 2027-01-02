//! Network-facing handle — a single façade over the shared
//! `WalletManager` + the Platform SDK.

use dash_sdk::drive::config::DEFAULT_MAX_QUERY_LIMIT;

pub(crate) const DPNS_USERNAMES_PAGE_LIMIT: u32 = DEFAULT_MAX_QUERY_LIMIT as u32;

/// Pages read per identity before giving up on completeness. Paging ends as soon as a page comes
/// back short (the complete owned set); reaching this bound means the result is only a lower bound
/// and is merged, never used to drop names — see `ManagedIdentity::apply_fetched_dpns_names`.
pub(crate) const DPNS_USERNAMES_MAX_PAGES: usize = 10;

mod addable_key_types;
mod app_transition;
mod balance;
pub use addable_key_types::AddableKeyType;
pub use app_transition::{
    AppTransitionError, AppTransitionOutcome, AppTransitionReview, AppTransitionSigningKey,
    SignedAppTransition,
};
mod batch;
#[cfg(test)]
mod test_versions;
#[cfg(feature = "shielded")]
pub(crate) use batch::is_pool_deposit;
#[cfg(feature = "shielded")]
pub(crate) use batch::ConfiguredBatchStore;
pub(crate) use batch::{AttachedBatchStore, StoreBatchNonces};
pub use batch::{
    BatchSubmitOptions, InMemoryPendingBatchStore, PendingBatch, PendingBatchAttempt,
    PendingBatchRecoveryError, PendingBatchState, PendingBatchStore, ReservedNonces,
    SplitBatchRelay, WalletBatch, WalletBatchError, WalletBatchOutcome, BATCH_SIGNING_PURPOSES,
    MAX_BATCH_ATTEMPTS, MIN_BATCH_ITEMS,
};
mod contact_payment_window;
mod contract;
pub use contract::{ContractSectionChanges, DataContractUpdatePreview};
mod contract_fee_claim;
pub use contract_fee_claim::{
    contract_fee_claim_eligibility, ContractFeeClaimEligibility, ModeratorsPotTeam,
};
mod contract_save;
mod fee_shares;
pub use contract_save::{plan_contract_save, ContractSaveChange, ContractSavePlan, StoredContract};
mod contract_update_source;
mod contract_user_moderation;
pub use contract_update_source::{split_contract_update_source, ContractUpdateSource};
pub use contract_user_moderation::{
    contract_moderation_offer, ContractDocumentDeletion, ContractDocumentRestore,
    ContractModerationOffer, ContractModeratorRole, ContractUserModerationKind,
    DocumentTypeModerationOffer, IdentityModerationOffer,
};
mod decision_proposal;
mod discovery;
mod document;
mod document_erase;
pub(crate) use document_erase::DocumentEraseGate;
pub use document_erase::{
    DocumentEraseNotSubmittedReason, DocumentEraseOutcome, DocumentLifecycleObservation,
};
mod credit_spend;
#[cfg(feature = "shielded")]
pub(crate) use credit_spend::SHIELD_FROM_IDENTITY;
pub(crate) use credit_spend::{
    legacy_form, result_unless_refused, unconfirmed, CreditSpend, SentCreditSpend,
    SignedCreditSpend, SpendAnswer, WaitedResult,
};
mod dpns;
mod dpns_marketplace;
mod gated_signer;
mod identity_handle;
mod identity_nonce;
#[cfg(feature = "shielded")]
pub(crate) use identity_nonce::signed_identity_shield;
#[cfg(test)]
pub(crate) use identity_nonce::{
    signed_credit_transfer, signed_credit_transfer_to_addresses, UNADMITTED_SETTLE_TIME,
};
pub(crate) use identity_nonce::{signed_identity_nonce, signed_withdrawal};
mod identity_provisioning;
pub use identity_provisioning::{ProvisionedIdentity, ProvisionedIdentityKeys};
mod key_admission;
pub(crate) use key_admission::refuse_keys_the_network_refuses_now;
mod key_disable;
pub use key_disable::KeyDisableRefusal;
mod key_limits;
mod key_selection;
mod latest_key_expiry;
mod loading;
pub(crate) use loading::FoldStoreFailure;
mod master_key_lookup;
#[cfg(test)]
pub(crate) use master_key_lookup::test_support as master_key_lookup_test_support;
mod multiple_choice_proposal;
mod new_identity_keys;
mod proposals_contract;
#[cfg(feature = "shielded")]
pub(crate) use new_identity_keys::seed_verified_key_ids;
pub use new_identity_keys::{
    classical_new_identity_keys, key_exchange_key, key_exchange_signing_key,
    new_identity_funding_minimum, new_identity_funding_minimum_now, new_identity_keys,
    new_identity_keys_now, new_identity_takes_classical_dashpay_keys, ClassicalDashPayKeySlot,
    IdentityKeySeedResolver, KeyExchangeKeySlot, NewIdentityKey, NewIdentityKeys,
    PersistedNewIdentityKey, CLASSICAL_NEW_IDENTITY_KEY_COUNT,
};
mod register_from_addresses;
pub use register_from_addresses::IdentityFundingInputs;
pub(crate) use register_from_addresses::{
    identity_create_size_for_inputs, identity_funding_counted_archive_for_inputs,
    identity_funding_fee_for_inputs, identity_funding_fee_for_selection, stored_input_key_refusal,
    NoStoredKeyAddressSigner,
};
mod registration;
pub use crate::wallet::asset_lock::min_top_up_duffs;
pub use registration::RegisteredAtSlot;
pub(crate) use registration::{
    refuse_keys_without_a_master, FundedRegistration, RegistrationFunding,
};
mod state_transition_summary;
mod temporary_key_bounds;
mod top_up;
mod top_up_from_addresses;
pub(crate) use top_up_from_addresses::{
    bind_to_submitted_nonces, proved_identity_and_addresses, top_up_fee_for_selection,
    top_up_intent_key, top_up_size_for_inputs, ConfirmedTopUp, TopUpScope,
};
mod transfer;
mod transfer_to_addresses;
mod update;
#[cfg(test)]
pub(crate) use key_selection::tests::signature_refusal_of;
pub use key_selection::{
    check_signing_key, usable_signing_key, SigningBoundsCheck, SigningScope,
    PLATFORM_SIGNING_KEY_TYPES, WALLET_SIGNING_KEY_TYPES,
};
pub(crate) use key_selection::{
    has_group_bound_authentication_key, token_key_after_group_fallback,
    token_key_authorized_outright, token_key_bound_to_a_covering_group, token_transfer_key,
    usable_authentication_key,
};
mod withdrawal_amounts;
pub use withdrawal_amounts::IdentityWithdrawalAmounts;
mod withdrawal;
pub(crate) use withdrawal::{
    check_withdrawal_destination, select_owner_withdrawal_key, select_transfer_withdrawal_key,
};

// Asking for the pages of a private store's buckets together.
mod bucket_pages;
mod contact_claim;
// The contact code (QR) an identity shows, what a scan of one sends, and which requests came from one.
mod contact_code;
pub use contact_code::ShownContactCode;
mod contact_info;
mod contact_requests;
mod contact_shielded_address;
pub use contact_shielded_address::MissingShieldedAddress;
mod contacts;
mod dashpay_view;
mod invitation;
pub use invitation::{
    invitation_amount_check, invitation_minimum_duffs, parse_invitation_link_for_claim, Invitation,
    InvitationAmountCheck, InvitationClaimStatus, InvitationLink, MAX_INVITATION_DUFFS,
    MAX_INVITATION_TTL_SECS, MIN_INVITATION_DUFFS,
};
// Private key exchanges: found in the key exchange contract's buckets, kept, and opened in
// the signer.
mod key_exchanges;
pub use key_exchanges::{
    KeyExchangeCryptoProvider, KeyExchangeDecapsulation, KeyExchangeReadDisposition,
    KeyExchangeSent, KeyExchangeSyncReport, KeyExchangeWrappingKey,
};
// Writing one: everything up to the sealed entry, which `PlatformWallet` pays for.
mod key_exchange_send;
pub use key_exchange_send::{
    KeyExchangeSendOutcome, KeyExchangeSignature, KeyExchangeWriterCryptoProvider,
    KEY_EXCHANGE_SEND_MAX_PROOF_AGE_MS,
};
#[cfg(feature = "shielded")]
pub(crate) use key_exchange_send::{KeyExchangeToSend, KeyExchangeWriteSource};
#[cfg(feature = "shielded")]
pub(crate) use key_exchanges::KeyExchangeSource;
// The wrap of a key exchange's secret the wallet keeps.
mod key_exchange_wrap;
// DashPay's private contact requests through a key exchange, read under the kept exchanges.
mod private_contact_requests_v2;
pub use private_contact_requests_v2::PrivateContactRequestV2SyncReport;
// Writing one, under an exchange kept or together with a new one.
#[cfg(feature = "shielded")]
mod private_contact_request_v2_send;
#[cfg(feature = "shielded")]
pub(crate) use private_contact_request_v2_send::{
    KeyExchangeRequestClaim, KeyExchangeRequestVerdict, RequestAskedFor, RequestEvidence,
    RequestPlace,
};
#[cfg(feature = "shielded")]
pub use private_contact_request_v2_send::{KeyExchangeRequestIntent, KeyExchangeRequestOutcome};
#[cfg(feature = "shielded")]
pub(crate) use private_contact_requests_v2::PrivateContactRequestV2Source;
// What a send of DashPay's older request types is asked for, and what it came to.
mod contact_request_intent;
#[cfg(feature = "shielded")]
pub use contact_request_intent::AskedContactRequest;
pub use contact_request_intent::{
    AcceptedContactRequest, ContactRequestIntent, ContactRequestOutcome, ShieldedAddressChoice,
};
// Which kind of request an identity sends to a contact.
mod contact_request_route;
pub use contact_request_route::ContactRequestRoute;
// How the requests between the two stand, for the sends and for a host.
mod contact_request_standing;
pub(crate) use contact_request_standing::KeyExchangePayments;
pub use contact_request_standing::{
    LatestContactRequest, LatestContactRequests, RotationReadiness,
};
// The contact requests and contacts those make.
mod key_exchange_contacts;
mod payment_handler;
#[cfg(test)]
pub(crate) use payment_handler::run_dashpay_payment_hooks;
pub(crate) use payment_handler::DashPayPaymentHandler;
mod payments;
pub(crate) use payments::{record_incoming_dashpay_payments, sent_payment_status_for_record};
mod prepared_payment;
pub use prepared_payment::PreparedDashPayPayment;
mod sent_payment_entry;
#[cfg(feature = "shielded")]
pub(crate) use tokens::write_step::TokenPoolWrite;
pub use tokens::TokenConfigUpdateOutcome;
mod private_contact_requests;
#[cfg(feature = "shielded")]
pub(crate) use private_contact_requests::{
    restore_journaled_private_payments, JournaledPrivatePayment, SavedKeyExchangeRequest,
};
pub use private_contact_requests::{
    PaymentStarted, PrivateContactReadiness, PrivateContactSyncReport,
};
#[cfg(feature = "shielded")]
pub(crate) use private_contact_requests::{
    POST_SEND_READ_BACK_ATTEMPTS, POST_SEND_READ_BACK_RETRY_DELAY,
};
mod private_documents;
pub use private_documents::{
    OpenedPrivateDocument, PrivateDocumentCursor, PrivateDocumentDirection,
    PrivateDocumentKeyPaths, PrivateDocumentRead,
};
mod private_document_create;
pub use private_document_create::{
    private_document_create_fee, private_document_create_fee_for,
    private_document_recipient_key_choices, NewPrivateDocumentEntry, PrivateDocumentEntryCreated,
    PrivateDocumentRecipientKey, SealedPrivateDocumentEntry,
    PRIVATE_DOCUMENT_CREATE_FEE_PREVIEW_ACTIONS,
};
mod profile;
pub use profile::fetch_dashpay_profile;
mod public_keys;
pub use public_keys::{fetch_identity_public_keys, FetchedIdentityPublicKeys};
mod sdk_writer;
mod seed_binding;
mod signing_key;
pub use seed_binding::SeedBindingVerification;
pub(crate) use signing_key::credit_signing_key;

mod tokens;

pub use contact_info::ContactInfoPublishOutcome;
pub(crate) use contact_requests::drop_replaced_accounts_of_broken_channels;
#[cfg(feature = "shielded")]
pub(crate) use contact_requests::ReplyOutcome;
#[cfg(test)]
pub(crate) use contact_requests::SeedCryptoProvider;
#[cfg(feature = "shielded")]
pub(crate) use contact_requests::{adopted_public_request_evidence, SentRequestsRead};
pub use contact_requests::{
    AutoAcceptProofSource, ContactCryptoProvider, ContactInfoOpened, ContactInfoSealed,
    ContactSyncReport,
};
pub(crate) use contacts::widen_receive_window;
pub use contacts::{ExternalAccountRegistration, RegisterExternalError};
pub use dashpay_view::DashPayView;
pub use discovery::IdentityDiscoveryOptions;
pub use dpns::{ContestContender, ContestVoteState, ContestWinner};
pub use dpns_marketplace::{
    give_up_clears_main_dpns_name, DepartedDpnsName, DpnsDomainState, DpnsMarketplaceSyncSummary,
    DpnsNameGiveUpChoices, DpnsNameGiveUpMethod, DpnsNameGiveUpOutcome, DpnsNameGivenUp,
    DpnsNameHistoryEvent, DpnsNameHistoryEventKind, DpnsPriceChange, FailedDpnsDeparture,
    DOCUMENT_TRANSITION_FEE_RESERVE_CREDITS,
};
pub use identity_handle::{
    derive_connect_keypair_from_master, derive_ecdsa_identity_auth_keypair_from_master,
    derive_identity_auth_key_hash_from_master, derive_identity_auth_keypair,
    derive_identity_key_from_seed, derive_identity_key_from_seed_for_key,
    identity_auth_derivation_path_for_type, identity_key_derivation_path,
    identity_key_slot_from_derivation_path, sign_with_identity_key_at_path_from_seed, ConnectKey,
    DerivedIdentityAuthKey, DerivedIdentityKey, IdentityWallet, IDENTITY_GAP_LIMIT,
    MASTER_KEY_INDEX,
};
pub use key_limits::IdentityKeyLimitsUpdatePreview;
pub use state_transition_summary::{
    check_document_type_name, decode_state_transition, summarize_state_transition,
    BatchedTransitionSummary, BatchedTransitionTarget, DataContractSummary, StateTransitionSummary,
    StateTransitionSummaryKind,
};
pub use temporary_key_bounds::TemporaryClassicalKeyBounds;

pub(crate) fn dashpay_contract(
) -> Result<std::sync::Arc<dpp::prelude::DataContract>, crate::error::PlatformWalletError> {
    static CONTRACT: std::sync::OnceLock<std::sync::Arc<dpp::prelude::DataContract>> =
        std::sync::OnceLock::new();
    if let Some(contract) = CONTRACT.get() {
        return Ok(std::sync::Arc::clone(contract));
    }
    let contract = dpp::system_data_contracts::load_system_data_contract(
        dpp::data_contracts::SystemDataContract::Dashpay,
        dpp::version::PlatformVersion::latest(),
    )
    .map_err(|e| {
        crate::error::PlatformWalletError::InvalidIdentityData(format!(
            "Failed to load DashPay contract: {e}"
        ))
    })?;
    let arc = std::sync::Arc::new(contract);
    let _ = CONTRACT.set(std::sync::Arc::clone(&arc));
    Ok(CONTRACT.get().map(std::sync::Arc::clone).unwrap_or(arc))
}

#[cfg(test)]
mod pending_crypto_tests;
