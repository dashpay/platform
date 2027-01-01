use super::*;
use crate::consensus_detail::tests::refusal as document_refusal;
use crate::sdk::SDKWrapper;
use crate::test_utils::test_utils::{
    create_mock_identity_public_key, create_mock_sdk_handle,
    create_mock_sdk_handle_at_latest_version, create_mock_signer, destroy_mock_sdk_handle,
};
use crate::types::{IdentityPublicKeyHandle, SignerHandle};
use crate::{
    dash_sdk_error_free, dash_sdk_result_free, dash_sdk_string_free, DashSDKConsensusErrorKind,
    DashSDKError, DashSDKErrorCode, DashSDKResult, DashSDKResultDataType, FFIError,
};
use dash_sdk::dapi_grpc::platform::v0::Proof;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::dpp::consensus::basic::document::BatchDocumentEraseError;
use dash_sdk::dpp::consensus::codes::ErrorWithCode;
use dash_sdk::dpp::consensus::state::document::document_action_not_permitted_error::DocumentActionRefusal;
use dash_sdk::dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dash_sdk::dpp::consensus::ConsensusError;
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::data_contract::document_type::action_fees::agreement::v0::DocumentActionFeeAgreementV0;
use dash_sdk::dpp::data_contract::document_type::action_fees::agreement::{
    AgreedFeeMultiplier, DocumentActionFeeAgreement,
};
use dash_sdk::dpp::document::{Document, DocumentV0};
use dash_sdk::dpp::identity::IdentityPublicKey;
use dash_sdk::dpp::platform_value::string_encoding::{encode, Encoding};
use dash_sdk::dpp::platform_value::Value as PlatformValue;
use dash_sdk::dpp::prelude::{DataContract, Identifier};
use dash_sdk::dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dash_sdk::dpp::state_transition::split_form::RawStateTransition;
use dash_sdk::dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dash_sdk::dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dash_sdk::dpp::tokens::token_payment_info::TokenPaymentInfo;
use dash_sdk::dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::transition::batch::{
    BatchError, BatchItemKind, BatchItemResult, BatchRefusal, EntryState, StateEntry, StateKey,
    StateValue, VerifiedBatchFinalState, VerifiedTransactionReceipt,
};
use dash_sdk::platform::transition::batch::{BatchItemRequest, TokenGroupRequest};
use dash_sdk::platform::transition::broadcast::{
    RefusalStateAroundBlock, StateBeforeBlock, StateBeforeBlockVerification,
    StateTransitionWaitResult,
};
use dash_sdk::query_types::IdentityBalance;
use dash_sdk::Error;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

const OWNER: [u8; 32] = [2; 32];

fn b58(bytes: [u8; 32]) -> String {
    Identifier::new(bytes).to_string(Encoding::Base58)
}

fn latest_contract() -> DataContract {
    use dash_sdk::dpp::data_contract::DataContractFactory;
    use dash_sdk::dpp::platform_value::platform_value;
    DataContractFactory::new(PlatformVersion::latest().protocol_version)
        .unwrap()
        .create_with_value_config(
            Identifier::new([1; 32]),
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned()
}

fn mint(contract: &str) -> Value {
    json!({
        "kind": "token_mint",
        "contract_id": contract,
        "token_position": 0,
        "amount": 100,
        "recipient_id": b58(OWNER),
    })
}

#[test]
fn should_read_a_tagged_list_of_document_and_token_items() {
    let contract = b58([3; 32]);
    let items = json!([
        {
            "kind": "document_create",
            "contract_id": contract,
            "document_type": "note",
            "properties": {"message": "hi"},
            "entropy": hex::encode([7u8; 32]),
            "payment": {"token_contract_position": 1, "maximum_token_cost": 5},
        },
        {"kind": "document_delete", "contract_id": contract, "document_type": "note",
         "document_id": b58([9; 32])},
        mint(&contract),
        {"kind": "token_transfer", "contract_id": contract, "token_position": 0,
         "amount": 1, "recipient_id": b58([4; 32]), "public_note": "rent"},
        {"kind": "token_set_price", "contract_id": contract, "token_position": 0,
         "pricing": {"type": "set_prices", "prices": [{"amount": 10, "price": 1000}]}},
        {"kind": "token_burn", "contract_id": contract, "token_position": 0, "amount": 1,
         "group": {"position": 0, "proposer": true}},
    ]);
    let items = batch_items_from_json(&items.to_string()).unwrap();
    assert_eq!(items.len(), 6);
    assert!(matches!(
        &items[0],
        BatchItemRequest::DocumentCreate {
            entropy: Some(entropy),
            payment: Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                token_contract_position: 1,
                maximum_token_cost: Some(5),
                gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                ..
            })),
            action_fee_agreement: None,
            contest_fund: None,
            properties,
            ..
        } if *entropy == [7; 32] && properties.len() == 1
    ));
    assert!(matches!(
        &items[2],
        BatchItemRequest::TokenMint { amount: 100, recipient_id: Some(recipient), group: None, .. }
            if *recipient == Identifier::new(OWNER)
    ));
    assert!(matches!(
        &items[4],
        BatchItemRequest::TokenSetPrice {
            pricing: Some(TokenPricingSchedule::SetPrices(prices)),
            ..
        } if prices == &std::collections::BTreeMap::from([(10, 1000)])
    ));
    assert!(matches!(
        &items[5],
        BatchItemRequest::TokenBurn {
            group: Some(TokenGroupRequest {
                position: 0,
                proposer: true,
                action_id: None
            }),
            ..
        }
    ));
}

/// One item of each document kind, each agreeing to `action_fee_agreement`.
fn document_items_agreeing_to(action_fee_agreement: Value) -> Value {
    let contract = b58([3; 32]);
    let item = |kind: &str, fields: Value| {
        let mut item = json!({
            "kind": kind,
            "contract_id": contract,
            "document_type": "note",
            "action_fee_agreement": action_fee_agreement,
        });
        for (field, value) in fields.as_object().unwrap() {
            item[field] = value.clone();
        }
        item
    };
    let document = b58([9; 32]);
    json!([
        item("document_create", json!({"properties": {}})),
        item(
            "document_replace",
            json!({"document_id": document, "properties": {}})
        ),
        item("document_delete", json!({"document_id": document})),
        item(
            "document_transfer",
            json!({"document_id": document, "recipient_id": b58([4; 32])})
        ),
        item(
            "document_update_price",
            json!({"document_id": document, "price": 1})
        ),
        item(
            "document_purchase",
            json!({"document_id": document, "price": 1})
        ),
    ])
}

