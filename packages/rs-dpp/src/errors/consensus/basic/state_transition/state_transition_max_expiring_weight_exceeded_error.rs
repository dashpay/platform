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
#[error("The documents of the state transition that expire weigh {weight} together, more than the {max_weight} that several in one state transition may weigh; send them in several")]
#[platform_serialize(unversioned)]
pub struct StateTransitionMaxExpiringWeightExceededError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    weight: u64,
    max_weight: u64,
}

impl StateTransitionMaxExpiringWeightExceededError {
    pub fn new(weight: u64, max_weight: u64) -> Self {
        Self { weight, max_weight }
    }

    pub fn weight(&self) -> u64 {
        self.weight
    }
    pub fn max_weight(&self) -> u64 {
        self.max_weight
    }
}

impl From<StateTransitionMaxExpiringWeightExceededError> for ConsensusError {
    fn from(err: StateTransitionMaxExpiringWeightExceededError) -> Self {
        Self::BasicError(BasicError::StateTransitionMaxExpiringWeightExceededError(
            err,
        ))
    }
}
