use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// The documents that one state transition creates ask for more draw work than a whole block may
/// (`max_random_draw_work_per_block`, protocol version 17), so no block could ever hold it. Its
/// documents fit when they are created by several state transitions.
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
    "The documents of a state transition take {work} units of work to draw their random values, \
     and those of a whole block may take no more than {max_work}"
)]
#[platform_serialize(unversioned)]
pub struct RandomDrawWorkExceededError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    work: u32,
    max_work: u32,
}

impl RandomDrawWorkExceededError {
    pub fn new(work: u32, max_work: u32) -> Self {
        Self { work, max_work }
    }

    pub fn work(&self) -> u32 {
        self.work
    }

    pub fn max_work(&self) -> u32 {
        self.max_work
    }
}

impl From<RandomDrawWorkExceededError> for ConsensusError {
    fn from(err: RandomDrawWorkExceededError) -> Self {
        Self::BasicError(BasicError::RandomDrawWorkExceededError(err))
    }
}
