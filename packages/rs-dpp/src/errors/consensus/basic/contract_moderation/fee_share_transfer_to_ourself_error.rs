use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A transfer of fee shares whose recipient is the identity that signs it.
#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Eq,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[error(
    "Identity {} cannot transfer fee shares of contract {} to itself",
    identity_id,
    contract_id
)]
#[platform_serialize(unversioned)]
pub struct FeeShareTransferToOurselfError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    identity_id: Identifier,
}

impl FeeShareTransferToOurselfError {
    pub fn new(contract_id: Identifier, identity_id: Identifier) -> Self {
        Self {
            contract_id,
            identity_id,
        }
    }

    /// The contract whose fee shares the transfer names.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The identity that signed the transfer and is named as its recipient.
    pub fn identity_id(&self) -> Identifier {
        self.identity_id
    }
}

impl From<FeeShareTransferToOurselfError> for ConsensusError {
    fn from(err: FeeShareTransferToOurselfError) -> Self {
        Self::BasicError(BasicError::FeeShareTransferToOurselfError(err))
    }
}
