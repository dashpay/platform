use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::smart_contract::receipt::ContractCallFailure;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A call ran and failed. It is paid for, and nothing it did is kept.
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
#[error("The call of \"{method}\" of contract {contract_id} failed: {failure}")]
#[platform_serialize(unversioned)]
pub struct ContractCallFailedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    method: String,
    failure: ContractCallFailure,
}

impl ContractCallFailedError {
    pub fn new(contract_id: Identifier, method: String, failure: ContractCallFailure) -> Self {
        Self {
            contract_id,
            method,
            failure,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The method called.
    pub fn method(&self) -> &str {
        &self.method
    }

    /// Why it failed.
    pub fn failure(&self) -> &ContractCallFailure {
        &self.failure
    }
}

impl From<ContractCallFailedError> for ConsensusError {
    fn from(err: ContractCallFailedError) -> Self {
        Self::StateError(StateError::ContractCallFailedError(err))
    }
}
