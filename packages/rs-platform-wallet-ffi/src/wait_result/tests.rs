use super::*;
use crate::core_wallet_types::OutPointFFI;
use crate::handle::Handle;
use crate::identity_registration::IdentityFundingInputFFI;
use crate::identity_transfer::PlatformAddressCreditOutputFFI;
use crate::platform_address_types::{
    PlatformAddressDestinationCreditFFI, PlatformAddressDestinationFFI,
};
use crate::test_fixtures::{message, refusing_signer};
use crate::types::platform_wallet_string_free;
use crate::*;
use dash_sdk::dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::broadcast::{
    StateBeforeBlock, StateBeforeBlockVerification, TypedWaitResult,
};
use dpp::address_funds::PlatformAddress;
use dpp::identity::PartialIdentity;
use dpp::prelude::Identifier;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use platform_wallet::{AbsentWait, WaitResult, WriteStep};
use rs_sdk_ffi::wait_result::with_wait_result;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

mod dashpay;
#[cfg(feature = "shielded")]
mod dashpay_shielded_paid;
mod documents_tokens_contracts;
mod guard;
mod keys_names_teams;
mod platform_addresses;
#[cfg(feature = "shielded")]
mod shielded;
mod shielded_operations;
mod success_exits;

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

/// What a wait for a transition that executed in block 42 established: the receipt of its
/// inclusion and the identity's balance at the block before.
fn wait() -> WaitResult {
    TypedWaitResult {
        value: (),
        guarantee: StateTransitionProofGuarantee::AffectedState,
        owner_balance: Some(1_000),
        metadata: metadata(42),
        receipt: Some(VerifiedTransactionReceipt {
            block_height: 42,
            code: 0,
            gas_used: 123,
        }),
        state_before_block: StateBeforeBlockVerification::Verified(Box::new(StateBeforeBlock {
            state: StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
                id: Identifier::new([4; 32]),
                loaded_public_keys: Default::default(),
                balance: Some(900),
                revision: None,
                not_found_public_keys: Default::default(),
            }),
            owner_balance: None,
            metadata: metadata(41),
            proof: Proof::default(),
        })),
    }
}

fn topped_up() -> Written<u64> {
    Written {
        value: 7,
        evidence: WriteEvidence::waited(WriteStep::IdentityTopUp, wait()),
    }
}

/// Reads and frees the JSON an export wrote, or `None` when it wrote nothing.
unsafe fn take_string(text: *mut c_char) -> Option<Value> {
    if text.is_null() {
        return None;
    }
    let json = serde_json::from_str(CStr::from_ptr(text).to_str().unwrap()).unwrap();
    platform_wallet_string_free(text);
    Some(json)
}

#[test]
fn should_write_a_waited_step_in_the_shape_the_sdks_writes_have() {
    let json = write_evidence_to_json(&topped_up().evidence);

    // The one transition's evidence is the SDK serializer's output, not a second shape.
    assert_eq!(
        json,
        json!({"steps": [{
            "step": "identity_top_up",
            "wait_result": wait_result_to_json(&wait()),
            "absent": null,
        }]})
    );
    // Pinned once in full, as a host reads it.
    let wait_result = &json["steps"][0]["wait_result"];
    assert_eq!(
        wait_result["guarantee"],
        json!({"type": "affected_state", "tag": 1})
    );
    assert_eq!(wait_result["execution_proved"], true);
    assert_eq!(wait_result["owner_balance"], 1_000);
    assert_eq!(
        wait_result["metadata"],
        json!({
            "height": 42,
            "core_chain_locked_height": 7,
            "epoch": 3,
            "time_ms": 1_800_000_000_042u64,
            "protocol_version": 16,
            "chain_id": "dash-test-1",
        })
    );
    assert_eq!(
        wait_result["receipt"],
        json!({"block_height": 42, "code": 0, "gas_used": 123})
    );
    assert_eq!(wait_result["state_before_block"]["metadata"]["height"], 41);
    assert_eq!(
        wait_result["state_before_block"]["identity"]["balance"],
        900
    );
}

