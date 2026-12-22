use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::response_metadata::CheckpointUsed;
use crate::query::QueryValidationResult;
use dapi_grpc::platform::v0::get_contract_execution_request::get_contract_execution_request_v0::{
    self as request, PollKind, Query,
};
use dapi_grpc::platform::v0::get_contract_execution_request::GetContractExecutionRequestV0;
use dapi_grpc::platform::v0::get_contract_execution_response::get_contract_execution_response_v0::{
    self as response, answer, Answer,
};
use dapi_grpc::platform::v0::get_contract_execution_response::GetContractExecutionResponseV0;
use dpp::check_validation_result_with_data;
use dpp::identifier::Identifier;
use dpp::platform_value::Bytes32;
use dpp::serialization::PlatformSerializable;
use dpp::smart_contract::poll::{ContractPollKind, StoredContractVote};
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::query::smart_contract_query::{
    OpenContractPoll, SmartContractDriveQuery, SmartContractQueryResult,
};
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_contract_execution_v0(
        &self,
        GetContractExecutionRequestV0 { query, prove }: GetContractExecutionRequestV0,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetContractExecutionResponseV0>, Error> {
        let Some(limits) = &platform_version.system_limits.smart_contracts else {
            return Ok(QueryValidationResult::new_with_error(
                QueryError::InvalidArgument(format!(
                    "the code of contracts is not active at protocol version {}",
                    platform_version.protocol_version
                )),
            ));
        };
        let max_modules = usize::from(limits.version.max_modules);
        let query = check_validation_result_with_data!(drive_query(
            query,
            self.config.drive.default_query_limit,
            max_modules,
        ));

        let result = if prove {
            let proof = check_validation_result_with_data!(query.execute_with_proof(
                &self.drive,
                None,
                &mut vec![],
                platform_version,
            ));
            response::Result::Proof(
                self.response_proof(
                    platform_state,
                    proof,
                    GroveDBToUse::Current,
                    platform_version,
                )
                .map(|(_, proof)| proof)?,
            )
        } else {
            let found = check_validation_result_with_data!(query.execute_no_proof(
                &self.drive,
                None,
                &mut vec![],
                platform_version,
            ));
            response::Result::Answer(answer_of(&query, found)?)
        };

        Ok(QueryValidationResult::new_with_data(
            GetContractExecutionResponseV0 {
                result: Some(result),
                metadata: Some(self.response_metadata(
                    platform_state,
                    CheckpointUsed::Current,
                    platform_version,
                )?),
            },
        ))
    }
}

/// What the request asks Drive for.
fn drive_query(
    query: Option<Query>,
    default_limit: u16,
    max_modules: usize,
) -> Result<SmartContractDriveQuery, QueryError> {
    let limit = |limit| page_limit(limit, default_limit);
    let max_items = usize::from(default_limit);
    let query = query.ok_or_else(|| {
        QueryError::InvalidArgument("a contract execution request must ask for something".into())
    })?;
    Ok(match query {
        Query::State(request::State { contract_id }) => SmartContractDriveQuery::State {
            contract_id: id("contract_id", contract_id)?,
        },
        Query::Versions(versions) => SmartContractDriveQuery::Versions {
            contract_id: id("contract_id", versions.contract_id)?,
            start_after: versions.start_after,
            limit: limit(versions.limit)?,
        },
        Query::Modules(modules) => SmartContractDriveQuery::Modules {
            contract_id: id("contract_id", modules.contract_id)?,
            code_hashes: items("code_hashes", modules.code_hashes, max_modules, |hash| {
                Ok(Bytes32::new(id("a code hash", hash)?.to_buffer()))
            })?,
        },
        Query::Credits(credits) => SmartContractDriveQuery::Credits {
            contract_id: id("contract_id", credits.contract_id)?,
            buckets: items("buckets", credits.buckets, max_items, Ok)?,
        },
        Query::Buckets(buckets) => SmartContractDriveQuery::Buckets {
            contract_id: id("contract_id", buckets.contract_id)?,
            start_after: buckets.start_after,
            limit: limit(buckets.limit)?,
        },
        Query::Receipts(receipts) => SmartContractDriveQuery::Receipts {
            contract_id: id("contract_id", receipts.contract_id)?,
            receipt_ids: items("receipt_ids", receipts.receipt_ids, max_items, |receipt| {
                id("a receipt id", receipt)
            })?,
        },
        Query::Jobs(jobs) => SmartContractDriveQuery::Jobs {
            contract_id: id("contract_id", jobs.contract_id)?,
            start_after: jobs
                .start_after
                .map(|job| id("start_after", job))
                .transpose()?,
            limit: limit(jobs.limit)?,
        },
        Query::Job(job) => SmartContractDriveQuery::Job {
            contract_id: id("contract_id", job.contract_id)?,
            job_id: id("job_id", job.job_id)?,
        },
        Query::Polls(polls) => SmartContractDriveQuery::Polls {
            poll_ids: items("poll_ids", polls.poll_ids, max_items, |poll| {
                id("a poll id", poll)
            })?,
        },
        Query::OpenPolls(polls) => SmartContractDriveQuery::OpenPolls {
            kind: match PollKind::try_from(polls.kind) {
                Ok(PollKind::VersionReady) => ContractPollKind::VersionReady,
                Ok(PollKind::NetworkAction) => ContractPollKind::NetworkAction,
                Err(_) => {
                    return Err(QueryError::InvalidArgument(format!(
                        "{} is not a kind of poll",
                        polls.kind
                    )))
                }
            },
            start_after: polls
                .start_after
                .map(|position| {
                    Ok::<_, QueryError>(OpenContractPoll {
                        in_favour: position.in_favour,
                        poll_id: id("poll_id", position.poll_id)?,
                    })
                })
                .transpose()?,
            limit: limit(polls.limit)?,
        },
        Query::PollVotes(votes) => SmartContractDriveQuery::PollVotes {
            poll_id: id("poll_id", votes.poll_id)?,
            start_after: votes
                .start_after
                .map(|evonode| id("start_after", evonode))
                .transpose()?,
            limit: limit(votes.limit)?,
        },
        Query::PollVote(vote) => SmartContractDriveQuery::PollVote {
            poll_id: id("poll_id", vote.poll_id)?,
            pro_tx_hash: id("pro_tx_hash", vote.pro_tx_hash)?,
        },
    })
}

