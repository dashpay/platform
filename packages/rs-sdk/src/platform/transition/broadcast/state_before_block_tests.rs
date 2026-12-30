//! A wait's state before the transition's block: asked for from protocol version 16, returned
//! beside the state after it, and failing the whole wait when it does not verify.

use super::{
    BroadcastStateTransition, StateBeforeBlock, StateBeforeBlockVerification,
    StateTransitionResultAroundBlock, StateTransitionWaitResult, TransitionSubmission, WaitPolicy,
};
use crate::error::WaitRefusal;
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk, SdkBuilder};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Error as WaitError, Result as WaitResult, TransactionReceipt,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    StateBeforeBlock as StateBeforeBlockInResponse, Version as WaitVersion,
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{Proof, ResponseMetadata, WaitForStateTransitionResultResponse};
use dapi_grpc::tonic::Code;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::signature::IdentityNotFoundError;
use dpp::consensus::ConsensusError;
use dpp::identity::PartialIdentity;
use dpp::prelude::{DataContract, Identifier};
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::{
    AffectedState, ExecutionProved,
};
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::block_proof::fixtures::{
    owner_answer, state_proofs_around, TestQuorum, CHAIN_ID,
};

use rs_dapi_client::{CanRetry, ExecutionResponse, RequestSettings};

/// The block the node reports executed the transfer.
pub(super) const HEIGHT: u64 = 42;

pub(super) fn transfer() -> StateTransition {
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

pub(super) fn sdk() -> Sdk {
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    sdk.set_context_provider(TestQuorum::new()).unwrap();
    sdk
}

/// One attempt, so that a refused answer ends the wait instead of moving to another node.
pub(super) fn one_attempt(prove_state_before_block: Option<bool>) -> PutSettings {
    PutSettings {
        request_settings: RequestSettings {
            retries: Some(0),
            ..Default::default()
        },
        prove_state_before_block,
        ..Default::default()
    }
}

pub(super) fn metadata_at(height: u64) -> ResponseMetadata {
    ResponseMetadata {
        height,
        chain_id: CHAIN_ID.into(),
        protocol_version: PlatformVersion::latest().protocol_version,
        ..Default::default()
    }
}

/// The fee the result of the block [`block_of`] builds records for its transition.
pub(super) const RECEIPT_FEE: i64 = 123;

/// The block at [`HEIGHT`] that holds `transition` with `code`: the receipt of its inclusion,
/// then the proofs of the state the block before it left and of the state it left, naming
/// their blocks as an honest node's do ([`state_proofs_around`]).
pub(super) fn block_of(
    transition: &StateTransition,
    code: u32,
) -> (TransactionReceipt, Proof, Proof) {
    let submission = TransitionSubmission::for_legacy_wait(transition).unwrap();
    let transaction = submission.request().state_transition.clone();
    let mut block = owner_answer(HEIGHT, &[(transaction, code, vec![], RECEIPT_FEE)], &[0]);
    let tx = block.transactions.pop().unwrap();
    let block_proof = block.proof.unwrap();
    let (before, after) = state_proofs_around(&block_proof);
    let receipt = TransactionReceipt {
        code,
        result_data: tx.result_data,
        gas_used: tx.gas_used,
        block_proof: Some(block_proof),
        transaction_proof: tx.proof,
    };
    (receipt, before, after)
}

/// The receipt of `transition`'s inclusion with `code` in block [`HEIGHT`].
pub(super) fn receipt(transition: &StateTransition, code: u32) -> TransactionReceipt {
    block_of(transition, code).0
}

/// The answer that proves `transition` executed in block [`HEIGHT`], with the state before
/// that block when given.
pub(super) fn proved(
    transition: &StateTransition,
    state_before_block: Option<StateBeforeBlockInResponse>,
) -> WaitForStateTransitionResultResponseV1 {
    let (receipt, _, after) = block_of(transition, 0);
    WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Proof(after)),
        metadata: Some(metadata_at(HEIGHT)),
        state_before_block,
        transaction_receipt: Some(receipt),
        state_after_block: None,
    }
}

