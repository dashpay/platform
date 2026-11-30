//! The JSON the emergency switch reads return, one shape per kind, written from the rs-sdk
//! types.

use dash_sdk::platform::emergency_switches::{
    EmergencySwitch, EmergencySwitchFlip, EmergencySwitchStatus,
};
use serde::Serialize;

/// Where one switch stands, as `dash_sdk_emergency_switches_get` writes it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwitchStatusJson {
    /// The switch's camelCase name.
    emergency_switch: EmergencySwitch,
    id: u16,
    flipped_evonodes: u32,
    total_evonodes: u32,
    pause_tiers_fired: u8,
    /// Milliseconds since the Unix epoch.
    paused_until_ms: Option<u64>,
    /// Milliseconds since the Unix epoch.
    off_since_ms: Option<u64>,
    off: bool,
}

impl SwitchStatusJson {
    pub(super) fn new(switch: EmergencySwitch, status: &EmergencySwitchStatus) -> Self {
        SwitchStatusJson {
            emergency_switch: switch,
            id: switch.id(),
            flipped_evonodes: status.flipped_evonodes(),
            total_evonodes: status.total_evonodes(),
            pause_tiers_fired: status.pause_tiers_fired(),
            paused_until_ms: status.paused_until_ms(),
            off_since_ms: status.off_since_ms(),
            off: status.is_off(),
        }
    }
}

/// An evonode's flip of a switch, as `dash_sdk_emergency_switch_flips_get` writes it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwitchFlipJson {
    /// The evonode's pro_tx_hash, hex of the wire-order bytes (see
    /// `dash_sdk_emergency_switch_flips_get`).
    pro_tx_hash: String,
    flipped: bool,
    changes: u16,
}

impl SwitchFlipJson {
    /// `pro_tx_hash` is in `ProTxHash` order, as Platform keys the flip; it is written
    /// reversed, in the wire order every pro_tx_hash argument of this FFI takes.
    pub(super) fn new(pro_tx_hash: &[u8; 32], flip: &EmergencySwitchFlip) -> Self {
        let mut wire_order = *pro_tx_hash;
        wire_order.reverse();
        SwitchFlipJson {
            pro_tx_hash: hex::encode(wire_order),
            flipped: flip.flipped(),
            changes: flip.changes(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::dpp::version::PlatformVersion;
    use serde_json::json;

    #[test]
    fn should_write_a_default_status_with_null_times() {
        let json = serde_json::to_value(SwitchStatusJson::new(
            EmergencySwitch::KeyTypeBls12381,
            &EmergencySwitchStatus::default(),
        ))
        .expect("serializes");
        assert_eq!(
            json,
            json!({
                "emergencySwitch": "keyTypeBls12381",
                "id": 3,
                "flippedEvonodes": 0,
                "totalEvonodes": 0,
                "pauseTiersFired": 0,
                "pausedUntilMs": null,
                "offSinceMs": null,
                "off": false,
            })
        );
    }

    #[test]
    fn should_write_a_status_from_the_status_accessors() {
        let status = EmergencySwitchStatus::default()
            .advance(1, 4, 1_800_000_000_000, PlatformVersion::latest())
            .expect("advances");
        let json = serde_json::to_value(SwitchStatusJson::new(
            EmergencySwitch::StopTransfersToCore,
            &status,
        ))
        .expect("serializes");
        assert_eq!(json["emergencySwitch"], "stopTransfersToCore");
        assert_eq!(json["id"], 0);
        assert_eq!(json["flippedEvonodes"], status.flipped_evonodes());
        assert_eq!(json["totalEvonodes"], status.total_evonodes());
        assert_eq!(json["pauseTiersFired"], status.pause_tiers_fired());
        assert_eq!(
            json["pausedUntilMs"],
            serde_json::to_value(status.paused_until_ms()).expect("serializes")
        );
        assert_eq!(
            json["offSinceMs"],
            serde_json::to_value(status.off_since_ms()).expect("serializes")
        );
        assert_eq!(json["off"], status.is_off());
    }

    #[test]
    fn should_write_a_flip_with_the_pro_tx_hash_in_wire_order() {
        let mut pro_tx_hash = [0u8; 32];
        pro_tx_hash[0] = 0xab;
        let json = serde_json::to_value(SwitchFlipJson::new(
            &pro_tx_hash,
            &EmergencySwitchFlip::new(true, 3),
        ))
        .expect("serializes");
        assert_eq!(
            json,
            json!({
                "proTxHash": format!("{}ab", "00".repeat(31)),
                "flipped": true,
                "changes": 3,
            })
        );
    }
}
