use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Bytes32;
use thiserror::Error;

/// A WebAssembly module breaks a rule every module goes by.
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
#[error("Smart contract module {} is invalid: {reason}", hex::encode(module_hash.as_slice()))]
#[platform_serialize(unversioned)]
pub struct InvalidSmartContractModuleError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    module_hash: Bytes32,
    reason: String,
}

impl InvalidSmartContractModuleError {
    pub fn new(module_hash: Bytes32, reason: String) -> Self {
        Self {
            module_hash,
            reason,
        }
    }

    /// The SHA-256 of the module.
    pub fn module_hash(&self) -> Bytes32 {
        self.module_hash
    }

    /// The rule it breaks.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl From<InvalidSmartContractModuleError> for ConsensusError {
    fn from(err: InvalidSmartContractModuleError) -> Self {
        Self::BasicError(BasicError::InvalidSmartContractModuleError(err))
    }
}
