use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// An amount of a contract's fee shares accounting does not fit in 64 bits: the credits one
/// share has earned, what an identity's holding is owed, or what the shareholders were paid
/// out once this payout is added. Every such amount is computed in 128 bits and refused here
/// when it does not fit, so that it is never an internal error.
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
    "An amount of the fee shares of contract {} does not fit in 64 bits for the holding of \
     identity {}",
    contract_id,
    identity_id
)]
#[platform_serialize(unversioned)]
pub struct ContractFeeSharesAmountOverflowError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    identity_id: Identifier,
}

impl ContractFeeSharesAmountOverflowError {
    pub fn new(contract_id: Identifier, identity_id: Identifier) -> Self {
        Self {
            contract_id,
            identity_id,
        }
    }

    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    pub fn identity_id(&self) -> Identifier {
        self.identity_id
    }
}

impl From<ContractFeeSharesAmountOverflowError> for ConsensusError {
    fn from(err: ContractFeeSharesAmountOverflowError) -> Self {
        Self::StateError(StateError::ContractFeeSharesAmountOverflowError(err))
    }
}