#[test]
fn should_say_why_a_step_has_no_wait_and_write_no_evidence_for_it() {
    let adopted =
        WriteEvidence::absent(WriteStep::IdentityCreate, AbsentWait::EarlierResultAdopted);
    assert_eq!(
        write_evidence_to_json(&adopted),
        json!({"steps": [{
            "step": "identity_create",
            "wait_result": null,
            "absent": {"type": "earlier_result_adopted", "tag": 0},
        }]})
    );

    let read_later = WriteEvidence::absent(
        WriteStep::IdentityCreditWithdrawal,
        AbsentWait::ProvedByLaterRead,
    );
    assert_eq!(
        write_evidence_to_json(&read_later),
        json!({"steps": [{
            "step": "identity_credit_withdrawal",
            "wait_result": null,
            "absent": {"type": "proved_by_later_read", "tag": 1},
        }]})
    );

    // The read showed the write's effect and not which transition caused it: a reason of
    // its own, written with the name and the tag its owner gives it.
    let effect_read_later = WriteEvidence::absent(
        WriteStep::IdentityCreditWithdrawal,
        AbsentWait::EffectProvedByLaterRead,
    );
    assert_eq!(
        write_evidence_to_json(&effect_read_later),
        json!({"steps": [{
            "step": "identity_credit_withdrawal",
            "wait_result": null,
            "absent": {"type": "effect_proved_by_later_read", "tag": 2},
        }]})
    );
}

#[test]
fn should_write_the_steps_of_a_write_in_the_order_they_were_sent() {
    let evidence = WriteEvidence::new(vec![
        StepEvidence {
            step: WriteStep::IdentityCreate,
            wait: StepWait::Absent(AbsentWait::EarlierResultAdopted),
        },
        StepEvidence {
            step: WriteStep::IdentityTopUp,
            wait: StepWait::Waited(wait()),
        },
    ]);

    let json = write_evidence_to_json(&evidence);

    let steps = json["steps"].as_array().expect("the steps are a list");
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["step"], "identity_create");
    assert_eq!(steps[0]["wait_result"], Value::Null);
    assert_eq!(steps[1]["step"], "identity_top_up");
    assert_eq!(steps[1]["wait_result"], wait_result_to_json(&wait()));
    assert_eq!(steps[1]["absent"], Value::Null);
}

#[test]
fn should_write_the_evidence_only_for_a_successful_call() {
    unsafe {
        let expected = write_evidence_to_json(&topped_up().evidence);

        let mut out: *mut c_char = ptr::null_mut();
        let result = with_wait_result(&mut out, |evidence| {
            assert_eq!(keep(evidence, topped_up()), 7);
            PlatformWalletFFIResult::ok()
        });
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(take_string(out), Some(expected));

        // A failure after the wait leaves the output null, even with the evidence kept.
        let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
        let result = with_wait_result(&mut out, |evidence| {
            keep(evidence, topped_up());
            PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorUnknown, "late")
        });
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
        assert!(out.is_null());

        // A null output is the plain form: the value comes back, and nothing is written.
        let result = with_wait_result(ptr::null_mut(), |evidence| {
            assert_eq!(keep(evidence, topped_up()), 7);
            PlatformWalletFFIResult::ok()
        });
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    }
}

/// A wallet form that reports success and kept no evidence has a bug, but its write has
/// happened: the shared helper returns the success as it is, with the output null, and does
/// not panic at the C boundary.
#[test]
fn should_return_a_wallet_success_that_kept_no_evidence_with_the_output_null() {
    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
    let result = unsafe { with_wait_result(&mut out, |_evidence| PlatformWalletFFIResult::ok()) };
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert!(out.is_null());
}

/// The plain form of a write keeps no evidence: nothing is serialized for it.
#[test]
fn should_serialize_nothing_for_the_plain_form() {
    let mut discarded = WaitEvidence::discard();
    let mut serialized = false;
    discarded.keep_json(|| {
        serialized = true;
        Value::Null
    });
    assert!(!serialized);
    assert_eq!(keep(&mut discarded, topped_up()), 7);
}

/// The code and message of a failed result.
fn failure(result: PlatformWalletFFIResult) -> (PlatformWalletFFIResultCode, String) {
    assert_ne!(
        result.code,
        PlatformWalletFFIResultCode::Success,
        "the call was expected to fail"
    );
    (result.code, message(&result))
}

/// Runs the plain form and the `_with_wait_result` form of one write, which must refuse the
/// same inputs with the same result, the second one writing no evidence.
unsafe fn assert_same_refusal(
    name: &str,
    expected: PlatformWalletFFIResultCode,
    plain: impl FnOnce() -> PlatformWalletFFIResult,
    with_wait_result: impl FnOnce(*mut *mut c_char) -> PlatformWalletFFIResult,
) {
    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
    let refused = failure(plain());
    assert_eq!(refused.0, expected, "{name}: {}", refused.1);
    assert_eq!(failure(with_wait_result(&mut out)), refused, "{name}");
    assert!(out.is_null(), "{name}: evidence written for a failure");
}

