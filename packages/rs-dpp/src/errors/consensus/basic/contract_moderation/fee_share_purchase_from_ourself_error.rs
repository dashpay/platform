use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A purchase of fee shares naming its signer as the seller.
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
    "Identity {} cannot buy fee shares of contract {} from itself",
    identity_id,
    contract_id
)]
#[platform_serialize(unversioned)]
pub struct FeeSharePurchaseFromOurselfError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    identity_id: Identifier,
}

impl FeeSharePurchaseFromOurselfError {
    pub fn new(contract_id: Identifier, identity_id: Identifier) -> Self {
        Self {
            contract_id,
            identity_id,
        }
    }

    /// The contract whose fee shares the purchase names.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The identity that signed the purchase and is named as its seller.
    pub fn identity_id(&self) -> Identifier {
        self.identity_id
    }
}

impl From<FeeSharePurchaseFromOurselfError> for ConsensusError {
    fn from(err: FeeSharePurchaseFromOurselfError) -> Self {
        Self::BasicError(BasicError::FeeSharePurchaseFromOurselfError(err))
    }
}
