//! Emergency switches (protocol version 16): off switches for single Platform features, each
//! defined in code and flipped by the evonodes.
//!
//! - [`EmergencySwitchStatuses`] is fetched with [`EmergencySwitchStatusesQuery`]: the stored
//!   status of each switch that has one.
//! - [`Sdk::emergency_switch_snapshot`] fetches them into an [`EmergencySwitchSnapshot`]:
//!   every switch that exists at the protocol version of the block that answered, with its
//!   status and its [`EmergencySwitchEffect`] at that block's time.
//! - [`EmergencySwitchFlips`] is fetched with [`EmergencySwitchFlipsQuery`]: which evonodes
//!   voted on one switch, and how.
//! - [`Sdk::emergency_switch_vote`] builds the vote an evonode casts with
//!   [`PutVote`](crate::platform::transition::vote::PutVote).

use crate::platform::{Fetch, Query, QuerySettings};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_emergency_switch_flips_request::GetEmergencySwitchFlipsRequestV0;
use dapi_grpc::platform::v0::get_emergency_switches_request::GetEmergencySwitchesRequestV0;
use dapi_grpc::platform::v0::{
    get_emergency_switch_flips_request, get_emergency_switches_request,
    GetEmergencySwitchFlipsRequest, GetEmergencySwitchesRequest, ResponseMetadata,
};
use dpp::prelude::TimestampMillis;
use dpp::version::feature_initial_protocol_versions::EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION;
use dpp::version::PlatformVersion;
pub use dpp::voting::emergency_switch::{
    EmergencySwitch, EmergencySwitchEffect, EmergencySwitchFlip, EmergencySwitchStatus,
    EvonodeEmergencySwitchFlip,
};
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::Vote;
pub use drive_proof_verifier::types::emergency_switches::{
    EmergencySwitchFlips, EmergencySwitchStatuses,
};

/// How many flips a page holds when the query states no limit. A proof is verified against the
/// limit it was made with, so the SDK always states one; this is the default query limit of a
/// node.
pub const DEFAULT_EMERGENCY_SWITCH_FLIPS_LIMIT: u16 = 100;

/// The query of where each emergency switch stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EmergencySwitchStatusesQuery;

impl Query<GetEmergencySwitchesRequest> for EmergencySwitchStatusesQuery {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<GetEmergencySwitchesRequest, Error> {
        Ok(GetEmergencySwitchesRequest {
            version: Some(get_emergency_switches_request::Version::V0(
                GetEmergencySwitchesRequestV0 {
                    prove: settings.prove,
                },
            )),
        })
    }
}

impl Fetch for EmergencySwitchStatuses {
    type Query = GetEmergencySwitchesRequest;
    type Request = GetEmergencySwitchesRequest;
}

/// Where every emergency switch stood in the block that answered a read of the statuses: the
/// switches that exist at that block's protocol version, in id order, each with its status and
/// what it does to the feature it gates at that block's time.
///
/// Fetched with [`Sdk::emergency_switch_snapshot`]; built from an answer fetched otherwise
/// with [`EmergencySwitchSnapshot::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmergencySwitchSnapshot {
    protocol_version: u32,
    block_height: u64,
    block_time_ms: TimestampMillis,
    switches: Vec<EmergencySwitchSnapshotEntry>,
}

/// One switch of an [`EmergencySwitchSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmergencySwitchSnapshotEntry {
    switch: EmergencySwitch,
    status: EmergencySwitchStatus,
    effect: EmergencySwitchEffect,
}

impl EmergencySwitchSnapshot {
    /// The snapshot of an answer to [`EmergencySwitchStatusesQuery`].
    ///
    /// The switches listed are those that exist at the protocol version of the block that
    /// answered, not at the version the SDK speaks: an SDK that has not learned the network's
    /// version yet still lists every switch the network has. A block at a protocol version
    /// newer than this SDK knows is read at the newest version it knows, as the SDK verifies
    /// such an answer. A switch with no stored status stands at the default one. What each
    /// switch does to its feature is [`EmergencySwitchStatus::effect_at`] the block's time,
    /// the time check tx decides a pause against.
    ///
    /// # Parameters
    /// - `statuses`: the stored statuses, as fetched; `None` when no switch has one.
    /// - `metadata`: the metadata of the answer, verified with its proof.
    ///
    /// # Returns
    /// The snapshot. Fails when the metadata names no protocol version, which no verified
    /// answer does.
    pub fn new(
        statuses: Option<EmergencySwitchStatuses>,
        metadata: &ResponseMetadata,
    ) -> Result<Self, Error> {
        let platform_version = match PlatformVersion::get(metadata.protocol_version) {
            Ok(platform_version) => platform_version,
            Err(_) if metadata.protocol_version > PlatformVersion::latest().protocol_version => {
                PlatformVersion::latest()
            }
            Err(error) => {
                return Err(Error::InvalidProvedResponse(format!(
                    "emergency switch statuses answered at protocol version {}: {error}",
                    metadata.protocol_version
                )))
            }
        };
        let statuses = statuses.unwrap_or_default();
        let switches = EmergencySwitch::existing(platform_version)?
            .iter()
            .map(|switch| {
                let status = statuses.status(*switch);
                EmergencySwitchSnapshotEntry {
                    switch: *switch,
                    effect: status.effect_at(metadata.time_ms),
                    status,
                }
            })
            .collect();
        Ok(EmergencySwitchSnapshot {
            protocol_version: metadata.protocol_version,
            block_height: metadata.height,
            block_time_ms: metadata.time_ms,
            switches,
        })
    }

