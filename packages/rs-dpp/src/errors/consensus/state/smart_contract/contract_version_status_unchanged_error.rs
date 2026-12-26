use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::smart_contract::version::ContractVersionStatus;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A version already has the status it is given.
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
#[error("Version {version} of contract {contract_id} is already {status}")]
#[platform_serialize(unversioned)]
pub struct ContractVersionStatusUnchangedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    version: u32,
    status: ContractVersionStatus,
}

impl ContractVersionStatusUnchangedError {
    pub fn new(contract_id: Identifier, version: u32, status: ContractVersionStatus) -> Self {
        Self {
            contract_id,
            version,
            status,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The version named.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The status given.
    pub fn status(&self) -> ContractVersionStatus {
        self.status
    }
}

impl From<ContractVersionStatusUnchangedError> for ConsensusError {
    fn from(err: ContractVersionStatusUnchangedError) -> Self {
        Self::StateError(StateError::ContractVersionStatusUnchangedError(err))
    }
}
