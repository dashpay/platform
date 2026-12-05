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

/// A vote on an emergency switch asks for what the evonode's flip already is: a flip of a
/// switch it has flipped, or a withdrawal of a flip it does not have.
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
#[error("Evonode {pro_tx_hash} already has emergency switch {switch} flipped: {flipped}")]
#[platform_serialize(unversioned)]
pub struct EmergencySwitchFlipUnchangedError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    pro_tx_hash: Identifier,
    switch: EmergencySwitch,
    flipped: bool,
}

impl EmergencySwitchFlipUnchangedError {
    pub fn new(pro_tx_hash: Identifier, switch: EmergencySwitch, flipped: bool) -> Self {
        Self {
            pro_tx_hash,
            switch,
            flipped,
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

    /// What the vote asked for, which the masternode's stored flip already says.
    pub fn flipped(&self) -> bool {
        self.flipped
    }
}

impl From<EmergencySwitchFlipUnchangedError> for ConsensusError {
    fn from(err: EmergencySwitchFlipUnchangedError) -> Self {
        Self::StateError(StateError::EmergencySwitchFlipUnchangedError(err))
    }
}
