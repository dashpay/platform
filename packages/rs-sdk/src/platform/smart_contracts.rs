//! Contracts with code (protocol version 17): the state of a contract's code, its versions and
//! modules, what its buckets hold, its receipts and scheduled calls, and the evonodes' polls
//! about it.
//!
//! Everything is one query, `getContractExecution`. [`SmartContractQueryResult`] is fetched
//! with a [`SmartContractQuery`]; the methods of [`Sdk`] here ask one question each and return
//! the answer in its own type.
//!
//! A contract is called, given something and deployed with
//! [`ActOnSmartContract`](crate::platform::transition::smart_contract::ActOnSmartContract).
//! The tokens a contract holds are read as an identity's are: those of its main bucket under
//! its own id, those of another under [`token_holder_id`].

use crate::platform::{Fetch, Identifier, Query, QuerySettings};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_contract_execution_request::get_contract_execution_request_v0::{
    self as request, PollKind, Query as RequestedQuery,
};
use dapi_grpc::platform::v0::get_contract_execution_request::GetContractExecutionRequestV0;
use dapi_grpc::platform::v0::{get_contract_execution_request, GetContractExecutionRequest};
use dpp::fee::Credits;
use dpp::platform_value::{BinaryData, Bytes32};
pub use dpp::smart_contract::holder::token_holder_id;
use dpp::smart_contract::job::ContractJob;
use dpp::smart_contract::poll::{
    ContractPoll, ContractPollKind, ContractPollSubject, StoredContractVote,
};
use dpp::smart_contract::receipt::ContractReceipt;
use dpp::smart_contract::state::ContractExecutionState;
use dpp::smart_contract::version::ContractVersion;
use dpp::version::feature_initial_protocol_versions::SMART_CONTRACT_INITIAL_PROTOCOL_VERSION;
use dpp::voting::votes::contract_vote::ContractVote;
use dpp::voting::votes::Vote;
pub use drive::query::smart_contract_query::{
    OpenContractPoll, SmartContractDriveQuery as SmartContractQuery, SmartContractQueryResult,
    DEFAULT_SMART_CONTRACT_PAGE,
};
use std::collections::BTreeMap;

impl Query<GetContractExecutionRequest> for SmartContractQuery {
    fn query(&self, settings: &QuerySettings<'_>) -> Result<GetContractExecutionRequest, Error> {
        Ok(GetContractExecutionRequest {
            version: Some(get_contract_execution_request::Version::V0(
                GetContractExecutionRequestV0 {
                    query: Some(requested(self)),
                    prove: settings.prove,
                },
            )),
        })
    }
}

fn requested(query: &SmartContractQuery) -> RequestedQuery {
    let bytes = |ids: &[Identifier]| ids.iter().map(Identifier::to_vec).collect::<Vec<_>>();
    match query {
        SmartContractQuery::State { contract_id } => RequestedQuery::State(request::State {
            contract_id: contract_id.to_vec(),
        }),
        SmartContractQuery::Versions {
            contract_id,
            start_after,
            limit,
        } => RequestedQuery::Versions(request::Versions {
            contract_id: contract_id.to_vec(),
            start_after: *start_after,
            limit: Some(u32::from(*limit)),
        }),
        SmartContractQuery::Modules {
            contract_id,
            code_hashes,
        } => RequestedQuery::Modules(request::Modules {
            contract_id: contract_id.to_vec(),
            code_hashes: code_hashes.iter().map(Bytes32::to_vec).collect(),
        }),
        SmartContractQuery::Credits {
            contract_id,
            buckets,
        } => RequestedQuery::Credits(request::Credits {
            contract_id: contract_id.to_vec(),
            buckets: buckets.clone(),
        }),
        SmartContractQuery::Buckets {
            contract_id,
            start_after,
            limit,
        } => RequestedQuery::Buckets(request::Buckets {
            contract_id: contract_id.to_vec(),
            start_after: start_after.clone(),
            limit: Some(u32::from(*limit)),
        }),
        SmartContractQuery::Receipts {
            contract_id,
            receipt_ids,
        } => RequestedQuery::Receipts(request::Receipts {
            contract_id: contract_id.to_vec(),
            receipt_ids: bytes(receipt_ids),
        }),
        SmartContractQuery::Jobs {
            contract_id,
            start_after,
            limit,
        } => RequestedQuery::Jobs(request::Jobs {
            contract_id: contract_id.to_vec(),
            start_after: start_after.as_ref().map(Identifier::to_vec),
            limit: Some(u32::from(*limit)),
        }),
        SmartContractQuery::Job {
            contract_id,
            job_id,
        } => RequestedQuery::Job(request::Job {
            contract_id: contract_id.to_vec(),
            job_id: job_id.to_vec(),
        }),
        SmartContractQuery::Polls { poll_ids } => RequestedQuery::Polls(request::Polls {
            poll_ids: bytes(poll_ids),
        }),
        SmartContractQuery::OpenPolls {
            kind,
            start_after,
            limit,
        } => RequestedQuery::OpenPolls(request::OpenPolls {
            kind: match kind {
                ContractPollKind::VersionReady => PollKind::VersionReady,
                ContractPollKind::NetworkAction => PollKind::NetworkAction,
            }
            .into(),
            start_after: start_after.map(|poll| request::open_polls::Position {
                in_favour: poll.in_favour,
                poll_id: poll.poll_id.to_vec(),
            }),
            limit: Some(u32::from(*limit)),
        }),
        SmartContractQuery::PollVotes {
            poll_id,
            start_after,
            limit,
        } => RequestedQuery::PollVotes(request::PollVotes {
            poll_id: poll_id.to_vec(),
            start_after: start_after.as_ref().map(Identifier::to_vec),
            limit: Some(u32::from(*limit)),
        }),
        SmartContractQuery::PollVote {
            poll_id,
            pro_tx_hash,
        } => RequestedQuery::PollVote(request::PollVote {
            poll_id: poll_id.to_vec(),
            pro_tx_hash: pro_tx_hash.to_vec(),
        }),
    }
}

