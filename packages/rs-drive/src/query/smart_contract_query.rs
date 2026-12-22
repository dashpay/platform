use crate::drive::smart_contracts::paths::{
    parse_votes_key, votes_key, ContractPart, SmartContractTree, CONTRACT_EXECUTION_STATE_KEY,
    POLL_INFO_KEY,
};
#[cfg(feature = "server")]
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
#[cfg(feature = "server")]
use crate::fees::op::LowLevelDriveOperation;
use crate::query::Query;
use bincode::{Decode, DecodeUntrusted, Encode};
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::platform_value::{BinaryData, Bytes32};
#[cfg(feature = "serde")]
use dpp::serialization::json_safe_u64;
use dpp::smart_contract::job::ContractJob;
use dpp::smart_contract::poll::{ContractPoll, ContractPollKind, StoredContractVote};
use dpp::smart_contract::receipt::ContractReceipt;
use dpp::smart_contract::state::ContractExecutionState;
use dpp::smart_contract::version::ContractVersion;
#[cfg(feature = "server")]
use grovedb::query_result_type::QueryResultType;
#[cfg(feature = "server")]
use grovedb::TransactionArg;
use grovedb::{Element, PathQuery, QueryItem, SizedQuery};
use platform_version::version::{FeatureVersion, PlatformVersion};
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeMap;
use std::ops::RangeFull;

/// The most memory one decoded record may take. The largest is a version with the longest
/// manifest there can be.
const MAX_RECORD_DECODE_BYTES: usize = 4 * 1024 * 1024;

/// How many entries a page holds when a query names no limit: the default of a node.
pub const DEFAULT_SMART_CONTRACT_PAGE: u16 = 100;

/// What a node can be asked about contracts with code (protocol version 17).
///
/// Its JSON form names the question in `$type`, like `{"$type": "versions", "contractId": …}`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(Serialize, Deserialize),
    serde(
        tag = "$type",
        rename_all = "camelCase",
        rename_all_fields = "camelCase",
        deny_unknown_fields
    )
)]
pub enum SmartContractDriveQuery {
    /// Whether a contract has code, and what its code may do now.
    State {
        /// The contract.
        contract_id: Identifier,
    },
    /// The versions of a contract, by number.
    Versions {
        /// The contract.
        contract_id: Identifier,
        /// Where the page starts, after this one.
        start_after: Option<u32>,
        /// The most of them in one page.
        #[cfg_attr(feature = "serde", serde(default = "default_page"))]
        limit: u16,
    },
    /// The bytes of these modules of a contract.
    Modules {
        /// The contract.
        contract_id: Identifier,
        /// The hashes of the modules.
        code_hashes: Vec<Bytes32>,
    },
    /// The credits these buckets of a contract hold.
    Credits {
        /// The contract.
        contract_id: Identifier,
        /// The buckets.
        buckets: Vec<String>,
    },
    /// The names of the buckets of a contract that credits were put in.
    Buckets {
        /// The contract.
        contract_id: Identifier,
        /// Where the page starts, after this one.
        start_after: Option<String>,
        /// The most of them in one page.
        #[cfg_attr(feature = "serde", serde(default = "default_page"))]
        limit: u16,
    },
    /// These receipts of a contract.
    Receipts {
        /// The contract.
        contract_id: Identifier,
        /// The receipts.
        receipt_ids: Vec<Identifier>,
    },
    /// The scheduled calls of a contract, by id.
    Jobs {
        /// The contract.
        contract_id: Identifier,
        /// Where the page starts, after this one.
        start_after: Option<Identifier>,
        /// The most of them in one page.
        #[cfg_attr(feature = "serde", serde(default = "default_page"))]
        limit: u16,
    },
    /// One scheduled call of a contract.
    Job {
        /// The contract.
        contract_id: Identifier,
        /// The job.
        job_id: Identifier,
    },
    /// These polls about contracts.
    Polls {
        /// The polls.
        poll_ids: Vec<Identifier>,
    },
    /// The open polls of a kind, those with the fewest votes first.
    OpenPolls {
        /// The kind.
        kind: ContractPollKind,
        /// Where the page starts, after this one.
        start_after: Option<OpenContractPoll>,
        /// The most of them in one page.
        #[cfg_attr(feature = "serde", serde(default = "default_page"))]
        limit: u16,
    },
    /// The votes in an open poll, by the evonode's pro tx hash.
    PollVotes {
        /// The poll.
        poll_id: Identifier,
        /// Where the page starts, after this one.
        start_after: Option<Identifier>,
        /// The most of them in one page.
        #[cfg_attr(feature = "serde", serde(default = "default_page"))]
        limit: u16,
    },
    /// The vote of one evonode in an open poll.
    PollVote {
        /// The poll.
        poll_id: Identifier,
        /// The evonode.
        pro_tx_hash: Identifier,
    },
}

