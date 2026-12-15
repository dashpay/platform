//! Network-facing handle — a single façade over the shared
//! `WalletManager` + the Platform SDK.
//!
//! `IdentityWallet<B>` covers the identity lifecycle (register,
//! top-up, transfer, withdraw, update, discovery, DPNS, loading); the
//! DashPay-contract operations that live on the same identity (contact
//! requests, contacts, profile, payments, account labels) are
//! namespaced behind the zero-cost borrowing view
//! [`DashPayView`] reached via `IdentityWallet::dashpay()`.
//!
//! Historically DashPay lived on a separate owned `DashPayWallet<B>`
//! facade, but both views operated on the same underlying state (a
//! single `ManagedIdentity` carries both identity fields and DashPay
//! fields). The two facades were merged to cut handle-juggling at the
//! FFI boundary and so DashPay ops can reuse the same signer /
//! asset-lock plumbing the identity lifecycle already owns; the
//! borrowing view restores the call-site namespace without
//! reintroducing a second handle. `B` picks the transaction
//! broadcaster used by DashPay `send_payment`; it defaults to
//! `SpvBroadcaster` so most call sites don't need to name it.

use dash_sdk::drive::config::DEFAULT_MAX_QUERY_LIMIT;

/// Page size for the per-identity DPNS username query: Platform's maximum
/// query limit.
pub(crate) const DPNS_USERNAMES_PAGE_LIMIT: u32 = DEFAULT_MAX_QUERY_LIMIT as u32;

/// Pages read per identity before giving up on completeness. Paging ends as
/// soon as a page comes back short (the complete owned set); reaching this
/// bound means the result is only a lower bound and is merged, never used to
/// drop names — see `ManagedIdentity::apply_fetched_dpns_names`.
pub(crate) const DPNS_USERNAMES_MAX_PAGES: usize = 10;

// Core handle + identity-lifecycle operations.
mod balance;
mod contract;
pub use contract::{ContractSectionChanges, DataContractUpdatePreview};
mod contract_fee_claim;
pub use contract_fee_claim::{
    contract_fee_claim_eligibility, ContractFeeClaimEligibility, ModeratorsPotTeam,
};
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
mod dpns;
mod dpns_marketplace;
mod identity_handle;
mod key_admission;
pub(crate) use key_admission::refuse_keys_the_network_refuses_now;
mod key_limits;
mod key_selection;
mod loading;
mod master_key_lookup;
mod multiple_choice_proposal;
mod new_identity_keys;
#[cfg(feature = "shielded")]
pub(crate) use new_identity_keys::seed_verified_key_ids;
pub use new_identity_keys::{
    classical_new_identity_keys, key_exchange_key, key_exchange_signing_key,
    new_identity_funding_minimum, new_identity_funding_minimum_now, new_identity_keys,
    new_identity_keys_now, new_identity_takes_classical_dashpay_keys, IdentityKeySeedResolver,
    KeyExchangeKeySlot, NewIdentityKey, NewIdentityKeys, PersistedNewIdentityKey,
    CLASSICAL_NEW_IDENTITY_KEY_COUNT,
};
mod register_from_addresses;
pub use register_from_addresses::IdentityFundingInputs;
pub(crate) use register_from_addresses::{
    identity_create_size_for_inputs, identity_funding_fee_for_inputs, stored_input_key_refusal,
    NoStoredKeyAddressSigner,
};
mod registration;
mod state_transition_summary;
mod top_up;
mod top_up_from_addresses;
pub(crate) use top_up_from_addresses::{top_up_fee_for_inputs, top_up_size_for_inputs, TopUpScope};
mod transfer;
mod transfer_to_addresses;
mod update;
/// Reads a consensus signature refusal out of an SDK error, for tests outside this module.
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
mod withdrawal;
pub(crate) use withdrawal::{
    check_withdrawal_destination, select_owner_withdrawal_key, select_transfer_withdrawal_key,
};

