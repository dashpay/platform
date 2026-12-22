use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// There is no open poll with this id.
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
#[error("There is no open contract poll {poll_id}")]
#[platform_serialize(unversioned)]
pub struct ContractPollNotFoundError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    poll_id: Identifier,
}

impl ContractPollNotFoundError {
    pub fn new(poll_id: Identifier) -> Self {
        Self { poll_id }
    }

    /// The poll.
    pub fn poll_id(&self) -> Identifier {
        self.poll_id
    }
}

impl From<ContractPollNotFoundError> for ConsensusError {
    fn from(err: ContractPollNotFoundError) -> Self {
        Self::StateError(StateError::ContractPollNotFoundError(err))
    }
}
