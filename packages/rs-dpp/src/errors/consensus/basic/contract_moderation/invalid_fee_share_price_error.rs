use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::fee::Credits;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// An offer of fee shares for sale at a price no offer may have: no credits at all, or so many
/// that the whole offer would cost more credits than there are.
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
    "An offer of {} fee shares of contract {} at {} credits each is refused: a share costs at least 1 credit and the whole offer at most {} credits",
    shares,
    contract_id,
    price_per_share,
    max_total_price
)]
#[platform_serialize(unversioned)]
pub struct InvalidFeeSharePriceError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    shares: u32,
    price_per_share: Credits,
    max_total_price: Credits,
}

impl InvalidFeeSharePriceError {
    pub fn new(
        contract_id: Identifier,
        shares: u32,
        price_per_share: Credits,
        max_total_price: Credits,
    ) -> Self {
        Self {
            contract_id,
            shares,
            price_per_share,
            max_total_price,
        }
    }

    /// The contract whose fee shares are offered.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The shares offered.
    pub fn shares(&self) -> u32 {
        self.shares
    }

    /// The price of one share the offer names.
    pub fn price_per_share(&self) -> Credits {
        self.price_per_share
    }

    /// The most credits a whole offer may cost: the most credits there are.
    pub fn max_total_price(&self) -> Credits {
        self.max_total_price
    }
}

impl From<InvalidFeeSharePriceError> for ConsensusError {
    fn from(err: InvalidFeeSharePriceError) -> Self {
        Self::BasicError(BasicError::InvalidFeeSharePriceError(err))
    }
}