fn action_fee_agreement_of(item: &BatchItemRequest) -> Option<DocumentActionFeeAgreement> {
    match item {
        BatchItemRequest::DocumentCreate {
            action_fee_agreement,
            ..
        }
        | BatchItemRequest::DocumentReplace {
            action_fee_agreement,
            ..
        }
        | BatchItemRequest::DocumentDelete {
            action_fee_agreement,
            ..
        }
        | BatchItemRequest::DocumentTransfer {
            action_fee_agreement,
            ..
        }
        | BatchItemRequest::DocumentUpdatePrice {
            action_fee_agreement,
            ..
        }
        | BatchItemRequest::DocumentPurchase {
            action_fee_agreement,
            ..
        } => *action_fee_agreement,
        other => panic!("not a document item: {other:?}"),
    }
}

#[test]
fn should_read_the_action_fee_agreement_of_every_document_item() {
    let by_multiplier = json!({
        "owner": 10,
        "moderators": 20,
        "fee_multiplier": {"known_permille": 1500, "increase_tolerance_percent": 25},
    });
    let agreed = |fee_multiplier| {
        Some(
            DocumentActionFeeAgreementV0 {
                owner: 10,
                moderators: 20,
                fee_multiplier,
            }
            .into(),
        )
    };
    for (agreement, expected) in [
        (
            by_multiplier,
            agreed(Some(AgreedFeeMultiplier {
                known_permille: 1500,
                increase_tolerance_percent: 25,
            })),
        ),
        (json!({"owner": 10, "moderators": 20}), agreed(None)),
        (Value::Null, None),
    ] {
        let items = document_items_agreeing_to(agreement);
        let read = batch_items_from_json(&items.to_string()).unwrap();
        assert_eq!(read.len(), 6);
        for item in &read {
            assert_eq!(action_fee_agreement_of(item), expected, "{item:?}");
        }
    }
}

#[test]
fn should_refuse_an_action_fee_agreement_with_a_field_it_does_not_know() {
    for agreement in [
        json!({"owner": 10, "moderators": 20, "feeMultiplier": null}),
        json!({"owner": 10, "moderators": 20, "fee_multiplier":
            {"known_permille": 1500, "increase_tolerance_percent": 25, "ceiling": 1}}),
        json!({"owner": 10}),
    ] {
        for item in document_items_agreeing_to(agreement).as_array().unwrap() {
            let error = batch_items_from_json(&json!([item]).to_string()).unwrap_err();
            assert!(
                matches!(error, FFIError::InvalidParameter(_)),
                "{item}: {error:?}"
            );
        }
    }
    // Only a document item agrees to one.
    let mut token = mint(&b58([3; 32]));
    token["action_fee_agreement"] = json!({"owner": 10, "moderators": 20});
    assert!(batch_items_from_json(&json!([token]).to_string()).is_err());
}

#[test]
fn should_refuse_oversized_and_deeply_nested_items_before_reading_them() {
    let contract = b58([3; 32]);
    let refused = |text: String, what: &str| {
        let error = batch_items_from_json(&text).unwrap_err();
        assert!(
            matches!(&error, crate::FFIError::InvalidParameter(message) if message.contains(what)),
            "{error:?}"
        );
    };
    // As many items as the wire schema's tests list are read; one more than the bound is not.
    let listed = |count| Value::Array((0..count).map(|_| mint(&contract)).collect());
    assert_eq!(
        batch_items_from_json(&listed(17).to_string())
            .unwrap()
            .len(),
        17
    );
    assert_eq!(
        batch_items_from_json(&listed(MAX_BATCH_JSON_ITEMS).to_string())
            .unwrap()
            .len(),
        MAX_BATCH_JSON_ITEMS
    );
    refused(listed(MAX_BATCH_JSON_ITEMS + 1).to_string(), "at most");
    refused(
        format!("[{}]", " ".repeat(MAX_BATCH_ITEMS_JSON_BYTES)),
        "bytes",
    );
    let mut nested = json!("deep");
    for _ in 0..MAX_BATCH_JSON_DEPTH {
        nested = json!({ "inner": nested });
    }
    refused(
        json!([{"kind": "document_create", "contract_id": contract, "document_type": "note",
                "properties": {"message": nested}}])
        .to_string(),
        "nest",
    );
    let many: serde_json::Map<String, Value> = (0..=MAX_BATCH_DOCUMENT_PROPERTIES)
        .map(|n| (format!("p{n}"), json!(n)))
        .collect();
    refused(
        json!([{"kind": "document_create", "contract_id": contract, "document_type": "note",
                "properties": many}])
        .to_string(),
        "properties",
    );
}

#[test]
fn should_refuse_malformed_items_without_panicking() {
    let contract = b58([3; 32]);
    let refused = |items: Value| {
        let error = batch_items_from_json(&items.to_string()).unwrap_err();
        assert!(
            matches!(error, crate::FFIError::InvalidParameter(_)),
            "{error:?}"
        );
    };
    refused(json!([]));
    refused(json!({"kind": "token_mint"}));
    refused(json!([{"kind": "contract_create", "contract_id": contract}]));
    refused(json!([{"contract_id": contract, "token_position": 0, "amount": 1}]));
    // A misspelled optional field is refused rather than dropped.
    let mut misspelled = mint(&contract);
    misspelled["recipent_id"] = json!(b58([4; 32]));
    refused(json!([misspelled]));
    let mut bad_id = mint(&contract);
    bad_id["contract_id"] = json!("not base58 0OIl");
    refused(json!([bad_id]));
    let mut missing = mint(&contract);
    missing.as_object_mut().unwrap().remove("amount");
    refused(json!([missing]));
    let missing_action = json!([mint(&contract), {
        "kind": "token_burn", "contract_id": contract, "token_position": 0,
        "amount": 1, "group": {"position": 0, "proposer": false}
    }]);
    assert!(matches!(batch_items_from_json(&missing_action.to_string()),
        Err(FFIError::InvalidParameter(message)) if message.contains("batch item 1") && message.contains("action")
    ));
    refused(json!([{"kind": "document_create", "contract_id": contract,
                    "document_type": "note", "properties": {}, "entropy": "abcd"}]));
    assert!(batch_items_from_json("not json").is_err());
}

