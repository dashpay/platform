use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Bytes32;
use thiserror::Error;

/// A manifest binds a module that is neither stored nor sent with it.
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
#[error("Module {} is not stored", hex::encode(module_hash.as_slice()))]
#[platform_serialize(unversioned)]
pub struct ContractModuleNotStoredError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    module_hash: Bytes32,
}

impl ContractModuleNotStoredError {
    pub fn new(module_hash: Bytes32) -> Self {
        Self { module_hash }
    }

    /// The SHA-256 of the module.
    pub fn module_hash(&self) -> Bytes32 {
        self.module_hash
    }
}

impl From<ContractModuleNotStoredError> for ConsensusError {
    fn from(err: ContractModuleNotStoredError) -> Self {
        Self::StateError(StateError::ContractModuleNotStoredError(err))
    }
}
