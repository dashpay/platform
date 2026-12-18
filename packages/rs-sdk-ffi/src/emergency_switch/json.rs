//! The JSON the emergency switch reads return, one shape per kind, written from the rs-sdk
//! types.

use dash_sdk::platform::emergency_switches::{
    EmergencySwitch, EmergencySwitchEffect, EmergencySwitchFlip, EmergencySwitchSnapshot,
    EmergencySwitchSnapshotEntry,
};
use serde::Serialize;

/// Where every switch stands as of the block that answered, as
/// `dash_sdk_emergency_switches_get` writes it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwitchSnapshotJson {
    /// The protocol version of the block that answered.
    protocol_version: u32,
    block_height: u64,
    /// Milliseconds since the Unix epoch.
    block_time_ms: u64,
    switches: Vec<SwitchStatusJson>,
}

impl SwitchSnapshotJson {
    /// The JSON of `snapshot`, its switches in its order.
    pub(super) fn new(snapshot: &EmergencySwitchSnapshot) -> Self {
        SwitchSnapshotJson {
            protocol_version: snapshot.protocol_version(),
            block_height: snapshot.block_height(),
            block_time_ms: snapshot.block_time_ms(),
            switches: snapshot
                .switches()
                .iter()
                .map(SwitchStatusJson::new)
                .collect(),
        }
    }
}

/// Where one switch stands, an entry of [`SwitchSnapshotJson`].
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwitchStatusJson {
    /// The switch's camelCase name.
    emergency_switch: EmergencySwitch,
    id: u16,
    flipped_evonodes: u32,
    total_evonodes: u32,
    /// The pause tiers spent: fired, or all of them once the switch turned off, which starts
    /// no pause.
    pause_tiers_fired: u8,
    /// Milliseconds since the Unix epoch.
    paused_until_ms: Option<u64>,
    /// Whether the switch's effect at the time of the block that answered is
    /// [`EmergencySwitchEffect::Paused`].
    paused: bool,
    /// Milliseconds since the Unix epoch.
    off_since_ms: Option<u64>,
    /// Whether that effect is [`EmergencySwitchEffect::Off`].
    off: bool,
}