unsafe fn error_of(result: &DashSDKResult) -> (DashSDKErrorCode, String, u32) {
    assert!(result.data.is_null());
    assert!(!result.error.is_null());
    let error = &*result.error;
    (
        error.code,
        CStr::from_ptr(error.message).to_string_lossy().into_owned(),
        error.consensus_code,
    )
}

#[test]
fn should_refuse_null_and_malformed_inputs_at_the_boundary() {
    let sdk = create_mock_sdk_handle();
    let key = create_mock_identity_public_key();
    let signer = create_mock_signer();
    let key_handle = &*key as *const _ as *const IdentityPublicKeyHandle;
    let signer_handle = &*signer as *const _ as *const SignerHandle;
    let two_mints =
        CString::new(json!([mint(&b58([3; 32])), mint(&b58([3; 32]))]).to_string()).unwrap();
    let one_mint = CString::new(json!([mint(&b58([3; 32]))]).to_string()).unwrap();
    let unknown_kind = CString::new(r#"[{"kind": "contract_create"}]"#).unwrap();
    let empty = CString::new("[]").unwrap();
    let invalid_utf8: [u8; 3] = [0xff, 0xfe, 0];
    let cases: [(
        *mut _,
        *const u8,
        *const c_char,
        *const IdentityPublicKeyHandle,
        *const SignerHandle,
    ); 9] = [
        (
            ptr::null_mut(),
            OWNER.as_ptr(),
            two_mints.as_ptr(),
            key_handle,
            signer_handle,
        ),
        (
            sdk,
            ptr::null(),
            two_mints.as_ptr(),
            key_handle,
            signer_handle,
        ),
        (sdk, OWNER.as_ptr(), ptr::null(), key_handle, signer_handle),
        (
            sdk,
            OWNER.as_ptr(),
            two_mints.as_ptr(),
            ptr::null(),
            signer_handle,
        ),
        (
            sdk,
            OWNER.as_ptr(),
            two_mints.as_ptr(),
            key_handle,
            ptr::null(),
        ),
        (
            sdk,
            OWNER.as_ptr(),
            empty.as_ptr(),
            key_handle,
            signer_handle,
        ),
        (
            sdk,
            OWNER.as_ptr(),
            unknown_kind.as_ptr(),
            key_handle,
            signer_handle,
        ),
        (
            sdk,
            OWNER.as_ptr(),
            invalid_utf8.as_ptr() as *const c_char,
            key_handle,
            signer_handle,
        ),
        // One item keeps its single-item call; refused before anything is fetched.
        (
            sdk,
            OWNER.as_ptr(),
            one_mint.as_ptr(),
            key_handle,
            signer_handle,
        ),
    ];
    // The out-parameter starts pointing at a byte of the test's, so the call is seen to
    // clear it.
    let mut sentinel: c_char = 0;
    for (sdk, owner, items, key, signer) in cases {
        let mut error_json: *mut c_char = &mut sentinel;
        let mut result = unsafe {
            dash_sdk_batch_execute(sdk, owner, items, key, signer, ptr::null(), &mut error_json)
        };
        let (code, _, consensus_code) = unsafe { error_of(&result) };
        assert_eq!(code, DashSDKErrorCode::InvalidParameter);
        assert_eq!(consensus_code, 0);
        assert!(error_json.is_null(), "no typed batch error before signing");
        unsafe { dash_sdk_result_free(&mut result) };
        assert!(result.error.is_null());
    }
    // A null out-parameter is allowed.
    let mut result = unsafe {
        dash_sdk_batch_execute(
            sdk,
            OWNER.as_ptr(),
            empty.as_ptr(),
            key_handle,
            signer_handle,
            ptr::null(),
            ptr::null_mut(),
        )
    };
    unsafe { dash_sdk_result_free(&mut result) };
    destroy_mock_sdk_handle(sdk);
}

fn oversized_batch(contract: &str) -> CString {
    let cap = PlatformVersion::latest()
        .system_limits
        .max_transitions_in_documents_batch;
    let items = vec![mint(contract); usize::from(cap) + 1];
    CString::new(json!(items).to_string()).unwrap()
}

#[test]
fn should_carry_a_typed_refusal_across_the_boundary() {
    // The SDK refuses an oversized batch before
    // reserving a nonce or signing, and the typed refusal reaches the host.
    let sdk = create_mock_sdk_handle_at_latest_version();
    let contract = latest_contract();
    let contract_id = contract.id();
    {
        let wrapper = unsafe { &*(sdk as *const SDKWrapper) };
        let mut mock = wrapper.sdk.clone();
        wrapper.runtime.block_on(async {
            mock.mock()
                .expect_fetch(contract_id, Some(contract))
                .await
                .unwrap();
            mock.mock()
                .expect_fetch(
                    Identifier::new(OWNER),
                    Some(1_000_000_000 as IdentityBalance),
                )
                .await
                .unwrap();
        });
    }
    let key = create_mock_identity_public_key();
    let signer = create_mock_signer();
    let contract_id = contract_id.to_string(Encoding::Base58);
    let items = oversized_batch(&contract_id);
    let mut error_json: *mut c_char = ptr::null_mut();
    let mut result = unsafe {
        dash_sdk_batch_execute(
            sdk,
            OWNER.as_ptr(),
            items.as_ptr(),
            &*key as *const _ as *const IdentityPublicKeyHandle,
            &*signer as *const _ as *const SignerHandle,
            ptr::null(),
            &mut error_json,
        )
    };
    let (code, message, consensus_code) = unsafe { error_of(&result) };
    assert_eq!(code, DashSDKErrorCode::ProtocolError, "{message}");
    assert_eq!(
        unsafe { (*result.error).consensus_kind },
        DashSDKConsensusErrorKind::ConsensusErrorKindBasic
    );
    assert!(!error_json.is_null());
    let failure: Value =
        serde_json::from_str(&unsafe { CStr::from_ptr(error_json) }.to_string_lossy()).unwrap();
    // Refused before it was signed: nothing may still execute.
    assert_eq!(failure["intent"], Value::Null);
    let typed = &failure["error"];
    assert_eq!(typed["type"], "refused");
    assert_eq!(typed["tag"], REFUSED_TAG);
    assert_eq!(typed["consensus_code"], consensus_code);
    assert_eq!(typed["consensus_kind"], "basic");
    assert_eq!(typed["item_index"], Value::Null);
    assert_eq!(typed["receipt"], Value::Null);
    assert_eq!(typed["proved_included_paid"], false);
    unsafe {
        dash_sdk_string_free(error_json);
        dash_sdk_result_free(&mut result);
    }
    destroy_mock_sdk_handle(sdk);
}

fn token_entry(amount: u64) -> StateEntry {
    StateEntry {
        key: StateKey::TokenBalance {
            token_id: Identifier::new([5; 32]),
            identity_id: Identifier::new(OWNER),
        },
        state: EntryState::Value(StateValue::TokenAmount(amount)),
    }
}

fn result(receipt: Option<VerifiedTransactionReceipt>) -> StateTransitionWaitResult {
    let final_state = VerifiedBatchFinalState {
        items: vec![
            BatchItemResult {
                item_index: 0,
                kind: BatchItemKind::TokenMint,
                entries: vec![token_entry(100)],
            },
            BatchItemResult {
                item_index: 1,
                kind: BatchItemKind::DocumentReplace,
                entries: vec![
                    StateEntry {
                        key: StateKey::IndexOnly {
                            contract_id: Identifier::new([3; 32]),
                            document_type: "note".into(),
                            path: vec![vec![1, 2]],
                            key: vec![3],
                        },
                        state: EntryState::Commitment {
                            stored: [6; 32],
                            matches_item: false,
                        },
                    },
                    StateEntry {
                        key: StateKey::Document {
                            contract_id: Identifier::new([3; 32]),
                            document_type: "note".into(),
                            document_id: Identifier::new([9; 32]),
                            contested: false,
                        },
                        state: EntryState::Absent,
                    },
                ],
            },
            BatchItemResult {
                item_index: 2,
                kind: BatchItemKind::Other(42),
                entries: vec![StateEntry {
                    key: StateKey::Other {
                        path: vec![vec![0xaa]],
                        key: vec![0xbb],
                    },
                    state: EntryState::Value(StateValue::Other {
                        tag: 7,
                        bytes: vec![0xcc],
                    }),
                }],
            },
        ],
        batch_entries: vec![StateEntry {
            key: StateKey::IdentityCreditBalance {
                identity_id: Identifier::new(OWNER),
            },
            state: EntryState::Other(vec![0xdd]),
        }],
    };
    StateTransitionWaitResult {
        outcome: StateTransitionProofOutcome::affected_state(
            StateTransitionProofResult::VerifiedBatchFinalState(final_state),
        )
        .with_owner_balance(Some(u64::MAX)),
        metadata: ResponseMetadata {
            height: 42,
            core_chain_locked_height: 7,
            epoch: 3,
            time_ms: 1_800_000_000_000,
            protocol_version: 16,
            chain_id: "dash-test-1".into(),
        },
        receipt,
        state_before_block: StateBeforeBlockVerification::NotInResponse,
    }
}

/// A verified state before the block: the state at block 41, the one before the outcome's.
fn verified_before(state: StateTransitionProofResult) -> StateBeforeBlockVerification {
    StateBeforeBlockVerification::Verified(Box::new(StateBeforeBlock {
        state,
        owner_balance: Some(5),
        metadata: ResponseMetadata {
            height: 41,
            core_chain_locked_height: 7,
            epoch: 3,
            time_ms: 1_799_999_999_000,
            protocol_version: 16,
            chain_id: "dash-test-1".into(),
        },
        proof: Proof::default(),
    }))
}

#[test]
fn should_write_the_state_before_the_block_in_the_shape_of_the_final_state() {
    let before = VerifiedBatchFinalState {
        items: vec![BatchItemResult {
            item_index: 0,
            kind: BatchItemKind::TokenMint,
            entries: vec![token_entry(40)],
        }],
        batch_entries: vec![StateEntry {
            key: StateKey::IdentityCreditBalance {
                identity_id: Identifier::new(OWNER),
            },
            state: EntryState::Absent,
        }],
    };
    let mut wait = result(None);
    wait.state_before_block =
        verified_before(StateTransitionProofResult::VerifiedBatchFinalState(before));
    let json = batch_result_to_json(&wait).unwrap();

    assert_eq!(
        json["state_before_block"],
        json!({
            "type": "verified",
            "tag": 2,
            "items": [{
                "item_index": 0,
                "kind": {"type": "token_mint", "tag": 9},
                "entries": [state_entry_to_json(&token_entry(40))],
            }],
            "batch_entries": [{
                "key": {"type": "identity_credit_balance", "tag": 10, "identity_id": b58(OWNER)},
                "state": {"type": "absent", "tag": 1},
            }],
            "owner_balance": 5,
            "metadata": {
                "height": 41,
                "core_chain_locked_height": 7,
                "epoch": 3,
                "time_ms": 1_799_999_999_000u64,
                "protocol_version": 16,
                "chain_id": "dash-test-1",
            },
        })
    );
    // The after side is unchanged beside it: the state at the outcome's own block.
    assert_eq!(json["metadata"]["height"], 42);
    assert_eq!(
        json["items"][0]["entries"][0],
        state_entry_to_json(&token_entry(100))
    );
    assert_eq!(json["owner_balance"], json!(u64::MAX));
}

#[test]
fn should_say_when_the_answer_carries_no_state_before_the_block_or_none_this_build_reads() {
    let mut wait = result(None);
    assert_eq!(
        batch_result_to_json(&wait).unwrap()["state_before_block"],
        json!({"type": "not_in_response", "tag": 0})
    );
    wait.state_before_block = StateBeforeBlockVerification::NotReadable;
    assert_eq!(
        batch_result_to_json(&wait).unwrap()["state_before_block"],
        json!({"type": "not_readable", "tag": 1})
    );
}

#[test]
fn should_deliver_a_state_before_the_block_of_an_unmapped_shape_as_other() {
    let mut wait = result(None);
    wait.state_before_block = verified_before(
        StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::new(OWNER)),
    );
    let json = batch_result_to_json(&wait).unwrap();
    let before = &json["state_before_block"];
    assert_eq!(before["type"], "other");
    assert_eq!(before["tag"], OTHER_STATE_BEFORE_BLOCK_TAG);
    assert!(before["debug"]
        .as_str()
        .unwrap()
        .contains("VerifiedTokenBalanceAbsence"));
    // The outcome itself is still delivered.
    assert_eq!(json["items"].as_array().unwrap().len(), 3);
}

