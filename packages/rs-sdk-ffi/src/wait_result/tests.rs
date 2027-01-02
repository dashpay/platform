use super::*;
use crate::{
    dash_sdk_address_transfer_funds, dash_sdk_address_transfer_funds_with_wait_result,
    dash_sdk_data_contract_put_to_platform_and_wait,
    dash_sdk_data_contract_put_to_platform_and_wait_with_wait_result,
    dash_sdk_document_delete_and_wait, dash_sdk_document_delete_and_wait_with_wait_result,
    dash_sdk_dpns_register_name, dash_sdk_dpns_register_name_with_wait_result,
    dash_sdk_emergency_switch_vote, dash_sdk_emergency_switch_vote_with_wait_result,
    dash_sdk_identity_create_from_addresses,
    dash_sdk_identity_create_from_addresses_with_wait_result,
    dash_sdk_identity_put_to_platform_with_chain_lock_and_wait,
    dash_sdk_identity_put_to_platform_with_chain_lock_and_wait_with_wait_result,
    dash_sdk_identity_transfer_credits, dash_sdk_identity_transfer_credits_with_wait_result,
    dash_sdk_result_free, dash_sdk_smart_contract_vote,
    dash_sdk_smart_contract_vote_with_wait_result, dash_sdk_string_free, dash_sdk_token_mint,
    dash_sdk_token_mint_with_wait_result, DashSDKError, DashSDKErrorCode, FFINetwork,
    OTHER_STATE_BEFORE_BLOCK_TAG,
};
use dash_sdk::dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{
    IdentityPublicKey, KeyType, PartialIdentity, Purpose, SecurityLevel,
};
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::platform_value::BinaryData;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dash_sdk::platform::transition::batch::{
    BatchItemKind, BatchItemResult, EntryState, StateEntry, StateKey, StateValue,
    VerifiedBatchFinalState, VerifiedTransactionReceipt,
};
use dash_sdk::platform::transition::broadcast::{StateBeforeBlock, StateBeforeBlockVerification};
use serde_json::json;
use std::collections::BTreeMap;
use std::ffi::CStr;

const IDENTITY: [u8; 32] = [4; 32];
const OTHER_IDENTITY: [u8; 32] = [6; 32];

fn b58(bytes: [u8; 32]) -> String {
    Identifier::new(bytes).to_string(Encoding::Base58)
}

fn metadata(height: u64) -> ResponseMetadata {
    ResponseMetadata {
        height,
        core_chain_locked_height: 7,
        epoch: 3,
        time_ms: 1_800_000_000_000 + height,
        protocol_version: 16,
        chain_id: "dash-test-1".into(),
    }
}

fn metadata_json(height: u64) -> Value {
    json!({
        "height": height,
        "core_chain_locked_height": 7,
        "epoch": 3,
        "time_ms": 1_800_000_000_000u64 + height,
        "protocol_version": 16,
        "chain_id": "dash-test-1",
    })
}

fn partial_identity(id: [u8; 32], balance: Option<u64>, revision: Option<u64>) -> PartialIdentity {
    PartialIdentity {
        id: Identifier::new(id),
        loaded_public_keys: BTreeMap::new(),
        balance,
        revision,
        not_found_public_keys: Default::default(),
    }
}

/// A wait that executed at block 42, with `state` as the state at block 41.
fn waited(
    state: StateBeforeBlockVerification,
    receipt: Option<VerifiedTransactionReceipt>,
) -> TypedWaitResult<u64> {
    TypedWaitResult {
        value: 7,
        guarantee: StateTransitionProofGuarantee::AffectedState,
        owner_balance: Some(1_000),
        metadata: metadata(42),
        receipt,
        state_before_block: state,
    }
}

fn verified(state: StateTransitionProofResult) -> StateBeforeBlockVerification {
    StateBeforeBlockVerification::Verified(Box::new(StateBeforeBlock {
        state,
        owner_balance: Some(900),
        metadata: metadata(41),
        proof: Proof::default(),
    }))
}

fn before_json(state: StateTransitionProofResult) -> Value {
    wait_result_to_json(&waited(verified(state), None))["state_before_block"].clone()
}

