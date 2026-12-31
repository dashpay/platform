#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use crate::voting::emergency_switch::EmergencySwitch;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// Version 0 of an emergency switch vote: the switch and whether the voter has it flipped.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(
    Debug,
    Clone,
    Copy,
    Encode,
    Decode,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PlatformSerialize,
    PartialEq,
    Eq,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[platform_serialize(unversioned)]
pub struct EmergencySwitchVoteV0 {
    /// The switch voted on.
    pub switch: EmergencySwitch,
    /// `true` flips the switch, `false` withdraws the voter's flip.
    pub flipped: bool,
}