#[test]
fn should_reject_a_wait_without_merged_batch_state() {
    let mut wait = result(None);
    wait.outcome = StateTransitionProofOutcome::affected_state(
        StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::new(OWNER)),
    );
    assert!(matches!(
        batch_result_to_json(&wait),
        Err(FFIError::SDKError(Error::InvalidProvedResponse(message)))
            if message == "expected merged batch state"
    ));
}

#[test]
fn should_write_the_whole_outcome_in_wire_order_with_tags() {
    let receipt = VerifiedTransactionReceipt {
        block_height: 42,
        code: 0,
        gas_used: 123,
    };
    let json = batch_result_to_json(&result(Some(receipt))).unwrap();
    assert_eq!(json["items"].as_array().unwrap().len(), 3);
    assert_eq!(
        json["items"][0],
        json!({
            "item_index": 0,
            "kind": {"type": "token_mint", "tag": 9},
            "entries": [{
                "key": {"type": "token_balance", "tag": 2,
                        "token_id": b58([5; 32]), "identity_id": b58(OWNER)},
                "state": {"type": "value", "tag": 0,
                          "value": {"type": "token_amount", "tag": 2, "amount": 100}},
            }],
        })
    );
    assert_eq!(
        json["items"][1]["entries"][0]["state"],
        json!({"type": "commitment", "tag": 2, "stored": hex::encode([6u8; 32]),
               "matches_item": false})
    );
    assert_eq!(
        json["items"][1]["entries"][0]["key"]["path"],
        json!(["0102"])
    );
    assert_eq!(
        json["items"][1]["entries"][1]["state"],
        json!({"type": "absent", "tag": 1})
    );
    assert_eq!(
        json["guarantee"],
        json!({"type": "affected_state", "tag": 1})
    );
    assert_eq!(json["owner_balance"], json!(u64::MAX));
    assert_eq!(json["metadata"]["height"], 42);
    assert_eq!(json["metadata"]["chain_id"], "dash-test-1");
    assert_eq!(
        json["receipt"],
        json!({"block_height": 42, "code": 0, "gas_used": 123})
    );
    assert_eq!(
        json["batch_entries"][0],
        json!({
            "key": {"type": "identity_credit_balance", "tag": 10, "identity_id": b58(OWNER)},
            "state": {"type": "other", "tag": OTHER_ENTRY_STATE_TAG, "bytes": "dd"},
        })
    );
    // The execution part says so when the node sent no receipt.
    assert_eq!(
        batch_result_to_json(&result(None)).unwrap()["receipt"],
        Value::Null
    );
}

