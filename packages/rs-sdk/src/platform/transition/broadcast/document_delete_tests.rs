//! Waits on the delete of one document at protocol version 16. Its proof is the document's
//! absence, which the verifier tags as the affected state, so only the receipt of its inclusion
//! proves that it executed. The state proof is stubbed with that outcome; how the verifier tags
//! it is tested in Drive.

use super::state_before_block_tests::{receipt, sdk, HEIGHT};
use super::{BroadcastStateTransition, StateTransitionWaitResult};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::Result as WaitResult;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1;
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_delete_transition::{
    DocumentDeleteTransition, DocumentDeleteTransitionV0,
};
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::{
    self, AffectedState, ExecutionProved,
};
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use drive_proof_verifier::block_proof::fixtures::CHAIN_ID;
use std::collections::BTreeMap;

const DOCUMENT: Identifier = Identifier::new([5; 32]);

fn delete() -> StateTransition {
    StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
        owner_id: Identifier::new([2; 32]),
        transitions: vec![DocumentTransition::Delete(DocumentDeleteTransition::V0(
            DocumentDeleteTransitionV0 {
                base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                    id: DOCUMENT,
                    identity_contract_nonce: 1,
                    document_type_name: "note".to_string(),
                    data_contract_id: Identifier::new([3; 32]),
                }),
            },
        ))],
        signature: vec![7; 65].into(),
        ..Default::default()
    }))
}

fn gone() -> StateTransitionProofResult {
    StateTransitionProofResult::VerifiedDocuments(BTreeMap::from([(DOCUMENT, None)]))
}

/// An SDK whose node answers the delete's wait with the document's absence, beside the receipt
/// of the delete's execution when `included`.
async fn sdk_answering(delete: &StateTransition, included: bool) -> Sdk {
    let sdk = sdk();
    let response = WaitForStateTransitionResultResponseV1 {
        result: Some(WaitResult::Proof(Default::default())),
        metadata: Some(ResponseMetadata {
            // A later block than the receipt's, so that only the receipt speaks of its block
            height: HEIGHT + 1,
            chain_id: CHAIN_ID.into(),
            ..Default::default()
        }),
        state_before_block: None,
        transaction_receipt: included.then(|| receipt(delete, 0)),
        state_after_block: None,
    };
    sdk.clone()
        .mock()
        .expect_batch_wait(
            delete,
            response.into(),
            Some(StateTransitionProofOutcome::affected_state(gone())),
        )
        .await
        .unwrap();
    sdk
}

async fn wait(
    delete: &StateTransition,
    included: bool,
    broadcasts: bool,
    require: StateTransitionProofGuarantee,
) -> Result<StateTransitionWaitResult, Error> {
    let sdk = sdk_answering(delete, included).await;
    if broadcasts {
        delete
            .broadcast_and_wait_for_outcome(&sdk, require, None)
            .await
    } else {
        delete.wait_for_outcome(&sdk, require, None).await
    }
}

#[tokio::test]
async fn should_accept_a_delete_in_a_strict_wait_by_its_receipt() {
    for broadcasts in [true, false] {
        let wait = wait(&delete(), true, broadcasts, ExecutionProved)
            .await
            .expect("the receipt proves the delete executed");
        assert_eq!(wait.outcome.guarantee(), AffectedState);
        assert!(wait.is_execution_proved());
        assert_eq!(wait.receipt.unwrap().block_height, HEIGHT);
        assert_eq!(wait.outcome.result(), &gone());
    }
}

#[tokio::test]
async fn should_not_take_a_documents_absence_alone_as_proof_of_its_delete_in_a_strict_wait() {
    for broadcasts in [true, false] {
        let error = wait(&delete(), false, broadcasts, ExecutionProved)
            .await
            .expect_err("the absence does not prove the delete executed");
        // After a broadcast the delete may still have executed
        let cause = match (broadcasts, error) {
            (true, Error::StateTransitionResultUnconfirmed(cause)) => *cause,
            (false, error) => error,
            (true, error) => panic!("expected an unconfirmed result, got {error:?}"),
        };
        assert!(matches!(cause, Error::ExecutionNotProved(_)), "{cause:?}");
    }
}

#[tokio::test]
async fn should_accept_a_documents_absence_alone_in_an_affected_state_wait() {
    for broadcasts in [true, false] {
        let wait = wait(&delete(), false, broadcasts, AffectedState)
            .await
            .expect("the absence is what this wait asks for");
        assert!(!wait.is_execution_proved());
        assert_eq!(wait.outcome.result(), &gone());
    }
}
