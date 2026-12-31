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
//! - [`Sdk::stopped_key_types`] gives the identity key types a switch stops, for a client that
//!   picks its signing key itself: [`StoppedKeyTypes`].

use crate::platform::{Fetch, Query, QuerySettings};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_emergency_switch_flips_request::GetEmergencySwitchFlipsRequestV0;
use dapi_grpc::platform::v0::get_emergency_switches_request::GetEmergencySwitchesRequestV0;
use dapi_grpc::platform::v0::{
    get_emergency_switch_flips_request, get_emergency_switches_request,
    GetEmergencySwitchFlipsRequest, GetEmergencySwitchesRequest, ResponseMetadata,
};
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::identity::KeyType;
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
use rs_dapi_client::RequestSettings;
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use web_time::Instant;

/// How many flips a page holds when the query states no limit. A proof is verified against the
/// limit it was made with, so the SDK always states one; this is the default query limit of a
/// node.
pub const DEFAULT_EMERGENCY_SWITCH_FLIPS_LIMIT: u16 = 100;

/// How many more times the read of the switches that follows a refusal is tried when it
/// fails. The caller gets its refusal only after that read, and the read is best effort (the
/// next refusal reads again), so it does not spend the SDK's whole retry budget on nodes
/// that do not answer: at the default request timeout, two tries end within 20 seconds.
const READ_AFTER_REFUSAL_RETRIES: usize = 1;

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

    /// The identity key types a switch stops at the time of the block that answered.
    pub fn stopped_key_types(&self) -> StoppedKeyTypes {
        self.stopped_key_types_at(self.block_time_ms)
    }

    /// The identity key types a switch stops in a block of time `time_ms`, by the statuses of
    /// this snapshot.
    fn stopped_key_types_at(&self, time_ms: TimestampMillis) -> StoppedKeyTypes {
        StoppedKeyTypes::new(KeyType::all_key_types().into_iter().filter(|key_type| {
            let switch = EmergencySwitch::for_key_type(*key_type);
            self.switches
                .iter()
                .any(|entry| entry.switch == switch && entry.status.blocks_at(time_ms))
        }))
    }
}

/// The identity key types an emergency switch stops: Platform refuses a state transition
/// signed with a key of one of them, without charging for it.
///
/// A client that picks its signing key itself takes a key of one of these types only when no
/// key of another type can sign, so an identity that also holds a key of another type signs
/// with that one. The rules that pick a key take this from their caller and read nothing:
/// [`Sdk::stopped_key_types`] gives what the SDK knows, and
/// [`EmergencySwitchSnapshot::stopped_key_types`] what a snapshot the caller fetched says.
/// The default stops no key type. Two values that stop the same key types are equal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoppedKeyTypes(BTreeSet<KeyType>);

impl StoppedKeyTypes {
    /// These key types, stopped, in any order and named once or more.
    pub fn new(stopped: impl IntoIterator<Item = KeyType>) -> Self {
        StoppedKeyTypes(stopped.into_iter().collect())
    }

    /// No key type stopped.
    pub fn none() -> Self {
        StoppedKeyTypes::default()
    }

    /// Whether a switch stops keys of `key_type`.
    pub fn contains(&self, key_type: KeyType) -> bool {
        self.0.contains(&key_type)
    }

    /// Whether no key type is stopped.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Where the emergency switches stood when the SDK last read them
/// ([`Sdk::emergency_switch_snapshot`]), and when that was: what [`Sdk::stopped_key_types`]
/// answers from. Empty until the first read.
#[derive(Debug, Default)]
pub(crate) struct LastSwitchesRead(Mutex<Option<(EmergencySwitchSnapshot, Instant)>>);

impl LastSwitchesRead {
    /// Keeps `snapshot`, read just now, unless a snapshot of a later block is held.
    fn keep(&self, snapshot: EmergencySwitchSnapshot) {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if held
            .as_ref()
            .is_none_or(|(kept, _)| kept.block_height <= snapshot.block_height)
        {
            *held = Some((snapshot, Instant::now()));
        }
    }

