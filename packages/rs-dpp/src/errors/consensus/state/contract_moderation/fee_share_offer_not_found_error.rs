use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A fee share transition naming an offer that does not exist: a purchase from an identity
/// that offers no shares of the contract, or the withdrawal of an offer the signer does not
/// have. An offer that was withdrawn or bought up is gone.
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
    "Identity {} offers no fee shares of contract {} for sale",
    seller_id,
    contract_id
)]
#[platform_serialize(unversioned)]
pub struct FeeShareOfferNotFoundError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    seller_id: Identifier,
}

impl FeeShareOfferNotFoundError {
    pub fn new(contract_id: Identifier, seller_id: Identifier) -> Self {
        Self {
            contract_id,
            seller_id,
        }
    }

    /// The contract whose fee shares the transition acts on.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The identity whose offer the transition names.
    pub fn seller_id(&self) -> Identifier {
        self.seller_id
    }
}

impl From<FeeShareOfferNotFoundError> for ConsensusError {
    fn from(err: FeeShareOfferNotFoundError) -> Self {
        Self::StateError(StateError::FeeShareOfferNotFoundError(err))
    }
}
