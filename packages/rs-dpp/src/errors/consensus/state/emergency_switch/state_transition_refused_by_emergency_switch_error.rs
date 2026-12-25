use crate::consensus::state::state_error::StateError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::prelude::TimestampMillis;
use crate::voting::emergency_switch::EmergencySwitch;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use thiserror::Error;

/// A state transition is refused because an emergency switch that gates it is paused or off
/// (protocol version 16). The refusal is not charged.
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
#[error(
    "State transition is refused by emergency switch {switch}: the feature it gates is {}",
    .paused_until_ms.map_or("off".to_string(), |paused_until_ms| format!("paused until block time {} ms", paused_until_ms))
)]
#[platform_serialize(unversioned)]
pub struct StateTransitionRefusedByEmergencySwitchError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    switch: EmergencySwitch,
    paused_until_ms: Option<TimestampMillis>,
}

impl StateTransitionRefusedByEmergencySwitchError {
    pub fn new(switch: EmergencySwitch, paused_until_ms: Option<TimestampMillis>) -> Self {
        Self {
            switch,
            paused_until_ms,
        }
    }

    /// The emergency switch.
    pub fn switch(&self) -> EmergencySwitch {
        self.switch
    }

    /// The block time the pause ends at; `None` when the feature is off.
    pub fn paused_until_ms(&self) -> Option<TimestampMillis> {
        self.paused_until_ms
    }
}

impl From<StateTransitionRefusedByEmergencySwitchError> for ConsensusError {
    fn from(err: StateTransitionRefusedByEmergencySwitchError) -> Self {
        Self::StateError(StateError::StateTransitionRefusedByEmergencySwitchError(
            err,
        ))
    }
}
