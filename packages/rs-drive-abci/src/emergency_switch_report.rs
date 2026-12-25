//! What `drive-abci emergency-switches` prints: where every emergency switch stands at the
//! node's last committed block, read unproved from the node's own gRPC server. `dashmate
//! status` runs the command inside the Drive container and shows the result to the operator.
//!
//! The list of switches, their names and whether one is paused at that block are decided here,
//! from rs-dpp, so dashmate only prints what it is given.

use dapi_grpc::platform::v0::get_emergency_switches_request::{
    GetEmergencySwitchesRequestV0, Version as RequestVersion,
};
use dapi_grpc::platform::v0::get_emergency_switches_response::get_emergency_switches_response_v0::{
    EmergencySwitchStatus as EmergencySwitchStatusProto, Result as ResponseResult,
};
use dapi_grpc::platform::v0::get_emergency_switches_response::Version as ResponseVersion;
use dapi_grpc::platform::v0::platform_client::PlatformClient;
use dapi_grpc::platform::v0::{GetEmergencySwitchesRequest, GetEmergencySwitchesResponse};
use dapi_grpc::tonic::transport::Endpoint;
use dpp::prelude::TimestampMillis;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::status::v0::EmergencySwitchStatusV0;
use dpp::voting::emergency_switch::{
    EmergencySwitch, EmergencySwitchEffect, EmergencySwitchStatus,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::timeout;

/// How long to wait for the node's gRPC server to accept the connection. The command runs
/// inside `dashmate status`, which must answer quickly when Drive does not.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the whole read may take, connecting included, up to the last byte of the answer.
/// A server that sends the response headers and then stalls must not hold the command.
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);

/// Where every emergency switch stands at the node's last committed block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmergencySwitchReport {
    /// The protocol version of that block.
    protocol_version: u32,
    /// The height of that block.
    block_height: u64,
    /// The time of that block, in milliseconds since the Unix epoch. `paused` is decided at
    /// this time.
    block_time_ms: TimestampMillis,
    /// Every switch that exists at `protocol_version`, in id order.
    switches: Vec<SwitchReport>,
}

/// Where one emergency switch stands. Built only by [`EmergencySwitchReport::from_response`],
/// so `id` is always `emergency_switch`'s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchReport {
    /// The switch's camelCase name.
    emergency_switch: EmergencySwitch,
    /// The switch's id.
    id: u16,
    /// The evonodes that were not banned and had the switch flipped when a block last
    /// advanced it.
    flipped_evonodes: u32,
    /// The evonodes that were not banned at that block.
    total_evonodes: u32,
    /// How many of the pause tiers have fired; a fired tier never fires again.
    pause_tiers_fired: u8,
    /// The block time the current or last pause ends at, in milliseconds. `None` when no pause
    /// ever fired.
    paused_until_ms: Option<TimestampMillis>,
    /// The time of the block that turned the feature off, in milliseconds. `None` while the
    /// feature is not off.
    off_since_ms: Option<TimestampMillis>,
    /// Whether the feature is off for good.
    off: bool,
    /// Whether the feature is paused, and so resumes at `paused_until_ms`, at the report's
    /// block time. False once the feature is off: off is latched, so a pause that had not
    /// ended when the feature went off says nothing about when it resumes.
    paused: bool,
}

impl SwitchReport {
    fn new(
        emergency_switch: EmergencySwitch,
        status: &EmergencySwitchStatus,
        block_time_ms: TimestampMillis,
    ) -> Self {
        let effect = status.effect_at(block_time_ms);
        SwitchReport {
            emergency_switch,
            id: emergency_switch.id(),
            flipped_evonodes: status.flipped_evonodes(),
            total_evonodes: status.total_evonodes(),
            pause_tiers_fired: status.pause_tiers_fired(),
            paused_until_ms: status.paused_until_ms(),
            off_since_ms: status.off_since_ms(),
            off: matches!(effect, EmergencySwitchEffect::Off { .. }),
            paused: matches!(effect, EmergencySwitchEffect::Paused { .. }),
        }
    }
}