/// An open poll, as the order by votes knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cfg_attr(
    feature = "serde",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct OpenContractPoll {
    /// The votes in favour of it.
    pub in_favour: u32,
    /// The poll.
    pub poll_id: Identifier,
}

/// The answer to a [`SmartContractDriveQuery`], in the variant of its name.
///
/// Its JSON form is the answer alone: the question tells its type.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cfg_attr(feature = "serde", derive(Serialize), serde(untagged))]
pub enum SmartContractQueryResult {
    /// `None` for a contract without code, and for one that does not exist.
    State(Option<ContractExecutionState>),
    /// The versions, by number.
    Versions(BTreeMap<u32, ContractVersion>),
    /// The modules, by hash. `None` for one the contract does not store.
    Modules(BTreeMap<Bytes32, Option<BinaryData>>),
    /// Every bucket asked for. All of them are empty when the contract was wiped.
    Credits(
        #[cfg_attr(feature = "serde", serde(serialize_with = "serialize_credits"))]
        BTreeMap<String, Credits>,
    ),
    /// The names of the buckets.
    Buckets(Vec<String>),
    /// The receipts, by id. `None` for one that is not stored.
    Receipts(BTreeMap<Identifier, Option<ContractReceipt>>),
    /// The scheduled calls, by id.
    Jobs(BTreeMap<Identifier, ContractJob>),
    /// The scheduled call, if it is stored.
    Job(Option<ContractJob>),
    /// The polls, by id. `None` for one that is not stored.
    Polls(BTreeMap<Identifier, Option<ContractPoll>>),
    /// The open polls, in the order of their votes.
    OpenPolls(Vec<OpenContractPoll>),
    /// The votes, by evonode.
    PollVotes(BTreeMap<Identifier, StoredContractVote>),
    /// The vote, if the evonode has one.
    PollVote(Option<StoredContractVote>),
}

#[cfg(feature = "serde")]
fn default_page() -> u16 {
    DEFAULT_SMART_CONTRACT_PAGE
}

