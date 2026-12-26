use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A contract has no such scheduled call.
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
#[error("Contract {contract_id} has no job {job_id}")]
#[platform_serialize(unversioned)]
pub struct ContractJobNotFoundError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    job_id: Identifier,
}

impl ContractJobNotFoundError {
    pub fn new(contract_id: Identifier, job_id: Identifier) -> Self {
        Self {
            contract_id,
            job_id,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The job.
    pub fn job_id(&self) -> Identifier {
        self.job_id
    }
}

impl From<ContractJobNotFoundError> for ConsensusError {
    fn from(err: ContractJobNotFoundError) -> Self {
        Self::StateError(StateError::ContractJobNotFoundError(err))
    }
}
