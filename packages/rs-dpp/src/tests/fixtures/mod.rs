use crate::data_contract::created_data_contract::CreatedDataContract;
#[cfg(feature = "json-conversion")]
use crate::tests::json_document::written_for_protocol_version;
#[cfg(feature = "json-conversion")]
use crate::version::PlatformVersion;

pub use get_dashpay_contract_fixture::*;
pub use get_dashpay_contract_with_generalized_encryption_key_fixture::*;
pub use get_dashpay_document_fixture::*;
pub use get_data_contract::*;
#[cfg(feature = "state-transitions")]
pub use get_document_transitions_fixture::*;
pub use get_document_type_consuming_two_types_fixture::*;
pub use get_documents_fixture::*;
pub use get_dpns_data_contract::*;
pub use get_dpns_document_fixture::*;

#[cfg(feature = "state-transitions")]
pub use get_identity_update_transition_fixture::*;
#[cfg(feature = "state-transitions")]
pub use identity_create_transition_fixture::*;
#[cfg(feature = "state-transitions")]
pub use identity_credit_withdrawal_transition_fixture::*;
pub use identity_fixture::*;
#[cfg(feature = "state-transitions")]
pub use identity_topup_transition_fixture::*;
pub use instant_asset_lock_proof_fixture::*;

#[cfg(feature = "state-transitions")]
mod identity_create_transition_fixture;
mod instant_asset_lock_proof_fixture;

mod get_dashpay_document_fixture;
#[cfg(feature = "state-transitions")]
mod get_document_transitions_fixture;

pub use get_masternode_reward_shares_documents_fixture::*;
pub use get_token_conventions_fixture::*;

pub mod document_permissions;
mod get_dashpay_contract_fixture;
mod get_dashpay_contract_with_generalized_encryption_key_fixture;
mod get_data_contract;
mod get_document_type_consuming_two_types_fixture;
mod get_documents_fixture;
mod get_dpns_data_contract;
mod get_dpns_document_fixture;
mod get_dpp;
#[cfg(feature = "state-transitions")]
mod get_identity_update_transition_fixture;
mod get_masternode_reward_shares_documents_fixture;
mod get_token_conventions_fixture;
#[cfg(feature = "state-transitions")]
mod identity_credit_withdrawal_transition_fixture;
mod identity_fixture;
#[cfg(feature = "state-transitions")]
mod identity_topup_transition_fixture;

/// `created`, a fixture's contract built from schemas that say `"type": "integer"`, as every
/// protocol version below 16 reads them, as a client of `protocol_version` writes it to
/// register it: from protocol version 16 each integer property names the type it is stored
/// as ([`written_for_protocol_version`]).
#[cfg(feature = "json-conversion")]
pub(crate) fn created_for_protocol_version(
    mut created: CreatedDataContract,
    protocol_version: u32,
) -> CreatedDataContract {
    let platform_version =
        PlatformVersion::get(protocol_version).expect("expected the protocol version");
    let named = written_for_protocol_version(created.data_contract().clone(), platform_version)
        .expect("expected the fixture to name its integer types");
    *created.data_contract_mut() = named;
    created
}

/// Without the `json-conversion` feature no schema is read as a definition, and a fixture
/// is returned as it is.
#[cfg(not(feature = "json-conversion"))]
pub(crate) fn created_for_protocol_version(
    created: CreatedDataContract,
    _protocol_version: u32,
) -> CreatedDataContract {
    created
}
