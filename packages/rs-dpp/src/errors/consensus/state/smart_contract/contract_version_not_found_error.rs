use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A contract has no such version.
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
#[error("Contract {contract_id} has no version {version}")]
#[platform_serialize(unversioned)]
pub struct ContractVersionNotFoundError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    version: u32,
}

impl ContractVersionNotFoundError {
    pub fn new(contract_id: Identifier, version: u32) -> Self {
        Self {
            contract_id,
            version,
        }
    }

    /// The contract.
    pub fn contract_id(&self) -> Identifier {
        self.contract_id
    }

    /// The version asked for.
    pub fn version(&self) -> u32 {
        self.version
    }
}

impl From<ContractVersionNotFoundError> for ConsensusError {
    fn from(err: ContractVersionNotFoundError) -> Self {
        Self::StateError(StateError::ContractVersionNotFoundError(err))
    }
}
