use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::voting::emergency_switch::EmergencySwitch;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A vote names an emergency switch whose feature is already off. Off is latched: no vote
/// changes it, and only a later protocol version turns the feature back on.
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
#[error("Emergency switch {switch} has already turned its feature off; no vote changes it")]
#[platform_serialize(unversioned)]
pub struct EmergencySwitchAlreadyOffError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    switch: EmergencySwitch,
}

impl EmergencySwitchAlreadyOffError {
    pub fn new(switch: EmergencySwitch) -> Self {
        Self { switch }
    }

    /// The emergency switch.
    pub fn switch(&self) -> EmergencySwitch {
        self.switch
    }
}

impl From<EmergencySwitchAlreadyOffError> for ConsensusError {
    fn from(err: EmergencySwitchAlreadyOffError) -> Self {
        Self::StateError(StateError::EmergencySwitchAlreadyOffError(err))
    }
}
