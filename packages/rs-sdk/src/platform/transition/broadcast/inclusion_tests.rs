//! A wait's proof that the transition is in the block whose state its answer proves: the
//! receipt is verified against the submitted bytes and against the two state proofs around
//! the block, and an answer that carries the state before the block without it is refused.
//!
//! The state proofs themselves are read by the proof verifier, which these tests stand in
//! for: what is under test is what the wait accepts before it reads them.

use super::{
    StateBeforeBlockVerification, StateTransitionResultAroundBlock, StateTransitionWaitResult,
    TransitionSubmission, WaitPolicy,
};
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk, SdkBuilder};
use dapi_grpc::platform::v0::get_owner_transactions_in_block_response::GetOwnerTransactionsInBlockResponseV0;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Result as WaitResult, TransactionReceipt,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v0::Result as WaitV0Result;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    StateBeforeBlock, Version as WaitVersion, WaitForStateTransitionResultResponseV0,
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    Proof, ResponseMetadata, TenderdashBlockProof, WaitForStateTransitionResultResponse,
};
use dpp::dashcore::Network;
use dpp::identity::PartialIdentity;
use dpp::prelude::Identifier;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::AffectedState;
use dpp::state_transition::proof_result::{StateTransitionProofOutcome, StateTransitionProofResult};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::block_proof::fixtures::{
    block_id_of, owner_answer, sign, state_proofs_around, TestQuorum, TestTransaction, CHAIN_ID,
    QUORUM_TYPE,
};
use drive_proof_verifier::block_proof::BlockProofError;
use rs_dapi_client::{ExecutionResponse, RequestSettings};
use std::sync::atomic::{AtomicBool, Ordering};

/// The block that executed the transfer.
const HEIGHT: u64 = 42;

fn transfer() -> StateTransition {
    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
        IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::from([1; 32]),
            recipient_id: Identifier::from([2; 32]),
            amount: 1_000,
            nonce: 1,
            signature: vec![7; 65].into(),
            ..Default::default()
        },
    ))
}

fn sdk_of(network: Network) -> Sdk {
    let sdk = SdkBuilder::new_mock()
        .with_network(network)
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.set_context_provider(TestQuorum::new()).unwrap();
    sdk
}

fn submitted(transition: &StateTransition) -> Vec<u8> {
    TransitionSubmission::for_legacy_wait(transition)
        .unwrap()
        .request()
        .state_transition
        .clone()
}

/// The block at [`HEIGHT`]: a transaction of someone else's that paid for a refusal, then
/// the transfer, which executed. The answer proves both.
fn block(transition: &StateTransition) -> GetOwnerTransactionsInBlockResponseV0 {
    let transactions: [TestTransaction; 2] = [
        (b"another transaction".to_vec(), 40001, vec![9], 77),
        (submitted(transition), 0, vec![], 123),
    ];
    owner_answer(HEIGHT, &transactions, &[0, 1])
}

fn metadata_at(height: u64) -> ResponseMetadata {
    ResponseMetadata {
        height,
        chain_id: CHAIN_ID.into(),
        protocol_version: PlatformVersion::latest().protocol_version,
        ..Default::default()
    }
}

/// What an honest node answers a wait that asked for the state before the block: the proof
/// of the state the transfer's block left, the proof of the state the block before it left,
/// and the receipt of the transfer in that block.
fn pair_answer(transition: &StateTransition) -> WaitForStateTransitionResultResponseV1 {
    let mut block = block(transition);
    let transaction = block.transactions.pop().unwrap();
    let block_proof = block.proof.unwrap();
    let (before, after) = state_proofs_around(&block_proof);
    WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Proof(after)),
        metadata: Some(metadata_at(HEIGHT)),
        state_before_block: Some(StateBeforeBlock {
            proof: Some(before),
            metadata: Some(metadata_at(HEIGHT - 1)),
        }),
        transaction_receipt: Some(TransactionReceipt {
            code: transaction.code,
            result_data: transaction.result_data,
            gas_used: transaction.gas_used,
            block_proof: Some(block_proof),
            transaction_proof: transaction.proof,
        }),
    }
}

fn receipt(wait: &mut WaitForStateTransitionResultResponseV1) -> &mut TransactionReceipt {
    wait.transaction_receipt.as_mut().unwrap()
}

fn receipt_block(wait: &mut WaitForStateTransitionResultResponseV1) -> &mut TenderdashBlockProof {
    receipt(wait).block_proof.as_mut().unwrap()
}

