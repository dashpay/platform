//! The `_with_wait_result` forms of the document, token, contract and app transition writes.

use super::*;
use crate::app_transition::{
    platform_wallet_submit_app_transition, platform_wallet_submit_app_transition_with_wait_result,
    AppTransitionOutcomeFFI, APP_TRANSITION_OUTCOME_NOT_SENT,
};
use crate::document::{
    DocumentEraseNotSubmittedReasonFFI, DocumentEraseOutcomeFFI, DocumentEraseOutcomeKindFFI,
};
use crate::handle::PLATFORM_WALLET_STORAGE;
use crate::runtime::runtime;
use crate::test_fixtures::{mock_manager_over, noop_persister, stored_wallet};
use crate::tokens::set_price::TokenPriceTierFFI;
use dash_sdk::platform::documents::document_history_query::{
    DocumentHistoryFilter, DocumentHistoryQuery,
};
use dash_sdk::query_types::{DocumentHistory, DocumentHistoryLifecycle, DocumentHistoryState};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::factory::DataContractFactory;
use dpp::platform_value::{platform_value, BinaryData};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use rs_sdk_ffi::DashSDKDocumentActionFeeAgreement;

/// A write of each family hands its host the evidence in the one shape, under its own step.
#[test]
fn should_write_a_step_of_each_family_under_its_own_name() {
    for (step, name) in [
        (WriteStep::DocumentCreate, "document_create"),
        (WriteStep::TokenMint, "token_mint"),
        (WriteStep::DataContractCreate, "data_contract_create"),
        (WriteStep::AppTransition, "app_transition"),
    ] {
        let written = Written {
            value: 7u64,
            evidence: WriteEvidence::waited(step, wait()),
        };
        let mut out: *mut c_char = ptr::null_mut();

        let result = unsafe {
            with_wait_result(&mut out, |evidence| {
                assert_eq!(keep(evidence, written), 7);
                PlatformWalletFFIResult::ok()
            })
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(
            unsafe { take_string(out) },
            Some(json!({"steps": [{
                "step": name,
                "wait_result": wait_result_to_json(&wait()),
                "absent": null,
            }]}))
        );
    }
}

/// A call that succeeds with no result of a write (it sent nothing, or its transition is not
/// known to have executed) still writes its evidence: a list with no step, never a null.
#[test]
fn should_write_no_step_for_a_call_that_holds_no_result_of_a_write() {
    assert_eq!(
        write_evidence_to_json(&WriteEvidence::none()),
        json!({"steps": []})
    );

    let mut out: *mut c_char = ptr::null_mut();
    let result = unsafe {
        with_wait_result(&mut out, |evidence| {
            keep(
                evidence,
                Written {
                    value: (),
                    evidence: WriteEvidence::none(),
                },
            );
            PlatformWalletFFIResult::ok()
        })
    };
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(unsafe { take_string(out) }, Some(json!({"steps": []})));
}

/// The bytes of a signed credit transfer, as an app hands them to the wallet.
fn signed_credit_transfer() -> Vec<u8> {
    let transition: StateTransition = IdentityCreditTransferTransitionV0 {
        identity_id: Identifier::new([1; 32]),
        recipient_id: Identifier::new([2; 32]),
        amount: 1_000,
        nonce: 1,
        signature_public_key_id: 0,
        signature: BinaryData::new(vec![7; 65]),
        ..Default::default()
    }
    .into();
    transition.serialize_to_bytes().expect("the transition")
}

/// The app transition export, end to end: no node of the mock network takes the transition,
/// so both forms report it as not sent, and the second one writes the evidence of a call that
/// holds no result of a write. A null out-pointer is the plain form.
#[test]
fn should_write_the_evidence_of_a_submitted_app_transition_through_its_export() {
    let (_manager, handle) = stored_wallet(None);
    let bytes = signed_credit_transfer();

    let submit = |out: *mut *mut c_char| {
        let mut outcome = AppTransitionOutcomeFFI::default();
        let result = unsafe {
            platform_wallet_submit_app_transition_with_wait_result(
                handle,
                bytes.as_ptr(),
                bytes.len(),
                false,
                &mut outcome,
                out,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        outcome.outcome
    };

    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
    assert_eq!(submit(&mut out), APP_TRANSITION_OUTCOME_NOT_SENT);
    assert_eq!(unsafe { take_string(out) }, Some(json!({"steps": []})));

    // A null out-pointer gives the plain form's behaviour: the same outcome, nothing written.
    assert_eq!(submit(ptr::null_mut()), APP_TRANSITION_OUTCOME_NOT_SENT);
    let mut outcome = AppTransitionOutcomeFFI::default();
    let plain = unsafe {
        platform_wallet_submit_app_transition(
            handle,
            bytes.as_ptr(),
            bytes.len(),
            false,
            &mut outcome,
        )
    };
    assert_eq!(plain.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(outcome.outcome, APP_TRANSITION_OUTCOME_NOT_SENT);

    PLATFORM_WALLET_STORAGE.remove(handle);
}

/// A document export, end to end: the erase of a document that is still active submits
/// nothing, so both forms report it as not submitted, and the second one writes the evidence
/// of a call that sent no transition.
#[test]
fn should_write_the_evidence_of_an_erase_that_was_not_submitted_through_its_export() {
    let version = PlatformVersion::latest();
    let contract = DataContractFactory::new(version.protocol_version)
        .unwrap()
        .create_with_value_config(
            Identifier::from([1; 32]),
            1,
            platform_value!({
                "note": {
                    "type": "object",
                    "documentsKeepHistory": true,
                    "canBeErased": true,
                    "properties": {"message": {"type": "string", "maxLength": 64, "position": 0}},
                    "additionalProperties": false
                }
            }),
            None,
            None,
        )
        .unwrap()
        .data_contract_owned();
    let document = Identifier::from([2; 32]);
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(version)
        .with_time_tolerance(None)
        .build()
        .expect("mock sdk");
    runtime().block_on(async {
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                DocumentHistoryQuery {
                    data_contract_id: contract.id(),
                    document_type_name: "note".into(),
                    document_id: document,
                    filter: DocumentHistoryFilter::StartAtTime(0),
                    limit: Some(1),
                },
                Some(DocumentHistory {
                    entries: vec![],
                    lifecycle: Some(DocumentHistoryLifecycle {
                        state: DocumentHistoryState::Active,
                        remaining_revisions: 1,
                        times: Default::default(),
                    }),
                }),
            )
            .await
            .unwrap();
    });
    let manager = mock_manager_over(sdk, noop_persister());
    let wallet = runtime()
        .block_on(manager.create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &[7; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        ))
        .expect("a wallet");
    let handle = PLATFORM_WALLET_STORAGE.insert(wallet);
    let submitter = [3u8; 32];
    let name = CString::new("note").unwrap();
    let signer = refusing_signer();

    let erase = |out: *mut *mut c_char| {
        let mut outcome = DocumentEraseOutcomeFFI::default();
        let result = unsafe {
            platform_wallet_document_erase_and_observe_with_wait_result(
                handle,
                submitter.as_ptr(),
                contract.id().as_bytes().as_ptr(),
                name.as_ptr(),
                document.as_bytes().as_ptr(),
                signer,
                &mut outcome,
                out,
            )
        };
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::Success,
            "{}",
            if result.message.is_null() {
                String::new()
            } else {
                message(&result)
            }
        );
        (outcome.kind, outcome.reason)
    };
    let not_submitted = (
        DocumentEraseOutcomeKindFFI::NotSubmitted,
        DocumentEraseNotSubmittedReasonFFI::Active,
    );

    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
    assert_eq!(erase(&mut out), not_submitted);
    assert_eq!(unsafe { take_string(out) }, Some(json!({"steps": []})));

    // A null out-pointer gives the plain form's behaviour: the same outcome, nothing written.
    assert_eq!(erase(ptr::null_mut()), not_submitted);

    PLATFORM_WALLET_STORAGE.remove(handle);
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };
}

/// Each document, token, contract and app transition write shares its body with its
/// `_with_wait_result` form: the same inputs are refused with the same code and message, and
/// a refused call hands out no evidence. A real signer and an unknown wallet take the calls
/// past their marshalling to the wallet lookup.
#[test]
fn should_refuse_the_same_inputs_in_both_forms_of_each_document_token_and_contract_write() {
    use PlatformWalletFFIResultCode::NotFound;

    let id = [7u8; 32];
    let id = id.as_ptr();
    let signer = refusing_signer();
    let name = CString::new("note").unwrap();
    let name = name.as_ptr();
    let properties = CString::new("{}").unwrap();
    let properties = properties.as_ptr();
    let allow = CString::new(r#"{"allow":true}"#).unwrap();
    let allow = allow.as_ptr();
    let tiers = [TokenPriceTierFFI {
        amount: 1,
        price: 10,
    }];
    let signed = signed_credit_transfer();
    let no_note: *const c_char = ptr::null();
    let no_agreement: *const DashSDKDocumentActionFeeAgreement = ptr::null();
    let no_action: *const u8 = ptr::null();
    let mut document_id = [0u8; 32];
    let document_id: *mut u8 = document_id.as_mut_ptr();
    let mut json: *mut c_char = ptr::null_mut();
    let json: *mut *mut c_char = &mut json;
    let mut erased = DocumentEraseOutcomeFFI::default();
    let erased: *mut DocumentEraseOutcomeFFI = &mut erased;
    let mut outcome = AppTransitionOutcomeFFI::default();
    let outcome: *mut AppTransitionOutcomeFFI = &mut outcome;

    unsafe {
        // Documents.
        assert_same_refusal(
            "document create",
            NotFound,
            || {
                platform_wallet_create_document_with_signer(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    properties,
                    0,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                )
            },
            |out| {
                platform_wallet_create_document_with_signer_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    properties,
                    0,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                    out,
                )
            },
        );
        assert_same_refusal(
            "document replace",
            NotFound,
            || {
                platform_wallet_document_replace(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    properties,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                )
            },
            |out| {
                platform_wallet_document_replace_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    properties,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                    out,
                )
            },
        );
        assert_same_refusal(
            "document delete",
            NotFound,
            || {
                platform_wallet_document_delete(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    no_agreement,
                    signer,
                    document_id,
                )
            },
            |out| {
                platform_wallet_document_delete_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    no_agreement,
                    signer,
                    document_id,
                    out,
                )
            },
        );
        assert_same_refusal(
            "document delete by values",
            NotFound,
            || {
                platform_wallet_document_delete_by_values(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    properties,
                    no_agreement,
                    signer,
                    document_id,
                )
            },
            |out| {
                platform_wallet_document_delete_by_values_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    properties,
                    no_agreement,
                    signer,
                    document_id,
                    out,
                )
            },
        );
        assert_same_refusal(
            "document erase",
            NotFound,
            || {
                platform_wallet_document_erase_and_observe(
                    NO_WALLET, id, id, name, id, signer, erased,
                )
            },
            |out| {
                platform_wallet_document_erase_and_observe_with_wait_result(
                    NO_WALLET, id, id, name, id, signer, erased, out,
                )
            },
        );
        assert_same_refusal(
            "document transfer",
            NotFound,
            || {
                platform_wallet_document_transfer(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    id,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                )
            },
            |out| {
                platform_wallet_document_transfer_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    id,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                    out,
                )
            },
        );
        assert_same_refusal(
            "document set price",
            NotFound,
            || {
                platform_wallet_document_set_price(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    10,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                )
            },
            |out| {
                platform_wallet_document_set_price_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    10,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                    out,
                )
            },
        );
        assert_same_refusal(
            "document purchase",
            NotFound,
            || {
                platform_wallet_document_purchase(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    10,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                )
            },
            |out| {
                platform_wallet_document_purchase_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    name,
                    id,
                    10,
                    no_agreement,
                    signer,
                    document_id,
                    json,
                    out,
                )
            },
        );

        // Tokens.
        assert_same_refusal(
            "token claim",
            NotFound,
            || platform_wallet_token_claim(NO_WALLET, id, id, 0, 0, no_note, 0, signer),
            |out| {
                platform_wallet_token_claim_with_wait_result(
                    NO_WALLET, id, id, 0, 0, no_note, 0, signer, out,
                )
            },
        );
        assert_same_refusal(
            "token mint",
            NotFound,
            || {
                platform_wallet_token_mint(
                    NO_WALLET, id, id, 0, id, 5, no_note, 0, 0, no_action, false, 0, signer, json,
                )
            },
            |out| {
                platform_wallet_token_mint_with_wait_result(
                    NO_WALLET, id, id, 0, id, 5, no_note, 0, 0, no_action, false, 0, signer, json,
                    out,
                )
            },
        );
        assert_same_refusal(
            "token burn",
            NotFound,
            || {
                platform_wallet_token_burn(
                    NO_WALLET, id, id, 0, 5, no_note, 0, 0, no_action, false, 0, signer, json,
                )
            },
            |out| {
                platform_wallet_token_burn_with_wait_result(
                    NO_WALLET, id, id, 0, 5, no_note, 0, 0, no_action, false, 0, signer, json, out,
                )
            },
        );
        assert_same_refusal(
            "token freeze",
            NotFound,
            || {
                platform_wallet_token_freeze(
                    NO_WALLET, id, id, 0, id, no_note, 0, 0, no_action, false, 0, signer,
                )
            },
            |out| {
                platform_wallet_token_freeze_with_wait_result(
                    NO_WALLET, id, id, 0, id, no_note, 0, 0, no_action, false, 0, signer, out,
                )
            },
        );
        assert_same_refusal(
            "token unfreeze",
            NotFound,
            || {
                platform_wallet_token_unfreeze(
                    NO_WALLET, id, id, 0, id, no_note, 0, 0, no_action, false, 0, signer,
                )
            },
            |out| {
                platform_wallet_token_unfreeze_with_wait_result(
                    NO_WALLET, id, id, 0, id, no_note, 0, 0, no_action, false, 0, signer, out,
                )
            },
        );
        assert_same_refusal(
            "token destroy frozen funds",
            NotFound,
            || {
                platform_wallet_token_destroy_frozen_funds(
                    NO_WALLET, id, id, 0, id, no_note, 0, 0, no_action, false, 0, signer,
                )
            },
            |out| {
                platform_wallet_token_destroy_frozen_funds_with_wait_result(
                    NO_WALLET, id, id, 0, id, no_note, 0, 0, no_action, false, 0, signer, out,
                )
            },
        );
        assert_same_refusal(
            "token pause",
            NotFound,
            || {
                platform_wallet_token_pause(
                    NO_WALLET, id, id, 0, no_note, 0, 0, no_action, false, 0, signer,
                )
            },
            |out| {
                platform_wallet_token_pause_with_wait_result(
                    NO_WALLET, id, id, 0, no_note, 0, 0, no_action, false, 0, signer, out,
                )
            },
        );
        assert_same_refusal(
            "token resume",
            NotFound,
            || {
                platform_wallet_token_resume(
                    NO_WALLET, id, id, 0, no_note, 0, 0, no_action, false, 0, signer,
                )
            },
            |out| {
                platform_wallet_token_resume_with_wait_result(
                    NO_WALLET, id, id, 0, no_note, 0, 0, no_action, false, 0, signer, out,
                )
            },
        );
        assert_same_refusal(
            "token purchase",
            NotFound,
            || platform_wallet_token_purchase(NO_WALLET, id, id, 0, 5, 50, 0, signer),
            |out| {
                platform_wallet_token_purchase_with_wait_result(
                    NO_WALLET, id, id, 0, 5, 50, 0, signer, out,
                )
            },
        );
        assert_same_refusal(
            "token set price",
            NotFound,
            || {
                platform_wallet_token_set_price(
                    NO_WALLET, id, id, 0, 10, no_note, 0, 0, no_action, false, 0, signer,
                )
            },
            |out| {
                platform_wallet_token_set_price_with_wait_result(
                    NO_WALLET, id, id, 0, 10, no_note, 0, 0, no_action, false, 0, signer, out,
                )
            },
        );
        assert_same_refusal(
            "token set price tiers",
            NotFound,
            || {
                platform_wallet_token_set_price_tiers(
                    NO_WALLET,
                    id,
                    id,
                    0,
                    tiers.as_ptr(),
                    tiers.len(),
                    no_note,
                    0,
                    0,
                    no_action,
                    false,
                    signer,
                )
            },
            |out| {
                platform_wallet_token_set_price_tiers_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    0,
                    tiers.as_ptr(),
                    tiers.len(),
                    no_note,
                    0,
                    0,
                    no_action,
                    false,
                    signer,
                    out,
                )
            },
        );
        assert_same_refusal(
            "token transfer",
            NotFound,
            || {
                platform_wallet_token_transfer(
                    NO_WALLET, id, id, 0, id, 5, no_note, 0, signer, json,
                )
            },
            |out| {
                platform_wallet_token_transfer_with_wait_result(
                    NO_WALLET, id, id, 0, id, 5, no_note, 0, signer, json, out,
                )
            },
        );
        assert_same_refusal(
            "token config update",
            NotFound,
            || {
                platform_wallet_token_update_config_and_refresh(
                    NO_WALLET, id, id, 0, 3, allow, no_note, 0, 0, no_action, false, signer, json,
                )
            },
            |out| {
                platform_wallet_token_update_config_and_refresh_with_wait_result(
                    NO_WALLET, id, id, 0, 3, allow, no_note, 0, 0, no_action, false, signer, json,
                    out,
                )
            },
        );

        // Contracts.
        assert_same_refusal(
            "contract create",
            NotFound,
            || {
                platform_wallet_create_data_contract_with_signer(
                    NO_WALLET,
                    id,
                    properties,
                    no_note,
                    no_note,
                    no_note,
                    no_note,
                    no_note,
                    signer,
                    document_id,
                )
            },
            |out| {
                platform_wallet_create_data_contract_with_signer_with_wait_result(
                    NO_WALLET,
                    id,
                    properties,
                    no_note,
                    no_note,
                    no_note,
                    no_note,
                    no_note,
                    signer,
                    document_id,
                    out,
                )
            },
        );
        assert_same_refusal(
            "contract update",
            NotFound,
            || {
                platform_wallet_update_data_contract_with_signer(
                    NO_WALLET,
                    id,
                    id,
                    properties,
                    no_note,
                    no_note,
                    no_note,
                    no_note,
                    no_note,
                    0,
                    signer,
                    document_id,
                )
            },
            |out| {
                platform_wallet_update_data_contract_with_signer_with_wait_result(
                    NO_WALLET,
                    id,
                    id,
                    properties,
                    no_note,
                    no_note,
                    no_note,
                    no_note,
                    no_note,
                    0,
                    signer,
                    document_id,
                    out,
                )
            },
        );
        assert_same_refusal(
            "contract fee claim",
            NotFound,
            || platform_wallet_contract_fee_claim(NO_WALLET, id, id, 0, signer, json),
            |out| {
                platform_wallet_contract_fee_claim_with_wait_result(
                    NO_WALLET, id, id, 0, signer, json, out,
                )
            },
        );

        // The app transition.
        assert_same_refusal(
            "app transition",
            NotFound,
            || {
                platform_wallet_submit_app_transition(
                    NO_WALLET,
                    signed.as_ptr(),
                    signed.len(),
                    false,
                    outcome,
                )
            },
            |out| {
                platform_wallet_submit_app_transition_with_wait_result(
                    NO_WALLET,
                    signed.as_ptr(),
                    signed.len(),
                    false,
                    outcome,
                    out,
                )
            },
        );

        rs_sdk_ffi::dash_sdk_signer_destroy(signer);
    }
}
