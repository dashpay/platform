use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::fee::Credits;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A purchase of fee shares agreeing to less than the shares cost at the seller's price. The
/// seller may have raised the price after the purchase was signed.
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
    "The purchase of fee shares of contract {} from identity {} agrees to pay {} credits and the shares cost {} at the seller's price",
    contract_id,
    seller_id,
    total_agreed_price,
    required_price
)]
#[platform_serialize(unversioned)]
pub struct FeeSharePurchasePriceTooLowError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    seller_id: Identifier,
    total_agreed_price: Credits,
    required_price: Credits,
}

impl FeeSharePurchasePriceTooLowError {
    pub fn new(
        contract_id: Identifier,
        seller_id: Identifier,
        total_agreed_price: Credits,
        required_price: Credits,
    ) -> Self {
        Self {
            contract_id,
            seller_id,
            total_agreed_price,
            required_price,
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

    /// The credits the purchase agrees to pay.
    pub fn total_agreed_price(&self) -> Credits {
        self.total_agreed_price
    }

    /// What the shares cost at the seller's price.
    pub fn required_price(&self) -> Credits {
        self.required_price
    }
}

impl From<FeeSharePurchasePriceTooLowError> for ConsensusError {
    fn from(err: FeeSharePurchasePriceTooLowError) -> Self {
        Self::StateError(StateError::FeeSharePurchasePriceTooLowError(err))
    }
}