fn state_proof(wait: &mut WaitForStateTransitionResultResponseV1) -> &mut Proof {
    let Some(WaitResult::Proof(proof)) = &mut wait.result else {
        panic!("expected a proved answer")
    };
    proof
}

/// Answer the transfer's version 1 wait with `wait`, from the one node the wait asks, and
/// return what the wait makes of it and whether it went on to read the state proofs.
async fn wait_answered_with(
    wait: WaitForStateTransitionResultResponseV1,
) -> (Result<StateTransitionWaitResult, Error>, bool) {
    wait_of_version_answered_with(true, wait.into()).await
}

/// The same answer as a version 0 wait gets it, which the SDK sends only below protocol
/// version 16.
fn as_version_0(
    wait: WaitForStateTransitionResultResponseV1,
) -> WaitForStateTransitionResultResponse {
    let Some(WaitResult::Proof(proof)) = wait.result else {
        panic!("expected a proved answer")
    };
    WaitForStateTransitionResultResponseV0 {
        result: Some(WaitV0Result::Proof(proof)),
        metadata: wait.metadata,
        state_before_block: wait.state_before_block,
        transaction_receipt: wait.transaction_receipt,
    }
    .into()
}

async fn wait_of_version_answered_with(
    v1: bool,
    wire: WaitForStateTransitionResultResponse,
) -> (Result<StateTransitionWaitResult, Error>, bool) {
    wait_on_network_answered_with(Network::Regtest, v1, wire).await
}

async fn wait_on_network_answered_with(
    network: Network,
    v1: bool,
    wire: WaitForStateTransitionResultResponse,
) -> (Result<StateTransitionWaitResult, Error>, bool) {
    let sdk = sdk_of(network);
    let transition = transfer();
    let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
    // One attempt, so that a refused answer ends the wait instead of moving to another node
    let settings = PutSettings {
        request_settings: RequestSettings {
            retries: Some(0),
            ..Default::default()
        },
        ..Default::default()
    };
    // From protocol version 16 every wait is a version 1 wait that asks for the state before
    // the block; below it, a version 0 wait
    let policy = if v1 {
        WaitPolicy::new(AffectedState, PlatformVersion::latest())
    } else {
        WaitPolicy::new(AffectedState, PlatformVersion::get(15).unwrap())
    };
    let request = policy.wait_request(&submission, Some(&settings));
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            &request,
            &Ok(ExecutionResponse {
                inner: wire,
                retries: 0,
                address: "http://127.0.0.1:9000".parse().unwrap(),
            }),
        )
        .unwrap();

    let read_state_proofs = AtomicBool::new(false);
    let result = submission
        .wait_with_verifier::<_, _, Error>(
            &sdk,
            Some(settings),
            policy,
            |_request, response, inclusion, _arrival| {
                read_state_proofs.store(true, Ordering::SeqCst);
                async move {
                    // The answer as it arrived, beside the receipt verified once before the
                    // state proofs are read
                    let (receipt, metadata) = match response.version {
                        Some(WaitVersion::V0(wait)) => (wait.transaction_receipt, wait.metadata),
                        Some(WaitVersion::V1(wait)) => (wait.transaction_receipt, wait.metadata),
                        None => panic!("expected a versioned answer"),
                    };
                    assert_eq!(receipt.is_some(), inclusion.is_some());
                    Ok(StateTransitionResultAroundBlock {
                        outcome: transfer_outcome(),
                        metadata: metadata.unwrap(),
                        state_before_block: StateBeforeBlockVerification::NotInResponse,
                        receipt: inclusion,
                    })
                }
            },
        )
        .await;
    (result, read_state_proofs.load(Ordering::SeqCst))
}

/// The receipt is verified for the network of the SDK: the test quorum is a local network's.
#[tokio::test]
async fn should_refuse_a_receipt_signed_by_another_networks_quorum_type() {
    let wait = pair_answer(&transfer());

    let (result, read_state_proofs) =
        wait_on_network_answered_with(Network::Testnet, true, wait.into()).await;

    assert!(!read_state_proofs);
    let error = result.err().expect("a receipt of another network");
    assert!(
        matches!(
            error,
            Error::Proof(drive_proof_verifier::Error::UnexpectedQuorumType {
                quorum_type: QUORUM_TYPE,
                network: Network::Testnet,
            })
        ),
        "{error:?}"
    );
}

/// The balances a transfer's proof reads.
fn transfer_outcome() -> StateTransitionProofOutcome {
    let partial = |id: u8, balance| PartialIdentity {
        id: Identifier::from([id; 32]),
        loaded_public_keys: Default::default(),
        balance: Some(balance),
        revision: None,
        not_found_public_keys: Default::default(),
    };
    StateTransitionProofOutcome::affected_state(
        StateTransitionProofResult::VerifiedBalanceTransfer(partial(1, 9_000), partial(2, 1_000)),
    )
}