#[test]
fn should_deliver_a_kind_the_sdk_does_not_model_as_other() {
    let json = batch_result_to_json(&result(None)).unwrap();
    let item = &json["items"][2];
    assert_eq!(
        item["kind"],
        json!({"type": "other", "tag": OTHER_ITEM_KIND_TAG, "wire_tag": 42})
    );
    assert_eq!(
        item["entries"][0]["key"],
        json!({"type": "other", "tag": OTHER_STATE_KEY_TAG, "path": ["aa"], "key": "bb"})
    );
    assert_eq!(
        item["entries"][0]["state"]["value"],
        json!({"type": "other", "tag": OTHER_STATE_VALUE_TAG, "wire_tag": 7, "bytes": "cc"})
    );
    // Every typed tag differs from the tag of `other`, and from each other.
    let kinds = [
        BatchItemKind::DocumentCreate,
        BatchItemKind::DocumentReplace,
        BatchItemKind::DocumentDelete,
        BatchItemKind::DocumentTransfer,
        BatchItemKind::DocumentUpdatePrice,
        BatchItemKind::DocumentPurchase,
        BatchItemKind::DocumentIndexOnlyDelete,
        BatchItemKind::DocumentErase,
        BatchItemKind::TokenBurn,
        BatchItemKind::TokenMint,
        BatchItemKind::TokenTransfer,
        BatchItemKind::TokenFreeze,
        BatchItemKind::TokenUnfreeze,
        BatchItemKind::TokenDestroyFrozenFunds,
        BatchItemKind::TokenClaim,
        BatchItemKind::TokenEmergencyAction,
        BatchItemKind::TokenConfigUpdate,
        BatchItemKind::TokenDirectPurchase,
        BatchItemKind::TokenSetPriceForDirectPurchase,
        BatchItemKind::TokenShield,
        BatchItemKind::TokenUnshield,
        BatchItemKind::TokenShieldedTransfer,
        BatchItemKind::TokenMintToPool,
        BatchItemKind::TokenBurnFromPool,
        BatchItemKind::TokenClaimToPool,
        BatchItemKind::TokenDirectPurchaseToPool,
    ];
    let tags: std::collections::BTreeSet<u64> = kinds
        .iter()
        .map(|kind| {
            let json = batch_item_kind_to_json(kind);
            assert_ne!(json["type"], "other");
            json["tag"].as_u64().unwrap()
        })
        .collect();
    assert_eq!(tags.len(), kinds.len());
    assert!(!tags.contains(&u64::from(OTHER_ITEM_KIND_TAG)));
}

fn refusal(receipt: Option<VerifiedTransactionReceipt>, item_index: Option<u32>) -> BatchError {
    BatchError::Refused(Box::new(BatchRefusal {
        error: BatchDocumentEraseError::new(1).into(),
        item_index,
        receipt,
        state_around_block: None,
    }))
}

/// The batch's keys at block `height`, as one side of a refused batch's pair is read: a batch
/// with no items, and the owner's balance.
fn batch_side_at(height: u64, owner_balance: u64) -> StateBeforeBlock {
    StateBeforeBlock {
        state: StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
            items: vec![],
            batch_entries: vec![],
        }),
        owner_balance: Some(owner_balance),
        metadata: ResponseMetadata {
            height,
            protocol_version: 16,
            chain_id: "c".into(),
            ..Default::default()
        },
        proof: Proof::default(),
    }
}

/// The state around block 42 of a refused batch.
fn batch_pair() -> Option<Box<RefusalStateAroundBlock>> {
    Some(Box::new(RefusalStateAroundBlock {
        before: batch_side_at(41, 10_000),
        after: batch_side_at(42, 9_991),
    }))
}