/// The state before the block that executed `transition`, its metadata saying it is of block
/// `height`.
fn before_at(transition: &StateTransition, height: u64) -> StateBeforeBlockInResponse {
    StateBeforeBlockInResponse {
        proof: Some(block_of(transition, 0).1),
        metadata: Some(metadata_at(height)),
    }
}

/// Answer the wait `settings` send for `transition` with `wait`.
pub(super) async fn answer(
    sdk: &Sdk,
    transition: &StateTransition,
    settings: Option<&PutSettings>,
    wait: WaitForStateTransitionResultResponseV1,
) {
    let submission = TransitionSubmission::for_legacy_wait(transition).unwrap();
    let request = WaitPolicy::new(AffectedState, PlatformVersion::latest())
        .wait_request(&submission, settings);
    let wire: WaitForStateTransitionResultResponse = wait.into();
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
}

/// The balances a transfer's proof reads.
pub(super) fn transfer_outcome() -> StateTransitionProofOutcome {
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

/// Wait with a verifier that answers `verified`, as the proof verifier does for an answer
/// carrying a state before the block, none, or one it has no reader for.
async fn wait_verified_as(
    sdk: &Sdk,
    transition: &StateTransition,
    require: StateTransitionProofGuarantee,
    verified: fn() -> StateBeforeBlockVerification,
) -> Result<StateTransitionWaitResult, Error> {
    let submission = TransitionSubmission::for_legacy_wait(transition).unwrap();
    submission
        .wait_with_verifier::<_, _, Error>(
            sdk,
            None,
            WaitPolicy::new(require, PlatformVersion::latest()),
            |_request, response, inclusion, _arrival| async move {
                let Some(WaitVersion::V1(wait)) = response.version else {
                    panic!("expected a version 1 answer")
                };
                // The answer as it arrived, beside the receipt verified once before the state
                // proofs are read
                assert!(wait.transaction_receipt.is_some());
                assert!(inclusion.is_some());
                Ok(StateTransitionResultAroundBlock {
                    outcome: transfer_outcome(),
                    metadata: wait.metadata.unwrap(),
                    state_before_block: verified(),
                    receipt: inclusion,
                })
            },
        )
        .await
}

fn verified_before() -> StateBeforeBlockVerification {
    StateBeforeBlockVerification::Verified(Box::new(StateBeforeBlock {
        state: StateTransitionProofResult::VerifiedBalanceTransfer(
            PartialIdentity {
                id: Identifier::from([1; 32]),
                loaded_public_keys: Default::default(),
                balance: Some(10_000),
                revision: None,
                not_found_public_keys: Default::default(),
            },
            PartialIdentity {
                id: Identifier::from([2; 32]),
                loaded_public_keys: Default::default(),
                balance: None,
                revision: None,
                not_found_public_keys: Default::default(),
            },
        ),
        owner_balance: None,
        metadata: metadata_at(HEIGHT - 1),
        proof: Proof::default(),
    }))
}

/// The three answers a node can give about the state before the block are each an ordinary
/// wait result, beside the state after it and the receipt: verified, absent (the wait reached
/// the node after the block was finalized), and carried without a reader for it.
#[tokio::test]
async fn should_return_each_kind_of_state_before_the_block_beside_the_state_after_it() {
    let cases: [(fn() -> StateBeforeBlockVerification, bool); 3] = [
        (verified_before, true),
        (|| StateBeforeBlockVerification::NotInResponse, false),
        (|| StateBeforeBlockVerification::NotReadable, false),
    ];
    for (verified, carried) in cases {
        for require in [AffectedState, ExecutionProved] {
            let sdk = sdk();
            let transition = transfer();
            let before = carried.then(|| before_at(&transition, HEIGHT - 1));
            answer(&sdk, &transition, None, proved(&transition, before)).await;

            let wait = wait_verified_as(&sdk, &transition, require, verified)
                .await
                .expect("an ordinary wait result");

            assert_eq!(wait.state_before_block, verified());
            assert_eq!(
                wait.verified_state_before_block().is_some(),
                matches!(verified(), StateBeforeBlockVerification::Verified(_))
            );
            assert_eq!(wait.outcome, transfer_outcome());
            assert_eq!(wait.metadata.height, HEIGHT);
            // The receipt, not the state before the block, proves the transfer executed
            assert_eq!(wait.receipt.unwrap().code, 0);
            assert!(wait.is_execution_proved());
            // The typed result is what it was before the state before the block existed
            assert_eq!(
                wait.into_result::<StateTransitionProofResult>().unwrap(),
                transfer_outcome().into_result()
            );
        }
    }
}

/// A typed result keeps everything the wait established: the typed value comes out of the
/// result, the state before the block and the receipt are moved across, and a result of
/// another type fails as the plain typed wait fails.
#[tokio::test]
async fn should_keep_the_state_before_the_block_beside_the_typed_value() {
    for verified in [
        verified_before as fn() -> StateBeforeBlockVerification,
        || StateBeforeBlockVerification::NotInResponse,
    ] {
        let sdk = sdk();
        let transition = transfer();
        answer(&sdk, &transition, None, proved(&transition, None)).await;
        let wait = wait_verified_as(&sdk, &transition, AffectedState, verified)
            .await
            .expect("an ordinary wait result");
        let receipt = wait.receipt;

        let typed = wait
            .into_typed::<(PartialIdentity, PartialIdentity)>()
            .expect("a balance transfer");

        assert_eq!(
            StateTransitionProofResult::VerifiedBalanceTransfer(
                typed.value.0.clone(),
                typed.value.1.clone()
            ),
            transfer_outcome().into_result()
        );
        assert_eq!(typed.guarantee, AffectedState);
        assert_eq!(typed.metadata.height, HEIGHT);
        assert_eq!(typed.receipt, receipt);
        assert!(typed.is_execution_proved());
        assert_eq!(typed.state_before_block, verified());
    }

    let sdk = sdk();
    let transition = transfer();
    answer(&sdk, &transition, None, proved(&transition, None)).await;
    let wait = wait_verified_as(&sdk, &transition, AffectedState, verified_before)
        .await
        .expect("an ordinary wait result");
    let typed_error = wait
        .into_typed::<DataContract>()
        .expect_err("a transfer is not a contract");
    let plain_sdk = self::sdk();
    answer(&plain_sdk, &transition, None, proved(&transition, None)).await;
    let plain_error = wait_verified_as(&plain_sdk, &transition, AffectedState, verified_before)
        .await
        .expect("an ordinary wait result")
        .into_result::<DataContract>()
        .expect_err("a transfer is not a contract");
    assert_eq!(typed_error.to_string(), plain_error.to_string());
}

/// A state before the block that does not verify fails the whole wait: the state after the
/// block is not returned on its own. Each answer here is refused by the proof verifier the
/// wait runs before it reads either proof.
#[tokio::test]
async fn should_fail_the_whole_wait_when_the_state_before_the_block_does_not_verify() {
    let transition = transfer();
    let mut other_chain = before_at(&transition, HEIGHT - 1);
    other_chain.metadata.as_mut().unwrap().chain_id = "another-chain".into();
    let mut without_proof = before_at(&transition, HEIGHT - 1);
    without_proof.proof = None;
    let mut without_metadata = before_at(&transition, HEIGHT - 1);
    without_metadata.metadata = None;
    let cases = [
        // Not of the block before: the same block, two before, and a later one
        before_at(&transition, HEIGHT),
        before_at(&transition, HEIGHT - 2),
        before_at(&transition, HEIGHT + 1),
        other_chain,
        without_proof,
        without_metadata,
    ];
    for before in cases {
        for require in [AffectedState, ExecutionProved] {
            let sdk = sdk();
            let settings = one_attempt(None);
            // The receipt ties both proofs to the transfer's block 42, so that only the state
            // before the block can refuse the answer
            let wait = proved(&transition, Some(before.clone()));
            answer(&sdk, &transition, Some(&settings), wait).await;

            let error = transition
                .wait_for_outcome(&sdk, require, Some(settings))
                .await
                .expect_err("a state before the block that does not verify fails the wait");

            assert!(
                matches!(
                    &error,
                    Error::Proof(
                        drive_proof_verifier::Error::ResponseDecodeError { .. }
                            | drive_proof_verifier::Error::NoProofInResult
                            | drive_proof_verifier::Error::EmptyResponseMetadata
                    )
                ),
                "{before:?}: {error:?}"
            );
        }
    }
}

/// A receipt of another block than the one the state after the transition is of refuses an
/// answer carrying the state before the block, as the two must bracket the block that
/// executed it.
#[tokio::test]
async fn should_fail_the_wait_when_the_pair_does_not_bracket_the_receipts_block() {
    let sdk = sdk();
    let transition = transfer();
    let settings = one_attempt(None);
    let mut wait = proved(&transition, Some(before_at(&transition, HEIGHT)));
    wait.metadata = Some(metadata_at(HEIGHT + 1));
    answer(&sdk, &transition, Some(&settings), wait).await;

    let error = transition
        .wait_for_outcome(&sdk, AffectedState, Some(settings))
        .await
        .expect_err("a pair around another block fails the wait");

    assert!(
        matches!(
            &error,
            Error::Proof(drive_proof_verifier::Error::InvalidBlockProof(_))
        ),
        "{error:?}"
    );
}

/// A wait the settings tell not to ask for the state before the block sends a request without
/// the flag, and a node answers it without one.
#[tokio::test]
async fn should_not_ask_for_the_state_before_the_block_when_the_settings_say_not_to() {
    let sdk = sdk();
    let transition = transfer();
    let settings = one_attempt(Some(false));
    // Only the request without the flag is answered
    answer(
        &sdk,
        &transition,
        Some(&settings),
        proved(&transition, None),
    )
    .await;
    let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
    let asked = submission.wait_request_v1(true);
    let not_asked = submission.wait_request_v1(false);

    let wait = submission
        .wait_with_verifier::<_, _, Error>(
            &sdk,
            Some(settings),
            WaitPolicy::new(AffectedState, PlatformVersion::latest()),
            |_request, response, inclusion, _arrival| async move {
                let metadata = match response.version {
                    Some(WaitVersion::V1(wait)) => wait.metadata.unwrap(),
                    _ => panic!("expected a version 1 answer"),
                };
                Ok(StateTransitionResultAroundBlock {
                    outcome: transfer_outcome(),
                    metadata,
                    state_before_block: StateBeforeBlockVerification::NotInResponse,
                    receipt: inclusion,
                })
            },
        )
        .await
        .unwrap();

    assert_eq!(
        wait.state_before_block,
        StateBeforeBlockVerification::NotInResponse
    );
    let dapi = sdk.mock_dapi().lock().await;
    assert_eq!(dapi.request_count(&not_asked), 1);
    assert_eq!(dapi.request_count(&asked), 0);
}

/// A version 1 answer that says the node could not build the proof of a transition that
/// executed (a gRPC status code and no receipt) moves the wait to another node, as the
/// gRPC status a version 0 wait gets for it does. A refusal of the transition itself, with a
/// consensus error's code, is still the transition's refusal.
#[tokio::test]
async fn should_move_to_another_node_when_a_v1_answer_reports_a_failed_proof() {
    for code in [Code::Internal, Code::Unavailable, Code::DataLoss] {
        let sdk = sdk();
        let transition = transfer();
        let settings = one_attempt(None);
        let failed = WaitForStateTransitionResultResponseV1 {
            result: Some(WaitResult::Error(WaitError {
                code: code as u32,
                message: "failed to build execution proof".into(),
                ..Default::default()
            })),
            ..Default::default()
        };
        answer(&sdk, &transition, Some(&settings), failed).await;

        for require in [AffectedState, ExecutionProved] {
            let error = transition
                .wait_for_outcome(&sdk, require, Some(settings))
                .await
                .expect_err("no node built the proof");

            // Neither the transition's refusal nor a missing receipt: the node's answer had
            // no proof, which bans it and moves the wait on while retries are left
            let error = match error {
                Error::NoAvailableAddressesToRetry(inner) => *inner,
                error => error,
            };
            assert!(
                matches!(
                    error,
                    Error::Proof(drive_proof_verifier::Error::NoProofInResult)
                ),
                "{code:?}: {error:?}"
            );
            assert!(error.can_retry(), "{code:?}: another node is asked");
        }
    }

    // The transition's own refusal, without the receipt that would prove it was paid
    let sdk = sdk();
    let transition = transfer();
    let settings = one_attempt(None);
    let cause: ConsensusError = IdentityNotFoundError::new(Identifier::from([1; 32])).into();
    let refused = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Error(WaitError {
            code: cause.code(),
            message: "identity not found".into(),
            data: cause
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .unwrap(),
            item_index: None,
        })),
        ..Default::default()
    };
    answer(&sdk, &transition, Some(&settings), refused).await;
    let affected = transition
        .wait_for_outcome(&sdk, AffectedState, Some(settings))
        .await
        .expect_err("refused");
    // A credit transfer's refusal stays unconfirmed, the node's refusal inside
    assert!(
        matches!(
            &affected,
            Error::StateTransitionResultUnconfirmed(inner)
                if matches!(inner.as_ref(), Error::StateTransitionBroadcastError(error)
                    if error.code == cause.code())
        ),
        "{affected:?}"
    );
}