#[test]
fn should_write_the_whole_evidence_of_a_wait_beside_its_value() {
    let receipt = VerifiedTransactionReceipt {
        block_height: 42,
        code: 0,
        gas_used: 123,
    };
    let json = wait_result_to_json(&waited(
        StateBeforeBlockVerification::NotInResponse,
        Some(receipt),
    ));
    assert_eq!(
        json,
        json!({
            "guarantee": {"type": "affected_state", "tag": 1},
            "execution_proved": true,
            "owner_balance": 1_000,
            "metadata": metadata_json(42),
            "receipt": {"block_height": 42, "code": 0, "gas_used": 123},
            "state_before_block": {"type": "not_in_response", "tag": 0},
        })
    );
    // An affected-state proof without a receipt does not prove the execution.
    let unproved = wait_result_to_json(&waited(StateBeforeBlockVerification::NotReadable, None));
    assert_eq!(unproved["execution_proved"], false);
    assert_eq!(unproved["receipt"], Value::Null);
    assert_eq!(
        unproved["state_before_block"],
        json!({"type": "not_readable", "tag": 1})
    );
}

#[test]
fn should_write_the_state_before_a_batch_in_the_shape_of_the_batch_outcome() {
    let state = StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
        items: vec![BatchItemResult {
            item_index: 0,
            kind: BatchItemKind::DocumentCreate,
            entries: vec![StateEntry {
                key: StateKey::IdentityCreditBalance {
                    identity_id: Identifier::new(IDENTITY),
                },
                state: EntryState::Absent,
            }],
        }],
        batch_entries: vec![],
    });
    assert_eq!(
        before_json(state),
        json!({
            "type": "verified",
            "tag": 2,
            "items": [{
                "item_index": 0,
                "kind": {"type": "document_create", "tag": 0},
                "entries": [{
                    "key": {"type": "identity_credit_balance", "tag": 10, "identity_id": b58(IDENTITY)},
                    "state": {"type": "absent", "tag": 1},
                }],
            }],
            "batch_entries": [],
            "owner_balance": 900,
            "metadata": metadata_json(41),
        })
    );
}

#[test]
fn should_write_the_state_before_a_credit_transfer_as_both_balances() {
    let state = StateTransitionProofResult::VerifiedBalanceTransfer(
        partial_identity(IDENTITY, Some(5_000), None),
        partial_identity(OTHER_IDENTITY, None, None),
    );
    assert_eq!(
        before_json(state),
        json!({
            "type": "verified_balance_transfer",
            "tag": 3,
            "sender": {"identity_id": b58(IDENTITY), "balance": 5_000, "revision": null},
            "recipient": {"identity_id": b58(OTHER_IDENTITY), "balance": null, "revision": null},
            "owner_balance": 900,
            "metadata": metadata_json(41),
        })
    );
}

#[test]
fn should_write_the_state_before_a_top_up_or_a_withdrawal_as_the_identity() {
    let state = StateTransitionProofResult::VerifiedPartialIdentity(partial_identity(
        IDENTITY,
        Some(u64::MAX),
        Some(3),
    ));
    assert_eq!(
        before_json(state),
        json!({
            "type": "verified_identity",
            "tag": 4,
            "identity": {"identity_id": b58(IDENTITY), "balance": u64::MAX, "revision": 3},
            "owner_balance": 900,
            "metadata": metadata_json(41),
        })
    );
}

#[test]
fn should_write_the_state_before_every_other_kind_as_its_entries() {
    let address = PlatformAddress::P2pkh([9; 20]);
    let state = StateTransitionProofResult::VerifiedStateEntries(vec![
        StateEntry {
            key: StateKey::AddressBalance { address },
            state: EntryState::Value(StateValue::AddressFunds {
                nonce: 4,
                balance: u64::MAX,
            }),
        },
        StateEntry {
            key: StateKey::IdentityRevision {
                identity_id: Identifier::new(IDENTITY),
            },
            state: EntryState::Value(StateValue::Revision(2)),
        },
        StateEntry {
            key: StateKey::CreditPoolNullifier { nullifier: [7; 32] },
            state: EntryState::Absent,
        },
        StateEntry {
            key: StateKey::IdentityCreditBalance {
                identity_id: Identifier::new(IDENTITY),
            },
            state: EntryState::Value(StateValue::Credits(10)),
        },
    ]);
    assert_eq!(
        before_json(state),
        json!({
            "type": "verified_entries",
            "tag": 5,
            "entries": [
                {"key": {"type": "address_balance", "tag": 12, "address": hex::encode(address.to_bytes())},
                 "state": {"type": "value", "tag": 0,
                           "value": {"type": "address_funds", "tag": 9, "nonce": 4, "balance": u64::MAX}}},
                {"key": {"type": "identity_revision", "tag": 11, "identity_id": b58(IDENTITY)},
                 "state": {"type": "value", "tag": 0, "value": {"type": "revision", "tag": 8, "revision": 2}}},
                {"key": {"type": "credit_pool_nullifier", "tag": 13, "nullifier": hex::encode([7u8; 32])},
                 "state": {"type": "absent", "tag": 1}},
                {"key": {"type": "identity_credit_balance", "tag": 10, "identity_id": b58(IDENTITY)},
                 "state": {"type": "value", "tag": 0, "value": {"type": "credits", "tag": 1, "credits": 10}}},
            ],
            "owner_balance": 900,
            "metadata": metadata_json(41),
        })
    );
}

