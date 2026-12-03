use crate::consensus::basic::BasicError;
use crate::errors::ProtocolError;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

use crate::consensus::ConsensusError;

use bincode::{Decode, DecodeUntrusted, Encode};

/// A contract whose bytes in schema form (contract format version 1) would be over
/// `max_serialized_size`, the size Drive holds every stored contract to (protocol version 16).
/// From that version a transition carries its document types as typed definitions, which encode
/// to far fewer bytes than the schemas they write back to, so a contract within the size of a
/// transition can be over this cap.
///
/// A block measures a contract update with the time fields it gives it. `check_tx` cannot know
/// them, nor the creation fields the stored contract holds, so it measures an update with all
/// six at their widest encodings, as it does for `DataContractCompiledMaxSizeExceededError`:
/// within a few dozen bytes of the cap, `check_tx` can refuse an update with this error that a
/// block would store.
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
    "Data contract takes {serialized_size} bytes in schema form, over the maximum of {max_serialized_size} bytes a contract may take"
)]
#[platform_serialize(unversioned)]
pub struct DataContractMaxSerializedSizeExceededError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    serialized_size: u64,
    max_serialized_size: u32,
}

impl DataContractMaxSerializedSizeExceededError {
    pub fn new(serialized_size: u64, max_serialized_size: u32) -> Self {
        Self {
            serialized_size,
            max_serialized_size,
        }
    }

    /// The bytes the contract takes in schema form.
    pub fn serialized_size(&self) -> u64 {
        self.serialized_size
    }

    /// The most bytes a contract may take in schema form.
    pub fn max_serialized_size(&self) -> u32 {
        self.max_serialized_size
    }
}

impl From<DataContractMaxSerializedSizeExceededError> for ConsensusError {
    fn from(err: DataContractMaxSerializedSizeExceededError) -> Self {
        Self::BasicError(BasicError::DataContractMaxSerializedSizeExceededError(err))
    }
}
