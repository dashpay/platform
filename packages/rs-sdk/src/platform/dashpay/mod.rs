//! DashPay contact request and invitation helpers
//!
//! This module provides helper functions for creating and sending DashPay contact requests
//! according to DIP-15 specification, for creating, updating and fetching DashPay profiles,
//! the DashPay invitation link codec and claim, and private contact requests (protocol
//! version 15).

mod contact_request;
mod contact_request_queries;
mod contact_request_v2;
mod invitation;
mod private_contact_request;
mod profile;

pub use contact_request::{
    check_auto_accept_proof, dashpay_contact_requests_carry_shielded_address,
    recipient_key_purpose_is_acceptable_on_receive, recipient_key_purpose_is_valid,
    sender_key_purpose_is_acceptable_on_receive, ContactRequestInput, ContactRequestResult,
    EcdhProvider, KeyExchangeProvider, NoEcdhPrivateKey, NoEcdhSharedSecret,
    PreparedContactRequest, RecipientIdentity, SendContactRequestInput, SendContactRequestResult,
    SignedContactRequest,
};
pub(crate) use contact_request_queries::DashpayContactRequestV2Absence;
pub use contact_request_queries::{
    ContactRequestDocuments, ResumableContactRequests, DASHPAY_CONTACT_REQUEST_V2_ABSENCE_TTL,
};
pub use contact_request_v2::{
    contact_request_key_exchange_id, contact_request_v2_key, contact_request_v2_key_of,
    dashpay_contact_requests_name_a_key_exchange, ContactRequestKeyExchangeError,
    ContactRequestKind, CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
};
pub use invitation::{
    encode_invitation_uri, parse_invitation_uri, voucher_credit_output, voucher_output_index,
    wif_network_matches, InvitationClaimStatus, InvitationError, InviterInfo, ParsedInvitation,
    MAX_INVITATION_DUFFS, MAX_INVITATION_TTL_SECS, MIN_INVITATION_DUFFS,
};
pub use private_contact_request::{
    private_contact_request_identities, private_contact_request_outgoing_viewing_key,
    private_contact_request_signature, private_contact_request_signing_data,
    private_contact_request_signing_keys, private_contact_request_signing_security_levels,
    private_contact_requests_from_scan, seal_private_contact_request, PrivateContactRequest,
    PrivateContactRequestRejection, PrivateContactRequestScan, PrivateContactRequestSender,
    ProvedIdentity, ReceivedPrivateContactRequest, RejectedPrivateContactRequest,
    SentPrivateContactRequest, PRIVATE_CONTACT_REQUEST_ACCOUNT_LABEL_MAX_BYTES,
    PRIVATE_CONTACT_REQUEST_AUTO_ACCEPT_PROOF_MAX_LEN,
    PRIVATE_CONTACT_REQUEST_AUTO_ACCEPT_PROOF_MIN_LEN, PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
    PRIVATE_CONTACT_REQUEST_SHIELDED_ADDRESS_LEN, PRIVATE_CONTACT_REQUEST_SIGNING_KEY_TYPES,
};
pub use profile::{PaymentAddressUpdate, ProfileFields};

use crate::{Error, Sdk};
use dpp::prelude::Identifier;
use std::sync::Arc;

/// The id of the DashPay contract.
pub(crate) fn dashpay_contract_id() -> Identifier {
    // The system contract's id where dpp has the contract, and the same id otherwise: the
    // deployed DashPay contract, `Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7`.
    #[cfg(feature = "dashpay-contract")]
    {
        dpp::system_data_contracts::SystemDataContract::Dashpay.id()
    }
    #[cfg(not(feature = "dashpay-contract"))]
    {
        Identifier::new([
            162, 161, 180, 172, 111, 239, 34, 234, 42, 26, 104, 232, 18, 54, 68, 179, 87, 135, 95,
            107, 65, 44, 24, 16, 146, 129, 193, 70, 231, 178, 113, 188,
        ])
    }
}

impl Sdk {
    /// Helper method to get the DashPay contract ID
    fn get_dashpay_contract_id(&self) -> Result<Identifier, Error> {
        Ok(dashpay_contract_id())
    }

    /// Helper method to fetch the DashPay contract, checking context provider first
    async fn fetch_dashpay_contract(&self) -> Result<Arc<dpp::data_contract::DataContract>, Error> {
        let dashpay_contract_id = self.get_dashpay_contract_id()?;
        self.fetch_system_data_contract(dashpay_contract_id)
            .await?
            .ok_or_else(|| Error::Generic("DashPay contract not found".to_string()))
    }
}