impl Fetch for SmartContractQueryResult {
    type Query = GetContractExecutionRequest;
    type Request = GetContractExecutionRequest;
}

/// The part of an answer that has the type of the question, whose verifier answers no other.
macro_rules! answer {
    ($sdk:expr, $query:expr, $variant:ident) => {
        match $sdk.smart_contract_answer($query).await? {
            SmartContractQueryResult::$variant(answer) => Ok(answer),
            other => Err(Error::InvalidProvedResponse(format!(
                "expected {} of a contract, got {other:?}",
                stringify!($variant)
            ))),
        }
    };
}

impl Sdk {
    async fn smart_contract_answer(
        &self,
        query: SmartContractQuery,
    ) -> Result<SmartContractQueryResult, Error> {
        SmartContractQueryResult::fetch(self, query)
            .await?
            .ok_or_else(|| {
                Error::InvalidProvedResponse("a contract execution query has no answer".to_string())
            })
    }

    /// The state of a contract's code: its active and waiting versions, and whether it is
    /// frozen or wiped. `None` for a contract without code, and for one that does not exist.
    pub async fn contract_execution_state(
        &self,
        contract_id: Identifier,
    ) -> Result<Option<ContractExecutionState>, Error> {
        answer!(self, SmartContractQuery::State { contract_id }, State)
    }

    /// The versions of a contract, by number, from the one after `start_after`.
    pub async fn contract_versions(
        &self,
        contract_id: Identifier,
        start_after: Option<u32>,
        limit: Option<u16>,
    ) -> Result<BTreeMap<u32, ContractVersion>, Error> {
        let query = SmartContractQuery::Versions {
            contract_id,
            start_after,
            limit: limit.unwrap_or(DEFAULT_SMART_CONTRACT_PAGE),
        };
        answer!(self, query, Versions)
    }

    /// The WebAssembly modules of a contract with these hashes, `None` for one it does not
    /// store.
    pub async fn contract_modules(
        &self,
        contract_id: Identifier,
        code_hashes: Vec<Bytes32>,
    ) -> Result<BTreeMap<Bytes32, Option<BinaryData>>, Error> {
        let query = SmartContractQuery::Modules {
            contract_id,
            code_hashes,
        };
        answer!(self, query, Modules)
    }

    /// The credits in these buckets of a contract.
    pub async fn contract_bucket_credits(
        &self,
        contract_id: Identifier,
        buckets: Vec<String>,
    ) -> Result<BTreeMap<String, Credits>, Error> {
        let query = SmartContractQuery::Credits {
            contract_id,
            buckets,
        };
        answer!(self, query, Credits)
    }

    /// The names of the buckets of a contract that credits were put in, in order.
    pub async fn contract_bucket_names(
        &self,
        contract_id: Identifier,
        start_after: Option<String>,
        limit: Option<u16>,
    ) -> Result<Vec<String>, Error> {
        let query = SmartContractQuery::Buckets {
            contract_id,
            start_after,
            limit: limit.unwrap_or(DEFAULT_SMART_CONTRACT_PAGE),
        };
        answer!(self, query, Buckets)
    }

    /// These receipts of a contract, `None` for one that is not stored: it was never written,
    /// or is no longer kept.
    pub async fn contract_receipts(
        &self,
        contract_id: Identifier,
        receipt_ids: Vec<Identifier>,
    ) -> Result<BTreeMap<Identifier, Option<ContractReceipt>>, Error> {
        let query = SmartContractQuery::Receipts {
            contract_id,
            receipt_ids,
        };
        answer!(self, query, Receipts)
    }

