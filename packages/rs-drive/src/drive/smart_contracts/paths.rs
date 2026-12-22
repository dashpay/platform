//! Where Drive keeps what belongs to contracts with code (protocol version 17).
//!
//! What describes one contract is below the contract itself, in its other tree. A contract
//! without code has none of it:
//!
//! ```text
//! DataContractDocuments
//! |- <contract id>
//!    |- Other [key: 2]
//!       |- State [key: 160]: serialized ContractExecutionState
//!       |- Executable [key: 168]
//!          |- Jobs [key: "j"]
//!          |  |- <job id>: serialized ContractJob
//!          |- Modules [key: "m"]
//!          |  |- <sha256 of the module>: the module
//!          |- Receipts [key: "r"]
//!          |  |- <receipt id>: serialized ContractReceipt
//!          |- Versions [key: "v"]
//!             |- <version, u32 big endian>: serialized ContractVersion
//! ```
//!
//! What holds value or is looked up across contracts is below a root tree of its own, whose sum
//! is every credit contracts hold:
//!
//! ```text
//! SmartContracts
//! |- Due activations [key: "a"]
//! |  |- <time, u64 big endian><contract id>: empty
//! |- Credits [key: "c"]
//! |  |- <contract id>
//! |     |- <bucket>: credits
//! |- Poll deadlines [key: "e"]
//! |  |- <time, u64 big endian><poll id>: empty
//! |- Action polls by votes [key: "g"]
//! |  |- <votes in favour, u32 big endian><poll id>: empty
//! |- Due jobs [key: "j"]
//! |  |- <time, u64 big endian><contract id><job id>: empty
//! |- Wiped credits [key: "o"]
//! |  |- <contract id>: minus the credits its buckets still show
//! |- Polls [key: "p"]
//! |  |- <poll id>
//! |     |- Poll [key: 0]: serialized ContractPoll
//! |     |- Votes [key: 1]
//! |        |- <pro tx hash>: serialized StoredContractVote
//! |- Readiness polls by votes [key: "r"]
//! |  |- <votes in favour, u32 big endian><poll id>: empty
//! |- Wipes [key: "w"]
//! |  |- <contract id>: empty
//! |- Receipt deadlines [key: "x"]
//!    |- <time, u64 big endian><contract id><receipt id>: empty
//! ```

use crate::drive::contract::paths::contract_other_path_vec;
use crate::drive::RootTree;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::smart_contract::poll::ContractPollKind;

/// In a contract's other tree, its [`ContractExecutionState`].
///
/// Above every key a contract without code can have there, so giving a contract code leaves the
/// lists of its moderators where they are.
///
/// [`ContractExecutionState`]: dpp::smart_contract::state::ContractExecutionState
pub const CONTRACT_EXECUTION_STATE_KEY: u8 = 160;

/// In a contract's other tree, the tree of its code, its receipts and its scheduled calls.
pub const CONTRACT_EXECUTABLE_KEY: u8 = 168;

/// In a contract's executable tree, its scheduled calls.
pub const CONTRACT_JOBS_KEY: u8 = b'j';

/// In a contract's executable tree, its modules.
pub const CONTRACT_MODULES_KEY: u8 = b'm';

/// In a contract's executable tree, its receipts.
pub const CONTRACT_RECEIPTS_KEY: u8 = b'r';

/// In a contract's executable tree, its versions.
pub const CONTRACT_VERSIONS_KEY: u8 = b'v';

/// In the smart contracts tree, the versions that wait for their time to activate.
pub const DUE_ACTIVATIONS_KEY: u8 = b'a';

/// In the smart contracts tree, the credits contracts hold.
pub const CONTRACT_CREDITS_KEY: u8 = b'c';

/// In the smart contracts tree, the polls that close without a decision.
pub const POLL_DEADLINES_KEY: u8 = b'e';

/// In the smart contracts tree, the open polls about actions, by their votes.
pub const ACTION_POLLS_BY_VOTES_KEY: u8 = b'g';