#[test]
fn should_write_a_state_before_the_block_of_an_unmapped_shape_as_other() {
    let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(vec![2; 33]),
        disabled_at: None,
    });
    let mut with_keys = partial_identity(IDENTITY, Some(1), Some(1));
    with_keys.loaded_public_keys.insert(0, key);
    for state in [
        StateTransitionProofResult::VerifiedPartialIdentity(with_keys),
        StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::new(IDENTITY)),
    ] {
        let json = before_json(state);
        assert_eq!(json["type"], "other");
        assert_eq!(json["tag"], OTHER_STATE_BEFORE_BLOCK_TAG);
        assert!(json["debug"].is_string());
    }
}

unsafe fn take_string(text: *mut c_char) -> Option<Value> {
    if text.is_null() {
        return None;
    }
    let json = serde_json::from_str(CStr::from_ptr(text).to_str().unwrap()).unwrap();
    dash_sdk_string_free(text);
    Some(json)
}

#[test]
fn should_write_the_evidence_only_for_a_successful_call() {
    unsafe {
        let wait = || waited(StateBeforeBlockVerification::NotInResponse, None);
        let expected = wait_result_to_json(&wait());

        let mut out: *mut c_char = ptr::null_mut();
        let mut result = with_wait_result(&mut out, |evidence| {
            assert_eq!(evidence.keep(wait()), 7);
            DashSDKResult::success(ptr::null_mut())
        });
        assert!(result.error.is_null());
        assert_eq!(take_string(out), Some(expected));
        dash_sdk_result_free(&mut result);

        // A failure after the wait leaves the output null, even with the evidence kept.
        let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
        let mut result = with_wait_result(&mut out, |evidence| {
            evidence.keep(wait());
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InternalError,
                "late".into(),
            ))
        });
        assert!(!result.error.is_null());
        assert!(out.is_null());
        dash_sdk_result_free(&mut result);

        // A null output is the plain form: nothing is serialized or written.
        let mut result = with_wait_result(ptr::null_mut(), |evidence| {
            evidence.keep(wait());
            assert!(evidence.json.is_none());
            DashSDKResult::success(ptr::null_mut())
        });
        assert!(result.error.is_null());
        dash_sdk_result_free(&mut result);
    }
}

/// A form that reports success and kept no evidence has a bug, but its write has happened: the
/// helper returns the success as it is, with the output null, and does not panic at the C
/// boundary.
#[test]
fn should_return_a_success_that_kept_no_evidence_with_the_output_null() {
    unsafe {
        let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
        let mut result =
            with_wait_result(
                &mut out,
                |_evidence| DashSDKResult::success(ptr::null_mut()),
            );
        assert!(result.error.is_null());
        assert!(out.is_null());
        dash_sdk_result_free(&mut result);
    }
}

/// A failure keeps nothing and is no bug: the helper returns it with the output null.
#[test]
fn should_return_a_failure_that_kept_no_evidence() {
    unsafe {
        let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
        let mut result = with_wait_result(&mut out, |_evidence| {
            DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                "early".into(),
            ))
        });
        assert!(!result.error.is_null());
        assert!(out.is_null());
        dash_sdk_result_free(&mut result);
    }
}

/// The code and message of a failed result, freeing it.
unsafe fn failure(mut result: DashSDKResult) -> (DashSDKErrorCode, String) {
    assert!(!result.error.is_null(), "the call was expected to fail");
    let error = &*result.error;
    let failure = (
        error.code,
        CStr::from_ptr(error.message).to_string_lossy().into_owned(),
    );
    dash_sdk_result_free(&mut result);
    failure
}

