use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A fee share transition on a contract that declares no fee shares (`config.feeShares`).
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
#[error("Contract {} declares no fee shares", contract_id)]
#[platform_serialize(unversioned)]
pub struct ContractFeeSharesNotDeclaredError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
}

impl ContractFeeSharesNotDeclaredError {
    pub fn new(contract_id: Identifier) -> Self {
        Self { contract_id }
    }

    /// The contract the transition names.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }
}

impl From<ContractFeeSharesNotDeclaredError> for ConsensusError {
    fn from(err: ContractFeeSharesNotDeclaredError) -> Self {
        Self::StateError(StateError::ContractFeeSharesNotDeclaredError(err))
    }
}