/// Why the wait refused `wait`, which it must do before it reads a state proof.
async fn refused(wait: WaitForStateTransitionResultResponseV1) -> BlockProofError {
    let (result, read_state_proofs) = wait_answered_with(wait).await;
    assert!(
        !read_state_proofs,
        "a refused answer's state proofs must not be read"
    );
    match result {
        Err(Error::Proof(drive_proof_verifier::Error::InvalidBlockProof(error))) => error,
        other => panic!("expected the block proof to be refused, got {other:?}"),
    }
}

#[tokio::test]
async fn should_accept_an_answer_that_proves_the_transition_is_in_the_block_between_its_two_state_proofs(
) {
    let (result, read_state_proofs) = wait_answered_with(pair_answer(&transfer())).await;

    let wait = result.expect("a valid answer is accepted");
    assert!(read_state_proofs);
    let receipt = wait.receipt.expect("the receipt is verified");
    assert_eq!(
        (receipt.block_height, receipt.code, receipt.gas_used),
        (HEIGHT, 0, 123)
    );
    assert_eq!(wait.metadata.height, HEIGHT);
    assert!(wait.is_execution_proved());
}

#[tokio::test]
async fn should_refuse_an_answer_with_a_tampered_header() {
    type Change = (&'static str, fn(&mut TenderdashBlockProof));
    let changes: [Change; 4] = [
        ("data_hash", |block| {
            block.header.as_mut().unwrap().data_hash[0] ^= 1
        }),
        ("results_hash", |block| {
            block.header.as_mut().unwrap().results_hash[0] ^= 1
        }),
        ("height", |block| block.header.as_mut().unwrap().height += 1),
        ("last_block_id", |block| {
            let header = block.header.as_mut().unwrap();
            header.last_block_id.as_mut().unwrap().hash[0] ^= 1
        }),
    ];
    for (field, change) in changes {
        let mut wait = pair_answer(&transfer());
        change(receipt_block(&mut wait));

        assert!(
            matches!(
                refused(wait).await,
                BlockProofError::HeaderHashMismatch { .. }
            ),
            "{field}"
        );
    }
}

/// A header changed with its block id made to fit, and signed by a quorum the client knows,
/// is a block of its own: not the one the two state proofs are signed under.
#[tokio::test]
async fn should_refuse_a_signed_header_of_another_block_than_the_state_proofs_name() {
    let mut wait = pair_answer(&transfer());
    let block = receipt_block(&mut wait);
    let header = block.header.as_mut().unwrap();
    header.last_block_id.as_mut().unwrap().hash[0] ^= 1;
    block.block_id = Some(block_id_of(header));
    sign(block);

    assert_eq!(
        refused(wait).await,
        BlockProofError::ReceiptBlockMismatch { height: HEIGHT }
    );
}

#[tokio::test]
async fn should_refuse_an_answer_with_a_wrong_path() {
    let mut wait = pair_answer(&transfer());
    receipt(&mut wait)
        .transaction_proof
        .as_mut()
        .unwrap()
        .transaction_path[0][0] ^= 1;
    assert_eq!(
        refused(wait).await,
        BlockProofError::TransactionNotInBlock {
            height: HEIGHT,
            index: 1
        }
    );

    // The path of the block's other transaction, at this transaction's position and at its
    // own
    let other = block(&transfer()).transactions.remove(0).proof.unwrap();
    let mut wait = pair_answer(&transfer());
    receipt(&mut wait)
        .transaction_proof
        .as_mut()
        .unwrap()
        .transaction_path = other.transaction_path.clone();
    assert_eq!(
        refused(wait).await,
        BlockProofError::TransactionNotInBlock {
            height: HEIGHT,
            index: 1
        }
    );
    let mut wait = pair_answer(&transfer());
    receipt(&mut wait).transaction_proof = Some(other);
    assert_eq!(
        refused(wait).await,
        BlockProofError::TransactionNotInBlock {
            height: HEIGHT,
            index: 0
        }
    );
}

/// The transfer is in the block, and the node reports it under the result of the block's
/// other transaction, or under its own result with the other's path.
#[tokio::test]
async fn should_refuse_a_result_path_for_another_transaction() {
    let other = block(&transfer()).transactions.remove(0);
    let other_paths = other.proof.unwrap();

    let mut wait = pair_answer(&transfer());
    receipt(&mut wait)
        .transaction_proof
        .as_mut()
        .unwrap()
        .result_path = other_paths.result_path.clone();
    assert_eq!(
        refused(wait).await,
        BlockProofError::ResultNotInBlock {
            height: HEIGHT,
            index: 1
        }
    );

    // The other transaction's whole result, which its own path proves at its own position
    let mut wait = pair_answer(&transfer());
    let receipt = receipt(&mut wait);
    receipt.code = other.code;
    receipt.result_data = other.result_data;
    receipt.gas_used = other.gas_used;
    receipt.transaction_proof.as_mut().unwrap().result_path = other_paths.result_path;
    assert_eq!(
        refused(wait).await,
        BlockProofError::ResultNotInBlock {
            height: HEIGHT,
            index: 1
        }
    );
}

#[tokio::test]
async fn should_refuse_state_proofs_that_are_not_around_the_receipts_block() {
    let mut wait = pair_answer(&transfer());
    state_proof(&mut wait).block_id_hash[0] ^= 1;
    assert_eq!(
        refused(wait).await,
        BlockProofError::ReceiptBlockMismatch { height: HEIGHT }
    );

    let mut wait = pair_answer(&transfer());
    let before = wait.state_before_block.as_mut().unwrap();
    before.proof.as_mut().unwrap().block_id_hash[0] ^= 1;
    assert_eq!(
        refused(wait).await,
        BlockProofError::ReceiptPreviousBlockMismatch { height: HEIGHT }
    );
}

#[tokio::test]
async fn should_refuse_the_state_before_the_block_without_the_receipt_of_that_block() {
    let mut wait = pair_answer(&transfer());
    wait.transaction_receipt = None;

    assert_eq!(
        refused(wait).await,
        BlockProofError::StateBeforeBlockWithoutReceipt
    );
}

/// Without the state before the block a receipt stays what it was: optional, and when it is
/// there, of a block at or below the one the answer's proof is of.
#[tokio::test]
async fn should_accept_an_answer_without_the_state_before_the_block_with_or_without_a_receipt() {
    let mut wait = pair_answer(&transfer());
    wait.state_before_block = None;
    // A proof of a later block than the transfer's names another block
    wait.metadata = Some(metadata_at(HEIGHT + 3));
    state_proof(&mut wait).block_id_hash[0] ^= 1;
    let (result, _) = wait_answered_with(wait.clone()).await;
    assert_eq!(result.unwrap().receipt.unwrap().block_height, HEIGHT);

    wait.transaction_receipt = None;
    let (result, read_state_proofs) = wait_answered_with(wait).await;
    assert!(result.unwrap().receipt.is_none());
    assert!(read_state_proofs);
}

/// A version 0 answer carries the receipt in the same field, and is held to the same rule.
#[tokio::test]
async fn should_hold_a_version_0_answer_to_the_receipt_of_its_block() {
    let answer = pair_answer(&transfer());
    let (result, read_state_proofs) =
        wait_of_version_answered_with(false, as_version_0(answer.clone())).await;
    let verified = result.unwrap().receipt.expect("the receipt is verified");
    assert_eq!((verified.block_height, verified.code), (HEIGHT, 0));
    assert!(read_state_proofs);

    type Change = (
        fn(&mut WaitForStateTransitionResultResponseV1),
        BlockProofError,
    );
    let changes: [Change; 4] = [
        (
            |wait| wait.transaction_receipt = None,
            BlockProofError::StateBeforeBlockWithoutReceipt,
        ),
        (
            |wait| state_proof(wait).block_id_hash[0] ^= 1,
            BlockProofError::ReceiptBlockMismatch { height: HEIGHT },
        ),
        (
            |wait| receipt_block(wait).header.as_mut().unwrap().data_hash[0] ^= 1,
            BlockProofError::HeaderHashMismatch { height: HEIGHT },
        ),
        (
            |wait| {
                let paths = receipt(wait).transaction_proof.as_mut().unwrap();
                paths.result_path[0][0] ^= 1
            },
            BlockProofError::ResultNotInBlock {
                height: HEIGHT,
                index: 1,
            },
        ),
    ];
    for (change, expected) in changes {
        let mut wait = answer.clone();
        change(&mut wait);

        let (result, read_state_proofs) =
            wait_of_version_answered_with(false, as_version_0(wait)).await;

        assert!(!read_state_proofs, "{expected:?}");
        match result {
            Err(Error::Proof(drive_proof_verifier::Error::InvalidBlockProof(error))) => {
                assert_eq!(error, expected)
            }
            other => panic!("expected {expected:?}, got {other:?}"),
        }
    }
}
