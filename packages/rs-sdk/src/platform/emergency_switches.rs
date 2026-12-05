//! Emergency switches (protocol version 16): off switches for single Platform features, each
//! defined in code and flipped by the evonodes.
//!
//! - [`EmergencySwitchStatuses`] is fetched with [`EmergencySwitchStatusesQuery`]: where each
//!   switch stands.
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
    GetEmergencySwitchFlipsRequest, GetEmergencySwitchesRequest,
};
use dpp::version::feature_initial_protocol_versions::EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION;
pub use dpp::voting::emergency_switch::{
    EmergencySwitch, EmergencySwitchFlip, EmergencySwitchStatus, EvonodeEmergencySwitchFlip,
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
    use dpp::version::PlatformVersion;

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
}
