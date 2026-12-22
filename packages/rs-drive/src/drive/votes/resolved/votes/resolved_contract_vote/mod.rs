use dpp::identifier::Identifier;
use dpp::smart_contract::poll::{ContractPoll, StoredContractVote};
use dpp::voting::votes::contract_vote::ContractVote;

/// A vote in a poll about a contract as the execution layer handles it: the vote itself plus what
/// validation read, the poll and the vote it replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedContractVote {
    /// The poll voted in.
    pub poll_id: Identifier,
    /// The poll as it is stored.
    pub poll: ContractPoll,
    /// Whether the evonode is in favour, or withdraws its earlier vote.
    pub in_favour: bool,
    /// The vote of the evonode this one replaces.
    pub previous: Option<StoredContractVote>,
}

impl From<ResolvedContractVote> for ContractVote {
    fn from(value: ResolvedContractVote) -> Self {
        ContractVote::new(value.poll_id, value.in_favour)
    }
}