    /// The protocol version of the block that answered. The switches listed are this
    /// version's, or the newest version's this SDK knows when it is newer.
    pub fn protocol_version(&self) -> u32 {
        self.protocol_version
    }

    /// The height of the block that answered.
    pub fn block_height(&self) -> u64 {
        self.block_height
    }

    /// The time of the block that answered, milliseconds since the Unix epoch: the time each
    /// switch's effect is decided at.
    pub fn block_time_ms(&self) -> TimestampMillis {
        self.block_time_ms
    }

    /// Every switch that exists at the block's protocol version, in id order; none below
    /// protocol version 16.
    pub fn switches(&self) -> &[EmergencySwitchSnapshotEntry] {
        &self.switches
    }
}

impl EmergencySwitchSnapshotEntry {
    /// The switch.
    pub fn switch(&self) -> EmergencySwitch {
        self.switch
    }

    /// Where it stands: its stored status, or the default one when nobody has voted on it.
    pub fn status(&self) -> &EmergencySwitchStatus {
        &self.status
    }

    /// What it does to the feature it gates at the time of the block that answered: allowed,
    /// paused until a time, or off.
    pub fn effect(&self) -> EmergencySwitchEffect {
        self.effect
    }
}

/// The query of the evonodes' flips of one emergency switch, in pro tx hash order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmergencySwitchFlipsQuery {
    /// The switch.
    pub switch: EmergencySwitch,
    /// The pro tx hash to start at, and whether its own flip is returned; `None` starts at
    /// the first flip.
    pub start_at: Option<([u8; 32], bool)>,
    /// The most flips to return; `None` asks for
    /// [`DEFAULT_EMERGENCY_SWITCH_FLIPS_LIMIT`].
    pub limit: Option<u16>,
}

impl EmergencySwitchFlipsQuery {
    /// The first page of the flips of `switch`.
    pub fn new(switch: EmergencySwitch) -> Self {
        EmergencySwitchFlipsQuery {
            switch,
            start_at: None,
            limit: None,
        }
    }

    /// The page after the flip of `pro_tx_hash`, the last one of the page before.
    pub fn after(mut self, pro_tx_hash: [u8; 32]) -> Self {
        self.start_at = Some((pro_tx_hash, false));
        self
    }

    /// At most `limit` flips.
    pub fn with_limit(mut self, limit: u16) -> Self {
        self.limit = Some(limit);
        self
    }
}

impl Query<GetEmergencySwitchFlipsRequest> for EmergencySwitchFlipsQuery {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<GetEmergencySwitchFlipsRequest, Error> {
        Ok(GetEmergencySwitchFlipsRequest {
            version: Some(get_emergency_switch_flips_request::Version::V0(
                GetEmergencySwitchFlipsRequestV0 {
                    switch_id: self.switch.id() as u32,
                    start_at_pro_tx_hash: self
                        .start_at
                        .map(|(pro_tx_hash, _)| pro_tx_hash.to_vec()),
                    start_at_included: self.start_at.is_some_and(|(_, included)| included),
                    limit: Some(self.limit.unwrap_or(DEFAULT_EMERGENCY_SWITCH_FLIPS_LIMIT) as u32),
                    prove: settings.prove,
                },
            )),
        })
    }
}

impl Query<GetEmergencySwitchFlipsRequest> for EmergencySwitch {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<GetEmergencySwitchFlipsRequest, Error> {
        EmergencySwitchFlipsQuery::new(*self).query(settings)
    }
}

impl Fetch for EmergencySwitchFlips {
    type Query = GetEmergencySwitchFlipsRequest;
    type Request = GetEmergencySwitchFlipsRequest;
}

