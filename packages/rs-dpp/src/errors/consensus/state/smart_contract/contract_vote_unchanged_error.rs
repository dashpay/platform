use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A vote about a contract says what the voter already said.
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
#[error("Evonode {pro_tx_hash} already voted this way in contract poll {poll_id}")]
#[platform_serialize(unversioned)]
pub struct ContractVoteUnchangedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    poll_id: Identifier,
    pro_tx_hash: Identifier,
}

impl ContractVoteUnchangedError {
    pub fn new(poll_id: Identifier, pro_tx_hash: Identifier) -> Self {
        Self {
            poll_id,
            pro_tx_hash,
        }
    }

    /// The poll.
    pub fn poll_id(&self) -> Identifier {
        self.poll_id
    }

    /// The voter.
    pub fn pro_tx_hash(&self) -> Identifier {
        self.pro_tx_hash
    }
}

impl From<ContractVoteUnchangedError> for ConsensusError {
    fn from(err: ContractVoteUnchangedError) -> Self {
        Self::StateError(StateError::ContractVoteUnchangedError(err))
    }
}
