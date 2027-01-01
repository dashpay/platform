pub mod v0_methods;

use crate::identifier::Identifier;
use crate::prelude::IdentityNonce;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::Display;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Encode, Decode, Default, PartialEq, Display, DecodeUntrusted)]
// Stringifies a large `identity_contract_nonce` in human-readable JSON, as the token base does.
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[display(
    "Contract ID: {}, Nonce: {}",
    "data_contract_id",
    "identity_contract_nonce"
)]
pub struct ShareBaseTransitionV0 {
    /// The signer's nonce for the contract.
    #[cfg_attr(
        feature = "serde-conversion",
        serde(rename = "$identity-contract-nonce")
    )]
    pub identity_contract_nonce: IdentityNonce,
    /// The contract whose fee shares the transition acts on.
    #[cfg_attr(feature = "serde-conversion", serde(rename = "$dataContractId"))]
    pub data_contract_id: Identifier,
}
