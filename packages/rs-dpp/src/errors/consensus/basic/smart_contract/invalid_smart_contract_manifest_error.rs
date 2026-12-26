use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// The manifest of a deployment breaks a rule.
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
#[error("The manifest of the smart contract version is invalid: {reason}")]
#[platform_serialize(unversioned)]
pub struct InvalidSmartContractManifestError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    reason: String,
}

impl InvalidSmartContractManifestError {
    pub fn new(reason: String) -> Self {
        Self { reason }
    }

    /// The rule it breaks.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl From<InvalidSmartContractManifestError> for ConsensusError {
    fn from(err: InvalidSmartContractManifestError) -> Self {
        Self::BasicError(BasicError::InvalidSmartContractManifestError(err))
    }
}
