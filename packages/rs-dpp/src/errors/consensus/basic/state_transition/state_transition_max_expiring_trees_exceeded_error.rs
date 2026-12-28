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
#[error("State transition may create {trees} trees or more in time ranges that expire, and it may create no more than {max_trees}")]
#[platform_serialize(unversioned)]
pub struct StateTransitionMaxExpiringTreesExceededError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    trees: u64,
    max_trees: u64,
}

impl StateTransitionMaxExpiringTreesExceededError {
    pub fn new(trees: u64, max_trees: u64) -> Self {
        Self { trees, max_trees }
    }

    pub fn trees(&self) -> u64 {
        self.trees
    }
    pub fn max_trees(&self) -> u64 {
        self.max_trees
    }
}

impl From<StateTransitionMaxExpiringTreesExceededError> for ConsensusError {
    fn from(err: StateTransitionMaxExpiringTreesExceededError) -> Self {
        Self::BasicError(BasicError::StateTransitionMaxExpiringTreesExceededError(
            err,
        ))
    }
}
