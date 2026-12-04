use crate::version::dpp_versions::dpp_voting_versions::v3::VOTING_VERSION_V3;
use crate::version::dpp_versions::dpp_voting_versions::DPPVotingVersions;

/// Voting versions 4. Introduced in protocol version 16 with the emergency switches: the list
/// of the switches that exist and the rule that advances a switch's status are `Some(0)`
/// (`None`, not active, in every earlier table). Everything else matches `VOTING_VERSION_V3`.
pub const VOTING_VERSION_V4: DPPVotingVersions = DPPVotingVersions {
    emergency_switches: Some(0),
    emergency_switch_status_advance: Some(0),
    ..VOTING_VERSION_V3
};
