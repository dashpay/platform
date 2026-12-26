use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A vote about a contract comes from a masternode that is no evonode, or is banned.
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
    "Masternode {pro_tx_hash} may not vote about contracts: only an evonode that is not banned may"
)]
#[platform_serialize(unversioned)]
pub struct ContractPollVoterNotEvonodeError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    pro_tx_hash: Identifier,
}

impl ContractPollVoterNotEvonodeError {
    pub fn new(pro_tx_hash: Identifier) -> Self {
        Self { pro_tx_hash }
    }

    /// The masternode.
    pub fn pro_tx_hash(&self) -> Identifier {
        self.pro_tx_hash
    }
}

impl From<ContractPollVoterNotEvonodeError> for ConsensusError {
    fn from(err: ContractPollVoterNotEvonodeError) -> Self {
        Self::StateError(StateError::ContractPollVoterNotEvonodeError(err))
    }
}