impl EmergencySwitchReport {
    /// Reads the switches from the gRPC server at `grpc_address` (`host:port`), unproved.
    ///
    /// # Parameters
    /// - `grpc_address`: the node's gRPC bind address.
    ///
    /// # Returns
    /// The report, or why it could not be made: the server did not answer in time, refused
    /// the query (it does before protocol version 16), or answered something malformed.
    pub async fn fetch(grpc_address: &str) -> Result<Self, String> {
        Self::fetch_within(grpc_address, FETCH_TIMEOUT).await
    }

    /// [`Self::fetch`] with `deadline` in place of [`FETCH_TIMEOUT`].
    async fn fetch_within(grpc_address: &str, deadline: Duration) -> Result<Self, String> {
        // The endpoint's own request timeout ends when the response headers arrive; this bounds
        // the whole read, the message and trailers included.
        timeout(deadline, Self::fetch_unbounded(grpc_address))
            .await
            .map_err(|_| {
                format!(
                    "the emergency switches were not read within {} ms",
                    deadline.as_millis()
                )
            })?
    }

    async fn fetch_unbounded(grpc_address: &str) -> Result<Self, String> {
        let endpoint = Endpoint::from_shared(format!("http://{grpc_address}"))
            .map_err(|e| format!("invalid gRPC address {grpc_address}: {e}"))?
            .connect_timeout(CONNECT_TIMEOUT);
        let channel = endpoint
            .connect()
            .await
            .map_err(|e| format!("can't connect to grpc server {grpc_address}: {e}"))?;
        let response = PlatformClient::new(channel)
            .get_emergency_switches(GetEmergencySwitchesRequest {
                version: Some(RequestVersion::V0(GetEmergencySwitchesRequestV0 {
                    prove: false,
                })),
            })
            .await
            .map_err(|e| format!("can't request the emergency switches: {e}"))?;
        Self::from_response(response.into_inner())
    }

    /// Builds the report from an unproved `getEmergencySwitches` response.
    ///
    /// Every switch that exists at the response's protocol version is listed; one with no
    /// stored status, which nobody has voted on, has the default status.
    ///
    /// # Parameters
    /// - `response`: the response, asked for without a proof.
    ///
    /// # Returns
    /// The report, or an error for a response without statuses or metadata, of a protocol
    /// version this binary does not know, or with a status of a switch that does not exist.
    pub fn from_response(response: GetEmergencySwitchesResponse) -> Result<Self, String> {
        let Some(ResponseVersion::V0(response)) = response.version else {
            return Err("the emergency switches response has no version".to_string());
        };
        let metadata = response
            .metadata
            .ok_or("the emergency switches response has no metadata")?;
        let statuses =
            match response.result {
                Some(ResponseResult::Statuses(statuses)) => statuses,
                Some(ResponseResult::Proof(_)) => return Err(
                    "the emergency switches response carries a proof, not the statuses asked for"
                        .to_string(),
                ),
                None => return Err("the emergency switches response carries no result".to_string()),
            };
        let platform_version = PlatformVersion::get(metadata.protocol_version)
            .map_err(|e| format!("unknown protocol version: {e}"))?;
        let existing = EmergencySwitch::existing(platform_version).map_err(|e| e.to_string())?;

        let mut stored = BTreeMap::new();
        for status in statuses.statuses {
            let id = status.switch_id;
            if stored.insert(id, status_from_proto(&status)?).is_some() {
                return Err(format!("the status of switch {id} is listed twice"));
            }
        }

        let switches = existing
            .iter()
            .map(|emergency_switch| {
                let status = stored
                    .remove(&u32::from(emergency_switch.id()))
                    .unwrap_or_default();
                SwitchReport::new(*emergency_switch, &status, metadata.time_ms)
            })
            .collect();
        if let Some(id) = stored.keys().next() {
            return Err(format!(
                "switch {id} has a status but does not exist at protocol version {}",
                metadata.protocol_version
            ));
        }

        Ok(EmergencySwitchReport {
            protocol_version: metadata.protocol_version,
            block_height: metadata.height,
            block_time_ms: metadata.time_ms,
            switches,
        })
    }
}

