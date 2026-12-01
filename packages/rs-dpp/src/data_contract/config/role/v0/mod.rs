use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::document_type::permissions::RoleTarget;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonSafeFields;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use serde::{Deserialize, Serialize};

/// A role of format 0: what its leaves find, and how. Its JSON and platform value forms are the
/// role's declaration ([`RoleTarget`]'s serde), to which [`super::ContractRole`] adds its
/// `$formatVersion`.
#[derive(
    Serialize,
    Deserialize,
    Decode,
    Encode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    Debug,
    Clone,
    PartialEq,
    Eq,
    DecodeUntrusted,
)]
#[serde(transparent)]
#[platform_serialize(unversioned)]
pub struct ContractRoleV0 {
    /// The role as the role grammar reads its declaration.
    pub target: RoleTarget,
}

impl ContractRoleV0Getters for ContractRoleV0 {
    fn target(&self) -> &RoleTarget {
        &self.target
    }
}

// Its JSON is the role's declaration, as the contract writes it: identifiers in base58, the
// integers of its `where` literals as written.
#[cfg(feature = "json-conversion")]
impl JsonSafeFields for ContractRoleV0 {}