/// A refused batch's typed JSON carries the state around its receipt's block beside the
/// receipt, in both refusal forms, as the object every other refusal's error carries; null
/// when the refusal has none.
#[test]
fn should_write_the_state_around_a_refused_batchs_block_beside_its_receipt() {
    let paid = VerifiedTransactionReceipt {
        block_height: 42,
        code: 10431,
        gas_used: 9,
    };
    let refused = BatchError::Refused(Box::new(BatchRefusal {
        error: BatchDocumentEraseError::new(1).into(),
        item_index: None,
        receipt: Some(paid),
        state_around_block: batch_pair(),
    }));
    let missing_detail = BatchError::MissingDetail {
        code: 10431,
        message: "node hint".into(),
        item_index: None,
        receipt: Some(paid),
        state_around_block: batch_pair(),
    };
    let expected = refusal_state_around_block_to_json(&batch_pair().unwrap());
    for batch in [refused, missing_detail] {
        let json = batch_error_to_json(&batch).unwrap();
        let state = &json["state_around_block"];
        assert_eq!(state, &expected, "{json}");
        for (side, height, balance) in [("before", 41, 10_000), ("after", 42, 9_991)] {
            assert_eq!(state[side]["type"], "verified");
            assert_eq!(state[side]["tag"], 2);
            assert_eq!(state[side]["owner_balance"], balance);
            assert_eq!(state[side]["metadata"]["height"], height);
        }
        assert_eq!(json["receipt"]["block_height"], 42);
    }
    for batch in [
        refusal(Some(paid), None),
        BatchError::MissingDetail {
            code: 10431,
            message: String::new(),
            item_index: None,
            receipt: None,
            state_around_block: None,
        },
    ] {
        let json = batch_error_to_json(&batch).unwrap();
        assert_eq!(json.get("state_around_block"), Some(&Value::Null), "{json}");
    }
}

#[test]
fn should_forward_consensus_detail_in_both_batch_error_forms() {
    let denied = BatchError::Refused(Box::new(BatchRefusal {
        error: document_refusal(0, "page", DocumentActionRefusal::NotPermitted),
        item_index: Some(0),
        receipt: None,
        state_around_block: None,
    }));
    let bare = BatchError::MissingDetail {
        code: 40156,
        message: "refused".into(),
        item_index: None,
        receipt: None,
        state_around_block: None,
    };
    let erase: ConsensusError = BatchDocumentEraseError::new(1).into();
    for (batch, typed, expected_code) in [
        (denied, true, 40156),
        (bare, false, 40156),
        (refusal(None, None), false, erase.code()),
    ] {
        let json = batch_error_to_json(&batch).unwrap();
        let error = batch_error_to_dash_sdk_error(batch, Identifier::new(OWNER));
        let detail = error
            .consensus_detail()
            .map(|s| serde_json::from_slice::<Value>(s.to_bytes()).unwrap());
        let (_, code, _) = unsafe { into_parts(error) };
        assert_eq!(detail.is_some(), typed);
        assert_eq!(json["consensus_detail"], detail.unwrap_or(Value::Null));
        if typed {
            assert_eq!(json["consensus_detail"]["reason"], "NotPermitted");
        }
        assert_eq!(code, expected_code);
    }
}

#[test]
fn should_write_indexed_shortfall_amounts_beside_the_refusal() {
    let error = BatchError::Refused(Box::new(BatchRefusal {
        error: IdentityInsufficientBalanceError::new(OWNER.into(), 60, 100).into(),
        item_index: Some(1),
        receipt: None,
        state_around_block: None,
    }));
    let json = batch_error_to_json(&error).unwrap();
    assert_eq!(json["type"], "refused");
    assert_eq!(json["item_index"], 1);
    assert_eq!(json["required"], 100);
    assert_eq!(json["found"], 60);
}

#[test]
fn should_write_each_typed_batch_error() {
    let paid = VerifiedTransactionReceipt {
        block_height: 42,
        code: 10431,
        gas_used: 9,
    };
    assert_eq!(
        batch_error_to_json(&BatchError::InsufficientBalance {
            required: 24_000_000,
            found: 1,
        }),
        Some(
            json!({"type": "insufficient_balance", "tag": 0, "required": 24_000_000,
                    "found": 1})
        )
    );
    let erase: ConsensusError = BatchDocumentEraseError::new(1).into();
    let proved = batch_error_to_json(&refusal(Some(paid), Some(1))).unwrap();
    assert_eq!(proved["type"], "refused");
    assert_eq!(proved.get("consensus_detail"), Some(&Value::Null));
    assert_eq!(proved["consensus_code"], erase.code());
    assert_eq!(proved["consensus_kind"], "basic");
    assert_eq!(proved["item_index"], 1);
    assert_eq!(
        proved["receipt"],
        json!({"block_height": 42, "code": 10431, "gas_used": 9})
    );
    assert_eq!(proved["proved_included_paid"], true);
    let unpaid = batch_error_to_json(&refusal(None, None)).unwrap();
    assert_eq!(unpaid["item_index"], Value::Null);
    assert_eq!(unpaid["receipt"], Value::Null);
    assert_eq!(unpaid["proved_included_paid"], false);
    assert_eq!(
        batch_error_to_json(&BatchError::MissingDetail {
            code: 10431,
            message: "node hint".into(),
            item_index: Some(0),
            receipt: Some(paid),
            state_around_block: None,
        }),
        Some(
            json!({"type": "missing_detail", "tag": 2, "code": 10431, "message": "node hint",
                    "item_index": 0,
                    "receipt": {"block_height": 42, "code": 10431, "gas_used": 9},
                    "state_around_block": null,
                    "proved_included_paid": true})
        )
    );
    assert_eq!(
        batch_error_to_json(&BatchError::from(dash_sdk::Error::ExecutionNotProved(
            "a batch proves affected state only".into()
        ))),
        Some(json!({"type": "execution_not_proved", "tag": 3,
                    "message": "a batch proves affected state only"}))
    );
    assert_eq!(
        batch_error_to_json(&BatchError::from(dash_sdk::Error::Generic("down".into()))),
        None
    );
}

