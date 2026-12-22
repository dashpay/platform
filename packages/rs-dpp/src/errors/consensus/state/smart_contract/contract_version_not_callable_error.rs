use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A version did not activate yet, or is no longer supported.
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
#[error("Version {version} of contract {contract_id} can not be called")]
#[platform_serialize(unversioned)]
pub struct ContractVersionNotCallableError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    contract_id: Identifier,
    version: u32,
}

impl ContractVersionNotCallableError {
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

    /// The version called.
    pub fn version(&self) -> u32 {
        self.version
    }
}

impl From<ContractVersionNotCallableError> for ConsensusError {
    fn from(err: ContractVersionNotCallableError) -> Self {
        Self::StateError(StateError::ContractVersionNotCallableError(err))
    }
}