fn status_from_proto(status: &EmergencySwitchStatusProto) -> Result<EmergencySwitchStatus, String> {
    let pause_tiers_fired = u8::try_from(status.pause_tiers_fired).map_err(|_| {
        format!(
            "switch {} has {} pause tiers fired",
            status.switch_id, status.pause_tiers_fired
        )
    })?;
    Ok(EmergencySwitchStatusV0 {
        flipped_evonodes: status.flipped_evonodes,
        total_evonodes: status.total_evonodes,
        pause_tiers_fired,
        paused_until_ms: status.paused_until_ms,
        off_since_ms: status.off_since_ms,
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_emergency_switches_response::get_emergency_switches_response_v0::EmergencySwitchStatuses;
    use dapi_grpc::platform::v0::get_emergency_switches_response::GetEmergencySwitchesResponseV0;
    use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
    use dapi_grpc::tonic::codegen::http;
    use h2::server;
    use serde_json::json;
    use std::net::TcpListener;
    use tokio::net;

    const BLOCK_TIME_MS: u64 = 1_800_000_000_000;

    fn response(
        protocol_version: u32,
        statuses: Vec<EmergencySwitchStatusProto>,
    ) -> GetEmergencySwitchesResponse {
        GetEmergencySwitchesResponse {
            version: Some(ResponseVersion::V0(GetEmergencySwitchesResponseV0 {
                result: Some(ResponseResult::Statuses(EmergencySwitchStatuses {
                    statuses,
                })),
                metadata: Some(ResponseMetadata {
                    height: 1234,
                    time_ms: BLOCK_TIME_MS,
                    protocol_version,
                    ..Default::default()
                }),
            })),
        }
    }

    fn status_proto(
        emergency_switch: EmergencySwitch,
        paused_until_ms: Option<u64>,
        off_since_ms: Option<u64>,
    ) -> EmergencySwitchStatusProto {
        EmergencySwitchStatusProto {
            switch_id: emergency_switch.id() as u32,
            flipped_evonodes: 3,
            total_evonodes: 4,
            pause_tiers_fired: 3,
            paused_until_ms,
            off_since_ms,
        }
    }

    #[test]
    fn should_list_every_existing_switch_with_the_default_status_when_none_is_stored() {
        let latest = PlatformVersion::latest();
        let report =
            EmergencySwitchReport::from_response(response(latest.protocol_version, vec![]))
                .expect("expected a report");

        let existing = EmergencySwitch::existing(latest).expect("known version");
        assert!(!existing.is_empty());
        assert_eq!(report.protocol_version, latest.protocol_version);
        assert_eq!(report.block_height, 1234);
        assert_eq!(report.block_time_ms, BLOCK_TIME_MS);
        assert_eq!(
            report
                .switches
                .iter()
                .map(|switch| switch.emergency_switch)
                .collect::<Vec<_>>(),
            existing.to_vec()
        );
        assert!(report
            .switches
            .iter()
            .all(|switch| !switch.off && !switch.paused && switch.flipped_evonodes == 0));
    }

    #[test]
    fn should_decide_paused_at_the_block_time() {
        let latest = PlatformVersion::latest();
        let report = EmergencySwitchReport::from_response(response(
            latest.protocol_version,
            vec![
                status_proto(
                    EmergencySwitch::StopTransfersToCore,
                    Some(BLOCK_TIME_MS + 1),
                    None,
                ),
                status_proto(
                    EmergencySwitch::PlatformAddressSpends,
                    Some(BLOCK_TIME_MS),
                    None,
                ),
            ],
        ))
        .expect("expected a report");

        let find = |emergency_switch: EmergencySwitch| {
            report
                .switches
                .iter()
                .find(|switch| switch.emergency_switch == emergency_switch)
                .expect("listed")
        };
        assert!(find(EmergencySwitch::StopTransfersToCore).paused);
        // A pause ends at its end time: a block at that time is no longer paused.
        assert!(!find(EmergencySwitch::PlatformAddressSpends).paused);
        assert!(!find(EmergencySwitch::PlatformAddressSpends).off);
    }

    #[test]
    fn should_write_the_json_dashmate_reads() {
        let latest = PlatformVersion::latest();
        let report = EmergencySwitchReport::from_response(response(
            latest.protocol_version,
            vec![status_proto(
                EmergencySwitch::AssetLockFunding,
                Some(BLOCK_TIME_MS - 10),
                Some(BLOCK_TIME_MS - 5),
            )],
        ))
        .expect("expected a report");

        let json = serde_json::to_value(&report).expect("serializes");
        assert_eq!(json["protocolVersion"], latest.protocol_version);
        assert_eq!(json["blockHeight"], 1234);
        assert_eq!(json["blockTimeMs"], BLOCK_TIME_MS);
        assert_eq!(
            json["switches"][EmergencySwitch::AssetLockFunding.id() as usize],
            json!({
                "emergencySwitch": "assetLockFunding",
                "id": 8,
                "flippedEvonodes": 3,
                "totalEvonodes": 4,
                "pauseTiersFired": 3,
                "pausedUntilMs": BLOCK_TIME_MS - 10,
                "offSinceMs": BLOCK_TIME_MS - 5,
                "off": true,
                "paused": false,
            })
        );
        assert_eq!(
            json["switches"][0],
            json!({
                "emergencySwitch": "stopTransfersToCore",
                "id": 0,
                "flippedEvonodes": 0,
                "totalEvonodes": 0,
                "pauseTiersFired": 0,
                "pausedUntilMs": null,
                "offSinceMs": null,
                "off": false,
                "paused": false,
            })
        );
    }

    #[test]
    fn should_not_call_an_off_switch_paused_while_its_last_pause_has_not_ended() {
        let latest = PlatformVersion::latest();
        let report = EmergencySwitchReport::from_response(response(
            latest.protocol_version,
            vec![status_proto(
                EmergencySwitch::StopTransfersToCore,
                Some(BLOCK_TIME_MS + 1_000),
                Some(BLOCK_TIME_MS - 5),
            )],
        ))
        .expect("expected a report");

        let json = serde_json::to_value(&report).expect("serializes");
        assert_eq!(json["switches"][0]["off"], true);
        assert_eq!(json["switches"][0]["paused"], false);
        // The pause's end stays in the report as what was stored.
        assert_eq!(json["switches"][0]["pausedUntilMs"], BLOCK_TIME_MS + 1_000);
    }

    #[test]
    fn should_refuse_more_pause_tiers_than_a_status_can_count() {
        let latest = PlatformVersion::latest();
        let mut status = status_proto(EmergencySwitch::StopTransfersToCore, None, None);
        status.pause_tiers_fired = u32::from(u8::MAX) + 1;

        let error =
            EmergencySwitchReport::from_response(response(latest.protocol_version, vec![status]))
                .expect_err("expected an error");
        assert!(error.contains("pause tiers"), "{error}");
    }

    #[test]
    fn should_refuse_a_status_of_a_switch_that_does_not_exist() {
        let latest = PlatformVersion::latest();
        let count = EmergencySwitch::existing(latest)
            .expect("known version")
            .len() as u32;
        let mut unknown = status_proto(EmergencySwitch::StopTransfersToCore, None, None);
        unknown.switch_id = count;

        let error =
            EmergencySwitchReport::from_response(response(latest.protocol_version, vec![unknown]))
                .expect_err("expected an error");
        assert!(error.contains("does not exist"), "{error}");
    }

    #[test]
    fn should_refuse_a_switch_listed_twice() {
        let latest = PlatformVersion::latest();
        let status = status_proto(EmergencySwitch::ShieldedPools, None, None);

        let error = EmergencySwitchReport::from_response(response(
            latest.protocol_version,
            vec![status.clone(), status],
        ))
        .expect_err("expected an error");
        assert!(error.contains("twice"), "{error}");
    }

    #[test]
    fn should_refuse_a_response_without_statuses_or_metadata() {
        let latest = PlatformVersion::latest();

        let mut proved = response(latest.protocol_version, vec![]);
        if let Some(ResponseVersion::V0(v0)) = proved.version.as_mut() {
            v0.result = Some(ResponseResult::Proof(Proof::default()));
        }
        let error = EmergencySwitchReport::from_response(proved).expect_err("a proof");
        assert!(error.contains("proof"), "{error}");

        let mut without_result = response(latest.protocol_version, vec![]);
        if let Some(ResponseVersion::V0(v0)) = without_result.version.as_mut() {
            v0.result = None;
        }
        let error = EmergencySwitchReport::from_response(without_result).expect_err("no result");
        assert!(error.contains("no result"), "{error}");

        let mut without_metadata = response(latest.protocol_version, vec![]);
        if let Some(ResponseVersion::V0(v0)) = without_metadata.version.as_mut() {
            v0.metadata = None;
        }
        assert!(EmergencySwitchReport::from_response(without_metadata).is_err());

        assert!(
            EmergencySwitchReport::from_response(GetEmergencySwitchesResponse { version: None })
                .is_err()
        );
    }

    #[tokio::test]
    async fn should_give_up_with_its_own_deadline_on_a_server_that_never_answers() {
        // The kernel accepts the connection and nothing ever answers, so the request gets no
        // response at all. The error must be this module's deadline, not a transport timeout.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let address = listener.local_addr().expect("has an address").to_string();

        let error = EmergencySwitchReport::fetch_within(&address, Duration::from_millis(300))
            .await
            .expect_err("expected the deadline to end the read");
        assert!(error.contains("were not read within 300 ms"), "{error}");
        drop(listener);
    }

    #[tokio::test]
    async fn should_give_up_on_a_server_that_sends_headers_and_never_the_message() {
        // The transport's own request timeout ends when response headers arrive. This server
        // sends them and then holds the stream open without a message or trailers, which only
        // a deadline over the whole read ends.
        let listener = net::TcpListener::bind("127.0.0.1:0").await.expect("binds");
        let address = listener.local_addr().expect("has an address").to_string();
        tokio::spawn(async move {
            let (io, _) = listener.accept().await.expect("accepts");
            let mut connection = server::handshake(io).await.expect("h2 handshake");
            // Keep every response stream, so the stream stays open instead of being reset.
            let mut open_streams = Vec::new();
            while let Some(accepted) = connection.accept().await {
                let (_request, mut respond) = accepted.expect("accepts a request");
                let headers = http::Response::builder()
                    .status(200)
                    .header("content-type", "application/grpc")
                    .body(())
                    .expect("response headers");
                open_streams.push(
                    respond
                        .send_response(headers, false)
                        .expect("sends the headers"),
                );
            }
        });

        // The outer timeout makes a regression fail instead of hanging the test run.
        let error = timeout(
            Duration::from_secs(5),
            EmergencySwitchReport::fetch_within(&address, Duration::from_millis(300)),
        )
        .await
        .expect("the read's own deadline ends it first")
        .expect_err("expected the deadline to end the read");
        assert!(error.contains("were not read within 300 ms"), "{error}");
    }

    #[test]
    fn should_refuse_a_protocol_version_this_binary_does_not_know() {
        let unknown = PlatformVersion::latest().protocol_version + 1;
        assert!(EmergencySwitchReport::from_response(response(unknown, vec![])).is_err());
    }
}