// DashPay-contract operations, namespaced behind `IdentityWallet::dashpay()`.
mod contact_info;
mod contact_requests;
mod contact_shielded_address;
mod contacts;
mod dashpay_view;
mod invitation;
pub use invitation::{
    Invitation, InvitationClaimStatus, MAX_INVITATION_DUFFS, MAX_INVITATION_TTL_SECS,
    MIN_INVITATION_DUFFS,
};
// Private key exchanges: found in the key exchange contract's buckets, kept, and opened in
// the signer.
mod key_exchanges;
pub use key_exchanges::{
    KeyExchangeCryptoProvider, KeyExchangeDecapsulation, KeyExchangeSent, KeyExchangeSyncReport,
    KeyExchangeWrappingKey,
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
mod payment_handler;
pub(crate) use payment_handler::DashPayPaymentHandler;
// Re-exported for the payments unit tests, which drive the hooks
// directly; the handler itself calls it module-locally.
#[cfg(test)]
pub(crate) use payment_handler::run_dashpay_payment_hooks;
mod payments;
pub(crate) use payments::{record_incoming_dashpay_payments, sent_payment_status_for_record};
mod prepared_payment;
pub use prepared_payment::PreparedDashPayPayment;
pub use tokens::TokenConfigUpdateOutcome;
mod private_contact_requests;
#[cfg(feature = "shielded")]
pub(crate) use private_contact_requests::{
    restore_journaled_private_payments, JournaledPrivatePayment,
};
pub use private_contact_requests::{
    PaymentStarted, PrivateContactReadiness, PrivateContactSyncReport,
};
// Any private document type's store, read for the wallet's identities; the
// DashPay private contact request sync above scans with the same key paths.
mod private_documents;
pub use private_documents::{
    OpenedPrivateDocument, PrivateDocumentCursor, PrivateDocumentDirection,
    PrivateDocumentKeyPaths, PrivateDocumentRead,
};
// An entry of any private document type, sealed by one of the wallet's
// identities with the keys the read above recovers it with.
mod private_document_create;
pub use private_document_create::{
    private_document_create_fee, private_document_create_fee_for,
    private_document_recipient_key_choices, NewPrivateDocumentEntry, PrivateDocumentEntryCreated,
    PrivateDocumentRecipientKey, SealedPrivateDocumentEntry,
    PRIVATE_DOCUMENT_CREATE_FEE_PREVIEW_ACTIONS,
};
mod profile;
mod public_keys;
pub use public_keys::{fetch_identity_public_keys, FetchedIdentityPublicKeys};
pub(crate) mod sdk_writer;
mod seed_binding;
mod signing_key;
pub use seed_binding::SeedBindingVerification;
pub(crate) use signing_key::credit_signing_key;

// Token state-transition operations (same `IdentityWallet` impl blocks).
// Bookkeeping (watch / sync / balance) lives on
// `crate::manager::identity_sync::IdentitySyncManager`.
mod tokens;

pub use contact_info::ContactInfoPublishOutcome;
/// Seed-backed [`ContactCryptoProvider`] for tests. Lives behind the private
/// `contact_requests` module, so sibling modules reach it directly and the
/// manager's tests reach it through here.
#[cfg(test)]
pub(crate) use contact_requests::SeedCryptoProvider;
pub use contact_requests::{
    AutoAcceptProofSource, ContactCryptoProvider, ContactInfoOpened, ContactInfoSealed,
    ContactSyncReport,
};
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

/// Process-wide cached DashPay data contract.
///
/// The bundled system contract is immutable for a given platform
/// version, so one parse serves every operation — the previous
/// per-call `load_system_data_contract` re-deserialized the contract
/// on every profile / contactInfo op.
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
    // A concurrent first call may have won the race — return whichever
    // Arc actually landed in the cell.
    let _ = CONTRACT.set(std::sync::Arc::clone(&arc));
    Ok(CONTRACT.get().map(std::sync::Arc::clone).unwrap_or(arc))
}

#[cfg(test)]
mod pending_crypto_tests;
