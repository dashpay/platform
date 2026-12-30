use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A purchase of more fee shares than the seller offers.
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
    "Identity {} offers {} fee shares of contract {} for sale and the purchase asks for {}",
    seller_id,
    offered,
    contract_id,
    required
)]
#[platform_serialize(unversioned)]
pub struct FeeShareOfferInsufficientError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    seller_id: Identifier,
    offered: u32,
    required: u32,
}

impl FeeShareOfferInsufficientError {
    pub fn new(
        contract_id: Identifier,
        seller_id: Identifier,
        offered: u32,
        required: u32,
    ) -> Self {
        Self {
            contract_id,
            seller_id,
            offered,
            required,
        }
    }

    /// The contract whose fee shares the purchase names.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The identity whose offer the purchase names.
    pub fn seller_id(&self) -> Identifier {
        self.seller_id
    }

    /// The shares the seller offers.
    pub fn offered(&self) -> u32 {
        self.offered
    }

    /// The shares the purchase asks for.
    pub fn required(&self) -> u32 {
        self.required
    }
}

impl From<FeeShareOfferInsufficientError> for ConsensusError {
    fn from(err: FeeShareOfferInsufficientError) -> Self {
        Self::StateError(StateError::FeeShareOfferInsufficientError(err))
    }
}
