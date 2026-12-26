use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A smart contract transition asks for something no contract could do.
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
#[error("Smart contract action {action} is invalid: {reason}")]
#[platform_serialize(unversioned)]
pub struct InvalidSmartContractTransitionError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    action: String,
    reason: String,
}

impl InvalidSmartContractTransitionError {
    pub fn new(action: String, reason: String) -> Self {
        Self { action, reason }
    }

    /// The action.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// What is wrong with it.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl From<InvalidSmartContractTransitionError> for ConsensusError {
    fn from(err: InvalidSmartContractTransitionError) -> Self {
        Self::BasicError(BasicError::InvalidSmartContractTransitionError(err))
    }
}
