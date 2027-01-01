//! A transition is this SDK's own only while it sends or waits for it, and once a wait returned
//! its result.

use super::state_before_block_tests::{answer, one_attempt, proved, sdk, transfer, transfer_outcome};
use super::{BroadcastStateTransition, TransitionSubmission};
use crate::platform::transition::own_submissions::OwnSubmission;
use crate::Sdk;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Error as WaitError, Result as WaitResult,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1;
use dapi_grpc::platform::v0::BroadcastStateTransitionResponse;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::{
    AffectedState, ExecutionProved,
};
use dpp::state_transition::StateTransition;
use rs_dapi_client::ExecutionResponse;

fn id_of(transition: &StateTransition) -> [u8; 32] {
    TransitionSubmission::for_legacy_wait(transition)
        .unwrap()
        .id()
}

async fn accept_broadcast(sdk: &Sdk, transition: &StateTransition) {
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
}

/// A send whose wait returns the transition's verified result makes it this SDK's own, for
/// every clone, under either guarantee.
#[tokio::test]
async fn should_know_a_transition_as_executed_once_its_wait_returned_a_result() {
    for require in [AffectedState, ExecutionProved] {
        let mut sdk = sdk();
        let transition = transfer();
        let id = id_of(&transition);
        assert_eq!(sdk.own_submission(&id), None);

        sdk.mock()
            .expect_batch_wait(
                &transition,
                proved(&transition, None).into(),
                Some(transfer_outcome()),
            )
            .await
            .unwrap();
        transition
            .broadcast_and_wait_for_outcome(&sdk, require, None)
            .await
            .expect("the result of the transfer");

        assert_eq!(sdk.own_submission(&id), Some(OwnSubmission::Executed));
        assert_eq!(
            sdk.clone().own_submission(&id),
            Some(OwnSubmission::Executed)
        );
        assert_eq!(sdk.own_submission(&[9; 32]), None);
    }
}

/// A wait that returns the result later, as the resume of a pending operation makes it, does
/// the same without a send.
#[tokio::test]
async fn should_know_a_transition_as_executed_after_a_wait_without_a_send() {
    let mut sdk = sdk();
    let transition = transfer();
    sdk.mock()
        .expect_batch_wait(
            &transition,
            proved(&transition, None).into(),
            Some(transfer_outcome()),
        )
        .await
        .unwrap();
    transition
        .wait_for_outcome(&sdk, AffectedState, None)
        .await
        .expect("the result of the transfer");
    assert_eq!(
        sdk.own_submission(&id_of(&transition)),
        Some(OwnSubmission::Executed)
    );
}

/// A result without a receipt can prove the state a transfer affects and not that this transfer
/// made it so. The caller is given it, and the transition is not this SDK's own.
#[tokio::test]
async fn should_not_know_a_transition_whose_result_proves_only_the_state_it_affects() {
    for send in [true, false] {
        let mut sdk = sdk();
        let transition = transfer();
        let snapshot = WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            ..proved(&transition, None)
        };
        sdk.mock()
            .expect_batch_wait(&transition, snapshot.into(), Some(transfer_outcome()))
            .await
            .unwrap();

        let result = if send {
            transition
                .broadcast_and_wait_for_outcome(&sdk, AffectedState, None)
                .await
        } else {
            transition.wait_for_outcome(&sdk, AffectedState, None).await
        }
        .expect("the state the transfer affects");
        assert!(!result.is_execution_proved());
        assert_eq!(
            sdk.own_submission(&id_of(&transition)),
            None,
            "sent: {send}"
        );
    }
}

/// A transition that was only sent, one whose wait got no answer, and one a node refused in
/// its block are not this SDK's own afterwards: it never learned that they executed.
#[tokio::test]
async fn should_not_know_a_transition_whose_outcome_it_never_learned() {
    let transition = transfer();
    let id = id_of(&transition);
    let settings = one_attempt(None);

    let sdk = sdk();
    accept_broadcast(&sdk, &transition).await;
    transition
        .broadcast(&sdk, Some(settings))
        .await
        .expect("accepted for processing");
    assert_eq!(sdk.own_submission(&id), None, "sent, and nobody waited");

    transition
        .broadcast_and_wait_for_outcome(&sdk, AffectedState, Some(settings))
        .await
        .expect_err("no node answers the wait");
    assert_eq!(sdk.own_submission(&id), None, "the wait failed");

    let sdk = self::sdk();
    accept_broadcast(&sdk, &transition).await;
    let refused = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Error(WaitError {
            code: 10_000,
            message: "refused".into(),
            ..Default::default()
        })),
        metadata: None,
        state_before_block: None,
        transaction_receipt: None,
        state_after_block: None,
    };
    answer(&sdk, &transition, Some(&settings), refused).await;
    for require in [AffectedState, ExecutionProved] {
        transition
            .broadcast_and_wait_for_outcome(&sdk, require, Some(settings))
            .await
            .expect_err("refused in its block");
        assert_eq!(sdk.own_submission(&id), None, "refused");
        transition
            .wait_for_outcome(&sdk, require, Some(settings))
            .await
            .expect_err("refused in its block");
        assert_eq!(sdk.own_submission(&id), None, "refused, on a wait alone");
    }
}
