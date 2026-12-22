use crate::version::dpp_versions::dpp_voting_versions::v4::VOTING_VERSION_V4;
use crate::version::dpp_versions::dpp_voting_versions::DPPVotingVersions;

/// Voting versions 5. Introduced in protocol version 17 with smart contracts: the evonodes
/// report the versions of contracts they are ready to run, and act against contracts. The list
/// of the emergency switches gains `SmartContracts` (`emergency_switches` 1).
pub const VOTING_VERSION_V5: DPPVotingVersions = DPPVotingVersions {
    contract_polls: Some(0),
    emergency_switches: Some(1),
    ..VOTING_VERSION_V4
};
