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

/// A purchase of fee shares agreeing to a price no offer could ask for: less than 1 credit a
/// share, the lowest price an offer may have, or more credits than there are.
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
    "A purchase of {} fee shares of contract {} agrees to pay {} credits: that is not between 1 credit a share and {} credits",
    shares,
    contract_id,
    total_agreed_price,
    max_total_price
)]
#[platform_serialize(unversioned)]
pub struct InvalidFeeShareAgreedPriceError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    shares: u32,
    total_agreed_price: Credits,
    max_total_price: Credits,
}

impl InvalidFeeShareAgreedPriceError {
    pub fn new(
        contract_id: Identifier,
        shares: u32,
        total_agreed_price: Credits,
        max_total_price: Credits,
    ) -> Self {
        Self {
            contract_id,
            shares,
            total_agreed_price,
            max_total_price,
        }
    }

    /// The contract whose fee shares are bought.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The shares the purchase names.
    pub fn shares(&self) -> u32 {
        self.shares
    }

    /// The credits the purchase agrees to pay for them.
    pub fn total_agreed_price(&self) -> Credits {
        self.total_agreed_price
    }

    /// The most credits a purchase may agree to: the most credits there are.
    pub fn max_total_price(&self) -> Credits {
        self.max_total_price
    }
}

impl From<InvalidFeeShareAgreedPriceError> for ConsensusError {
    fn from(err: InvalidFeeShareAgreedPriceError) -> Self {
        Self::BasicError(BasicError::InvalidFeeShareAgreedPriceError(err))
    }
}