/// In the smart contracts tree, the scheduled calls of every contract by their time.
pub const DUE_JOBS_KEY: u8 = b'j';

/// In the smart contracts tree, what the buckets of wiped contracts still show.
pub const WIPED_CREDITS_KEY: u8 = b'o';

/// In the smart contracts tree, the polls about contracts.
pub const POLLS_KEY: u8 = b'p';

/// In the smart contracts tree, the open polls about versions, by their votes.
pub const READINESS_POLLS_BY_VOTES_KEY: u8 = b'r';

/// In the smart contracts tree, the wiped contracts that still have something to remove.
pub const WIPES_KEY: u8 = b'w';

/// In the smart contracts tree, the receipts that are deleted at a time.
pub const RECEIPT_DEADLINES_KEY: u8 = b'x';

/// In the tree of a poll, the poll itself.
pub const POLL_INFO_KEY: u8 = 0;

/// In the tree of a poll, the votes.
pub const POLL_VOTES_KEY: u8 = 1;

/// A tree of smart contract storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmartContractTree {
    /// What the module's first diagram shows below a contract's other tree, or that tree itself.
    Contract {
        /// The contract.
        contract_id: Identifier,
        /// The tree below it, or none for the tree itself.
        part: Option<ContractPart>,
    },
    /// The root tree.
    Root,
    /// When pending versions activate.
    DueActivations,
    /// The credits of every contract.
    AllCredits,
    /// The buckets of one contract, with the credits they hold.
    Credits {
        /// The contract.
        contract_id: Identifier,
    },
    /// When open polls close.
    PollDeadlines,
    /// The open polls of a kind, by their votes in favour.
    PollsByVotes(ContractPollKind),
    /// When scheduled calls are due.
    DueJobs,
    /// What wiped contracts still have in their buckets, below zero.
    WipedCredits,
    /// Every poll.
    Polls,
    /// One poll.
    Poll {
        /// The poll.
        poll_id: Identifier,
    },
    /// The votes of one poll.
    PollVotes {
        /// The poll.
        poll_id: Identifier,
    },
    /// The wiped contracts whose storage is being removed.
    Wipes,
    /// When receipts are deleted.
    ReceiptDeadlines,
}

/// A tree below a contract's other tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractPart {
    /// What makes a contract executable: the trees below.
    Executable,
    /// Its scheduled calls.
    Jobs,
    /// Its modules.
    Modules,
    /// Its receipts.
    Receipts,
    /// Its versions.
    Versions,
}

impl SmartContractTree {
    /// The contract's other tree, which holds its state.
    pub fn contract(contract_id: Identifier) -> Self {
        SmartContractTree::Contract {
            contract_id,
            part: None,
        }
    }

    /// One of the trees below a contract's other tree.
    pub fn contract_part(contract_id: Identifier, part: ContractPart) -> Self {
        SmartContractTree::Contract {
            contract_id,
            part: Some(part),
        }
    }

    /// The path of the tree.
    pub fn path(&self) -> Vec<Vec<u8>> {
        let root = vec![RootTree::SmartContracts as u8];
        match self {
            SmartContractTree::Contract { contract_id, part } => {
                let mut path = contract_other_path_vec(contract_id.as_slice());
                if let Some(part) = part {
                    path.push(vec![CONTRACT_EXECUTABLE_KEY]);
                    path.extend(part.key().map(|key| vec![key]));
                }
                path
            }
            SmartContractTree::Root => vec![root],
            SmartContractTree::DueActivations => vec![root, vec![DUE_ACTIVATIONS_KEY]],
            SmartContractTree::AllCredits => vec![root, vec![CONTRACT_CREDITS_KEY]],
            SmartContractTree::Credits { contract_id } => {
                vec![root, vec![CONTRACT_CREDITS_KEY], contract_id.to_vec()]
            }
            SmartContractTree::PollDeadlines => vec![root, vec![POLL_DEADLINES_KEY]],
            SmartContractTree::PollsByVotes(kind) => vec![root, vec![polls_by_votes_key(*kind)]],
            SmartContractTree::DueJobs => vec![root, vec![DUE_JOBS_KEY]],
            SmartContractTree::WipedCredits => vec![root, vec![WIPED_CREDITS_KEY]],
            SmartContractTree::Polls => vec![root, vec![POLLS_KEY]],
            SmartContractTree::Poll { poll_id } => {
                vec![root, vec![POLLS_KEY], poll_id.to_vec()]
            }
            SmartContractTree::PollVotes { poll_id } => vec![
                root,
                vec![POLLS_KEY],
                poll_id.to_vec(),
                vec![POLL_VOTES_KEY],
            ],
            SmartContractTree::Wipes => vec![root, vec![WIPES_KEY]],
            SmartContractTree::ReceiptDeadlines => vec![root, vec![RECEIPT_DEADLINES_KEY]],
        }
    }
}

