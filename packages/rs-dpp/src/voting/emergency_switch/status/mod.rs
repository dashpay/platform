pub mod v0;

use crate::prelude::TimestampMillis;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::voting::emergency_switch::status::v0::EmergencySwitchStatusV0;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_version::version::PlatformVersion;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// Where an emergency switch stands: how many evonodes have flipped it, which of its pauses
/// have fired, until when the feature it gates is paused, and whether the feature is off.
///
/// A switch nobody has flipped has no stored status: its status is the default one.
#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[derive(
    Debug,
    Clone,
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
pub enum EmergencySwitchStatus {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(EmergencySwitchStatusV0),
}

impl Default for EmergencySwitchStatus {
    fn default() -> Self {
        EmergencySwitchStatus::V0(EmergencySwitchStatusV0::default())
    }
}

impl EmergencySwitchStatus {
    /// How many evonodes that are not banned had flipped the switch when it was last advanced.
    pub fn flipped_evonodes(&self) -> u32 {
        match self {
            EmergencySwitchStatus::V0(v0) => v0.flipped_evonodes,
        }
    }

    /// How many evonodes that are not banned there were when the switch was last advanced.
    pub fn total_evonodes(&self) -> u32 {
        match self {
            EmergencySwitchStatus::V0(v0) => v0.total_evonodes,
        }
    }

    /// How many of the pause tiers have fired. Tiers fire in rising order of their share, so
    /// these are the first ones. A fired tier never fires again.
    pub fn pause_tiers_fired(&self) -> u8 {
        match self {
            EmergencySwitchStatus::V0(v0) => v0.pause_tiers_fired,
        }
    }

    /// The block time the current or last pause ends at, if a pause ever fired. The feature
    /// resumes in the first block whose time is at or past it.
    pub fn paused_until_ms(&self) -> Option<TimestampMillis> {
        match self {
            EmergencySwitchStatus::V0(v0) => v0.paused_until_ms,
        }
    }

    /// The time of the block that turned the feature off, if it is off.
    pub fn off_since_ms(&self) -> Option<TimestampMillis> {
        match self {
            EmergencySwitchStatus::V0(v0) => v0.off_since_ms,
        }
    }

    /// Whether the feature is turned off. Off is latched: no vote changes it.
    pub fn is_off(&self) -> bool {
        self.off_since_ms().is_some()
    }

    /// Whether the feature is paused in a block of time `time_ms`.
    pub fn is_paused_at(&self, time_ms: TimestampMillis) -> bool {
        self.paused_until_ms()
            .is_some_and(|paused_until_ms| time_ms < paused_until_ms)
    }

    /// Whether the switch refuses the feature it gates in a block of time `time_ms`: the
    /// feature is off, or paused at that time.
    pub fn blocks_at(&self, time_ms: TimestampMillis) -> bool {
        self.is_off() || self.is_paused_at(time_ms)
    }

    /// The status after a block of time `block_time_ms` in which `flipped_evonodes` of
    /// `total_evonodes` evonodes have the switch flipped, counting only evonodes that are not
    /// banned.
    ///
    /// Each pause tier the share has reached and that has not fired yet fires, and the pause
    /// runs to the latest end among them and the pause already running: a pause is never
    /// shortened. Reaching the off share turns the feature off for good. A status that is off
    /// does not change.
    ///
    /// # Parameters
    /// - `flipped_evonodes`: the evonodes that are not banned and have the switch flipped.
    /// - `total_evonodes`: the evonodes that are not banned.
    /// - `block_time_ms`: the time of the block the switch is advanced in.
    /// - `platform_version`: the platform version, whose `SystemLimits` hold the shares and
    ///   the pause durations.
    ///
    /// # Returns
    /// The advanced status.
    pub fn advance(
        &self,
        flipped_evonodes: u32,
        total_evonodes: u32,
        block_time_ms: TimestampMillis,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match platform_version
            .dpp
            .voting_versions
            .emergency_switch_status_advance
        {
            Some(0) => match self {
                EmergencySwitchStatus::V0(v0) => Ok(v0
                    .advance_v0(
                        flipped_evonodes,
                        total_evonodes,
                        block_time_ms,
                        platform_version,
                    )?
                    .into()),
            },
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "EmergencySwitchStatus::advance".to_string(),
                known_versions: vec![0],
                received: version,
            }),
            None => Err(ProtocolError::UnknownVersionError(
                "EmergencySwitchStatus::advance is not active before protocol version 16"
                    .to_string(),
            )),
        }
    }
}