/// Writes credits as every other field of the answers does, so JavaScript can read them exactly.
#[cfg(feature = "serde")]
fn serialize_credits<S: Serializer>(
    credits: &BTreeMap<String, Credits>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Safe(#[serde(serialize_with = "json_safe_u64::serialize")] Credits);
    serializer.collect_map(
        credits
            .iter()
            .map(|(bucket, credits)| (bucket, Safe(*credits))),
    )
}

impl SmartContractDriveQuery {
    /// The path query that reads and proves the answer.
    pub fn construct_path_query(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<PathQuery, Error> {
        let part = |contract_id: &Identifier, part| {
            SmartContractTree::contract_part(*contract_id, part).path()
        };
        let state = |contract_id: &Identifier| {
            PathQuery::new_single_key(
                SmartContractTree::contract(*contract_id).path(),
                vec![CONTRACT_EXECUTION_STATE_KEY],
            )
        };
        let path_query = match self {
            SmartContractDriveQuery::State { contract_id } => state(contract_id),
            SmartContractDriveQuery::Versions {
                contract_id,
                start_after,
                limit,
            } => page(
                part(contract_id, ContractPart::Versions),
                start_after.map(|version| version.to_be_bytes().to_vec()),
                *limit,
            ),
            SmartContractDriveQuery::Modules {
                contract_id,
                code_hashes,
            } => keys(
                part(contract_id, ContractPart::Modules),
                code_hashes.iter().map(|hash| hash.to_vec()),
            ),
            SmartContractDriveQuery::Credits {
                contract_id,
                buckets,
            } => {
                let credits = keys(
                    SmartContractTree::Credits {
                        contract_id: *contract_id,
                    }
                    .path(),
                    buckets.iter().map(|bucket| bucket.as_bytes().to_vec()),
                );
                PathQuery::merge(
                    vec![&state(contract_id), &credits],
                    &platform_version.drive.grove_version,
                )?
            }
            SmartContractDriveQuery::Buckets {
                contract_id,
                start_after,
                limit,
            } => page(
                SmartContractTree::Credits {
                    contract_id: *contract_id,
                }
                .path(),
                start_after.as_ref().map(|name| name.as_bytes().to_vec()),
                *limit,
            ),
            SmartContractDriveQuery::Receipts {
                contract_id,
                receipt_ids,
            } => keys(
                part(contract_id, ContractPart::Receipts),
                receipt_ids.iter().map(|id| id.to_vec()),
            ),
            SmartContractDriveQuery::Jobs {
                contract_id,
                start_after,
                limit,
            } => page(
                part(contract_id, ContractPart::Jobs),
                start_after.map(|id| id.to_vec()),
                *limit,
            ),
            SmartContractDriveQuery::Job {
                contract_id,
                job_id,
            } => PathQuery::new_single_key(part(contract_id, ContractPart::Jobs), job_id.to_vec()),
            SmartContractDriveQuery::Polls { poll_ids } => {
                let mut path_query = keys(
                    SmartContractTree::Polls.path(),
                    poll_ids.iter().map(|id| id.to_vec()),
                );
                path_query.query.query.set_subquery_key(vec![POLL_INFO_KEY]);
                path_query
            }
            SmartContractDriveQuery::OpenPolls {
                kind,
                start_after,
                limit,
            } => page(
                SmartContractTree::PollsByVotes(*kind).path(),
                start_after.map(|poll| votes_key(poll.in_favour, poll.poll_id)),
                *limit,
            ),
            SmartContractDriveQuery::PollVotes {
                poll_id,
                start_after,
                limit,
            } => page(
                SmartContractTree::PollVotes { poll_id: *poll_id }.path(),
                start_after.map(|id| id.to_vec()),
                *limit,
            ),
            SmartContractDriveQuery::PollVote {
                poll_id,
                pro_tx_hash,
            } => PathQuery::new_single_key(
                SmartContractTree::PollVotes { poll_id: *poll_id }.path(),
                pro_tx_hash.to_vec(),
            ),
        };
        Ok(path_query)
    }

    /// The generation of the records the query reads, which selects how they are read, proved
    /// and verified.
    pub(crate) fn generation(&self, platform_version: &PlatformVersion) -> Option<FeatureVersion> {
        let versions = &platform_version.drive.methods.smart_contract;
        match self {
            SmartContractDriveQuery::State { .. } => versions.state,
            SmartContractDriveQuery::Versions { .. } | SmartContractDriveQuery::Modules { .. } => {
                versions.code
            }
            SmartContractDriveQuery::Credits { .. } | SmartContractDriveQuery::Buckets { .. } => {
                versions.credits
            }
            SmartContractDriveQuery::Receipts { .. } => versions.receipts,
            SmartContractDriveQuery::Jobs { .. } | SmartContractDriveQuery::Job { .. } => {
                versions.jobs
            }
            SmartContractDriveQuery::Polls { .. }
            | SmartContractDriveQuery::OpenPolls { .. }
            | SmartContractDriveQuery::PollVotes { .. }
            | SmartContractDriveQuery::PollVote { .. } => versions.polls,
        }
    }

    pub(crate) fn check_generation(
        &self,
        method: &str,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match self.generation(platform_version) {
            Some(0) => Ok(()),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: method.to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: method.to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// Reads the answer out of the elements the path query found.
    ///
    /// # Parameters
    /// - `elements`: the path, the key and the element of each.
    pub(crate) fn answer(
        &self,
        elements: Vec<(Vec<Vec<u8>>, Vec<u8>, Element)>,
    ) -> Result<SmartContractQueryResult, Error> {
        let result = match self {
            SmartContractDriveQuery::State { .. } => SmartContractQueryResult::State(
                elements
                    .into_iter()
                    .next()
                    .map(|(_, _, element)| decode(&element.into_item_bytes()?))
                    .transpose()?,
            ),
            SmartContractDriveQuery::Versions { .. } => SmartContractQueryResult::Versions(
                elements
                    .into_iter()
                    .map(|(_, key, element)| {
                        let number = <[u8; 4]>::try_from(key.as_slice())
                            .map(u32::from_be_bytes)
                            .map_err(|_| unexpected_key(&key))?;
                        Ok((number, decode(&element.into_item_bytes()?)?))
                    })
                    .collect::<Result<_, Error>>()?,
            ),
            SmartContractDriveQuery::Modules { code_hashes, .. } => {
                let mut modules: BTreeMap<_, _> =
                    code_hashes.iter().map(|hash| (*hash, None)).collect();
                for (_, key, element) in elements {
                    let hash = <[u8; 32]>::try_from(key.as_slice())
                        .map(Bytes32::new)
                        .map_err(|_| unexpected_key(&key))?;
                    let code = BinaryData::new(element.into_item_bytes()?);
                    modules.insert(hash, Some(code));
                }
                SmartContractQueryResult::Modules(modules)
            }
            SmartContractDriveQuery::Credits {
                contract_id,
                buckets,
            } => {
                let state_path = SmartContractTree::contract(*contract_id).path();
                let mut wiped = false;
                let mut credits: BTreeMap<_, _> =
                    buckets.iter().map(|bucket| (bucket.clone(), 0)).collect();
                for (path, key, element) in elements {
                    if path == state_path {
                        wiped = decode::<ContractExecutionState>(&element.into_item_bytes()?)?
                            .v0()
                            .wiped;
                        continue;
                    }
                    let held = element
                        .as_sum_item_value()
                        .ok()
                        .and_then(|held| Credits::try_from(held).ok())
                        .ok_or_else(|| unexpected_key(&key))?;
                    credits.insert(bucket_name(key)?, held);
                }
                if wiped {
                    credits.values_mut().for_each(|held| *held = 0);
                }
                SmartContractQueryResult::Credits(credits)
            }
            SmartContractDriveQuery::Buckets { .. } => SmartContractQueryResult::Buckets(
                elements
                    .into_iter()
                    .map(|(_, key, _)| bucket_name(key))
                    .collect::<Result<_, _>>()?,
            ),
            SmartContractDriveQuery::Receipts { receipt_ids, .. } => {
                let mut receipts: BTreeMap<_, _> =
                    receipt_ids.iter().map(|id| (*id, None)).collect();
                for (_, key, element) in elements {
                    let receipt = decode(&element.into_item_bytes()?)?;
                    receipts.insert(id(&key)?, Some(receipt));
                }
                SmartContractQueryResult::Receipts(receipts)
            }
            SmartContractDriveQuery::Jobs { .. } => SmartContractQueryResult::Jobs(
                elements
                    .into_iter()
                    .map(|(_, key, element)| Ok((id(&key)?, decode(&element.into_item_bytes()?)?)))
                    .collect::<Result<_, Error>>()?,
            ),
            SmartContractDriveQuery::Job { .. } => SmartContractQueryResult::Job(
                elements
                    .into_iter()
                    .next()
                    .map(|(_, _, element)| decode(&element.into_item_bytes()?))
                    .transpose()?,
            ),
            SmartContractDriveQuery::Polls { poll_ids } => {
                let mut polls: BTreeMap<_, _> = poll_ids.iter().map(|id| (*id, None)).collect();
                for (path, key, element) in elements {
                    let poll_id = path.last().ok_or_else(|| unexpected_key(&key))?;
                    let poll = decode(&element.into_item_bytes()?)?;
                    polls.insert(id(poll_id)?, Some(poll));
                }
                SmartContractQueryResult::Polls(polls)
            }
            SmartContractDriveQuery::OpenPolls { .. } => SmartContractQueryResult::OpenPolls(
                elements
                    .into_iter()
                    .map(|(_, key, _)| {
                        parse_votes_key(&key)
                            .map(|(in_favour, poll_id)| OpenContractPoll { in_favour, poll_id })
                            .ok_or_else(|| unexpected_key(&key))
                    })
                    .collect::<Result<_, _>>()?,
            ),
            SmartContractDriveQuery::PollVotes { .. } => SmartContractQueryResult::PollVotes(
                elements
                    .into_iter()
                    .map(|(_, key, element)| Ok((id(&key)?, decode(&element.into_item_bytes()?)?)))
                    .collect::<Result<_, Error>>()?,
            ),
            SmartContractDriveQuery::PollVote { .. } => SmartContractQueryResult::PollVote(
                elements
                    .into_iter()
                    .next()
                    .map(|(_, _, element)| decode(&element.into_item_bytes()?))
                    .transpose()?,
            ),
        };
        Ok(result)
    }

    /// Reads the answer.
    #[cfg(feature = "server")]
    pub fn execute_no_proof(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SmartContractQueryResult, Error> {
        self.check_generation("execute_smart_contract_query", platform_version)?;
        let read = drive.grove_get_raw_path_query(
            &self.construct_path_query(platform_version)?,
            transaction,
            QueryResultType::QueryPathKeyElementTrioResultType,
            drive_operations,
            &platform_version.drive,
        );
        let elements = match read {
            Ok((elements, _)) => elements.to_path_key_elements(),
            // The trees of a contract appear with its code, and those of a poll with its first vote
            Err(Error::GroveDB(error))
                if matches!(
                    error.as_ref(),
                    grovedb::Error::PathParentLayerNotFound(_)
                        | grovedb::Error::PathNotFound(_)
                        | grovedb::Error::PathKeyNotFound(_)
                ) =>
            {
                vec![]
            }
            Err(error) => return Err(error),
        };
        self.answer(elements)
    }

    /// Proves the answer.
    #[cfg(feature = "server")]
    pub fn execute_with_proof(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        self.check_generation("prove_smart_contract_query", platform_version)?;
        drive.grove_get_proved_path_query(
            &self.construct_path_query(platform_version)?,
            transaction,
            drive_operations,
            &platform_version.drive,
        )
    }
}

/// Decodes a record. The answer to a query may come from a proof nobody has checked against a
/// signed root yet, so what the bytes can ask for is bounded, for a node's own records too.
fn decode<T: DecodeUntrusted<()>>(bytes: &[u8]) -> Result<T, Error> {
    let invalid = |reason: String| Error::Drive(DriveError::CorruptedSerialization(reason));
    if bytes.len() > MAX_RECORD_DECODE_BYTES {
        return Err(invalid(format!(
            "a record of smart contract storage takes more than {MAX_RECORD_DECODE_BYTES} bytes"
        )));
    }
    let config = PLATFORM_BINCODE_CONFIG.with_limit::<MAX_RECORD_DECODE_BYTES>();
    match bincode::decode_from_slice_untrusted(bytes, config) {
        Ok((record, consumed)) if consumed == bytes.len() => Ok(record),
        Ok(_) => Err(invalid(
            "a record of smart contract storage is followed by more bytes".to_string(),
        )),
        Err(error) => Err(invalid(format!(
            "a record of smart contract storage is invalid: {error}"
        ))),
    }
}

/// The first `limit` keys of a tree, after `start_after`.
fn page(path: Vec<Vec<u8>>, start_after: Option<Vec<u8>>, limit: u16) -> PathQuery {
    let range = match start_after {
        Some(key) => QueryItem::RangeAfter(key..),
        None => QueryItem::RangeFull(RangeFull),
    };
    PathQuery::new(
        path,
        SizedQuery::new(Query::new_single_query_item(range), Some(limit), None),
    )
}

fn keys(path: Vec<Vec<u8>>, keys: impl Iterator<Item = Vec<u8>>) -> PathQuery {
    let mut query = Query::new();
    keys.for_each(|key| query.insert_key(key));
    PathQuery::new(path, SizedQuery::new(query, None, None))
}

fn id(key: &[u8]) -> Result<Identifier, Error> {
    Identifier::from_bytes(key).map_err(|_| unexpected_key(key))
}

fn bucket_name(key: Vec<u8>) -> Result<String, Error> {
    String::from_utf8(key).map_err(|error| unexpected_key(error.as_bytes()))
}

fn unexpected_key(key: &[u8]) -> Error {
    Error::Drive(DriveError::CorruptedDriveState(format!(
        "smart contract storage holds something unexpected under 0x{}",
        hex::encode(key)
    )))
}
