pub mod v0;

#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::voting::emergency_switch::flip::v0::EmergencySwitchFlipV0;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// What Drive stores about one evonode and one emergency switch: whether the evonode has the
/// switch flipped, and how many times it has changed that. An evonode that never voted on a
/// switch has no stored flip.
#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    From,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[platform_serialize(unversioned)]
pub enum EmergencySwitchFlip {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(EmergencySwitchFlipV0),
}

/// An evonode's stored flip of an emergency switch, with the evonode's pro tx hash.
pub type EvonodeEmergencySwitchFlip = ([u8; 32], EmergencySwitchFlip);

impl EmergencySwitchFlip {
    /// A flip as an evonode's vote leaves it.
    pub fn new(flipped: bool, changes: u16) -> Self {
        EmergencySwitchFlip::V0(EmergencySwitchFlipV0 { flipped, changes })
    }

    /// Whether the evonode has the switch flipped.
    pub fn flipped(&self) -> bool {
        match self {
            EmergencySwitchFlip::V0(v0) => v0.flipped,
        }
    }

    /// How many times the evonode has changed its flip, its first flip included.
    pub fn changes(&self) -> u16 {
        match self {
            EmergencySwitchFlip::V0(v0) => v0.changes,
        }
    }
}