fn id(name: &str, bytes: Vec<u8>) -> Result<Identifier, QueryError> {
    Identifier::from_vec(bytes)
        .map_err(|_| QueryError::InvalidArgument(format!("{name} must be 32 bytes long")))
}

fn page_limit(limit: Option<u32>, most: u16) -> Result<u16, QueryError> {
    let Some(limit) = limit else {
        return Ok(most);
    };
    u16::try_from(limit)
        .ok()
        .filter(|limit| (1..=most).contains(limit))
        .ok_or_else(|| {
            QueryError::InvalidArgument(format!("limit {limit} out of bounds of [1, {most}]"))
        })
}

fn items<T, U>(
    name: &str,
    items: Vec<T>,
    most: usize,
    parse: impl Fn(T) -> Result<U, QueryError>,
) -> Result<Vec<U>, QueryError> {
    if items.is_empty() || items.len() > most {
        return Err(QueryError::InvalidArgument(format!(
            "{} {name} are out of bounds of [1, {most}]",
            items.len()
        )));
    }
    items.into_iter().map(parse).collect()
}

fn answer_of(
    query: &SmartContractDriveQuery,
    found: SmartContractQueryResult,
) -> Result<Answer, ProtocolError> {
    let answer = match found {
        SmartContractQueryResult::State(state) => answer::Answer::State(response::State {
            state: state.map(|state| state.serialize_to_bytes()).transpose()?,
        }),
        SmartContractQueryResult::Versions(versions) => {
            answer::Answer::Versions(response::Versions {
                versions: versions
                    .into_iter()
                    .map(|(number, version)| {
                        Ok(response::Version {
                            number,
                            version: version.serialize_to_bytes()?,
                        })
                    })
                    .collect::<Result<_, ProtocolError>>()?,
            })
        }
        SmartContractQueryResult::Modules(modules) => answer::Answer::Modules(response::Modules {
            modules: modules
                .into_iter()
                .map(|(code_hash, code)| response::Module {
                    code_hash: code_hash.to_vec(),
                    code: code.map(|code| code.to_vec()),
                })
                .collect(),
        }),
        SmartContractQueryResult::Credits(credits) => answer::Answer::Credits(response::Credits {
            credits: credits
                .into_iter()
                .map(|(bucket, credits)| response::BucketCredits { bucket, credits })
                .collect(),
        }),
        SmartContractQueryResult::Buckets(names) => {
            answer::Answer::Buckets(response::Buckets { names })
        }
        SmartContractQueryResult::Receipts(receipts) => {
            answer::Answer::Receipts(records(receipts)?)
        }
        SmartContractQueryResult::Jobs(jobs) => answer::Answer::Jobs(records(
            jobs.into_iter().map(|(job_id, job)| (job_id, Some(job))),
        )?),
        SmartContractQueryResult::Job(job) => {
            let SmartContractDriveQuery::Job { job_id, .. } = query else {
                return Err(mismatch());
            };
            answer::Answer::Jobs(records([(*job_id, job)])?)
        }
        SmartContractQueryResult::Polls(polls) => answer::Answer::Polls(records(polls)?),
        SmartContractQueryResult::OpenPolls(polls) => {
            answer::Answer::OpenPolls(response::OpenPolls {
                polls: polls
                    .into_iter()
                    .map(|poll| response::OpenPoll {
                        in_favour: poll.in_favour,
                        poll_id: poll.poll_id.to_vec(),
                    })
                    .collect(),
            })
        }
        SmartContractQueryResult::PollVotes(votes) => answer::Answer::Votes(votes_of(votes)),
        SmartContractQueryResult::PollVote(vote) => {
            let SmartContractDriveQuery::PollVote { pro_tx_hash, .. } = query else {
                return Err(mismatch());
            };
            answer::Answer::Votes(votes_of(vote.map(|vote| (*pro_tx_hash, vote))))
        }
    };
    Ok(Answer {
        answer: Some(answer),
    })
}

fn records<T: PlatformSerializable<Error = ProtocolError>>(
    found: impl IntoIterator<Item = (Identifier, Option<T>)>,
) -> Result<response::Records, ProtocolError> {
    Ok(response::Records {
        records: found
            .into_iter()
            .map(|(id, record)| {
                Ok(response::Record {
                    id: id.to_vec(),
                    record: record
                        .map(|record| record.serialize_to_bytes())
                        .transpose()?,
                })
            })
            .collect::<Result<_, ProtocolError>>()?,
    })
}

fn votes_of(votes: impl IntoIterator<Item = (Identifier, StoredContractVote)>) -> response::Votes {
    response::Votes {
        votes: votes
            .into_iter()
            .map(|(pro_tx_hash, vote)| response::Vote {
                pro_tx_hash: pro_tx_hash.to_vec(),
                in_favour: vote.in_favour(),
                changes: u32::from(vote.changes()),
            })
            .collect(),
    }
}

fn mismatch() -> ProtocolError {
    ProtocolError::CorruptedCodeExecution(
        "Drive answered another contract execution query than the one asked".to_string(),
    )
}
