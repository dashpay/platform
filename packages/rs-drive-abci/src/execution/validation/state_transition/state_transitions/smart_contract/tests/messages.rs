//! Messages contracts publish for other chains: what the result of a transition commits to.

use super::*;
use dpp::smart_contract::abi::host::ContractCall;
use dpp::smart_contract::message::{messages_root, result_data, ContractMessage};
use dpp::version::TryIntoPlatformVersioned;
use tenderdash_abci::proto::abci::ExecTxResult;

fn publish(message: &[u8]) -> HostRequest {
    HostRequest::PublishMessage {
        message: message.to_vec(),
    }
}

/// The result of the transition as the node hands it to Tenderdash.
fn committed(call: &CallResult) -> ExecTxResult {
    let result: Option<_> = call
        .result
        .clone()
        .try_into_platform_versioned(PlatformVersion::latest())
        .expect("expected a result");
    result.expect("expected the transition to be in the block")
}

#[tokio::test]
async fn should_commit_to_what_a_call_and_the_contracts_it_calls_publish() {
    let mut world = World::new().await;
    let other_id = world.add_contract().await;
    let inner = HostRequest::CallContract(ContractCall {
        contract_id: other_id.to_buffer(),
        method: RUN.to_string(),
        arguments: script(&[Step::Ask(publish(b"second"))]).to_vec(),
        bucket: MAIN.to_string(),
        deposits: vec![],
        rights: vec![],
    });
    let call = world
        .call(run(&[
            Step::Ask(publish(b"first")),
            Step::Ask(inner),
            Step::Ask(publish(b"")),
        ]))
        .await;
    assert_success(&call.result);

    let message = |contract_id, message: &[u8]| ContractMessage {
        contract_id,
        message: message.to_vec(),
    };
    let root = messages_root(&[
        message(world.id(), b"first"),
        message(other_id, b"second"),
        message(world.id(), b""),
    ]);
    let result = committed(&call);
    assert_eq!(result.code, 0);
    assert!(root.is_some());
    assert_eq!(result.data, result_data(root));
}

#[tokio::test]
async fn should_commit_to_nothing_a_failed_or_silent_call_published() {
    let world = World::new().await;
    for steps in [vec![], vec![Step::Ask(publish(b"lost")), Step::Reject]] {
        let call = world.call(run(&steps)).await;
        let result = committed(&call);
        assert_eq!(result.code == 0, steps.is_empty());
        assert!(result.data.is_empty());
    }
}

/// Every message is hashed by itself, so what it costs is rounded up by itself.
#[tokio::test]
async fn should_charge_for_the_hash_of_each_message() {
    let world = World::new().await;
    // The block is dropped, so both calls find the same state.
    let fee = async |lengths: [usize; 2]| {
        let messages = lengths.map(|length| Step::Ask(publish(&vec![7; length])));
        let results = world.dropped_block(vec![run(&messages)], None).await;
        let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } = &results[0]
        else {
            panic!("expected a call that succeeds, got {:?}", results[0]);
        };
        fee_result.processing_fee
    };
    // With 33 bytes of the leaf, 30 fit into one block and 31 do not. The calls are as long.
    let apart = fee([30, 32]).await;
    let alike = fee([31, 31]).await;
    let block = PlatformVersion::latest()
        .fee_version
        .hashing
        .sha256_per_block;
    assert_eq!(alike - apart, block);
}

#[tokio::test]
async fn should_refuse_more_and_longer_messages_than_the_limits() {
    let world = World::new().await;
    let limits = &PlatformVersion::latest().system_limits.smart_contracts;
    let limits = limits.as_ref().expect("expected the limits").call;
    let longest = vec![7; limits.max_published_message_bytes as usize];
    let most = usize::from(limits.max_published_messages);
    let steps = |count| -> Vec<_> { (0..count).map(|_| Step::Ask(publish(&longest))).collect() };

    assert_success(&world.call(run(&steps(most))).await.result);
    assert_eq!(
        world.call(run(&steps(most + 1))).await.failure(),
        ContractCallFailure::Request {
            refusal: ContractRequestRefusal::TooManyWrites
        }
    );
    let too_long = publish(&[&longest[..], b"."].concat());
    assert_eq!(
        world.refused(too_long).await,
        ContractRequestRefusal::TooLong
    );

    let world = World::with_manifest(|manifest| {
        manifest
            .capabilities
            .retain(|capability| *capability != Capability::PublishMessages);
    })
    .await;
    assert_eq!(
        world.refused(publish(b"undeclared")).await,
        ContractRequestRefusal::Undeclared
    );
}

/// It has no result a block could commit to.
#[tokio::test]
async fn should_refuse_a_message_of_a_scheduled_call() {
    let world = World::new().await;
    world.fund(1_000_000_000).await;
    let job = world.job(&[Step::Ask(publish(b"nobody would see it"))]);
    let due = job.first_run_ms;
    let job_id = world.schedule(job).await;
    world.block_at(due);
    let receipt = world
        .job_receipt(job_id, 0, 1)
        .expect("expected the receipt of the run");
    assert_eq!(
        receipt.v0().outcome,
        ContractCallOutcome::Failed {
            failure: ContractCallFailure::Request {
                refusal: ContractRequestRefusal::Unavailable
            }
        }
    );
}