unsafe fn into_parts(error: DashSDKError) -> (DashSDKErrorCode, u32, DashSDKConsensusErrorKind) {
    let parts = (error.code, error.consensus_code, error.consensus_kind);
    dash_sdk_error_free(Box::into_raw(Box::new(error)));
    parts
}

#[test]
fn should_classify_each_typed_batch_error_for_the_host() {
    let owner = Identifier::new(OWNER);
    let erase: ConsensusError = BatchDocumentEraseError::new(1).into();
    let cases = [
        (
            BatchError::InsufficientBalance {
                required: 2,
                found: 1,
            },
            DashSDKErrorCode::ProtocolError,
            DashSDKConsensusErrorKind::ConsensusErrorKindState,
        ),
        (
            refusal(None, Some(1)),
            DashSDKErrorCode::ProtocolError,
            DashSDKConsensusErrorKind::ConsensusErrorKindBasic,
        ),
        (
            BatchError::MissingDetail {
                code: erase.code(),
                message: String::new(),
                item_index: None,
                receipt: None,
                state_around_block: None,
            },
            DashSDKErrorCode::ProtocolError,
            DashSDKConsensusErrorKind::ConsensusErrorKindBasic,
        ),
        (
            BatchError::from(dash_sdk::Error::ExecutionNotProved(String::new())),
            DashSDKErrorCode::InvalidParameter,
            DashSDKConsensusErrorKind::ConsensusErrorKindNone,
        ),
        (
            BatchError::from(dash_sdk::Error::InvalidRequest("bad".into())),
            DashSDKErrorCode::InvalidParameter,
            DashSDKConsensusErrorKind::ConsensusErrorKindNone,
        ),
    ];
    for (error, code, kind) in cases {
        let (got_code, consensus_code, got_kind) =
            unsafe { into_parts(batch_error_to_dash_sdk_error(error, owner)) };
        assert_eq!(got_code, code);
        assert_eq!(got_kind, kind);
        assert_eq!(
            consensus_code == 0,
            kind == DashSDKConsensusErrorKind::ConsensusErrorKindNone
        );
    }
}

#[test]
fn should_free_a_string_result_and_its_error_once() {
    let json = CString::new(batch_result_to_json(&result(None)).unwrap().to_string()).unwrap();
    let mut success = DashSDKResult::success_string(json.into_raw());
    assert_eq!(success.data_type, DashSDKResultDataType::String);
    unsafe { dash_sdk_result_free(&mut success) };
    assert!(success.data.is_null());
    // A second free of the same result finds nothing left to free.
    unsafe { dash_sdk_result_free(&mut success) };
    unsafe { dash_sdk_string_free(ptr::null_mut()) };
}

/// Allow several items and keep the legacy wire form for the signed-batch error response.
/// Register the version because the SDK reads its version tables by number.
pub(crate) fn batch_version() -> &'static dash_sdk::dpp::version::PlatformVersion {
    use platform_version::version::mocks::{
        v8_test::TEST_PLATFORM_V8, TEST_PROTOCOL_VERSION_SHIFT_BYTES,
    };
    use platform_version::version::PLATFORM_TEST_VERSIONS;
    const BATCH_TEST_PROTOCOL_VERSION: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 0xBA7C;
    PLATFORM_TEST_VERSIONS
        .get_or_init(|| {
            let mut version = PlatformVersion::latest().clone();
            version.protocol_version = BATCH_TEST_PROTOCOL_VERSION;
            version.system_limits.max_transitions_in_documents_batch = 6;
            version.consensus = PlatformVersion::get(15).unwrap().consensus.clone();
            vec![version, TEST_PLATFORM_V8]
        })
        .iter()
        .find(|version| version.protocol_version == BATCH_TEST_PROTOCOL_VERSION)
        .expect("the batch test version is registered before any other test version")
}

/// An AUTHENTICATION key at CRITICAL, which every batch item admits.
pub(crate) fn critical_key() -> IdentityPublicKey {
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dash_sdk::dpp::platform_value::BinaryData;
    let key = secp256k1::PublicKey::from_secret_key(
        &secp256k1::SecretKey::from_secret_bytes([4; 32]).unwrap(),
    );
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: BinaryData::new(key.serialize().to_vec()),
        disabled_at: None,
    })
}