/// No wallet is registered under this handle.
const NO_WALLET: Handle = Handle::MAX;

/// Each write in this crate's `_with_wait_result` family shares its body with its plain form:
/// the same inputs are refused with the same code and message, and a refused call hands out no
/// evidence. A real signer and an unknown wallet take the calls past their marshalling to the
/// wallet lookup; the calls that take a mnemonic resolver are refused for a null one.
#[test]
fn should_refuse_the_same_inputs_in_both_forms_of_each_write() {
    use PlatformWalletFFIResultCode::{ErrorNullPointer, NotFound};

    let id = [7u8; 32];
    let signer = refusing_signer();
    let p2pkh = PlatformAddress::P2pkh([0x11; 20]).to_bytes();
    let listed = [PlatformAddressCreditOutputFFI {
        address_type: 0,
        hash: [0x11; 20],
        credits: 1_000,
    }];
    let typed = [PlatformAddressDestinationCreditFFI {
        destination: PlatformAddressDestinationFFI {
            bytes: p2pkh.as_ptr(),
            len: p2pkh.len(),
        },
        credits: 1_000,
    }];
    let inputs = [IdentityFundingInputFFI {
        address_type: 0,
        hash: [0x11; 20],
        credits: 1_000,
    }];
    let core_address = CString::new("not an address").unwrap();
    let no_resolver = ptr::null_mut();
    let no_keys = ptr::null();
    let mut balance = 0u64;
    let mut identity_id = [0u8; 32];
    let mut identity = 0 as Handle;
    let mut out_point = OutPointFFI {
        txid: [0; 32],
        vout: 0,
    };
    let (balance, identity_id, identity, out_point): (
        *mut u64,
        *mut [u8; 32],
        *mut Handle,
        *mut OutPointFFI,
    ) = (
        &mut balance,
        &mut identity_id,
        &mut identity,
        &mut out_point,
    );

    unsafe {
        // Credit transfers.
        assert_same_refusal(
            "transfer",
            NotFound,
            || {
                platform_wallet_transfer_credits_with_signer(
                    NO_WALLET,
                    id.as_ptr(),
                    id.as_ptr(),
                    1,
                    signer,
                )
            },
            |out| {
                platform_wallet_transfer_credits_with_signer_with_wait_result(
                    NO_WALLET,
                    id.as_ptr(),
                    id.as_ptr(),
                    1,
                    signer,
                    out,
                )
            },
        );
        assert_same_refusal(
            "transfer to addresses",
            NotFound,
            || {
                platform_wallet_transfer_credits_to_addresses_with_signer(
                    NO_WALLET,
                    id.as_ptr(),
                    listed.as_ptr(),
                    1,
                    signer,
                    balance,
                )
            },
            |out| {
                platform_wallet_transfer_credits_to_addresses_with_signer_with_wait_result(
                    NO_WALLET,
                    id.as_ptr(),
                    listed.as_ptr(),
                    1,
                    signer,
                    balance,
                    out,
                )
            },
        );
        assert_same_refusal(
            "transfer to typed addresses",
            NotFound,
            || {
                platform_wallet_transfer_credits_to_addresses_with_signer_typed(
                    NO_WALLET,
                    id.as_ptr(),
                    typed.as_ptr(),
                    1,
                    signer,
                    balance,
                )
            },
            |out| {
                platform_wallet_transfer_credits_to_addresses_with_signer_typed_with_wait_result(
                    NO_WALLET,
                    id.as_ptr(),
                    typed.as_ptr(),
                    1,
                    signer,
                    balance,
                    out,
                )
            },
        );

        // Withdrawal: an address that does not parse is refused before the wallet is read.
        assert_same_refusal(
            "withdrawal",
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            || {
                platform_wallet_withdraw_credits_with_signer(
                    NO_WALLET,
                    id.as_ptr(),
                    1,
                    core_address.as_ptr(),
                    signer,
                )
            },
            |out| {
                platform_wallet_withdraw_credits_with_signer_with_wait_result(
                    NO_WALLET,
                    id.as_ptr(),
                    1,
                    core_address.as_ptr(),
                    signer,
                    out,
                )
            },
        );

        // Top-ups from Platform addresses.
        assert_same_refusal(
            "top-up from addresses",
            NotFound,
            || {
                platform_wallet_top_up_identity_from_addresses_with_signer(
                    NO_WALLET,
                    &id,
                    inputs.as_ptr(),
                    1,
                    signer,
                    balance,
                )
            },
            |out| {
                platform_wallet_top_up_identity_from_addresses_with_signer_with_wait_result(
                    NO_WALLET,
                    &id,
                    inputs.as_ptr(),
                    1,
                    signer,
                    balance,
                    out,
                )
            },
        );
        assert_same_refusal(
            "top-up of a managed identity from addresses",
            NotFound,
            || {
                platform_wallet_top_up_from_addresses_with_signer(
                    NO_WALLET,
                    &id,
                    inputs.as_ptr(),
                    1,
                    signer,
                    balance,
                )
            },
            |out| {
                platform_wallet_top_up_from_addresses_with_signer_with_wait_result(
                    NO_WALLET,
                    &id,
                    inputs.as_ptr(),
                    1,
                    signer,
                    balance,
                    out,
                )
            },
        );
        assert_same_refusal(
            "top-up of an external identity from addresses",
            NotFound,
            || {
                platform_wallet_top_up_external_identity_from_addresses_with_signer(
                    NO_WALLET,
                    &id,
                    inputs.as_ptr(),
                    1,
                    signer,
                    balance,
                )
            },
            |out| {
                platform_wallet_top_up_external_identity_from_addresses_with_signer_with_wait_result(
                    NO_WALLET,
                    &id,
                    inputs.as_ptr(),
                    1,
                    signer,
                    balance,
                    out,
                )
            },
        );
        assert_same_refusal(
            "top-up from account addresses",
            ErrorNullPointer,
            || {
                platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver(
                    NO_WALLET,
                    &id,
                    0,
                    1_000,
                    1_000,
                    signer,
                    no_resolver,
                    balance,
                )
            },
            |out| {
                platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result(
                    NO_WALLET,
                    &id,
                    0,
                    1_000,
                    1_000,
                    signer,
                    no_resolver,
                    balance,
                    out,
                )
            },
        );

        // Top-ups paid by an asset lock.
        assert_same_refusal(
            "top-up with funding",
            ErrorNullPointer,
            || {
                platform_wallet_top_up_identity_with_funding_signer(
                    NO_WALLET,
                    &id,
                    100_000,
                    0,
                    no_resolver,
                    balance,
                )
            },
            |out| {
                platform_wallet_top_up_identity_with_funding_signer_with_wait_result(
                    NO_WALLET,
                    &id,
                    100_000,
                    0,
                    no_resolver,
                    balance,
                    out,
                )
            },
        );
        assert_same_refusal(
            "top-up of an external identity with funding",
            ErrorNullPointer,
            || {
                platform_wallet_top_up_external_identity_with_funding_signer(
                    NO_WALLET,
                    &id,
                    100_000,
                    u64::MAX,
                    0,
                    no_resolver,
                    balance,
                    out_point,
                    None,
                    ptr::null_mut(),
                )
            },
            |out| {
                platform_wallet_top_up_external_identity_with_funding_signer_with_wait_result(
                    NO_WALLET,
                    &id,
                    100_000,
                    u64::MAX,
                    0,
                    no_resolver,
                    balance,
                    out_point,
                    None,
                    ptr::null_mut(),
                    out,
                )
            },
        );
        assert_same_refusal(
            "top-up with an existing asset lock",
            ErrorNullPointer,
            || {
                platform_wallet_topup_identity_with_existing_asset_lock_signer(
                    NO_WALLET,
                    out_point,
                    &id,
                    no_resolver,
                    false,
                    balance,
                )
            },
            |out| {
                platform_wallet_topup_identity_with_existing_asset_lock_signer_with_wait_result(
                    NO_WALLET,
                    out_point,
                    &id,
                    no_resolver,
                    false,
                    balance,
                    out,
                )
            },
        );
        assert_same_refusal(
            "resumed top-up to its recorded recipient",
            ErrorNullPointer,
            || {
                platform_wallet_resume_identity_top_up_to_recorded_recipient_signer(
                    NO_WALLET,
                    out_point,
                    no_resolver,
                    identity_id,
                    balance,
                )
            },
            |out| {
                platform_wallet_resume_identity_top_up_to_recorded_recipient_signer_with_wait_result(
                    NO_WALLET,
                    out_point,
                    no_resolver,
                    identity_id,
                    balance,
                    out,
                )
            },
        );

        // Registrations paid by an asset lock.
        assert_same_refusal(
            "registration with funding",
            ErrorNullPointer,
            || {
                platform_wallet_register_identity_with_funding_signer(
                    NO_WALLET,
                    100_000,
                    0,
                    0,
                    no_keys,
                    1,
                    signer,
                    no_resolver,
                    identity_id,
                    identity,
                )
            },
            |out| {
                platform_wallet_register_identity_with_funding_signer_with_wait_result(
                    NO_WALLET,
                    100_000,
                    0,
                    0,
                    no_keys,
                    1,
                    signer,
                    no_resolver,
                    identity_id,
                    identity,
                    out,
                )
            },
        );
        assert_same_refusal(
            "resumed registration",
            ErrorNullPointer,
            || {
                platform_wallet_resume_identity_with_existing_asset_lock_signer(
                    NO_WALLET,
                    out_point,
                    0,
                    no_keys,
                    1,
                    signer,
                    no_resolver,
                    false,
                    identity_id,
                    identity,
                )
            },
            |out| {
                platform_wallet_resume_identity_with_existing_asset_lock_signer_with_wait_result(
                    NO_WALLET,
                    out_point,
                    0,
                    no_keys,
                    1,
                    signer,
                    no_resolver,
                    false,
                    identity_id,
                    identity,
                    out,
                )
            },
        );

        // Registrations paid from Platform addresses.
        assert_same_refusal(
            "registration from addresses",
            ErrorNullPointer,
            || {
                platform_wallet_register_identity_with_signer(
                    NO_WALLET,
                    0,
                    no_keys,
                    1,
                    signer,
                    signer,
                    inputs.as_ptr(),
                    1,
                    ptr::null(),
                    identity_id,
                    identity,
                )
            },
            |out| {
                platform_wallet_register_identity_with_signer_with_wait_result(
                    NO_WALLET,
                    0,
                    no_keys,
                    1,
                    signer,
                    signer,
                    inputs.as_ptr(),
                    1,
                    ptr::null(),
                    identity_id,
                    identity,
                    out,
                )
            },
        );
        assert_same_refusal(
            "registration from addresses with a typed output",
            ErrorNullPointer,
            || {
                platform_wallet_register_identity_with_signer_typed(
                    NO_WALLET,
                    0,
                    no_keys,
                    1,
                    signer,
                    signer,
                    inputs.as_ptr(),
                    1,
                    ptr::null(),
                    identity_id,
                    identity,
                )
            },
            |out| {
                platform_wallet_register_identity_with_signer_typed_with_wait_result(
                    NO_WALLET,
                    0,
                    no_keys,
                    1,
                    signer,
                    signer,
                    inputs.as_ptr(),
                    1,
                    ptr::null(),
                    identity_id,
                    identity,
                    out,
                )
            },
        );
        assert_same_refusal(
            "registration from selected addresses",
            ErrorNullPointer,
            || {
                platform_wallet_register_identity_with_signer_auto(
                    NO_WALLET,
                    0,
                    no_keys,
                    1,
                    signer,
                    signer,
                    0,
                    1_000,
                    identity_id,
                    identity,
                )
            },
            |out| {
                platform_wallet_register_identity_with_signer_auto_with_wait_result(
                    NO_WALLET,
                    0,
                    no_keys,
                    1,
                    signer,
                    signer,
                    0,
                    1_000,
                    identity_id,
                    identity,
                    out,
                )
            },
        );
        assert_same_refusal(
            "registration from account addresses",
            ErrorNullPointer,
            || {
                platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver(
                    NO_WALLET,
                    0,
                    no_keys,
                    1,
                    signer,
                    signer,
                    no_resolver,
                    0,
                    1_000,
                    identity_id,
                    identity,
                )
            },
            |out| {
                platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver_with_wait_result(
                    NO_WALLET,
                    0,
                    no_keys,
                    1,
                    signer,
                    signer,
                    no_resolver,
                    0,
                    1_000,
                    identity_id,
                    identity,
                    out,
                )
            },
        );

        rs_sdk_ffi::dash_sdk_signer_destroy(signer);
    }
}
