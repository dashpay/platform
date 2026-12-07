use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// A regular masternode voted on an emergency switch. Only evonodes flip them.
#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[error("Masternode {pro_tx_hash} is not an evonode: only evonodes vote on emergency switches")]
#[platform_serialize(unversioned)]
pub struct EmergencySwitchVoterNotEvonodeError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    pro_tx_hash: Identifier,
}

impl EmergencySwitchVoterNotEvonodeError {
    pub fn new(pro_tx_hash: Identifier) -> Self {
        Self { pro_tx_hash }
    }

    /// The pro tx hash of the masternode that voted.
    pub fn pro_tx_hash(&self) -> Identifier {
        self.pro_tx_hash
    }
}

impl From<EmergencySwitchVoterNotEvonodeError> for ConsensusError {
    fn from(err: EmergencySwitchVoterNotEvonodeError) -> Self {
        Self::StateError(StateError::EmergencySwitchVoterNotEvonodeError(err))
    }
}