    /// The snapshot held: the one of the latest block read so far.
    fn latest(&self) -> Option<EmergencySwitchSnapshot> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.as_ref().map(|(snapshot, _)| snapshot.clone())
    }

    /// The key types stopped now, by the snapshot held. The chain's time now is taken as the
    /// block time of the snapshot plus the time passed since it was read, on a monotonic
    /// clock, so a pause ends here without another read, whatever the wall clock says.
    fn stopped_key_types(&self) -> StoppedKeyTypes {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.as_ref()
            .map(|(snapshot, read_at)| {
                let passed_ms = u64::try_from(read_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                snapshot.stopped_key_types_at(snapshot.block_time_ms.saturating_add(passed_ms))
            })
            .unwrap_or_default()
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
    ///
    /// The SDK keeps the snapshot of the latest block it read this way, for
    /// [`Sdk::stopped_key_types`].
    pub async fn emergency_switch_snapshot(&self) -> Result<EmergencySwitchSnapshot, Error> {
        self.read_emergency_switches(None).await
    }

    /// [`Self::emergency_switch_snapshot`], under the caller's request `settings` (the SDK's
    /// own when `None`).
    async fn read_emergency_switches(
        &self,
        settings: Option<RequestSettings>,
    ) -> Result<EmergencySwitchSnapshot, Error> {
        let (statuses, metadata) = EmergencySwitchStatuses::fetch_with_metadata(
            self,
            EmergencySwitchStatusesQuery,
            settings,
        )
        .await?;
        let snapshot = EmergencySwitchSnapshot::new(statuses, &metadata)?;
        self.last_switches_read.keep(snapshot.clone());
        Ok(snapshot)
    }

    /// Where every emergency switch stands, by the latest block this SDK has read them at:
    /// reads them now ([`Self::emergency_switch_snapshot`]) and answers with the snapshot of
    /// the latest block among this read and every earlier one, by this SDK or a clone of it.
    /// A node may serve a read from a block before one this SDK has already seen, and what a
    /// switch latched in the later block (off, or a pause tier fired) still stands: a caller
    /// that must not act on older evidence than it has reads the switches this way.
    pub(crate) async fn latest_emergency_switch_snapshot(
        &self,
    ) -> Result<EmergencySwitchSnapshot, Error> {
        let read = self.emergency_switch_snapshot().await?;
        Ok(self
            .last_switches_read
            .latest()
            .filter(|kept| kept.block_height() > read.block_height())
            .unwrap_or(read))
    }

    /// The identity key types an emergency switch stops now, as far as this SDK knows, for
    /// the rules that pick a signing key (as
    /// [`update_signing_key`](crate::platform::transition::update_identity::update_signing_key)
    /// does). It reads nothing.
    ///
    /// The SDK knows of none until it has read where the switches stand
    /// ([`Sdk::emergency_switch_snapshot`]). It does not read them before each state
    /// transition: it reads them, with a proof, when a node refuses the broadcast of a state
    /// transition by the switch of a key type. From a read on, this answers from it: a key
    /// type that is off stays stopped, and a paused one until its pause ends, by the block
    /// time of the read and the time passed since. Every such refusal reads again, so a
    /// switch flipped later, or a pause made longer, costs one more refused state
    /// transition. So does a pause this SDK counts as ended before the nodes do: check tx
    /// decides a pause at the time of the last block, which stands still while no block is
    /// committed. What the refusal claims is not used: only the proved read is.
    ///
    /// A refusal that arrives in the result the SDK waits for, by a switch that flipped after
    /// check tx took the state transition, is returned to the caller and reads nothing. The
    /// next state transition signed with that key type is refused at its broadcast, and the
    /// SDK reads after that one.
    ///
    /// The first state transition signed with a key of a stopped type is therefore still
    /// refused, in each run of a client that has not read the switches itself. The refusal
    /// is not charged. The same call made again picks another key when the read that
    /// followed the refused broadcast succeeded and the signer holds another key that may
    /// sign the operation, of a type that is not stopped; when the read failed, the call may
    /// be refused again, and the SDK then reads again. An SDK that does not verify proofs
    /// does not make the read, which is a proved one, so a refusal teaches it no stopped
    /// type. Clones of an SDK share what was read.
    pub fn stopped_key_types(&self) -> StoppedKeyTypes {
        self.last_switches_read.stopped_key_types()
    }

    /// Reads where the emergency switches stand when `error`, the failure of a broadcast, is
    /// a refusal by the switch of a key type, for [`Sdk::stopped_key_types`]. A refusal by
    /// another switch reads nothing: no other key would be accepted. A read that fails is
    /// dropped, and the next such refusal reads again. The wait for a result does not call
    /// this, so its errors and its time limit do not depend on another request.
    ///
    /// An SDK that does not verify proofs ([`SdkBuilder::with_proofs`](crate::SdkBuilder::with_proofs)`(false)`)
    /// reads nothing: the read is a proved one, which such an SDK cannot make, and a node
    /// that answers it without a proof must not be taken for a faulty one.
    pub(crate) async fn read_switches_after_refusal(&self, error: &Error) {
        if !self.prove() {
            return;
        }
        let Some(ConsensusError::StateError(
            StateError::StateTransitionRefusedByEmergencySwitchError(refusal),
        )) = error.consensus_error()
        else {
            return;
        };
        let gates_a_key_type = KeyType::all_key_types()
            .into_iter()
            .any(|key_type| EmergencySwitch::for_key_type(key_type) == refusal.switch());
        if !gates_a_key_type {
            return;
        }
        let settings = RequestSettings {
            retries: Some(READ_AFTER_REFUSAL_RETRIES),
            ..Default::default()
        };
        if let Err(error) = self.read_emergency_switches(Some(settings)).await {
            tracing::warn!(%error, "could not read the emergency switches after a refusal");
        }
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
    use crate::platform::transition::broadcast::{default_wait_request, BroadcastStateTransition};
    use crate::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
    use crate::platform::transition::put_settings::PutSettings;
    use crate::SdkBuilder;
    use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
        self, wait_for_state_transition_result_response_v1, WaitForStateTransitionResultResponseV1,
    };
    use dapi_grpc::platform::v0::WaitForStateTransitionResultResponse;
    use dpp::consensus::state::emergency_switch::state_transition_refused_by_emergency_switch_error::StateTransitionRefusedByEmergencySwitchError;
    use dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::StateTransition;
    use dapi_grpc::tonic::{metadata::MetadataValue, Status};
    use rs_dapi_client::transport::TransportError;
    use rs_dapi_client::{DapiClientError, ExecutionError, ExecutionResponse};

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

    /// A mock SDK whose next read of the switches answers, in a block of time `time_ms`, that
    /// a quarter of the evonodes flipped `switch` in that block: its one hour pause runs.
    async fn sdk_answering_a_pause_of(switch: EmergencySwitch, time_ms: u64) -> Sdk {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("expected a mock sdk");
        let paused = EmergencySwitchStatus::default()
            .advance(1, 4, time_ms, PlatformVersion::latest())
            .expect("advances");
        sdk.mock()
            .set_response_height(1234)
            .set_response_time_ms(time_ms);
        sdk.mock()
            .expect_fetch(
                EmergencySwitchStatusesQuery,
                Some(EmergencySwitchStatuses([(switch, paused)].into())),
            )
            .await
            .expect("expected to set the expectation");
        sdk
    }

    fn switch_refusal(switch: EmergencySwitch) -> ConsensusError {
        StateTransitionRefusedByEmergencySwitchError::new(switch, Some(1_800_003_600_000)).into()
    }

    fn refusal_by(switch: EmergencySwitch) -> Error {
        switch_refusal(switch).into()
    }

    /// Nothing is read, and no key type is stopped, until a node refuses a state transition
    /// by the switch of a key type; the read that follows says which key types are stopped.
    /// A clone of the SDK shares it.
    #[tokio::test]
    async fn should_read_the_switches_once_a_node_refuses_by_the_switch_of_a_key_type() {
        let sdk =
            sdk_answering_a_pause_of(EmergencySwitch::KeyTypeEcdsaSecp256k1, 1_800_000_000_000)
                .await;
        assert!(sdk.stopped_key_types().is_empty());

        sdk.read_switches_after_refusal(&refusal_by(EmergencySwitch::KeyTypeEcdsaSecp256k1))
            .await;

        let stopped = sdk.clone().stopped_key_types();
        assert_eq!(stopped, StoppedKeyTypes::new([KeyType::ECDSA_SECP256K1]));
        assert!(stopped.contains(KeyType::ECDSA_SECP256K1));
        assert!(!stopped.contains(KeyType::ML_DSA_65));
    }

    /// A refusal by a switch that gates no key type, and a failure that is no refusal by a
    /// switch, read nothing: the mock would answer the read, and nothing was kept.
    #[tokio::test]
    async fn should_not_read_the_switches_for_another_refusal() {
        let sdk =
            sdk_answering_a_pause_of(EmergencySwitch::KeyTypeEcdsaSecp256k1, 1_800_000_000_000)
                .await;
        for failure in [
            refusal_by(EmergencySwitch::StopTransfersToCore),
            Error::Generic("the node is busy".to_string()),
        ] {
            sdk.read_switches_after_refusal(&failure).await;
            assert!(sdk.stopped_key_types().is_empty(), "{failure:?}");
        }
    }

    /// A read that fails is dropped: the refusal stays the caller's result, and nothing is
    /// stopped.
    #[tokio::test]
    async fn should_stop_nothing_when_the_read_after_a_refusal_fails() {
        let sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("expected a mock sdk");
        sdk.read_switches_after_refusal(&refusal_by(EmergencySwitch::KeyTypeEcdsaSecp256k1))
            .await;
        assert!(sdk.stopped_key_types().is_empty());
    }

    fn credit_transfer() -> StateTransition {
        StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
            IdentityCreditTransferTransitionV0 {
                amount: 11,
                ..Default::default()
            },
        ))
    }

