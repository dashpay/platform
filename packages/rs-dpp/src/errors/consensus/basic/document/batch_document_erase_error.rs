use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use bincode::{Decode, DecodeUntrusted, Encode};

use crate::errors::ProtocolError;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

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
#[error("Batch item {item_index} erases document history and must be submitted alone")]
#[platform_serialize(unversioned)]
pub struct BatchDocumentEraseError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    /// Zero-based position in the signed batch.
    item_index: u16,
}

impl BatchDocumentEraseError {
    pub fn new(item_index: u16) -> Self {
        Self { item_index }
    }

    pub fn item_index(&self) -> u16 {
        self.item_index
    }
}

impl From<BatchDocumentEraseError> for ConsensusError {
    fn from(err: BatchDocumentEraseError) -> Self {
        Self::BasicError(BasicError::BatchDocumentEraseError(err))
    }
}
