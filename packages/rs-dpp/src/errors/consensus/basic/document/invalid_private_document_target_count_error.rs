use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A `PrivateDocumentCreateFromShieldedPool` of version 1 names no target, or more targets than
/// `SystemLimits::max_private_document_targets_per_transition` (protocol version 16).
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
#[error(
    "A private document create names {target_count} targets; it must name from 1 to \
     {max_target_count}"
)]
#[platform_serialize(unversioned)]
pub struct InvalidPrivateDocumentTargetCountError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    target_count: u64,
    max_target_count: u16,
}

impl InvalidPrivateDocumentTargetCountError {
    pub fn new(target_count: u64, max_target_count: u16) -> Self {
        Self {
            target_count,
            max_target_count,
        }
    }

    pub fn target_count(&self) -> u64 {
        self.target_count
    }

    pub fn max_target_count(&self) -> u16 {
        self.max_target_count
    }
}

impl From<InvalidPrivateDocumentTargetCountError> for ConsensusError {
    fn from(err: InvalidPrivateDocumentTargetCountError) -> Self {
        Self::BasicError(BasicError::InvalidPrivateDocumentTargetCountError(err))
    }
}
