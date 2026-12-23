use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::voting::emergency_switch::EmergencySwitch;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A vote names an emergency switch that does not exist at the current protocol version.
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
#[error("Emergency switch {switch} does not exist at the current protocol version")]
#[platform_serialize(unversioned)]
pub struct EmergencySwitchDoesNotExistError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    switch: EmergencySwitch,
}

impl EmergencySwitchDoesNotExistError {
    pub fn new(switch: EmergencySwitch) -> Self {
        Self { switch }
    }

    /// The emergency switch.
    pub fn switch(&self) -> EmergencySwitch {
        self.switch
    }
}

impl From<EmergencySwitchDoesNotExistError> for ConsensusError {
    fn from(err: EmergencySwitchDoesNotExistError) -> Self {
        Self::StateError(StateError::EmergencySwitchDoesNotExistError(err))
    }
}
