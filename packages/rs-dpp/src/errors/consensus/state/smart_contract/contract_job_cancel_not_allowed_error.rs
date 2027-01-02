use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// The signer is not the one who may cancel a scheduled call.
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
#[error("Identity {identity_id} may not cancel job {job_id} of contract {contract_id}")]
#[platform_serialize(unversioned)]
pub struct ContractJobCancelNotAllowedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    job_id: Identifier,
    identity_id: Identifier,
}

impl ContractJobCancelNotAllowedError {
    pub fn new(contract_id: Identifier, job_id: Identifier, identity_id: Identifier) -> Self {
        Self {
            contract_id,
            job_id,
            identity_id,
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

    /// The signer.
    pub fn identity_id(&self) -> Identifier {
        self.identity_id
    }
}

impl From<ContractJobCancelNotAllowedError> for ConsensusError {
    fn from(err: ContractJobCancelNotAllowedError) -> Self {
        Self::StateError(StateError::ContractJobCancelNotAllowedError(err))
    }
}
