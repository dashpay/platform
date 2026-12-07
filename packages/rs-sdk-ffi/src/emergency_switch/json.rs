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
    /// Whether the feature is paused, and so resumes at `paused_until_ms`, at the time of the
    /// block that answered the read. False once the feature is off: off is latched, so a pause
    /// that had not ended when the feature went off says nothing about when it resumes.
    paused: bool,
    /// Milliseconds since the Unix epoch.
    off_since_ms: Option<u64>,
    off: bool,
}

impl SwitchStatusJson {
    /// The JSON of `switch` standing at `status`, as of a block of time `block_time_ms`.
    ///
    /// # Parameters
    /// - `switch`: the switch.
    /// - `status`: where it stands, as the block that answered the read left it.
    /// - `block_time_ms`: that block's time, milliseconds since the Unix epoch. `paused` is
    ///   decided against it with [`EmergencySwitchStatus::is_paused_at`], the time check tx
    ///   decides a pause against, never the caller's clock.
    pub(super) fn new(
        switch: EmergencySwitch,
        status: &EmergencySwitchStatus,
        block_time_ms: u64,
    ) -> Self {
        SwitchStatusJson {
            emergency_switch: switch,
            id: switch.id(),
            flipped_evonodes: status.flipped_evonodes(),
            total_evonodes: status.total_evonodes(),
            pause_tiers_fired: status.pause_tiers_fired(),
            paused_until_ms: status.paused_until_ms(),
            paused: !status.is_off() && status.is_paused_at(block_time_ms),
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

    /// The time of the block a status was advanced in, in the tests below.
    const BLOCK_TIME_MS: u64 = 1_800_000_000_000;

    /// The status of a switch a quarter of the evonodes flipped in a block of time
    /// [`BLOCK_TIME_MS`]: its first pause runs.
    fn paused_status() -> EmergencySwitchStatus {
        EmergencySwitchStatus::default()
            .advance(1, 4, BLOCK_TIME_MS, PlatformVersion::latest())
            .expect("advances")
    }

    #[test]
    fn should_write_a_default_status_with_null_times() {
        let json = serde_json::to_value(SwitchStatusJson::new(
            EmergencySwitch::KeyTypeBls12381,
            &EmergencySwitchStatus::default(),
            BLOCK_TIME_MS,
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
                "paused": false,
                "offSinceMs": null,
                "off": false,
            })
        );
    }

    #[test]
    fn should_write_a_status_from_the_status_accessors() {
        let status = paused_status();
        let json = serde_json::to_value(SwitchStatusJson::new(
            EmergencySwitch::StopTransfersToCore,
            &status,
            BLOCK_TIME_MS,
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
        assert_eq!(
            json["paused"],
            !status.is_off() && status.is_paused_at(BLOCK_TIME_MS)
        );
        assert_eq!(json["off"], status.is_off());
    }

    #[test]
    fn should_write_paused_before_the_pause_ends_and_not_from_its_end() {
        let status = paused_status();
        let paused_until_ms = status
            .paused_until_ms()
            .expect("a quarter of the evonodes pauses the switch");
        let paused_at = |block_time_ms: u64| {
            serde_json::to_value(SwitchStatusJson::new(
                EmergencySwitch::StopTransfersToCore,
                &status,
                block_time_ms,
            ))
            .expect("serializes")["paused"]
                .clone()
        };
        assert_eq!(paused_at(BLOCK_TIME_MS), true);
        assert_eq!(paused_at(paused_until_ms - 1), true);
        // The feature resumes in the first block at or past the pause's end.
        assert_eq!(paused_at(paused_until_ms), false);
        assert_eq!(paused_at(paused_until_ms + 1), false);
    }

    #[test]
    fn should_not_write_an_off_switch_as_paused_while_its_last_pause_has_not_ended() {
        // Two thirds pause the feature for ten days; three quarters a block later turn it off
        // while that pause has not ended.
        let off_at = BLOCK_TIME_MS + 1;
        let status = EmergencySwitchStatus::default()
            .advance(2, 3, BLOCK_TIME_MS, PlatformVersion::latest())
            .and_then(|paused| paused.advance(3, 4, off_at, PlatformVersion::latest()))
            .expect("advances");
        assert!(status.is_off());
        assert!(status.is_paused_at(off_at));

        let json = serde_json::to_value(SwitchStatusJson::new(
            EmergencySwitch::StopTransfersToCore,
            &status,
            off_at,
        ))
        .expect("serializes");
        assert_eq!(json["off"], true);
        assert_eq!(json["paused"], false);
        assert_eq!(
            json["pausedUntilMs"],
            serde_json::to_value(status.paused_until_ms()).expect("serializes")
        );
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