/// A strict wait hands back a refusal its answer proves together with the receipt that proves
/// it. Whether that settles the submission is its kind's to say
/// ([`TransitionSubmission::settle_refusal`]): a credit transfer's stays unconfirmed.
#[tokio::test]
async fn should_hand_back_a_strict_refusal_with_the_receipt_that_proves_it() {
    let sdk = sdk();
    let transition = transfer();
    let settings = one_attempt(None);
    let cause: ConsensusError = IdentityNotFoundError::new(Identifier::from([1; 32])).into();
    let refused = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Error(WaitError {
            code: cause.code(),
            message: "identity not found".into(),
            data: cause
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .unwrap(),
            item_index: None,
        })),
        transaction_receipt: Some(receipt(&transition, cause.code())),
        ..Default::default()
    };
    answer(&sdk, &transition, Some(&settings), refused).await;

    let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
    let refusal = submission
        .wait_verified::<WaitRefusalOrError>(
            &sdk,
            Some(settings),
            WaitPolicy::new(ExecutionProved, PlatformVersion::latest()),
        )
        .await
        .expect_err("refused");
    let WaitRefusalOrError::Refusal(refusal) = refusal else {
        panic!("expected the proved refusal, got {refusal:?}")
    };
    assert!(refusal.receipt.unwrap().proved_included_paid());
    assert_eq!(refusal.error.code, cause.code());
}

/// The error a wait is read into in
/// [`should_hand_back_a_strict_refusal_with_the_receipt_that_proves_it`].
#[derive(Debug)]
enum WaitRefusalOrError {
    Refusal(WaitRefusal),
    Error(#[allow(dead_code)] Error),
}

impl From<WaitRefusal> for WaitRefusalOrError {
    fn from(refusal: WaitRefusal) -> Self {
        Self::Refusal(refusal)
    }
}

impl From<Error> for WaitRefusalOrError {
    fn from(error: Error) -> Self {
        Self::Error(error)
    }
}
