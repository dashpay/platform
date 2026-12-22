//! Wire round-trip and `VersionedGrpcResponse` tests for WaitForStateTransitionResult V1.
#![cfg(all(
    feature = "platform",
    any(feature = "client", feature = "server", target_arch = "wasm32")
))]

use dapi_grpc::platform::v0::wait_for_state_transition_result_request::{
    Version as RequestVersion, WaitForStateTransitionResultRequestV1,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0::Result as V0Result,
    wait_for_state_transition_result_response_v1::{
        Error as V1Error, Result as V1Result, TransactionReceipt,
    },
    StateBeforeBlock, SuccessWithOwnerBalance, Version as ResponseVersion,
    WaitForStateTransitionResultResponseV0, WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    Proof, ResponseMetadata, TenderdashBlockProof, TenderdashTransactionProof,
    WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
};
use dapi_grpc::platform::VersionedGrpcResponse;
use dapi_grpc::Message;

#[test]
fn should_round_trip_wait_v1_request_and_response_variants() {
    let request: WaitForStateTransitionResultRequest = WaitForStateTransitionResultRequestV1 {
        state_transition_hash: vec![9; 32],
        prove: true,
        request_user_balance: false,
        prove_state_before_block: false,
    }
    .into();
    let encoded = request.encode_to_vec();
    let decoded = WaitForStateTransitionResultRequest::decode(encoded.as_slice()).expect("decode");
    assert_eq!(decoded, request);
    assert!(matches!(decoded.version, Some(RequestVersion::V1(_))));

    let metadata = ResponseMetadata {
        height: 100,
        protocol_version: 16,
        chain_id: "dash-test".to_string(),
        ..Default::default()
    };
    let proof = Proof {
        grovedb_proof: vec![1, 2, 3, 4],
        ..Default::default()
    };

    let receipt = TransactionReceipt {
        code: 0,
        result_data: vec![4, 5],
        gas_used: i64::MAX,
        block_proof: Some(TenderdashBlockProof::default()),
        transaction_proof: Some(TenderdashTransactionProof {
            total: 1,
            ..Default::default()
        }),
    };

    // Proof variant implements VersionedGrpcResponse::proof / proof_owned / metadata
    let proof_resp: WaitForStateTransitionResultResponse = WaitForStateTransitionResultResponseV1 {
        transaction_receipt: Some(receipt.clone()),
        result: Some(V1Result::Proof(proof.clone())),
        metadata: Some(metadata.clone()),
        state_before_block: None,
    }
    .into();
    let decoded_proof =
        WaitForStateTransitionResultResponse::decode(proof_resp.encode_to_vec().as_slice())
            .expect("decode proof response");
    assert_eq!(decoded_proof, proof_resp);
    assert_eq!(decoded_proof.proof().expect("proof ref"), &proof);
    assert_eq!(decoded_proof.metadata().expect("metadata ref"), &metadata);
    assert_eq!(
        decoded_proof.clone().proof_owned().expect("proof owned"),
        proof
    );
    assert!(matches!(
        decoded_proof.version,
        Some(ResponseVersion::V1(
            WaitForStateTransitionResultResponseV1 {
                result: Some(V1Result::Proof(_)),
                ..
            }
        ))
    ));

    // Item-level refusal preserves optional item_index and raw consensus bytes
    let item_err_resp: WaitForStateTransitionResultResponse =
        WaitForStateTransitionResultResponseV1 {
            transaction_receipt: Some(TransactionReceipt {
                code: 40001,
                ..receipt
            }),
            result: Some(V1Result::Error(V1Error {
                code: 40001,
                message: "item refused".to_string(),
                data: vec![0xde, 0xad],
                item_index: Some(3),
            })),
            metadata: None,
            state_before_block: None,
        }
        .into();
    let decoded_err =
        WaitForStateTransitionResultResponse::decode(item_err_resp.encode_to_vec().as_slice())
            .expect("decode item error");
    assert_eq!(decoded_err, item_err_resp);
    assert!(decoded_err.proof().is_err());

    // Batch-level refusal omits item_index
    let batch_err_resp: WaitForStateTransitionResultResponse =
        WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::Error(V1Error {
                code: 10002,
                message: "batch refused".to_string(),
                data: vec![0xbe, 0xef],
                item_index: None,
            })),
            metadata: None,
            state_before_block: None,
        }
        .into();
    let decoded_batch_err =
        WaitForStateTransitionResultResponse::decode(batch_err_resp.encode_to_vec().as_slice())
            .expect("decode batch error");
    assert_eq!(decoded_batch_err, batch_err_resp);

    // Unproved owner balance variant round-trips cleanly
    let balance_resp: WaitForStateTransitionResultResponse =
        WaitForStateTransitionResultResponseV1 {
            transaction_receipt: None,
            result: Some(V1Result::SuccessWithOwnerBalance(SuccessWithOwnerBalance {
                owner_balance: 42_000,
            })),
            metadata: Some(metadata),
            state_before_block: None,
        }
        .into();
    let decoded_balance =
        WaitForStateTransitionResultResponse::decode(balance_resp.encode_to_vec().as_slice())
            .expect("decode balance");
    assert_eq!(decoded_balance, balance_resp);
}