impl Sdk {
    /// Where every emergency switch stands, as of the block that answers: fetches the
    /// [`EmergencySwitchStatuses`] with a proof and builds the [`EmergencySwitchSnapshot`] of
    /// the answer from its verified metadata ([`EmergencySwitchSnapshot::new`]). The switches
    /// listed are the answering block's, not those of the protocol version this SDK spoke
    /// when the read started.
    ///
    /// Fails on a network that does not serve emergency switches yet (protocol version 16).
    pub async fn emergency_switch_snapshot(&self) -> Result<EmergencySwitchSnapshot, Error> {
        let (statuses, metadata) =
            EmergencySwitchStatuses::fetch_with_metadata(self, EmergencySwitchStatusesQuery, None)
                .await?;
        EmergencySwitchSnapshot::new(statuses, &metadata)
    }

    /// The vote an evonode casts to flip `switch` (`flipped` true) or to withdraw its flip
    /// (`flipped` false), to be put with
    /// [`PutVote`](crate::platform::transition::vote::PutVote) and the evonode's voting key.
    /// The vote is free. Only an evonode's is accepted, a flip changes a limited number of
    /// times, and it is not withdrawn while the feature is paused; the network refuses a vote
    /// that breaks one of these, and the SDK does not repeat the checks.
    ///
    /// Fails on a network that does not run protocol version 16 yet, where the vote does not
    /// decode, and for a switch the network's protocol version does not have.
    pub async fn emergency_switch_vote(
        &self,
        switch: EmergencySwitch,
        flipped: bool,
    ) -> Result<Vote, Error> {
        self.require_protocol_version(
            EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION,
            "emergency switches",
        )
        .await?;
        // A switch this SDK knows from a later protocol version cannot be voted on yet: say
        // so here, where the network would refuse the vote after it was broadcast.
        if !switch.exists(self.version())? {
            return Err(Error::Generic(format!(
                "emergency switch {switch} does not exist at protocol version {}",
                self.version().protocol_version
            )));
        }
        Ok(Vote::EmergencySwitchVote(EmergencySwitchVote::new(
            switch, flipped,
        )))
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::SdkBuilder;

    fn flips_request(
        query: impl Query<GetEmergencySwitchFlipsRequest>,
    ) -> GetEmergencySwitchFlipsRequest {
        let request_settings = Default::default();
        query
            .query(&QuerySettings {
                request_settings: &request_settings,
                protocol_version: PlatformVersion::latest(),
                verified_protocol_version: PlatformVersion::latest().protocol_version,
                prove: true,
            })
            .expect("expected a request")
    }

    #[test]
    fn should_always_state_a_limit_so_the_proof_can_be_verified() {
        let request = flips_request(EmergencySwitch::KeyTypeBls12381);
        let Some(get_emergency_switch_flips_request::Version::V0(v0)) = request.version else {
            panic!("expected a version 0 request");
        };
        assert_eq!(v0.switch_id, 3);
        assert_eq!(v0.limit, Some(DEFAULT_EMERGENCY_SWITCH_FLIPS_LIMIT as u32));
        assert_eq!(v0.start_at_pro_tx_hash, None);
        assert!(v0.prove);

        let request = flips_request(
            EmergencySwitchFlipsQuery::new(EmergencySwitch::StopTransfersToCore)
                .after([4; 32])
                .with_limit(7),
        );
        let Some(get_emergency_switch_flips_request::Version::V0(v0)) = request.version else {
            panic!("expected a version 0 request");
        };
        assert_eq!(v0.start_at_pro_tx_hash, Some(vec![4; 32]));
        assert!(!v0.start_at_included);
        assert_eq!(v0.limit, Some(7));
    }

    #[tokio::test]
    async fn should_build_a_vote_once_the_network_runs_the_switches() {
        let sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("expected a mock sdk");
        assert_eq!(
            sdk.emergency_switch_vote(EmergencySwitch::StopTransfersToCore, true)
                .await
                .expect("expected a vote"),
            Vote::EmergencySwitchVote(EmergencySwitchVote::new(
                EmergencySwitch::StopTransfersToCore,
                true
            ))
        );
    }

    #[tokio::test]
    async fn should_read_the_default_status_of_a_switch_nobody_voted_on() {
        let mut sdk = Sdk::new_mock();
        let statuses = EmergencySwitchStatuses(
            [(
                EmergencySwitch::StopTransfersToCore,
                EmergencySwitchStatus::default()
                    .advance(1, 4, 1_800_000_000_000, PlatformVersion::latest())
                    .expect("advances"),
            )]
            .into(),
        );
        sdk.mock()
            .expect_fetch(EmergencySwitchStatusesQuery, Some(statuses.clone()))
            .await
            .expect("expected to set the expectation");
        let fetched = EmergencySwitchStatuses::fetch(&sdk, EmergencySwitchStatusesQuery)
            .await
            .expect("expected to fetch")
            .expect("expected the statuses");
        assert_eq!(fetched, statuses);
        assert!(fetched
            .status(EmergencySwitch::StopTransfersToCore)
            .blocks_at(1_800_000_000_000));
        assert_eq!(
            fetched.status(EmergencySwitch::KeyTypeBls12381),
            EmergencySwitchStatus::default()
        );
    }

    /// The review case: an SDK that starts below protocol version 16 and has not learned the
    /// network's version yet lists every switch of the block that answered, at its height and
    /// time.
    #[tokio::test]
    async fn should_list_the_answering_blocks_switches_before_the_sdk_learned_its_version() {
        let below = PlatformVersion::get(EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION - 1)
            .expect("the version before the initial one exists");
        let mut sdk = SdkBuilder::new_mock()
            .with_initial_version(below)
            .build()
            .expect("expected a mock sdk");
        assert!(EmergencySwitch::existing(sdk.version())
            .expect("a known version")
            .is_empty());
        let paused = EmergencySwitchStatus::default()
            .advance(1, 4, 1_800_000_000_000, PlatformVersion::latest())
            .expect("advances");
        sdk.mock()
            .set_response_protocol_version(PlatformVersion::latest().protocol_version)
            .set_response_height(1234)
            .set_response_time_ms(1_800_000_000_000);
        sdk.mock()
            .expect_fetch(
                EmergencySwitchStatusesQuery,
                Some(EmergencySwitchStatuses(
                    [(EmergencySwitch::StopTransfersToCore, paused.clone())].into(),
                )),
            )
            .await
            .expect("expected to set the expectation");

        let snapshot = sdk
            .emergency_switch_snapshot()
            .await
            .expect("expected a snapshot");

        assert_eq!(
            snapshot.protocol_version(),
            PlatformVersion::latest().protocol_version
        );
        assert_eq!(snapshot.block_height(), 1234);
        assert_eq!(snapshot.block_time_ms(), 1_800_000_000_000);
        let listed: Vec<_> = snapshot
            .switches()
            .iter()
            .map(|entry| entry.switch())
            .collect();
        assert_eq!(
            listed,
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version")
        );
        assert_eq!(snapshot.switches()[0].status(), &paused);
        assert_eq!(
            snapshot.switches()[0].effect(),
            paused.effect_at(1_800_000_000_000)
        );
    }
}

/// [`EmergencySwitchSnapshot::new`], which needs no SDK.
#[cfg(test)]
mod snapshot_tests {
    use super::*;

