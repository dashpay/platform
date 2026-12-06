use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::voting::emergency_switch::EmergencySwitch;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Identifier;
use thiserror::Error;

/// An evonode has changed its flip of an emergency switch as many times as it may.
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
#[error("Evonode {pro_tx_hash} has changed its flip of emergency switch {switch} {limit} times, the most allowed")]
#[platform_serialize(unversioned)]
pub struct EmergencySwitchFlipChangeLimitReachedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    pro_tx_hash: Identifier,
    switch: EmergencySwitch,
    limit: u16,
}

impl EmergencySwitchFlipChangeLimitReachedError {
    pub fn new(pro_tx_hash: Identifier, switch: EmergencySwitch, limit: u16) -> Self {
        Self {
            pro_tx_hash,
            switch,
            limit,
        }
    }

    /// The pro tx hash of the masternode that voted.
    pub fn pro_tx_hash(&self) -> Identifier {
        self.pro_tx_hash
    }

    /// The emergency switch.
    pub fn switch(&self) -> EmergencySwitch {
        self.switch
    }

    /// How many times an evonode may change its flip of one switch.
    pub fn limit(&self) -> u16 {
        self.limit
    }
}

impl From<EmergencySwitchFlipChangeLimitReachedError> for ConsensusError {
    fn from(err: EmergencySwitchFlipChangeLimitReachedError) -> Self {
        Self::StateError(StateError::EmergencySwitchFlipChangeLimitReachedError(err))
    }
}
