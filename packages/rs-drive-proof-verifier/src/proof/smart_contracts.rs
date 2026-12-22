//! Proof verification of what a node answers about contracts with code
//! (`getContractExecution`).

use crate::error::MapGroveDbError;
use crate::verify::{supported_grovedb_proof_bytes, verify_tenderdash_proof};
use crate::{ContextProvider, Error, FromProof};
use dapi_grpc::platform::v0::get_contract_execution_request::get_contract_execution_request_v0::{
    self as request, PollKind, Query,
};
use dapi_grpc::platform::v0::{
    get_contract_execution_request, GetContractExecutionRequest, GetContractExecutionResponse,
    Proof, ResponseMetadata,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dpp::dashcore::Network;
use dpp::platform_value::Bytes32;
use dpp::prelude::Identifier;
use dpp::smart_contract::poll::ContractPollKind;
use dpp::version::PlatformVersion;
use drive::query::smart_contract_query::{
    OpenContractPoll, SmartContractDriveQuery, SmartContractQueryResult,
};

impl FromProof<GetContractExecutionRequest> for SmartContractQueryResult {
    type Request = GetContractExecutionRequest;
    type Response = GetContractExecutionResponse;

    fn maybe_from_proof_with_metadata<'a, I: Into<Self::Request>, O: Into<Self::Response>>(
        request: I,
        response: O,
        _network: Network,
        platform_version: &PlatformVersion,
        provider: &'a dyn ContextProvider,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error>
    where
        Self: Sized + 'a,
    {
        let response: Self::Response = response.into();
        let query = drive_query(request.into())?;

        let metadata = response
            .metadata()
            .or(Err(Error::EmptyResponseMetadata))?
            .clone();
        let proof = response.proof_owned().or(Err(Error::NoProofInResult))?;

        let (root_hash, answer) = query
            .verify_proof(supported_grovedb_proof_bytes(&proof)?, platform_version)
            .map_drive_error(&proof, &metadata)?;

        verify_tenderdash_proof(&proof, &metadata, &root_hash, provider)?;

        // Always an answer: that something is not stored is one.
        Ok((Some(answer), metadata, proof))
    }
}

/// The Drive query a request asks for. A page must state its limit: a node applies its own
/// default to a request without one, and a proof can only be verified against the limit it was
/// made with.
fn drive_query(request: GetContractExecutionRequest) -> Result<SmartContractDriveQuery, Error> {
    let get_contract_execution_request::Version::V0(v0) =
        request.version.ok_or(Error::EmptyVersion)?;
    let query = v0
        .query
        .ok_or_else(|| refused("a contract execution request must ask for something"))?;
    Ok(match query {
        Query::State(request::State { contract_id }) => SmartContractDriveQuery::State {
            contract_id: id("contract_id", &contract_id)?,
        },
        Query::Versions(versions) => SmartContractDriveQuery::Versions {
            contract_id: id("contract_id", &versions.contract_id)?,
            start_after: versions.start_after,
            limit: stated(versions.limit)?,
        },
        Query::Modules(modules) => SmartContractDriveQuery::Modules {
            contract_id: id("contract_id", &modules.contract_id)?,
            code_hashes: ids("a code hash", &modules.code_hashes)?
                .into_iter()
                .map(|hash| Bytes32::new(hash.to_buffer()))
                .collect(),
        },
        Query::Credits(credits) => SmartContractDriveQuery::Credits {
            contract_id: id("contract_id", &credits.contract_id)?,
            buckets: credits.buckets,
        },
        Query::Buckets(buckets) => SmartContractDriveQuery::Buckets {
            contract_id: id("contract_id", &buckets.contract_id)?,
            start_after: buckets.start_after,
            limit: stated(buckets.limit)?,
        },
        Query::Receipts(receipts) => SmartContractDriveQuery::Receipts {
            contract_id: id("contract_id", &receipts.contract_id)?,
            receipt_ids: ids("a receipt id", &receipts.receipt_ids)?,
        },
        Query::Jobs(jobs) => SmartContractDriveQuery::Jobs {
            contract_id: id("contract_id", &jobs.contract_id)?,
            start_after: optional_id("start_after", jobs.start_after.as_deref())?,
            limit: stated(jobs.limit)?,
        },
        Query::Job(job) => SmartContractDriveQuery::Job {
            contract_id: id("contract_id", &job.contract_id)?,
            job_id: id("job_id", &job.job_id)?,
        },
        Query::Polls(polls) => SmartContractDriveQuery::Polls {
            poll_ids: ids("a poll id", &polls.poll_ids)?,
        },
        Query::OpenPolls(polls) => SmartContractDriveQuery::OpenPolls {
            kind: match PollKind::try_from(polls.kind) {
                Ok(PollKind::VersionReady) => ContractPollKind::VersionReady,
                Ok(PollKind::NetworkAction) => ContractPollKind::NetworkAction,
                Err(_) => return Err(refused(format!("{} is not a kind of poll", polls.kind))),
            },
            start_after: polls
                .start_after
                .map(|position| {
                    Ok::<_, Error>(OpenContractPoll {
                        in_favour: position.in_favour,
                        poll_id: id("poll_id", &position.poll_id)?,
                    })
                })
                .transpose()?,
            limit: stated(polls.limit)?,
        },
        Query::PollVotes(votes) => SmartContractDriveQuery::PollVotes {
            poll_id: id("poll_id", &votes.poll_id)?,
            start_after: optional_id("start_after", votes.start_after.as_deref())?,
            limit: stated(votes.limit)?,
        },
        Query::PollVote(vote) => SmartContractDriveQuery::PollVote {
            poll_id: id("poll_id", &vote.poll_id)?,
            pro_tx_hash: id("pro_tx_hash", &vote.pro_tx_hash)?,
        },
    })
}

fn refused(error: impl Into<String>) -> Error {
    Error::RequestError {
        error: error.into(),
    }
}

fn id(name: &str, bytes: &[u8]) -> Result<Identifier, Error> {
    Identifier::from_bytes(bytes)
        .map_err(|_| refused(format!("{name} must be 32 bytes long, not {}", bytes.len())))
}

fn optional_id(name: &str, bytes: Option<&[u8]>) -> Result<Option<Identifier>, Error> {
    bytes.map(|bytes| id(name, bytes)).transpose()
}

fn ids(name: &str, all: &[Vec<u8>]) -> Result<Vec<Identifier>, Error> {
    all.iter().map(|bytes| id(name, bytes)).collect()
}

fn stated(limit: Option<u32>) -> Result<u16, Error> {
    limit
        .and_then(|limit| u16::try_from(limit).ok())
        .ok_or_else(|| refused("a proved page must state a limit that fits 16 bits"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::get_contract_execution_request::GetContractExecutionRequestV0;

    fn parse(query: Option<Query>) -> Result<SmartContractDriveQuery, Error> {
        drive_query(GetContractExecutionRequest {
            version: Some(get_contract_execution_request::Version::V0(
                GetContractExecutionRequestV0 { query, prove: true },
            )),
        })
    }

    fn jobs(limit: Option<u32>, start_after: Vec<u8>) -> Option<Query> {
        Some(Query::Jobs(request::Jobs {
            contract_id: vec![1; 32],
            start_after: Some(start_after),
            limit,
        }))
    }

    #[test]
    fn should_build_the_drive_query_the_request_asks_for() {
        assert_eq!(
            parse(jobs(Some(7), vec![2; 32])).expect("a valid request"),
            SmartContractDriveQuery::Jobs {
                contract_id: Identifier::new([1; 32]),
                start_after: Some(Identifier::new([2; 32])),
                limit: 7,
            }
        );
    }

    #[test]
    fn should_refuse_a_request_a_proof_cannot_be_verified_against() {
        for bad in [
            None,
            jobs(None, vec![2; 32]),
            jobs(Some(70_000), vec![2; 32]),
            jobs(Some(7), vec![2; 31]),
            Some(Query::OpenPolls(request::OpenPolls {
                kind: 9,
                start_after: None,
                limit: Some(7),
            })),
        ] {
            assert!(matches!(parse(bad), Err(Error::RequestError { .. })));
        }
    }
}