/// Runs the plain form and the `_with_wait_result` form of one write, which must refuse the
/// same inputs with the same result and write no evidence.
unsafe fn assert_same_refusal(
    plain: impl FnOnce() -> DashSDKResult,
    with_wait_result: impl FnOnce(*mut *mut c_char) -> DashSDKResult,
) {
    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
    let expected = failure(plain());
    assert_eq!(failure(with_wait_result(&mut out)), expected);
    assert!(out.is_null());
}

#[test]
fn should_refuse_the_same_inputs_in_both_forms_of_each_family() {
    let null = ptr::null_mut;
    let id = [1u8; 32];
    unsafe {
        // Tokens
        assert_same_refusal(
            || {
                dash_sdk_token_mint(
                    null(),
                    id.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            },
            |out| {
                dash_sdk_token_mint_with_wait_result(
                    null(),
                    id.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    out,
                )
            },
        );
        // Documents
        assert_same_refusal(
            || {
                dash_sdk_document_delete_and_wait(
                    null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            },
            |out| {
                dash_sdk_document_delete_and_wait_with_wait_result(
                    null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    out,
                )
            },
        );
        // Identity balances
        assert_same_refusal(
            || {
                dash_sdk_identity_transfer_credits(
                    null(),
                    ptr::null(),
                    ptr::null(),
                    1,
                    0,
                    ptr::null(),
                    ptr::null(),
                )
            },
            |out| {
                dash_sdk_identity_transfer_credits_with_wait_result(
                    null(),
                    ptr::null(),
                    ptr::null(),
                    1,
                    0,
                    ptr::null(),
                    ptr::null(),
                    out,
                )
            },
        );
        // Contracts
        assert_same_refusal(
            || {
                dash_sdk_data_contract_put_to_platform_and_wait(
                    null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            },
            |out| {
                dash_sdk_data_contract_put_to_platform_and_wait_with_wait_result(
                    null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    out,
                )
            },
        );
        // Addresses
        assert_same_refusal(
            || dash_sdk_address_transfer_funds(ptr::null(), ptr::null(), 0, ptr::null(), 0, 0),
            |out| {
                dash_sdk_address_transfer_funds_with_wait_result(
                    ptr::null(),
                    ptr::null(),
                    0,
                    ptr::null(),
                    0,
                    0,
                    out,
                )
            },
        );
        // Votes
        assert_same_refusal(
            || {
                dash_sdk_emergency_switch_vote(
                    ptr::null(),
                    ptr::null(),
                    true,
                    ptr::null(),
                    ptr::null(),
                    FFINetwork::Testnet,
                )
            },
            |out| {
                dash_sdk_emergency_switch_vote_with_wait_result(
                    ptr::null(),
                    ptr::null(),
                    true,
                    ptr::null(),
                    ptr::null(),
                    FFINetwork::Testnet,
                    out,
                )
            },
        );
        assert_same_refusal(
            || {
                dash_sdk_smart_contract_vote(
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    true,
                    ptr::null(),
                    ptr::null(),
                    FFINetwork::Testnet,
                )
            },
            |out| {
                dash_sdk_smart_contract_vote_with_wait_result(
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    true,
                    ptr::null(),
                    ptr::null(),
                    FFINetwork::Testnet,
                    out,
                )
            },
        );
        // Identity creates
        assert_same_refusal(
            || {
                dash_sdk_identity_put_to_platform_with_chain_lock_and_wait(
                    null(),
                    ptr::null(),
                    1,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            },
            |out| {
                dash_sdk_identity_put_to_platform_with_chain_lock_and_wait_with_wait_result(
                    null(),
                    ptr::null(),
                    1,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    out,
                )
            },
        );
        assert_same_refusal(
            || {
                dash_sdk_identity_create_from_addresses(
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            },
            |out| {
                dash_sdk_identity_create_from_addresses_with_wait_result(
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    out,
                )
            },
        );
        // DPNS
        assert_same_refusal(
            || {
                dash_sdk_dpns_register_name(
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                )
            },
            |out| {
                dash_sdk_dpns_register_name_with_wait_result(
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    out,
                )
            },
        );
    }
}
