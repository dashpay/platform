use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A contract is asked for something only a contract with code can do.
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
#[error("Contract {contract_id} has no code")]
#[platform_serialize(unversioned)]
pub struct ContractHasNoCodeError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
}

impl ContractHasNoCodeError {
    pub fn new(contract_id: Identifier) -> Self {
        Self { contract_id }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }
}

impl From<ContractHasNoCodeError> for ConsensusError {
    fn from(err: ContractHasNoCodeError) -> Self {
        Self::StateError(StateError::ContractHasNoCodeError(err))
    }
}