    /// The time of the block a status is advanced in, and of the block that answers, below.
    const BLOCK_TIME_MS: u64 = 1_800_000_000_000;

    fn metadata(protocol_version: u32, time_ms: u64) -> ResponseMetadata {
        ResponseMetadata {
            height: 1234,
            time_ms,
            protocol_version,
            ..Default::default()
        }
    }

    fn latest_metadata(time_ms: u64) -> ResponseMetadata {
        metadata(PlatformVersion::latest().protocol_version, time_ms)
    }

    /// The status of a switch a quarter of the evonodes flipped in a block of time
    /// [`BLOCK_TIME_MS`]: its first pause runs.
    fn paused_status() -> EmergencySwitchStatus {
        EmergencySwitchStatus::default()
            .advance(1, 4, BLOCK_TIME_MS, PlatformVersion::latest())
            .expect("advances")
    }

    /// The status of a switch two thirds paused for ten days and three quarters turned off a
    /// block later, while that pause had not ended; and the time of that block.
    fn off_status() -> (EmergencySwitchStatus, u64) {
        let off_at = BLOCK_TIME_MS + 1;
        let status = EmergencySwitchStatus::default()
            .advance(2, 3, BLOCK_TIME_MS, PlatformVersion::latest())
            .and_then(|paused| paused.advance(3, 4, off_at, PlatformVersion::latest()))
            .expect("advances");
        (status, off_at)
    }

    fn snapshot_of(
        switch: EmergencySwitch,
        status: &EmergencySwitchStatus,
        time_ms: u64,
    ) -> EmergencySwitchSnapshot {
        EmergencySwitchSnapshot::new(
            Some(EmergencySwitchStatuses([(switch, status.clone())].into())),
            &latest_metadata(time_ms),
        )
        .expect("a known version")
    }