impl ContractPart {
    /// Its key in the executable tree. The executable tree itself has none.
    pub fn key(&self) -> Option<u8> {
        match self {
            ContractPart::Executable => None,
            ContractPart::Jobs => Some(CONTRACT_JOBS_KEY),
            ContractPart::Modules => Some(CONTRACT_MODULES_KEY),
            ContractPart::Receipts => Some(CONTRACT_RECEIPTS_KEY),
            ContractPart::Versions => Some(CONTRACT_VERSIONS_KEY),
        }
    }
}

/// In the smart contracts tree, the open polls of a kind by their votes.
pub fn polls_by_votes_key(kind: ContractPollKind) -> u8 {
    match kind {
        ContractPollKind::VersionReady => READINESS_POLLS_BY_VOTES_KEY,
        ContractPollKind::NetworkAction => ACTION_POLLS_BY_VOTES_KEY,
    }
}

/// The key of something that is due at a time: the time, then what it is.
pub fn due_key(time_ms: TimestampMillis, ids: &[Identifier]) -> Vec<u8> {
    let mut key = time_ms.to_be_bytes().to_vec();
    ids.iter().for_each(|id| key.extend(id.as_slice()));
    key
}

/// Reads a [`due_key`] of `N` ids.
pub fn parse_due_key<const N: usize>(key: &[u8]) -> Option<(TimestampMillis, [Identifier; N])> {
    let (time_ms, rest) = key.split_first_chunk::<8>()?;
    let (ids, []) = rest.as_chunks::<32>() else {
        return None;
    };
    let ids: &[[u8; 32]; N] = ids.try_into().ok()?;
    Some((
        TimestampMillis::from_be_bytes(*time_ms),
        ids.map(Identifier::new),
    ))
}

/// The key of an open poll in the order of the votes: the votes in favour, then its id.
pub fn votes_key(in_favour: u32, poll_id: Identifier) -> Vec<u8> {
    let mut key = in_favour.to_be_bytes().to_vec();
    key.extend(poll_id.as_slice());
    key
}

/// Reads a [`votes_key`].
pub fn parse_votes_key(key: &[u8]) -> Option<(u32, Identifier)> {
    let (in_favour, poll_id) = key.split_first_chunk::<4>()?;
    Some((
        u32::from_be_bytes(*in_favour),
        Identifier::from_bytes(poll_id).ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_round_trip_the_keys_of_the_queues() {
        let contract_id = Identifier::new([1; 32]);
        let job_id = Identifier::new([2; 32]);
        let key = due_key(258, &[contract_id, job_id]);
        assert_eq!(key.len(), 72);
        assert_eq!(parse_due_key::<2>(&key), Some((258, [contract_id, job_id])));
        assert_eq!(parse_due_key::<1>(&key), None);
        assert_eq!(parse_due_key::<2>(&key[..40]), None);

        let key = votes_key(7, job_id);
        assert_eq!(parse_votes_key(&key), Some((7, job_id)));
        assert_eq!(parse_votes_key(&key[..35]), None);
    }
}