    /// How many times `sdk` has asked a node where the switches stand.
    async fn reads_of_the_switches(sdk: &Sdk) -> usize {
        let request = EmergencySwitchStatusesQuery
            .query(&QuerySettings {
                request_settings: &RequestSettings::default(),
                protocol_version: sdk.version(),
                verified_protocol_version: 0,
                prove: true,
            })
            .expect("expected a request");
        sdk.mock_dapi().lock().await.request_count(&request)
    }

    /// The node that takes the broadcast refuses it by the switch of a key type: the
    /// broadcast itself reads the switches, once, and gives the refusal back.
    #[tokio::test]
    async fn should_read_the_switches_when_the_broadcast_is_refused() {
        let sdk =
            sdk_answering_a_pause_of(EmergencySwitch::KeyTypeEcdsaSecp256k1, 1_800_000_000_000)
                .await;
        let transition = credit_transfer();
        let refusal = switch_refusal(EmergencySwitch::KeyTypeEcdsaSecp256k1);
        let mut status = Status::invalid_argument("refused by an emergency switch");
        status.metadata_mut().insert_bin(
            "dash-serialized-consensus-error-bin",
            MetadataValue::from_bytes(
                &refusal
                    .serialize_to_bytes_with_platform_version(sdk.version())
                    .expect("expected the refusal to serialize"),
            ),
        );
        sdk.mock_dapi()
            .lock()
            .await
            .expect(
                &transition
                    .broadcast_request_for_state_transition()
                    .expect("expected a request"),
                &Err(ExecutionError {
                    inner: DapiClientError::Transport(TransportError::Grpc(status)),
                    possibly_accepted: false,
                    address: None,
                    retries: 0,
                }),
            )
            .expect("expected to set the expectation");

        let failure = transition
            .broadcast(&sdk, None)
            .await
            .expect_err("expected the refusal");

        assert_eq!(failure.consensus_error(), Some(&refusal), "{failure:?}");
        assert_eq!(reads_of_the_switches(&sdk).await, 1);
        assert_eq!(
            sdk.stopped_key_types(),
            StoppedKeyTypes::new([KeyType::ECDSA_SECP256K1])
        );
    }

