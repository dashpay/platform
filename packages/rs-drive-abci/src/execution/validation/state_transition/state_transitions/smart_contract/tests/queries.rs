//! What a node answers about a contract, and its proof as a client checks it.

use super::*;
use crate::query::tests::{assert_drive_part_of_proof_verified, NoQuorumKeysContextProvider};
use dapi_grpc::platform::v0::get_contract_execution_request::get_contract_execution_request_v0::{
    self as request, open_polls::Position, PollKind, Query,
};
use dapi_grpc::platform::v0::get_contract_execution_request::GetContractExecutionRequestV0;
use dapi_grpc::platform::v0::get_contract_execution_response::get_contract_execution_response_v0::{
    answer, Result as ResponseResult,
};
use dapi_grpc::platform::v0::get_contract_execution_response::{
    GetContractExecutionResponseV0, Version as ResponseVersion,
};
use dapi_grpc::platform::v0::{GetContractExecutionRequest, GetContractExecutionResponse};
use dpp::dashcore::Network;
use dpp::smart_contract::abi::host::{JobRequest, OnFailure};
use dpp::smart_contract::poll::ContractPollKind;
use drive::query::smart_contract_query::{
    OpenContractPoll, SmartContractDriveQuery, SmartContractQueryResult,
};
use drive_proof_verifier::FromProof;

impl World {
    /// The answer of the node.
    fn query(&self, query: Query, prove: bool) -> GetContractExecutionResponse {
        let state = self.platform.state.load();
        self.platform
            .query_contract_execution(
                GetContractExecutionRequestV0 {
                    query: Some(query),
                    prove,
                }
                .into(),
                &state,
                PlatformVersion::latest(),
            )
            .expect("expected the query to run")
            .into_data()
            .expect("expected an answer")
    }

    /// Asks the node with and without a proof, and checks that the proof shows what is stored.
    fn assert_answers(&self, query: Query, drive_query: SmartContractDriveQuery) {
        let platform_version = PlatformVersion::latest();
        let stored = drive_query
            .execute_no_proof(&self.platform.drive, None, &mut vec![], platform_version)
            .expect("expected Drive to answer");

        let GetContractExecutionResponse {
            version:
                Some(ResponseVersion::V0(GetContractExecutionResponseV0 {
                    result: Some(ResponseResult::Answer(given)),
                    metadata: Some(_),
                })),
        } = self.query(query.clone(), false)
        else {
            panic!("expected an answer without a proof");
        };
        assert_eq!(
            entries(given.answer.as_ref().expect("expected an answer")),
            stored_entries(&stored),
            "{drive_query:?}"
        );

        let response = self.query(query.clone(), true);
        let GetContractExecutionResponse {
            version:
                Some(ResponseVersion::V0(GetContractExecutionResponseV0 {
                    result: Some(ResponseResult::Proof(proof)),
                    ..
                })),
        } = &response
        else {
            panic!("expected a proof");
        };
        let (root_hash, proved) = drive_query
            .verify_proof(&proof.grovedb_proof, platform_version)
            .expect("expected the proof to verify");
        assert_eq!(proved, stored);
        assert_eq!(
            root_hash,
            committed_root_hash(&self.platform.drive, platform_version)
        );

        let request = GetContractExecutionRequest::from(GetContractExecutionRequestV0 {
            query: Some(query),
            prove: true,
        });
        assert_drive_part_of_proof_verified(
            SmartContractQueryResult::maybe_from_proof_with_metadata(
                request,
                response,
                Network::Testnet,
                platform_version,
                &NoQuorumKeysContextProvider,
            )
            .expect_err("expected no quorum key"),
        );
    }
}

/// How many entries an answer has that are stored.
fn entries(answer: &answer::Answer) -> usize {
    match answer {
        answer::Answer::State(state) => state.state.iter().count(),
        answer::Answer::Versions(versions) => versions.versions.len(),
        answer::Answer::Modules(modules) => {
            modules.modules.iter().filter(|m| m.code.is_some()).count()
        }
        answer::Answer::Credits(credits) => credits.credits.len(),
        answer::Answer::Buckets(buckets) => buckets.names.len(),
        answer::Answer::Receipts(records)
        | answer::Answer::Jobs(records)
        | answer::Answer::Polls(records) => {
            let stored = records.records.iter().filter(|r| r.record.is_some());
            stored.count()
        }
        answer::Answer::OpenPolls(polls) => polls.polls.len(),
        answer::Answer::Votes(votes) => votes.votes.len(),
    }
}

fn stored_entries(stored: &SmartContractQueryResult) -> usize {
    match stored {
        SmartContractQueryResult::State(state) => state.iter().count(),
        SmartContractQueryResult::Versions(versions) => versions.len(),
        SmartContractQueryResult::Modules(modules) => modules.values().flatten().count(),
        SmartContractQueryResult::Credits(credits) => credits.len(),
        SmartContractQueryResult::Buckets(names) => names.len(),
        SmartContractQueryResult::Receipts(receipts) => receipts.values().flatten().count(),
        SmartContractQueryResult::Jobs(jobs) => jobs.len(),
        SmartContractQueryResult::Job(job) => job.iter().count(),
        SmartContractQueryResult::Polls(polls) => polls.values().flatten().count(),
        SmartContractQueryResult::OpenPolls(polls) => polls.len(),
        SmartContractQueryResult::PollVotes(votes) => votes.len(),
        SmartContractQueryResult::PollVote(vote) => vote.iter().count(),
    }
}

