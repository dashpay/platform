use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::document_type::definition::v0::reference::Reference;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonSafeFields;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use serde::{Deserialize, Serialize};

/// A role of format 0: its declaration as its author writes it, in the typed definition's
/// reference grammar ([`Reference`]), a leaf naming the document it finds or an `anyOf` or
/// `allOf` of leaves. Its JSON and platform value forms are the declaration, to which
/// [`super::ContractRole`] adds its `$formatVersion`; its bytes are the grammar's typed encoding.
/// Reading one checks the grammar's shape alone: registration compiles it
/// ([`compile_role`](crate::data_contract::document_type::class_methods::compile_role)).
///
/// Two roles are equal when they declare the same keywords with the same values in the same
/// order, as two definitions are: a contract update freezes a role as written.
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
    DecodeUntrusted,
)]
#[serde(transparent)]
#[platform_serialize(unversioned)]
pub struct ContractRoleV0 {
    /// The role as its author declares it.
    pub declaration: Reference,
}

// The grammar derives `PartialEq` alone, because a whole number written as a float holds an
// `f64`. That float compares by its bits, so equality is reflexive and the relation an
// equivalence, which is what `Eq` asks.
impl Eq for ContractRoleV0 {}

impl ContractRoleV0Getters for ContractRoleV0 {
    fn declaration(&self) -> &Reference {
        &self.declaration
    }
}

// Its JSON is the role's declaration, as the contract writes it: identifiers in base58, the
// integers of its `where` literals as written.
#[cfg(feature = "json-conversion")]
impl JsonSafeFields for ContractRoleV0 {}