    /// The scheduled calls of a contract, by id, from the one after `start_after`.
    pub async fn contract_jobs(
        &self,
        contract_id: Identifier,
        start_after: Option<Identifier>,
        limit: Option<u16>,
    ) -> Result<BTreeMap<Identifier, ContractJob>, Error> {
        let query = SmartContractQuery::Jobs {
            contract_id,
            start_after,
            limit: limit.unwrap_or(DEFAULT_SMART_CONTRACT_PAGE),
        };
        answer!(self, query, Jobs)
    }

    /// One scheduled call of a contract, if it is still to run.
    pub async fn contract_job(
        &self,
        contract_id: Identifier,
        job_id: Identifier,
    ) -> Result<Option<ContractJob>, Error> {
        let query = SmartContractQuery::Job {
            contract_id,
            job_id,
        };
        answer!(self, query, Job)
    }

    /// These polls about contracts, `None` for one that is not stored.
    pub async fn contract_polls(
        &self,
        poll_ids: Vec<Identifier>,
    ) -> Result<BTreeMap<Identifier, Option<ContractPoll>>, Error> {
        answer!(self, SmartContractQuery::Polls { poll_ids }, Polls)
    }

    /// The open polls of a kind, those with the fewest votes in favour first.
    pub async fn open_contract_polls(
        &self,
        kind: ContractPollKind,
        start_after: Option<OpenContractPoll>,
        limit: Option<u16>,
    ) -> Result<Vec<OpenContractPoll>, Error> {
        let query = SmartContractQuery::OpenPolls {
            kind,
            start_after,
            limit: limit.unwrap_or(DEFAULT_SMART_CONTRACT_PAGE),
        };
        answer!(self, query, OpenPolls)
    }

    /// The votes in an open poll about a contract, by the evonode's pro tx hash.
    pub async fn contract_poll_votes(
        &self,
        poll_id: Identifier,
        start_after: Option<Identifier>,
        limit: Option<u16>,
    ) -> Result<BTreeMap<Identifier, StoredContractVote>, Error> {
        let query = SmartContractQuery::PollVotes {
            poll_id,
            start_after,
            limit: limit.unwrap_or(DEFAULT_SMART_CONTRACT_PAGE),
        };
        answer!(self, query, PollVotes)
    }

    /// The vote of one evonode in an open poll about a contract, if it has one.
    pub async fn contract_poll_vote(
        &self,
        poll_id: Identifier,
        pro_tx_hash: Identifier,
    ) -> Result<Option<StoredContractVote>, Error> {
        let query = SmartContractQuery::PollVote {
            poll_id,
            pro_tx_hash,
        };
        answer!(self, query, PollVote)
    }

    /// The vote an evonode casts in the poll on `subject` about a contract, to be put with
    /// [`PutVote`](crate::platform::transition::vote::PutVote) and the evonode's voting key:
    /// in favour, or withdrawing its earlier vote. The vote is free.
    ///
    /// Only an evonode's vote is accepted, in a poll that is open, and it changes a limited
    /// number of times; the network refuses a vote that breaks one of these, and the SDK does
    /// not repeat the checks.
    pub async fn contract_vote(
        &self,
        contract_id: Identifier,
        subject: &ContractPollSubject,
        in_favour: bool,
    ) -> Result<Vote, Error> {
        self.require_protocol_version(SMART_CONTRACT_INITIAL_PROTOCOL_VERSION, "smart contracts")
            .await?;
        let poll_id = subject.poll_id(contract_id)?;
        Ok(Vote::ContractVote(ContractVote::new(poll_id, in_favour)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_always_state_a_limit_so_the_proof_can_be_verified() {
        let request_settings = Default::default();
        let request = SmartContractQuery::OpenPolls {
            kind: ContractPollKind::NetworkAction,
            start_after: Some(OpenContractPoll {
                in_favour: 4,
                poll_id: Identifier::new([2; 32]),
            }),
            limit: 9,
        }
        .query(&QuerySettings {
            request_settings: &request_settings,
            protocol_version: PlatformVersion::latest(),
            verified_protocol_version: PlatformVersion::latest().protocol_version,
            prove: true,
        })
        .expect("expected a request");
        let Some(get_contract_execution_request::Version::V0(v0)) = request.version else {
            panic!("expected a version 0 request");
        };
        assert!(v0.prove);
        assert_eq!(
            v0.query,
            Some(RequestedQuery::OpenPolls(request::OpenPolls {
                kind: PollKind::NetworkAction.into(),
                start_after: Some(request::open_polls::Position {
                    in_favour: 4,
                    poll_id: vec![2; 32],
                }),
                limit: Some(9),
            }))
        );
    }
}
