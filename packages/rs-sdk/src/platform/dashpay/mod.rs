//! DashPay contact request and invitation helpers
//!
//! This module provides helper functions for creating and sending DashPay contact requests
//! according to DIP-15 specification, for creating, updating and fetching DashPay profiles,
//! the DashPay invitation link codec and claim, the derivation paths behind contact codes, private
//! contact requests (protocol version 15),
//! and private contact requests through a key exchange (protocol version 16).

#[cfg(feature = "core_key_wallet")]
mod contact_code_path;
mod contact_request;
mod contact_request_queries;
mod invitation;
mod private_contact_request;
mod private_contact_request_v2;
mod profile;

#[cfg(feature = "core_key_wallet")]
pub use contact_code_path::{
    contact_code_key_path, is_contact_code_key_path, is_older_contact_code_path,
    older_contact_code_path,
};
pub use contact_request::{
    dashpay_contact_requests_carry_shielded_address,
    recipient_key_purpose_is_acceptable_on_receive, recipient_key_purpose_is_valid,
    sender_key_purpose_is_acceptable_on_receive, ContactRequestInput, ContactRequestResult,
    EcdhProvider, PreparedContactRequest, RecipientIdentity, SendContactRequestInput,
    SendContactRequestResult, SignedContactRequest,
};
pub use contact_request_queries::{ContactRequestDocuments, ResumableContactRequests};
pub use invitation::{
    encode_invitation_uri, parse_invitation_uri, voucher_credit_output, voucher_output_index,
    wif_network_matches, AdoptedInvitationClaim, InvitationClaimStatus, InvitationClaimed,
    InvitationError, InviterInfo, ParsedInvitation, PreparedInvitationClaim, MAX_INVITATION_DUFFS,
    MAX_INVITATION_TTL_SECS, MIN_INVITATION_DUFFS,
};
pub use private_contact_request::{
    contact_request_key_bounds_are_valid, private_contact_request_identities,
    private_contact_request_outgoing_viewing_key, private_contact_request_signature,
    private_contact_request_signing_data, private_contact_request_signing_keys,
    private_contact_request_signing_security_levels, private_contact_requests_from_scan,
    seal_private_contact_request, PrivateContactRequest, PrivateContactRequestRejection,
    PrivateContactRequestScan, PrivateContactRequestSender, ProvedIdentity,
    ReceivedPrivateContactRequest, RejectedPrivateContactRequest, SentPrivateContactRequest,
    PRIVATE_CONTACT_REQUEST_ACCOUNT_LABEL_MAX_BYTES,
    PRIVATE_CONTACT_REQUEST_AUTO_ACCEPT_PROOF_MAX_LEN,
    PRIVATE_CONTACT_REQUEST_AUTO_ACCEPT_PROOF_MIN_LEN, PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
    PRIVATE_CONTACT_REQUEST_SHIELDED_ADDRESS_LEN, PRIVATE_CONTACT_REQUEST_SIGNING_KEY_TYPES,
};
pub use private_contact_request_v2::{
    add_private_contact_request_v2_channels, private_contact_request_v2_bucket,
    private_contact_request_v2_buckets_to_read, private_contact_request_v2_reader,
    private_contact_request_v2_root_to_pay, seal_private_contact_request_v2, AddressRoot,
    AddressRootNotPayable, PrivateContactRequestV2, PrivateContactRequestV2Channels,
    PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS, PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN,
    PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME, ROOT_OUTPUTS_ARE_ACTIVE,
};
pub use profile::{PaymentAddressUpdate, ProfileFields};

use crate::{Error, Sdk};
use dpp::prelude::Identifier;
use std::sync::Arc;

impl Sdk {
    /// Helper method to get the DashPay contract ID
    fn get_dashpay_contract_id(&self) -> Result<Identifier, Error> {
        // Get DashPay contract ID from system contract if available
        #[cfg(feature = "dashpay-contract")]
        let dashpay_contract_id = {
            use dpp::system_data_contracts::SystemDataContract;
            SystemDataContract::Dashpay.id()
        };

        #[cfg(not(feature = "dashpay-contract"))]
        let dashpay_contract_id = {
            // The deployed DashPay v1 contract id. This fallback
            // previously held the DPNS id — a latent foot-gun for
            // builds without the `dashpay-contract` feature.
            const DASHPAY_CONTRACT_ID: &str = "Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7";
            Identifier::from_string(
                DASHPAY_CONTRACT_ID,
                dpp::platform_value::string_encoding::Encoding::Base58,
            )
            .map_err(|e| Error::Generic(format!("Invalid DashPay contract ID: {}", e)))?
        };

        Ok(dashpay_contract_id)
    }

    /// Helper method to fetch the DashPay contract, checking context provider first
    async fn fetch_dashpay_contract(&self) -> Result<Arc<dpp::data_contract::DataContract>, Error> {
        let dashpay_contract_id = self.get_dashpay_contract_id()?;
        self.fetch_system_data_contract(dashpay_contract_id)
            .await?
            .ok_or_else(|| Error::Generic("DashPay contract not found".to_string()))
    }
}
