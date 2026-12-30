//! The state of a refused transition's keys around the block that refused it after its signer
//! paid: read beside the receipt from a version 1 answer that carries it, returned on the
//! refusal error with that receipt, and failing the whole answer when it does not verify.
//!
//! The receipts and the block ids the pairs name are real: a quorum-signed block holds the
//! transition, and the two state proofs name that block and the one before it
//! ([`block_of`]). The test proofs hold no GroveDB state, so where a test needs the pair read
//! as verified, the reading of the two proofs is stubbed
//! ([`Sdk::stub_mock_refusal_state`]), as the success path's tests stub it; the receipt and
//! the block ids are still verified.

use super::state_before_block_tests::{
    answer, block_of, metadata_at, one_attempt, sdk, transfer, HEIGHT, RECEIPT_FEE,
};
use super::tests::document_create;
use super::{BroadcastStateTransition, TransitionSubmission, WaitPolicy};
use crate::platform::transition::batch::VerifiedTransactionReceipt;
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Error as WaitError, Result as WaitResult,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    StateAfterBlock as StateAfterBlockInResponse, StateBeforeBlock as StateBeforeBlockInResponse,
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{BroadcastStateTransitionResponse, Proof};
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::signature::IdentityNotFoundError;
use dpp::consensus::ConsensusError;
use dpp::identity::PartialIdentity;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::{
    self, AffectedState, ExecutionProved,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::block_proof::BlockProofError;
use drive_proof_verifier::{RefusalStateAroundBlock, RefusalStateVerification, StateBeforeBlock};
use rs_dapi_client::ExecutionResponse;

fn cause() -> ConsensusError {
    IdentityNotFoundError::new(Identifier::from([1; 32])).into()
}

/// The receipt the answers here carry: the transition refused in block [`HEIGHT`] with
/// [`cause`]'s code, for [`RECEIPT_FEE`] credits.
fn proved_receipt() -> VerifiedTransactionReceipt {
    VerifiedTransactionReceipt {
        block_height: HEIGHT,
        code: cause().code(),
        gas_used: RECEIPT_FEE,
    }
}

/// A batch, whose paid refusal settles.
fn batch() -> StateTransition {
    document_create(Identifier::from([5; 32]), "note")
}

/// The state of the owner's keys at block `height`, as one side of the pair is read.
fn side_at(height: u64, balance: u64) -> StateBeforeBlock {
    StateBeforeBlock {
        state: StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
            id: Identifier::from([1; 32]),
            loaded_public_keys: Default::default(),
            balance: Some(balance),
            revision: None,
            not_found_public_keys: Default::default(),
        }),
        owner_balance: Some(balance),
        metadata: metadata_at(height),
        proof: Proof::default(),
    }
}

/// The pair around block [`HEIGHT`] the stubbed reader returns: the owner's balance before the
/// block and after it, which differ by more than the receipt's fee, as another transition of
/// the block can make them.
fn pair() -> RefusalStateAroundBlock {
    RefusalStateAroundBlock {
        before: side_at(HEIGHT - 1, 10_000),
        after: side_at(HEIGHT, 9_000),
    }
}

/// The node's answer: `transition` refused in block [`HEIGHT`] with [`cause`]'s code, beside the
/// receipt of it, and the state of its keys at the block before and at that block, the two
/// proofs naming those blocks as an honest node's do.
fn refused_with_pair(transition: &StateTransition) -> WaitForStateTransitionResultResponseV1 {
    let cause = cause();
    let (receipt, before, after) = block_of(transition, cause.code());
    WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Error(WaitError {
            code: cause.code(),
            message: "identity not found".into(),
            data: cause
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .unwrap(),
            item_index: None,
        })),
        metadata: None,
        state_before_block: Some(StateBeforeBlockInResponse {
            proof: Some(before),
            metadata: Some(metadata_at(HEIGHT - 1)),
        }),
        transaction_receipt: Some(receipt),
        state_after_block: Some(StateAfterBlockInResponse {
            proof: Some(after),
            metadata: Some(metadata_at(HEIGHT)),
        }),
    }
}

/// [`refused_with_pair`] without the pair: the error and its receipt.
fn refused_without_pair(transition: &StateTransition) -> WaitForStateTransitionResultResponseV1 {
    WaitForStateTransitionResultResponseV1 {
        state_before_block: None,
        state_after_block: None,
        ..refused_with_pair(transition)
    }
}