#[tokio::test]
async fn should_prove_the_answer_to_every_question() {
    let mut world = World::new().await;
    let contract_id = world.id();
    let other_id = Identifier::new([7; 32]);
    let funding = world
        .call(ContractMethodCall {
            deposits: vec![credits(500_000_000)],
            ..run(&[])
        })
        .await;
    assert_success(&funding.result);
    let HostResponse::Id(job_id) = world
        .ask(HostRequest::ScheduleJob(JobRequest {
            contract_id: None,
            method: RUN.to_string(),
            arguments: vec![],
            first_run_ms: world.now_ms.get() + 24 * HOUR_MS,
            period_ms: None,
            payer_bucket: MAIN.to_string(),
            max_fee: 100_000_000,
            on_failure: OnFailure::Drop,
            cancel_authority: None,
        }))
        .await
    else {
        panic!("expected the id of a job");
    };
    let job_id = Identifier::new(job_id);
    world.deploy(1, |_| {}).await;
    let pending = world.state().pending.expect("expected a pending version");
    let poll_id = ContractPollSubject::VersionReady {
        version: pending.version,
        manifest_hash: pending.manifest_hash,
    }
    .poll_id(contract_id)
    .expect("expected the id of the poll");
    let vote = world.vote(0, poll_id, true).await;
    world.succeed(vec![vote]);
    let evonode = world.evonodes[0].pro_tx_hash;
    let Manifest::V0(manifest) = deployment(0, |_| {}).manifest;
    let code_hash = Bytes32::new(manifest.modules[0].code_hash);

    let id = contract_id.to_vec();
    let questions = [
        (
            Query::State(request::State {
                contract_id: id.clone(),
            }),
            SmartContractDriveQuery::State { contract_id },
        ),
        // A contract without code, and a poll that never opened, have no trees of their own.
        (
            Query::State(request::State {
                contract_id: other_id.to_vec(),
            }),
            SmartContractDriveQuery::State {
                contract_id: other_id,
            },
        ),
        (
            Query::Receipts(request::Receipts {
                contract_id: other_id.to_vec(),
                receipt_ids: vec![other_id.to_vec()],
            }),
            SmartContractDriveQuery::Receipts {
                contract_id: other_id,
                receipt_ids: vec![other_id],
            },
        ),
        (
            Query::PollVotes(request::PollVotes {
                poll_id: other_id.to_vec(),
                start_after: None,
                limit: Some(5),
            }),
            SmartContractDriveQuery::PollVotes {
                poll_id: other_id,
                start_after: None,
                limit: 5,
            },
        ),
        (
            Query::Versions(request::Versions {
                contract_id: id.clone(),
                start_after: Some(1),
                limit: Some(5),
            }),
            SmartContractDriveQuery::Versions {
                contract_id,
                start_after: Some(1),
                limit: 5,
            },
        ),
        (
            Query::Modules(request::Modules {
                contract_id: id.clone(),
                code_hashes: vec![code_hash.to_vec(), vec![9; 32]],
            }),
            SmartContractDriveQuery::Modules {
                contract_id,
                code_hashes: vec![code_hash, Bytes32::new([9; 32])],
            },
        ),
        (
            Query::Credits(request::Credits {
                contract_id: id.clone(),
                buckets: vec![MAIN.to_string(), "none".to_string()],
            }),
            SmartContractDriveQuery::Credits {
                contract_id,
                buckets: vec![MAIN.to_string(), "none".to_string()],
            },
        ),
        (
            Query::Buckets(request::Buckets {
                contract_id: id.clone(),
                start_after: None,
                limit: Some(5),
            }),
            SmartContractDriveQuery::Buckets {
                contract_id,
                start_after: None,
                limit: 5,
            },
        ),
        (
            Query::Receipts(request::Receipts {
                contract_id: id.clone(),
                receipt_ids: vec![funding.receipt_id.to_vec(), other_id.to_vec()],
            }),
            SmartContractDriveQuery::Receipts {
                contract_id,
                receipt_ids: vec![funding.receipt_id, other_id],
            },
        ),
        (
            Query::Jobs(request::Jobs {
                contract_id: id.clone(),
                start_after: None,
                limit: Some(5),
            }),
            SmartContractDriveQuery::Jobs {
                contract_id,
                start_after: None,
                limit: 5,
            },
        ),
        (
            Query::Job(request::Job {
                contract_id: id.clone(),
                job_id: job_id.to_vec(),
            }),
            SmartContractDriveQuery::Job {
                contract_id,
                job_id,
            },
        ),
        (
            Query::Polls(request::Polls {
                poll_ids: vec![poll_id.to_vec(), other_id.to_vec()],
            }),
            SmartContractDriveQuery::Polls {
                poll_ids: vec![poll_id, other_id],
            },
        ),
        (
            Query::OpenPolls(request::OpenPolls {
                kind: PollKind::VersionReady as i32,
                start_after: Some(Position {
                    in_favour: 0,
                    poll_id: other_id.to_vec(),
                }),
                limit: Some(5),
            }),
            SmartContractDriveQuery::OpenPolls {
                kind: ContractPollKind::VersionReady,
                start_after: Some(OpenContractPoll {
                    in_favour: 0,
                    poll_id: other_id,
                }),
                limit: 5,
            },
        ),
        (
            Query::PollVotes(request::PollVotes {
                poll_id: poll_id.to_vec(),
                start_after: None,
                limit: Some(5),
            }),
            SmartContractDriveQuery::PollVotes {
                poll_id,
                start_after: None,
                limit: 5,
            },
        ),
        (
            Query::PollVote(request::PollVote {
                poll_id: poll_id.to_vec(),
                pro_tx_hash: evonode.to_vec(),
            }),
            SmartContractDriveQuery::PollVote {
                poll_id,
                pro_tx_hash: evonode,
            },
        ),
    ];
    for (query, drive_query) in questions {
        world.assert_answers(query, drive_query);
    }
}
