use dpp::voting::emergency_switch::EmergencySwitch;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;

/// A vote on an emergency switch as the execution layer handles it: the vote itself (the
/// switch and whether the evonode has it flipped) plus what validation learned from the state,
/// how many times the evonode had changed its flip of the switch before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedEmergencySwitchVote {
    /// The switch voted on.
    pub switch: EmergencySwitch,
    /// Whether the evonode has the switch flipped after this vote.
    pub flipped: bool,
    /// How many times the evonode had changed its flip of this switch before this vote. `0`
    /// for a first vote, and whenever validation was skipped.
    pub previous_changes: u16,
}

impl From<ResolvedEmergencySwitchVote> for EmergencySwitchVote {
    fn from(value: ResolvedEmergencySwitchVote) -> Self {
        EmergencySwitchVote::new(value.switch, value.flipped)
    }
}