/// An SDK whose send of `transition` with `settings` is answered with `wait`, and whose reading
/// of a pair, when `stub` is given, returns it.
async fn refusing_sdk(
    transition: &StateTransition,
    settings: &PutSettings,
    wait: WaitForStateTransitionResultResponseV1,
    stub: Option<RefusalStateVerification>,
) -> Sdk {
    let sdk = sdk();
    let submission = TransitionSubmission::for_legacy_wait(transition).unwrap();
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            submission.request(),
            &Ok(ExecutionResponse {
                inner: BroadcastStateTransitionResponse {},
                retries: 0,
                address: "http://127.0.0.1:9000".parse().unwrap(),
            }),
        )
        .unwrap();
    answer(&sdk, transition, Some(settings), wait).await;
    if let Some(stub) = stub {
        sdk.stub_mock_refusal_state(submission.id(), stub).await;
    }
    sdk
}

async fn send_and_wait(
    transition: &StateTransition,
    wait: WaitForStateTransitionResultResponseV1,
    stub: Option<RefusalStateVerification>,
    require: StateTransitionProofGuarantee,
) -> Error {
    let settings = one_attempt(None);
    let sdk = refusing_sdk(transition, &settings, wait, stub).await;
    transition
        .broadcast_and_wait_for_outcome(&sdk, require, Some(settings))
        .await
        .expect_err("refused in its block")
}

/// A paid refusal whose answer carries its receipt and the pair around its block returns both
/// with Platform's refusal, strict wait or not: the pair as the reader verified it, `before` at
/// the block before the receipt's and `after` at the receipt's block.
#[tokio::test]
async fn should_return_the_receipt_and_both_sides_of_a_paid_refusal_beside_its_verdict() {
    for require in [ExecutionProved, AffectedState] {
        let transition = batch();
        let error = send_and_wait(
            &transition,
            refused_with_pair(&transition),
            Some(RefusalStateVerification::Verified(Box::new(pair()))),
            require,
        )
        .await;

        assert!(
            matches!(&error, Error::StateTransitionBroadcastError(refusal) if refusal.code == cause().code()),
            "{require:?}: {error:?}"
        );
        assert_eq!(error.consensus_error(), Some(&cause()), "{require:?}");
        assert_eq!(
            error.refusal_receipt(),
            Some(&proved_receipt()),
            "{require:?}"
        );
        let state = error
            .refusal_state_around_block()
            .expect("the pair is returned");
        assert_eq!(state, &pair(), "{require:?}");
        assert_eq!(state.before.metadata.height, HEIGHT - 1);
        assert_eq!(state.after.metadata.height, HEIGHT);
    }
}

/// A paid refusal whose answer carries its receipt and no pair, or a pair this SDK does not
/// read, is an ordinary refusal: Platform's verdict with its receipt, and no pair.
#[tokio::test]
async fn should_return_a_paid_refusal_with_its_receipt_and_no_pair_when_none_is_read() {
    for require in [ExecutionProved, AffectedState] {
        let transition = batch();
        let cases = [
            (refused_without_pair(&transition), None),
            (
                refused_with_pair(&transition),
                Some(RefusalStateVerification::NotReadable),
            ),
        ];
        for (wait, stub) in cases {
            let carried = wait.state_after_block.is_some();
            let error = send_and_wait(&transition, wait, stub, require).await;

            assert!(
                matches!(&error, Error::StateTransitionBroadcastError(_)),
                "{require:?}, pair carried {carried}: {error:?}"
            );
            assert_eq!(error.refusal_receipt(), Some(&proved_receipt()));
            assert_eq!(
                error.refusal_state_around_block(),
                None,
                "{require:?}, pair carried {carried}"
            );
        }
    }
}

/// The error a wait whose answer failed ends with, out of the envelopes that say the outcome
/// is unknown: the answer's own failure, never a refusal.
fn answer_failure(error: Error) -> Error {
    match error {
        Error::StateTransitionResultUnconfirmed(inner)
        | Error::NoAvailableAddressesToRetry(inner) => answer_failure(*inner),
        error => error,
    }
}

