use versioned_feature_core::{FeatureVersion, OptionalFeatureVersion};

pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;

#[derive(Clone, Debug, Default)]
pub struct DPPVotingVersions {
    pub default_vote_poll_time_duration_mainnet_ms: u64,
    pub default_vote_poll_time_duration_test_network_ms: u64,
    pub contested_document_vote_poll_stored_info_version: FeatureVersion,
    /// The stored info of a yes/no poll. `None` (not active) before protocol version 15.
    pub yes_no_vote_poll_stored_info_version: OptionalFeatureVersion,
    /// How a yes/no poll's id is derived (`YesNoVotePoll::unique_id`). The id keys the poll's
    /// stored trees and its end date index entry, and names its prefunded balance. `None` (not
    /// active) before protocol version 15.
    pub yes_no_vote_poll_id: OptionalFeatureVersion,
    /// The rules a yes/no poll's parameters must meet (`YesNoVotePoll::validate_parameters`).
    /// `None` (not active) before protocol version 15.
    pub yes_no_vote_poll_parameters: OptionalFeatureVersion,
    /// How a yes/no poll is decided: its required voting power and whether it passes
    /// (`YesNoVotePoll::required_voting_power` and `YesNoVotePoll::passes`). `None` (not
    /// active) before protocol version 15.
    pub yes_no_vote_poll_decision: OptionalFeatureVersion,
    /// How a decision proposal's yes/no poll is read from the proposal, and its fund and end
    /// date judged (`decision_proposal::DecisionProposal`). `None` (not active) before protocol
    /// version 15.
    pub decision_proposal_vote_poll: OptionalFeatureVersion,
    /// Which emergency switches exist (`EmergencySwitch::existing`). `None` (no switch exists)
    /// before protocol version 16.
    pub emergency_switches: OptionalFeatureVersion,
    /// The rule that advances an emergency switch's status from the share of the evonodes that
    /// flipped it (`EmergencySwitchStatus::advance`). `None` (not active) before protocol
    /// version 16.
    pub emergency_switch_status_advance: OptionalFeatureVersion,
    /// How a poll about a contract is identified and decided (`ContractPollSubject::poll_id`
    /// and `ContractPollSubject::required_votes`). `None` (no such poll exists) before protocol
    /// version 17.
    pub contract_polls: OptionalFeatureVersion,
}