impl SwitchStatusJson {
    /// The JSON of one switch of a snapshot. `paused` and `off` are read from the entry's
    /// effect, which rs-dpp decides (`EmergencySwitchStatus::effect_at` the block's time);
    /// nothing is decided here.
    fn new(entry: &EmergencySwitchSnapshotEntry) -> Self {
        let switch = entry.switch();
        let status = entry.status();
        SwitchStatusJson {
            emergency_switch: switch,
            id: switch.id(),
            flipped_evonodes: status.flipped_evonodes(),
            total_evonodes: status.total_evonodes(),
            pause_tiers_fired: status.pause_tiers_fired(),
            paused_until_ms: status.paused_until_ms(),
            paused: matches!(entry.effect(), EmergencySwitchEffect::Paused { .. }),
            off_since_ms: status.off_since_ms(),
            off: matches!(entry.effect(), EmergencySwitchEffect::Off { .. }),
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
    use dash_sdk::platform::emergency_switches::{EmergencySwitchStatus, EmergencySwitchStatuses};
    use dash_sdk::platform::proto::ResponseMetadata;
    use serde_json::{json, Value};

    /// The time of the block a status was advanced in, in the tests below.
    const BLOCK_TIME_MS: u64 = 1_800_000_000_000;

    /// The status of a switch a quarter of the evonodes flipped in a block of time
    /// [`BLOCK_TIME_MS`]: its first pause runs.
    fn paused_status() -> EmergencySwitchStatus {
        EmergencySwitchStatus::default()
            .advance(1, 4, BLOCK_TIME_MS, PlatformVersion::latest())
            .expect("advances")
    }

    /// The JSON of the snapshot of a block of height 1234 and time `block_time_ms` at the
    /// latest protocol version, in which `switch` stands at `status` and every other switch
    /// at the default.
    fn snapshot_json(
        switch: EmergencySwitch,
        status: &EmergencySwitchStatus,
        block_time_ms: u64,
    ) -> Value {
        let snapshot = EmergencySwitchSnapshot::new(
            Some(EmergencySwitchStatuses([(switch, status.clone())].into())),
            &ResponseMetadata {
                height: 1234,
                time_ms: block_time_ms,
                protocol_version: PlatformVersion::latest().protocol_version,
                ..Default::default()
            },
        )
        .expect("a known version");
        serde_json::to_value(SwitchSnapshotJson::new(&snapshot)).expect("serializes")
    }

    /// The entry of the switch named `name` in a snapshot's JSON.
    fn switch_json(snapshot: &Value, name: &str) -> Value {
        snapshot["switches"]
            .as_array()
            .expect("an array of switches")
            .iter()
            .find(|entry| entry["emergencySwitch"] == name)
            .expect("the switch is listed")
            .clone()
    }

    #[test]
    fn should_write_the_snapshot_with_the_block_that_answered_and_every_switch() {
        let json = snapshot_json(
            EmergencySwitch::StopTransfersToCore,
            &paused_status(),
            BLOCK_TIME_MS,
        );
        assert_eq!(
            json["protocolVersion"],
            PlatformVersion::latest().protocol_version
        );
        assert_eq!(json["blockHeight"], 1234);
        assert_eq!(json["blockTimeMs"], BLOCK_TIME_MS);
        let existing =
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version");
        let ids: Vec<_> = json["switches"]
            .as_array()
            .expect("an array of switches")
            .iter()
            .map(|entry| entry["id"].clone())
            .collect();
        let expected: Vec<_> = existing.iter().map(|switch| json!(switch.id())).collect();
        assert_eq!(ids, expected);
        assert_eq!(
            json.as_object().expect("an object").len(),
            4,
            "only protocolVersion, blockHeight, blockTimeMs and switches: {json}"
        );
    }

    #[test]
    fn should_write_a_default_status_with_null_times() {
        let json = snapshot_json(
            EmergencySwitch::StopTransfersToCore,
            &paused_status(),
            BLOCK_TIME_MS,
        );
        assert_eq!(
            switch_json(&json, "keyTypeBls12381"),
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
    fn should_write_a_paused_switch_from_the_status_accessors() {
        let status = paused_status();
        let json = switch_json(
            &snapshot_json(EmergencySwitch::StopTransfersToCore, &status, BLOCK_TIME_MS),
            "stopTransfersToCore",
        );
        assert_eq!(
            json,
            json!({
                "emergencySwitch": "stopTransfersToCore",
                "id": 0,
                "flippedEvonodes": status.flipped_evonodes(),
                "totalEvonodes": status.total_evonodes(),
                "pauseTiersFired": status.pause_tiers_fired(),
                "pausedUntilMs": status.paused_until_ms(),
                "paused": true,
                "offSinceMs": null,
                "off": false,
            })
        );
    }

    #[test]
    fn should_write_paused_before_the_pause_ends_and_not_from_its_end() {
        let status = paused_status();
        let paused_until_ms = status
            .paused_until_ms()
            .expect("a quarter of the evonodes pauses the switch");
        let at = |block_time_ms: u64| {
            switch_json(
                &snapshot_json(EmergencySwitch::StopTransfersToCore, &status, block_time_ms),
                "stopTransfersToCore",
            )
        };
        assert_eq!(at(BLOCK_TIME_MS)["paused"], true);
        assert_eq!(at(paused_until_ms - 1)["paused"], true);
        // The feature resumes in the first block at or past the pause's end, and the end
        // stays written.
        let ended = at(paused_until_ms);
        assert_eq!(ended["paused"], false);
        assert_eq!(ended["off"], false);
        assert_eq!(ended["pausedUntilMs"], paused_until_ms);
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
        assert!(status.is_paused_at(off_at));

        let json = switch_json(
            &snapshot_json(EmergencySwitch::StopTransfersToCore, &status, off_at),
            "stopTransfersToCore",
        );
        assert_eq!(json["off"], true);
        assert_eq!(json["offSinceMs"], off_at);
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
