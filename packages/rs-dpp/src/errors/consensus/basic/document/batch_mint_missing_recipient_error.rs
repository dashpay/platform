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
#[error("Mint at batch item {item_index} must name its recipient")]
#[platform_serialize(unversioned)]
pub struct BatchMintMissingRecipientError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    /// Zero-based position in the signed batch.
    item_index: u16,
}

impl BatchMintMissingRecipientError {
    pub fn new(item_index: u16) -> Self {
        Self { item_index }
    }

    pub fn item_index(&self) -> u16 {
        self.item_index
    }
}

impl From<BatchMintMissingRecipientError> for ConsensusError {
    fn from(err: BatchMintMissingRecipientError) -> Self {
        Self::BasicError(BasicError::BatchMintMissingRecipientError(err))
    }
}
