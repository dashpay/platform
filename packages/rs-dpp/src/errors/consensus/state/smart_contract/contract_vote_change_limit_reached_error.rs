use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// An evonode changed its vote in one poll as often as it may.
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
#[error("Evonode {pro_tx_hash} may vote only {limit} times in contract poll {poll_id}")]
#[platform_serialize(unversioned)]
pub struct ContractVoteChangeLimitReachedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    poll_id: Identifier,
    pro_tx_hash: Identifier,
    limit: u16,
}

impl ContractVoteChangeLimitReachedError {
    pub fn new(poll_id: Identifier, pro_tx_hash: Identifier, limit: u16) -> Self {
        Self {
            poll_id,
            pro_tx_hash,
            limit,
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

    /// How often it may.
    pub fn limit(&self) -> u16 {
        self.limit
    }
}

impl From<ContractVoteChangeLimitReachedError> for ConsensusError {
    fn from(err: ContractVoteChangeLimitReachedError) -> Self {
        Self::StateError(StateError::ContractVoteChangeLimitReachedError(err))
    }
}
