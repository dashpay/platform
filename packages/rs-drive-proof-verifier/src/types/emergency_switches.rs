//! Where each emergency switch stands (`getEmergencySwitches`) and the evonodes' flips of one
//! (`getEmergencySwitchFlips`).

use dpp::voting::emergency_switch::{
    EmergencySwitch, EmergencySwitchStatus, EvonodeEmergencySwitchFlip,
};
use std::collections::BTreeMap;

/// The stored status of every emergency switch that has one. A switch nobody has voted on has
/// none: read it with [`EmergencySwitchStatuses::status`], which answers the default status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EmergencySwitchStatuses(pub BTreeMap<EmergencySwitch, EmergencySwitchStatus>);

impl EmergencySwitchStatuses {
    /// Where `switch` stands: its stored status, or the default one when nobody has voted on
    /// it.
    pub fn status(&self, switch: EmergencySwitch) -> EmergencySwitchStatus {
        self.0.get(&switch).cloned().unwrap_or_default()
    }
}

/// The evonodes' stored flips of one emergency switch, in pro tx hash order. An evonode that
/// withdrew its flip is still among them, with a flip that says so.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EmergencySwitchFlips(pub Vec<EvonodeEmergencySwitchFlip>);