    fn entry(
        snapshot: &EmergencySwitchSnapshot,
        switch: EmergencySwitch,
    ) -> &EmergencySwitchSnapshotEntry {
        snapshot
            .switches()
            .iter()
            .find(|entry| entry.switch() == switch)
            .expect("the switch is listed")
    }

    fn listed(snapshot: &EmergencySwitchSnapshot) -> Vec<EmergencySwitch> {
        snapshot
            .switches()
            .iter()
            .map(EmergencySwitchSnapshotEntry::switch)
            .collect()
    }

    #[test]
    fn should_list_every_existing_switch_at_its_default_when_nothing_is_stored() {
        let snapshot = EmergencySwitchSnapshot::new(None, &latest_metadata(BLOCK_TIME_MS))
            .expect("a known version");
        assert_eq!(
            snapshot.protocol_version(),
            PlatformVersion::latest().protocol_version
        );
        assert_eq!(snapshot.block_height(), 1234);
        assert_eq!(snapshot.block_time_ms(), BLOCK_TIME_MS);
        assert_eq!(
            listed(&snapshot),
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version")
        );
        for entry in snapshot.switches() {
            assert_eq!(entry.status(), &EmergencySwitchStatus::default());
            assert_eq!(entry.effect(), EmergencySwitchEffect::Allowed);
        }
    }

    #[test]
    fn should_keep_a_stored_status_and_default_the_others() {
        let status = paused_status();
        let snapshot = snapshot_of(EmergencySwitch::ShieldedPools, &status, BLOCK_TIME_MS);
        assert_eq!(
            listed(&snapshot),
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version")
        );
        for entry in snapshot.switches() {
            if entry.switch() == EmergencySwitch::ShieldedPools {
                assert_eq!(entry.status(), &status);
            } else {
                assert_eq!(entry.status(), &EmergencySwitchStatus::default());
            }
        }
    }

    #[test]
    fn should_decide_a_pause_at_the_answering_blocks_time() {
        let status = paused_status();
        let until_ms = status
            .paused_until_ms()
            .expect("a quarter of the evonodes pauses the switch");
        let effect_at = |time_ms: u64| {
            entry(
                &snapshot_of(EmergencySwitch::StopTransfersToCore, &status, time_ms),
                EmergencySwitch::StopTransfersToCore,
            )
            .effect()
        };
        assert_eq!(
            effect_at(BLOCK_TIME_MS),
            EmergencySwitchEffect::Paused { until_ms }
        );
        assert_eq!(
            effect_at(until_ms - 1),
            EmergencySwitchEffect::Paused { until_ms }
        );
        // The feature resumes in the first block at or past the pause's end.
        assert_eq!(effect_at(until_ms), EmergencySwitchEffect::Allowed);
    }

    #[test]
    fn should_say_off_while_the_pause_before_it_has_not_ended() {
        let (status, off_at) = off_status();
        assert!(status.is_paused_at(off_at));
        let snapshot = snapshot_of(EmergencySwitch::StopTransfersToCore, &status, off_at);
        assert_eq!(
            entry(&snapshot, EmergencySwitch::StopTransfersToCore).effect(),
            EmergencySwitchEffect::Off { since_ms: off_at }
        );
    }

    /// The list follows the answering block's version, whatever version anyone else speaks:
    /// none below protocol version 16, every switch at the latest version.
    #[test]
    fn should_list_the_switches_of_the_answering_blocks_protocol_version() {
        let below = EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION - 1;
        let before = EmergencySwitchSnapshot::new(None, &metadata(below, BLOCK_TIME_MS))
            .expect("a known version");
        assert_eq!(before.protocol_version(), below);
        assert!(before.switches().is_empty());

        let latest = EmergencySwitchSnapshot::new(None, &latest_metadata(BLOCK_TIME_MS))
            .expect("a known version");
        assert_eq!(
            listed(&latest),
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version")
        );
    }

    #[test]
    fn should_read_a_protocol_version_newer_than_this_sdk_knows_at_the_latest() {
        let newer = PlatformVersion::latest().protocol_version + 1;
        let snapshot = EmergencySwitchSnapshot::new(None, &metadata(newer, BLOCK_TIME_MS))
            .expect("read at the latest version");
        assert_eq!(snapshot.protocol_version(), newer);
        assert_eq!(
            listed(&snapshot),
            EmergencySwitch::existing(PlatformVersion::latest()).expect("a known version")
        );
    }

    #[test]
    fn should_refuse_metadata_that_names_no_protocol_version() {
        assert!(matches!(
            EmergencySwitchSnapshot::new(None, &metadata(0, BLOCK_TIME_MS)),
            Err(Error::InvalidProvedResponse(_))
        ));
    }
}
