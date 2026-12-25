use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// Two targets of a `PrivateDocumentCreateFromShieldedPool` of version 1 name the same store:
/// the same contract, private document type and bucket (protocol version 16). A store takes
/// its entries from one target, in one order.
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
    "Target {target_index} of a private document create names the same contract, type and \
     bucket as target {first_index}; every target of a transition must name another store"
)]
#[platform_serialize(unversioned)]
pub struct DuplicatePrivateDocumentTargetError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    first_index: u16,
    target_index: u16,
}

impl DuplicatePrivateDocumentTargetError {
    pub fn new(first_index: u16, target_index: u16) -> Self {
        Self {
            first_index,
            target_index,
        }
    }

    pub fn first_index(&self) -> u16 {
        self.first_index
    }

    pub fn target_index(&self) -> u16 {
        self.target_index
    }
}

impl From<DuplicatePrivateDocumentTargetError> for ConsensusError {
    fn from(err: DuplicatePrivateDocumentTargetError) -> Self {
        Self::BasicError(BasicError::DuplicatePrivateDocumentTargetError(err))
    }
}
