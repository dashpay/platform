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

/// An evonode tried to withdraw its flip of an emergency switch while the feature the switch
/// gates is paused. A flip is withdrawn only once the pause has ended.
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
#[error("A flip of emergency switch {switch} cannot be withdrawn while the feature it gates is paused, until block time {paused_until_ms} ms")]
#[platform_serialize(unversioned)]
pub struct EmergencySwitchFlipWithdrawalWhilePausedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    switch: EmergencySwitch,
    paused_until_ms: TimestampMillis,
}

impl EmergencySwitchFlipWithdrawalWhilePausedError {
    pub fn new(switch: EmergencySwitch, paused_until_ms: TimestampMillis) -> Self {
        Self {
            switch,
            paused_until_ms,
        }
    }

    /// The emergency switch.
    pub fn switch(&self) -> EmergencySwitch {
        self.switch
    }

    /// The block time the pause ends at.
    pub fn paused_until_ms(&self) -> TimestampMillis {
        self.paused_until_ms
    }
}

impl From<EmergencySwitchFlipWithdrawalWhilePausedError> for ConsensusError {
    fn from(err: EmergencySwitchFlipWithdrawalWhilePausedError) -> Self {
        Self::StateError(StateError::EmergencySwitchFlipWithdrawalWhilePausedError(
            err,
        ))
    }
}
