use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A fee share transition naming a number of shares outside what a contract can have: none, or
/// more than the most shares one contract may declare.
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
    "A fee share transition of contract {} names {} shares, which is not between 1 and {}",
    contract_id,
    shares,
    max_shares
)]
#[platform_serialize(unversioned)]
pub struct InvalidFeeShareAmountError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    shares: u32,
    max_shares: u32,
}

impl InvalidFeeShareAmountError {
    pub fn new(contract_id: Identifier, shares: u32, max_shares: u32) -> Self {
        Self {
            contract_id,
            shares,
            max_shares,
        }
    }

    /// The contract whose fee shares the transition acts on.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The number of shares the transition names.
    pub fn shares(&self) -> u32 {
        self.shares
    }

    /// The most shares one contract may declare.
    pub fn max_shares(&self) -> u32 {
        self.max_shares
    }
}

impl From<InvalidFeeShareAmountError> for ConsensusError {
    fn from(err: InvalidFeeShareAmountError) -> Self {
        Self::BasicError(BasicError::InvalidFeeShareAmountError(err))
    }
}
