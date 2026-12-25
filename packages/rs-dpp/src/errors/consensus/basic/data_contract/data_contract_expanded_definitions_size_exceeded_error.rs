use crate::consensus::basic::BasicError;
use crate::errors::ProtocolError;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

use crate::consensus::ConsensusError;

use bincode::{Decode, DecodeUntrusted, Encode};

/// A contract whose document types' typed definitions, with every `$ref` to one of the
/// contract's definitions counted at the size that definition expands to, take more than
/// `max_expanded_definitions_size` bytes (protocol version 16). A definition shared through
/// `$defs` is written once and built into every document type that refers to it, so a
/// contract within `max_serialized_size` can be built into far more than it takes: this holds
/// that before anything is built.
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
    "Data contract document types expand to {expanded_size} bytes with their references to its definitions written out, over the maximum of {max_expanded_size} bytes"
)]
#[platform_serialize(unversioned)]
pub struct DataContractExpandedDefinitionsSizeExceededError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    expanded_size: u64,
    max_expanded_size: u32,
}

impl DataContractExpandedDefinitionsSizeExceededError {
    pub fn new(expanded_size: u64, max_expanded_size: u32) -> Self {
        Self {
            expanded_size,
            max_expanded_size,
        }
    }

    /// The bytes the contract's document types expand to.
    pub fn expanded_size(&self) -> u64 {
        self.expanded_size
    }

    /// The most bytes a contract's document types may expand to.
    pub fn max_expanded_size(&self) -> u32 {
        self.max_expanded_size
    }
}

impl From<DataContractExpandedDefinitionsSizeExceededError> for ConsensusError {
    fn from(err: DataContractExpandedDefinitionsSizeExceededError) -> Self {
        Self::BasicError(BasicError::DataContractExpandedDefinitionsSizeExceededError(err))
    }
}