    /// The refusal can also come in the result the SDK waits for, when the switch flipped
    /// after check tx took the state transition. The wait gives it back and sends nothing
    /// else: the mock would answer a read of the switches, and none was made.
    #[tokio::test]
    async fn should_not_read_the_switches_when_the_awaited_result_is_such_a_refusal() {
        let sdk =
            sdk_answering_a_pause_of(EmergencySwitch::KeyTypeEcdsaSecp256k1, 1_800_000_000_000)
                .await;
        let transition = credit_transfer();
        let refusal = switch_refusal(EmergencySwitch::KeyTypeEcdsaSecp256k1);
        // From protocol version 16 the wait is version 1
        let result = WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V1(
                WaitForStateTransitionResultResponseV1 {
                    result: Some(wait_for_state_transition_result_response_v1::Result::Error(
                        wait_for_state_transition_result_response_v1::Error {
                            code: 41400,
                            message: "refused by an emergency switch".to_string(),
                            data: refusal
                                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                                .expect("expected the refusal to serialize"),
                            item_index: None,
                        },
                    )),
                    metadata: Some(ResponseMetadata::default()),
                    ..Default::default()
                },
            )),
        };
        let wait_request = default_wait_request(
            transition
                .transaction_id()
                .expect("expected a transaction id"),
            sdk.version(),
        );
        sdk.mock_dapi()
            .lock()
            .await
            .expect(
                &wait_request,
                &Ok(ExecutionResponse {
                    inner: result,
                    address: "http://127.0.0.1:9000".parse().expect("an address"),
                    retries: 0,
                }),
            )
            .expect("expected to set the expectation");
        assert!(sdk.stopped_key_types().is_empty());

        let failure = transition
            .wait_for_outcome(
                &sdk,
                StateTransitionProofGuarantee::AffectedState,
                Some(PutSettings {
                    request_settings: RequestSettings {
                        retries: Some(0),
                        ..Default::default()
                    },
                    wait_timeout: Some(std::time::Duration::from_secs(5)),
                    ..Default::default()
                }),
            )
            .await
            .expect_err("expected the refusal");
        // A credit transfer's refusal stays unconfirmed, as after a combined broadcast and
        // wait, with the node's refusal inside
        assert!(
            failure.is_state_transition_result_unconfirmed(),
            "{failure:?}"
        );
        assert!(
            matches!(
                &failure,
                Error::StateTransitionResultUnconfirmed(inner)
                    if matches!(inner.as_ref(), Error::StateTransitionBroadcastError(reported)
                        if reported.cause.as_ref() == Some(&refusal))
            ),
            "{failure:?}"
        );
        assert_eq!(reads_of_the_switches(&sdk).await, 0);
        assert_eq!(sdk.mock_dapi().lock().await.request_count(&wait_request), 1);
        assert!(sdk.stopped_key_types().is_empty());
    }

    /// An SDK that does not verify proofs cannot make the proved read, so it does not try:
    /// the mock would answer the read, and nothing was kept.
    #[tokio::test]
    async fn should_not_read_the_switches_on_an_sdk_that_does_not_verify_proofs() {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_proofs(false)
            .build()
            .expect("expected a mock sdk");
        sdk.mock()
            .expect_fetch(
                EmergencySwitchStatusesQuery,
                Some(EmergencySwitchStatuses(
                    [(
                        EmergencySwitch::KeyTypeEcdsaSecp256k1,
                        EmergencySwitchStatus::default()
                            .advance(1, 4, 1_800_000_000_000, PlatformVersion::latest())
                            .expect("advances"),
                    )]
                    .into(),
                )),
            )
            .await
            .expect("expected to set the expectation");
        sdk.read_switches_after_refusal(&refusal_by(EmergencySwitch::KeyTypeEcdsaSecp256k1))
            .await;
        assert!(sdk.stopped_key_types().is_empty());
    }

    /// A snapshot the caller reads itself is remembered too, and a snapshot of an earlier
    /// block does not replace one of a later block.
    #[tokio::test]
    async fn should_answer_from_the_latest_block_read() {
        let sdk =
            sdk_answering_a_pause_of(EmergencySwitch::KeyTypeMlDsa44, 1_800_000_000_000).await;
        let read = sdk.emergency_switch_snapshot().await.expect("a snapshot");
        assert_eq!(
            sdk.stopped_key_types(),
            StoppedKeyTypes::new([KeyType::ML_DSA_44])
        );
        assert_eq!(sdk.stopped_key_types(), read.stopped_key_types());

        assert_eq!(read.block_height(), 1234);
        let earlier = EmergencySwitchSnapshot::new(
            None,
            &ResponseMetadata {
                height: 1233,
                time_ms: 1_799_999_999_000,
                protocol_version: PlatformVersion::latest().protocol_version,
                ..Default::default()
            },
        )
        .expect("a known version");
        sdk.last_switches_read.keep(earlier);
        assert_eq!(
            sdk.stopped_key_types(),
            StoppedKeyTypes::new([KeyType::ML_DSA_44])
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

    /// A paused key type is stopped until the block time its pause ends at, and from that
    /// time on it is not; one that is off stays stopped. A switch that gates no key type
    /// stops none, and neither does a snapshot of a protocol version without switches.
    #[test]
    fn should_stop_a_paused_key_type_until_its_pause_ends_and_an_off_one_for_good() {
        let paused = paused_status();
        let until_ms = paused.paused_until_ms().expect("a pause runs");
        let snapshot = snapshot_of(EmergencySwitch::KeyTypeMlDsa65, &paused, BLOCK_TIME_MS);
        let ml_dsa_65 = StoppedKeyTypes::new([KeyType::ML_DSA_65]);
        assert_eq!(snapshot.stopped_key_types(), ml_dsa_65);
        assert_eq!(snapshot.stopped_key_types_at(until_ms - 1), ml_dsa_65);
        assert!(snapshot.stopped_key_types_at(until_ms).is_empty());

        let (off, off_at) = off_status();
        let snapshot = snapshot_of(EmergencySwitch::KeyTypeMlDsa65, &off, off_at);
        assert_eq!(snapshot.stopped_key_types_at(u64::MAX), ml_dsa_65);

        let snapshot = snapshot_of(EmergencySwitch::StopTransfersToCore, &paused, BLOCK_TIME_MS);
        assert!(snapshot.stopped_key_types().is_empty());

        let below = EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION - 1;
        let before_switches = EmergencySwitchSnapshot::new(
            Some(EmergencySwitchStatuses(
                [(EmergencySwitch::KeyTypeMlDsa65, paused)].into(),
            )),
            &metadata(below, BLOCK_TIME_MS),
        )
        .expect("a known version");
        assert!(before_switches.stopped_key_types().is_empty());
    }

    /// The stopped key types are a set: the order they are named in, and naming one twice,
    /// change nothing.
    #[test]
    fn should_hold_the_stopped_key_types_as_a_set() {
        let stopped = StoppedKeyTypes::new([
            KeyType::ML_DSA_65,
            KeyType::ECDSA_SECP256K1,
            KeyType::ML_DSA_65,
        ]);
        assert_eq!(
            stopped,
            StoppedKeyTypes::new([KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65])
        );
        assert!(stopped.contains(KeyType::ML_DSA_65));
        assert!(!stopped.contains(KeyType::ML_DSA_44));
    }

    /// What the SDK keeps is read against the chain's time now: the block time of the read
    /// plus the time passed since, so a pause that ended meanwhile no longer stops its type.
    #[test]
    fn should_end_a_kept_pause_by_the_time_passed_since_the_read() {
        let paused = paused_status();
        let until_ms = paused.paused_until_ms().expect("a pause runs");
        let kept = LastSwitchesRead::default();
        assert!(kept.stopped_key_types().is_empty());

        kept.keep(snapshot_of(
            EmergencySwitch::KeyTypeEcdsaSecp256k1,
            &paused,
            BLOCK_TIME_MS,
        ));
        assert_eq!(
            kept.stopped_key_types(),
            StoppedKeyTypes::new([KeyType::ECDSA_SECP256K1])
        );

        // Read in the pause's last millisecond: a few milliseconds later it has ended.
        kept.keep(snapshot_of(
            EmergencySwitch::KeyTypeEcdsaSecp256k1,
            &paused,
            until_ms - 1,
        ));
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(kept.stopped_key_types().is_empty());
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