/// The receipt is one message under one field number in both versions of the answer, so a
/// client reads it the same way from either. A version 0 answer without it is the bytes it
/// was before the field existed.
#[test]
fn should_carry_the_receipt_of_a_version_0_answer_as_version_1_does() {
    let proof = Proof {
        grovedb_proof: vec![1, 2, 3, 4],
        block_id_hash: vec![5; 32],
        ..Default::default()
    };
    let metadata = ResponseMetadata {
        height: 100,
        protocol_version: 16,
        chain_id: "dash-test".to_string(),
        ..Default::default()
    };
    let state_before_block = StateBeforeBlock {
        proof: Some(Proof {
            block_id_hash: vec![6; 32],
            ..proof.clone()
        }),
        metadata: Some(ResponseMetadata {
            height: 99,
            ..metadata.clone()
        }),
    };
    let receipt = TransactionReceipt {
        code: 0,
        result_data: vec![4, 5],
        gas_used: 77,
        block_proof: Some(TenderdashBlockProof {
            round: 2,
            signature: vec![9; 96],
            ..Default::default()
        }),
        transaction_proof: Some(TenderdashTransactionProof {
            index: 1,
            total: 2,
            transaction_path: vec![vec![7; 32]],
            result_path: vec![vec![8; 32]],
        }),
    };
    let v0 = WaitForStateTransitionResultResponseV0 {
        result: Some(V0Result::Proof(proof.clone())),
        metadata: Some(metadata.clone()),
        state_before_block: Some(state_before_block.clone()),
        transaction_receipt: Some(receipt.clone()),
    };
    let v1 = WaitForStateTransitionResultResponseV1 {
        result: Some(V1Result::Proof(proof)),
        metadata: Some(metadata),
        state_before_block: Some(state_before_block),
        transaction_receipt: Some(receipt),
    };

    assert_eq!(v0.encode_to_vec(), v1.encode_to_vec());

    let response: WaitForStateTransitionResultResponse = v0.clone().into();
    let decoded = WaitForStateTransitionResultResponse::decode(response.encode_to_vec().as_slice())
        .expect("decode a version 0 answer");
    assert_eq!(decoded, response);
    assert!(matches!(decoded.version, Some(ResponseVersion::V0(_))));

    // Field 6 of the answer: a length-prefixed message
    let without = WaitForStateTransitionResultResponseV0 {
        transaction_receipt: None,
        ..v0.clone()
    };
    let with = v0.encode_to_vec();
    let without = without.encode_to_vec();
    assert_eq!(with[..without.len()], without[..]);
    assert_eq!(with[without.len()], 6 << 3 | 2);
}