#[test]
fn should_report_a_batch_that_failed_after_it_was_signed() {
    use dash_sdk::query_types::IdentityContractNonceFetcher;
    let sdk = create_mock_sdk_handle();
    let contract = latest_contract();
    let contract_id = contract.id();
    {
        let wrapper = unsafe { &mut *(sdk as *mut SDKWrapper) };
        wrapper.sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(batch_version())
            .build()
            .unwrap();
        let mut mock = wrapper.sdk.clone();
        wrapper.runtime.block_on(async {
            mock.mock()
                .expect_fetch(contract_id, Some(contract))
                .await
                .unwrap();
            mock.mock()
                .expect_fetch(
                    Identifier::new(OWNER),
                    Some(1_000_000_000 as IdentityBalance),
                )
                .await
                .unwrap();
            mock.mock()
                .expect_fetch(
                    (Identifier::new(OWNER), contract_id),
                    Some(IdentityContractNonceFetcher(0)),
                )
                .await
                .unwrap();
            mock.mock().set_response_height(42);
        });
    }
    let key = critical_key();
    let signer = create_mock_signer();
    let contract_id = contract_id.to_string(Encoding::Base58);
    let items = CString::new(json!([mint(&contract_id), mint(&contract_id)]).to_string()).unwrap();
    let mut error_json: *mut c_char = ptr::null_mut();
    // The node answers nothing: the broadcast of the signed batch fails in transport, which
    // has no typed form. The batch was signed, and it may have reached a node.
    let mut result = unsafe {
        dash_sdk_batch_execute(
            sdk,
            OWNER.as_ptr(),
            items.as_ptr(),
            &key as *const _ as *const IdentityPublicKeyHandle,
            &*signer as *const _ as *const SignerHandle,
            ptr::null(),
            &mut error_json,
        )
    };
    let (code, message, _) = unsafe { error_of(&result) };
    assert_ne!(code, DashSDKErrorCode::Success, "{message}");
    assert!(
        !error_json.is_null(),
        "a signed batch is reported: {message}"
    );
    let failure: Value =
        serde_json::from_str(&unsafe { CStr::from_ptr(error_json) }.to_string_lossy()).unwrap();
    assert_eq!(failure["error"], Value::Null);
    let intent = &failure["intent"];
    assert_eq!(intent["state"], json!({"type": "unresolved", "tag": 0}));
    let attempts = intent["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["form"], "legacy");
    let raw = RawStateTransition {
        transaction: hex::decode(attempts[0]["transaction"].as_str().unwrap()).unwrap(),
        witness: None,
    };
    assert_eq!(attempts[0]["witness"], Value::Null);
    assert_eq!(attempts[0]["id"], hex::encode(raw.id()));
    assert_eq!(intent["intent_id"], attempts[0]["id"]);
    unsafe {
        dash_sdk_string_free(error_json);
        dash_sdk_result_free(&mut result);
    }
    destroy_mock_sdk_handle(sdk);
}

#[test]
fn should_write_one_envelope_for_every_failure_after_signing() {
    let split = RawStateTransition {
        transaction: vec![255, 1],
        witness: Some(vec![2]),
    };
    let legacy = RawStateTransition {
        transaction: vec![0, 1],
        witness: None,
    };
    let split_id = split.id();
    let legacy_id = legacy.id();
    let signed = SignedBatch {
        intent_id: split_id,
        attempts: vec![
            BatchIntentAttempt { raw: split },
            BatchIntentAttempt { raw: legacy },
        ],
        state: BatchIntentState::Unresolved,
        may_still_execute: true,
        never_sent: false,
    };
    let intent = signed_batch_to_json(&signed);
    assert_eq!(
        intent,
        json!({
            "intent_id": hex::encode(split_id),
            "attempts": [
                {"id": hex::encode(split_id), "form": "split", "transaction": "ff01", "witness": "02"},
                {"id": hex::encode(legacy_id), "form": "legacy", "transaction": "0001", "witness": null},
            ],
            "state": {"type": "unresolved", "tag": 0},
            "may_still_execute": true,
            "never_sent": false,
        })
    );
    let outcome = result_json::signed_batch_result_to_json(&result(None), &signed).unwrap();
    assert_eq!(outcome["intent"], intent);
    assert!(outcome["items"].is_array());
    let network = BatchError::from(dash_sdk::Error::Generic("timed out".into()));
    assert_eq!(
        batch_failure_to_json(&network, Some(intent.clone())),
        Some(json!({"error": null, "intent": intent}))
    );
    assert_eq!(batch_failure_to_json(&network, None), None);
    let refused = batch_failure_to_json(&refusal(None, Some(1)), None).unwrap();
    assert_eq!(refused["error"]["type"], "refused");
    assert_eq!(refused["intent"], Value::Null);
    let paid = SignedBatch {
        state: BatchIntentState::Included {
            attempt_id: legacy_id,
            receipt: VerifiedTransactionReceipt {
                block_height: 42,
                code: 10431,
                gas_used: 9,
            },
        },
        may_still_execute: false,
        ..signed.clone()
    };
    assert_eq!(signed_batch_to_json(&paid)["may_still_execute"], false);
    assert_eq!(
        signed_batch_to_json(&paid)["state"],
        json!({"type": "included", "tag": 1, "attempt_id": hex::encode(legacy_id),
               "receipt": {"block_height": 42, "code": 10431, "gas_used": 9}})
    );
    let consumed = SignedBatch {
        state: BatchIntentState::FirstNonceConsumed,
        ..signed
    };
    assert_eq!(
        signed_batch_to_json(&consumed)["state"],
        json!({"type": "first_nonce_consumed", "tag": 2})
    );
}

#[test]
fn should_answer_a_host_calling_from_inside_a_tokio_runtime() {
    let sdk = create_mock_sdk_handle_at_latest_version();
    let contract = latest_contract();
    let contract_id = contract.id();
    {
        let wrapper = unsafe { &*(sdk as *const SDKWrapper) };
        let mut mock = wrapper.sdk.clone();
        wrapper.runtime.block_on(async {
            mock.mock()
                .expect_fetch(contract_id, Some(contract))
                .await
                .unwrap();
        });
    }
    let key = critical_key();
    let signer = create_mock_signer();
    let contract_id = contract_id.to_string(Encoding::Base58);
    let items = oversized_batch(&contract_id);
    let host = tokio::runtime::Runtime::new().unwrap();
    // The call returns the count refusal for the oversized batch
    // instead of panicking on the host's runtime.
    let mut result = host.block_on(async {
        let mut error_json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            dash_sdk_batch_execute(
                sdk,
                OWNER.as_ptr(),
                items.as_ptr(),
                &key as *const _ as *const IdentityPublicKeyHandle,
                &*signer as *const _ as *const SignerHandle,
                ptr::null(),
                &mut error_json,
            )
        };
        unsafe { dash_sdk_string_free(error_json) };
        result
    });
    let (code, message, consensus_code) = unsafe { error_of(&result) };
    assert_eq!(code, DashSDKErrorCode::ProtocolError, "{message}");
    assert_ne!(consensus_code, 0);
    unsafe { dash_sdk_result_free(&mut result) };
    destroy_mock_sdk_handle(sdk);
}

/// A document in a batch result writes a property typed as an identifier in
/// base58, as it writes `$id`, so a host can pass it back as an id; other
/// byte arrays stay base64. The document's value form wrote the property in
/// base64.
#[test]
fn should_write_a_documents_identifier_properties_in_base58() {
    const DOCUMENT: [u8; 32] = [0x0a; 32];
    const CONTRACT: [u8; 32] = [0x33; 32];
    let mut properties = BTreeMap::new();
    properties.insert(
        "contractId".to_string(),
        PlatformValue::Identifier(CONTRACT),
    );
    properties.insert("hash".to_string(), PlatformValue::Bytes32([0x5c; 32]));
    let document = Document::V0(DocumentV0 {
        id: Identifier::new(DOCUMENT),
        owner_id: Identifier::new(OWNER),
        properties,
        ..Default::default()
    });

    let json = state_value_to_json(&StateValue::Document(Box::new(document)));

    assert_eq!(json["type"], json!("document"));
    let written = &json["document"];
    assert_eq!(written["contractId"], json!(b58(CONTRACT)));
    assert_eq!(written["$id"], json!(b58(DOCUMENT)));
    assert_eq!(written["$ownerId"], json!(b58(OWNER)));
    assert_eq!(
        written["hash"],
        json!(encode(&[0x5c; 32], Encoding::Base64))
    );
}
