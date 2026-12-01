#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::voting::emergency_switch::EmergencySwitch;
use crate::voting::votes::emergency_switch_vote::v0::EmergencySwitchVoteV0;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

pub mod v0;

/// An evonode's vote on an emergency switch (protocol version 16): it flips the switch, or
/// withdraws its flip. Unlike the other votes it answers no poll and is paid from no fund.
#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[derive(
    Debug,
    Clone,
    Copy,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PartialEq,
    Eq,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[platform_serialize(limit = 15000, unversioned)]
pub enum EmergencySwitchVote {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(EmergencySwitchVoteV0),
}

impl EmergencySwitchVote {
    /// A vote that flips `switch`, or withdraws the voter's flip of it.
    pub fn new(switch: EmergencySwitch, flipped: bool) -> Self {
        EmergencySwitchVote::V0(EmergencySwitchVoteV0 { switch, flipped })
    }

    /// The switch voted on.
    pub fn switch(&self) -> EmergencySwitch {
        match self {
            EmergencySwitchVote::V0(v0) => v0.switch,
        }
    }

    /// Whether the vote flips the switch (`true`) or withdraws the voter's flip (`false`).
    pub fn flipped(&self) -> bool {
        match self {
            EmergencySwitchVote::V0(v0) => v0.flipped,
        }
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests_emergency_switch_vote {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_round_trip_with_full_wire_shape() {
        let original = EmergencySwitchVote::new(EmergencySwitch::StopTransfersToCore, true);
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "switch": "stopTransfersToCore",
                "flipped": true,
            })
        );
        let recovered = EmergencySwitchVote::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }
}
