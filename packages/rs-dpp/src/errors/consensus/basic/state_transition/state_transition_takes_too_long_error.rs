use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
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
#[error("State transition may take {cost_us} microseconds or more to run, and it may take no more than {longest_us} as it is paid for")]
#[platform_serialize(unversioned)]
pub struct StateTransitionTakesTooLongError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    cost_us: u64,
    longest_us: u64,
}

impl StateTransitionTakesTooLongError {
    pub fn new(cost_us: u64, longest_us: u64) -> Self {
        Self {
            cost_us,
            longest_us,
        }
    }

    pub fn cost_us(&self) -> u64 {
        self.cost_us
    }
    pub fn longest_us(&self) -> u64 {
        self.longest_us
    }
}

impl From<StateTransitionTakesTooLongError> for ConsensusError {
    fn from(err: StateTransitionTakesTooLongError) -> Self {
        Self::BasicError(BasicError::StateTransitionTakesTooLongError(err))
    }
}
