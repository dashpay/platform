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
#[error("Batch item {item_index} carries a second shielded bundle")]
#[platform_serialize(unversioned)]
pub struct MultipleBatchShieldedBundlesError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    /// Zero-based position in the signed batch.
    item_index: u16,
}

impl MultipleBatchShieldedBundlesError {
    pub fn new(item_index: u16) -> Self {
        Self { item_index }
    }

    pub fn item_index(&self) -> u16 {
        self.item_index
    }
}

impl From<MultipleBatchShieldedBundlesError> for ConsensusError {
    fn from(err: MultipleBatchShieldedBundlesError) -> Self {
        Self::BasicError(BasicError::MultipleBatchShieldedBundlesError(err))
    }
}