/// A pair that does not verify fails the whole answer, as a state before the block that does
/// not verify fails a success: the refusal is not returned without it, and neither its receipt
/// nor either side reaches the caller. Each answer here has a receipt that verifies.
#[tokio::test]
async fn should_fail_the_whole_answer_when_the_pair_around_a_refusal_does_not_verify() {
    let transition = transfer();
    let mut one_side = refused_with_pair(&transition);
    one_side.state_after_block = None;
    let mut other_side = refused_with_pair(&transition);
    other_side.state_before_block = None;
    let mut another_block = refused_with_pair(&transition);
    another_block
        .state_after_block
        .as_mut()
        .unwrap()
        .proof
        .as_mut()
        .unwrap()
        .block_id_hash[0] ^= 1;
    let mut without_receipt = refused_with_pair(&transition);
    without_receipt.transaction_receipt = None;
    let cases: [(&str, WaitForStateTransitionResultResponseV1); 5] = [
        // The real reader: the test proofs hold no state that verifies
        ("unverifiable sides", refused_with_pair(&transition)),
        ("only the state before", one_side),
        ("only the state after", other_side),
        ("a state after of another block", another_block),
        ("no receipt", without_receipt),
    ];
    for (case, wait) in cases {
        for require in [ExecutionProved, AffectedState] {
            let error = send_and_wait(&transition, wait.clone(), None, require).await;

            assert_eq!(error.refusal_receipt(), None, "{case}, {require:?}");
            assert_eq!(
                error.refusal_state_around_block(),
                None,
                "{case}, {require:?}"
            );
            let failure = answer_failure(error);
            assert!(
                matches!(&failure, Error::Proof(_)),
                "{case}, {require:?}: {failure:?}"
            );
            if case == "unverifiable sides" {
                // Past the receipt and the block ids, the reader refuses the first side's proof
                assert!(
                    matches!(
                        &failure,
                        Error::Proof(drive_proof_verifier::Error::ResponseDecodeError { .. })
                    ),
                    "{case}, {require:?}: {failure:?}"
                );
            } else {
                assert!(
                    matches!(
                        &failure,
                        Error::Proof(drive_proof_verifier::Error::InvalidBlockProof(
                            BlockProofError::RefusalStateIncomplete
                                | BlockProofError::ReceiptBlockMismatch { .. }
                                | BlockProofError::StateBeforeBlockWithoutReceipt
                        ))
                    ),
                    "{case}, {require:?}: {failure:?}"
                );
            }
        }
    }
}

/// A wait the settings tell not to ask for the state before the block asks for no pair either:
/// it sends the request without the flag, and the node's refusal with its receipt and without
/// a pair is an ordinary refusal.
#[tokio::test]
async fn should_not_ask_for_the_pair_when_the_settings_turn_the_state_before_the_block_off() {
    let transition = batch();
    let settings = one_attempt(Some(false));
    // Only the request without the flag is answered
    let sdk = refusing_sdk(
        &transition,
        &settings,
        refused_without_pair(&transition),
        None,
    )
    .await;

    let error = transition
        .broadcast_and_wait_for_outcome(&sdk, ExecutionProved, Some(settings))
        .await
        .expect_err("refused in its block");

    assert!(
        matches!(&error, Error::StateTransitionBroadcastError(_)),
        "{error:?}"
    );
    assert_eq!(error.refusal_receipt(), Some(&proved_receipt()));
    assert_eq!(error.refusal_state_around_block(), None);
    let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
    let asked = WaitPolicy::new(AffectedState, PlatformVersion::latest())
        .wait_request(&submission, Some(&one_attempt(None)));
    let not_asked = WaitPolicy::new(AffectedState, PlatformVersion::latest())
        .wait_request(&submission, Some(&settings));
    assert_ne!(asked, not_asked);
    let dapi = sdk.mock_dapi().lock().await;
    assert_eq!(dapi.request_count(&not_asked), 1);
    assert_eq!(dapi.request_count(&asked), 0);
}

/// A kind whose paid refusal does not settle (a credit transfer) stays unconfirmed with the
/// pair as it does with the receipt: both are inside the unconfirmed error, and neither gives
/// it a verdict.
#[tokio::test]
async fn should_keep_the_pair_inside_an_unconfirmed_refusal_that_stays_unconfirmed() {
    for require in [ExecutionProved, AffectedState] {
        let transition = transfer();
        let error = send_and_wait(
            &transition,
            refused_with_pair(&transition),
            Some(RefusalStateVerification::Verified(Box::new(pair()))),
            require,
        )
        .await;

        assert!(
            error.is_state_transition_result_unconfirmed(),
            "{require:?}: {error:?}"
        );
        assert!(error.consensus_error().is_none(), "{require:?}");
        assert_eq!(
            error.refusal_receipt(),
            Some(&proved_receipt()),
            "{require:?}"
        );
        assert_eq!(
            error.refusal_state_around_block(),
            Some(&pair()),
            "{require:?}"
        );
    }
}
