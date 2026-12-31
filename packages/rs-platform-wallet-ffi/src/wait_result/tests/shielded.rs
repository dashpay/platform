//! The `_with_wait_result` forms of the shielded writes that spend the credit pool's notes or
//! shield into it: the transfers and tips, the unshields, the withdrawals, the shields, the
//! identity top-ups and the identity creates.

use super::keys_names_teams::refused_alike;
use super::shielded_operations::SHIELDED_OPERATIONS;
use super::*;
use crate::shielded_send::*;
use crate::shielded_tip::*;
use platform_wallet::PlatformWalletError;
use rs_sdk_ffi::MnemonicResolverHandle;

/// Each constant a shielded export reports under, as written and as valued. The table of the
/// exports ([`SHIELDED_OPERATIONS`]) is text, so that the source check reads it without this
/// feature; the values are read here, where the constants exist.
const OPERATION_VALUES: &[(&str, &str)] = &[
    (
        stringify!(SHIELDED_TRANSFER_OPERATION),
        SHIELDED_TRANSFER_OPERATION,
    ),
    (
        stringify!(SHIELDED_UNSHIELD_OPERATION),
        SHIELDED_UNSHIELD_OPERATION,
    ),
    (
        stringify!(SHIELDED_WITHDRAW_OPERATION),
        SHIELDED_WITHDRAW_OPERATION,
    ),
    (
        stringify!(IDENTITY_CREATE_FROM_POOL_OPERATION),
        IDENTITY_CREATE_FROM_POOL_OPERATION,
    ),
    (stringify!(SHIELD_OPERATION), SHIELD_OPERATION),
    (
        stringify!(SHIELD_FROM_IDENTITY_OPERATION),
        SHIELD_FROM_IDENTITY_OPERATION,
    ),
    (
        stringify!(SHIELD_FROM_IDENTITY_TO_RECIPIENT_OPERATION),
        SHIELD_FROM_IDENTITY_TO_RECIPIENT_OPERATION,
    ),
    (
        stringify!(IDENTITY_TOP_UP_FROM_POOL_OPERATION),
        IDENTITY_TOP_UP_FROM_POOL_OPERATION,
    ),
    (
        stringify!(SHIELD_TO_RECIPIENT_OPERATION),
        SHIELD_TO_RECIPIENT_OPERATION,
    ),
    (stringify!(SEND_TIP_OPERATION), SEND_TIP_OPERATION),
];

fn value_of(constant: &str) -> &'static str {
    OPERATION_VALUES
        .iter()
        .find(|(name, _)| *name == constant)
        .map(|(_, value)| *value)
        .unwrap_or_else(|| panic!("{constant} is not one of the shielded operation constants"))
}

/// The name in a refusal and in a panic's message is read by hosts and by people: each
/// shielded export keeps the one it had. The source check holds an export to its constant, and
/// this holds the constant to the name.
#[test]
fn should_report_each_shielded_write_under_the_name_hosts_have_seen() {
    assert_eq!(SHIELDED_OPERATIONS.len(), 22);
    for operation in SHIELDED_OPERATIONS {
        assert_eq!(
            value_of(operation.constant),
            operation.seen_by_hosts,
            "{} reports as {}",
            operation.export,
            operation.constant
        );
    }
    for (constant, _) in OPERATION_VALUES {
        assert!(
            SHIELDED_OPERATIONS
                .iter()
                .any(|operation| operation.constant == *constant),
            "no shielded export reports as {constant}"
        );
    }
}

/// A write of each of these families hands its host the evidence in the one shape, under its
/// own step.
#[test]
fn should_write_a_step_of_each_shielded_write_under_its_own_name() {
    for (step, name) in [
        (WriteStep::Shield, "shield"),
        (WriteStep::ShieldFromIdentity, "shield_from_identity"),
        (WriteStep::ShieldedTransfer, "shielded_transfer"),
        (WriteStep::Unshield, "unshield"),
        (WriteStep::ShieldedWithdrawal, "shielded_withdrawal"),
        (
            WriteStep::IdentityCreateFromShieldedPool,
            "identity_create_from_shielded_pool",
        ),
        (
            WriteStep::IdentityTopUpFromShieldedPool,
            "identity_top_up_from_shielded_pool",
        ),
    ] {
        let written = Written {
            value: 7u64,
            evidence: WriteEvidence::waited(step, wait()),
        };
        let mut out: *mut c_char = ptr::null_mut();

        let result = unsafe {
            guarded_write("the write", spend_panic(), &mut out, |evidence| {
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

/// An identity create whose wait returned nothing and whose identity a later read found says
/// so: its step carries the reason and no wait.
#[test]
fn should_write_the_reason_an_identity_create_confirmed_by_a_read_has_no_wait() {
    let evidence = WriteEvidence::absent(
        WriteStep::IdentityCreateFromShieldedPool,
        AbsentWait::ProvedByLaterRead,
    );

    assert_eq!(
        write_evidence_to_json(&evidence),
        json!({"steps": [{
            "step": "identity_create_from_shielded_pool",
            "wait_result": null,
            "absent": {"type": "proved_by_later_read", "tag": 1},
        }]})
    );
}

/// The wallet's answer to a shield from an identity that executed: the identity's proved
/// balance with what the wait established.
fn shielded_from_identity() -> Result<Written<u64>, PlatformWalletError> {
    Ok(Written {
        value: 5_000,
        evidence: WriteEvidence::waited(WriteStep::ShieldFromIdentity, wait()),
    })
}

/// The tail both forms of a shield from an identity end in, run as the export runs it, with the
/// wallet's success scripted: the form with the evidence gets its ordinary output and a JSON
/// it can read, the plain form the same output and nothing else.
///
/// No fixture of this crate reaches that tail through an export: the mock node answers a
/// broadcast and a wait for the exact bytes it was told of, and an Orchard bundle is random at
/// every build. The wallet crate's own test learns the bytes from its dispatch hook and runs
/// the whole spend (`should_hand_back_the_wait_of_a_confirmed_payout_under_its_own_step`).
#[test]
fn should_hand_out_the_balance_and_the_evidence_of_a_shield_from_an_identity_that_succeeded() {
    let export = |out: *mut *mut c_char, balance: *mut u64| unsafe {
        guarded_write(
            SHIELD_FROM_IDENTITY_OPERATION,
            spend_panic(),
            out,
            |evidence| {
                kept_shield_from_identity_result(
                    evidence,
                    shielded_from_identity(),
                    balance,
                    SHIELD_FROM_IDENTITY_OPERATION,
                )
            },
        )
    };

    let mut out: *mut c_char = ptr::null_mut();
    let mut balance = 0u64;
    let result = export(&mut out, &mut balance);
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(balance, 5_000);
    assert!(!out.is_null(), "a success hands out its evidence");
    assert_eq!(
        unsafe { take_string(out) },
        Some(json!({"steps": [{
            "step": "shield_from_identity",
            "wait_result": wait_result_to_json(&wait()),
            "absent": null,
        }]}))
    );

    let mut balance = 0u64;
    let result = export(ptr::null_mut(), &mut balance);
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(balance, 5_000, "the plain form writes the same output");
}

/// A shielded write whose value its host is not handed keeps the evidence of a success the
/// same way, and a failure hands out nothing: the pointer stays null and no output is written.
#[test]
fn should_hand_out_the_evidence_of_a_spend_that_succeeded_and_none_of_one_that_failed() {
    let mut out: *mut c_char = ptr::null_mut();
    let result = unsafe {
        guarded_write(
            SHIELDED_TRANSFER_OPERATION,
            spend_panic(),
            &mut out,
            |evidence| {
                kept_spend_result(
                    evidence,
                    Ok(Written {
                        value: [7u8; 32],
                        evidence: WriteEvidence::waited(WriteStep::ShieldedTransfer, wait()),
                    }),
                    SHIELDED_TRANSFER_OPERATION,
                )
            },
        )
    };
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(
        unsafe { take_string(out) },
        Some(json!({"steps": [{
            "step": "shielded_transfer",
            "wait_result": wait_result_to_json(&wait()),
            "absent": null,
        }]}))
    );

    let unconfirmed = || PlatformWalletError::ShieldedSpendUnconfirmed {
        operation: "shield from identity",
        reason: "the wait returned no result".to_string(),
        refusal: None,
    };
    let mut out: *mut c_char = ptr::null_mut();
    let mut balance = 77u64;
    let result = unsafe {
        guarded_write(
            SHIELD_FROM_IDENTITY_OPERATION,
            spend_panic(),
            &mut out,
            |evidence| {
                kept_shield_from_identity_result(
                    evidence,
                    Err(unconfirmed()),
                    &mut balance,
                    SHIELD_FROM_IDENTITY_OPERATION,
                )
            },
        )
    };
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
    );
    assert!(out.is_null());
    assert_eq!(balance, 77, "a failure writes no balance");
}

/// The parts of a failed result a host reads.
fn failure_parts(
    result: &PlatformWalletFFIResult,
) -> (
    PlatformWalletFFIResultCode,
    String,
    crate::error::PlatformWalletFFIPaymentDelivery,
    bool,
) {
    (
        result.code,
        message(result),
        result.payment_delivery,
        result.retryable,
    )
}

/// A shielded write that panics is reported through the helper exactly as the guard each of
/// these exports had reported it: the code of a spend whose outcome is not known, with the
/// same message, class and retry flag, and no evidence.
#[test]
fn should_report_a_panicked_shielded_write_as_its_own_guard_did() {
    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();

    let mut guarded = unsafe {
        guarded_write(SHIELDED_TRANSFER_OPERATION, spend_panic(), &mut out, |_| {
            panic!("the proof did not verify")
        })
    };
    let mut before = catch_spend_panic(SHIELDED_TRANSFER_OPERATION, || {
        panic!("the proof did not verify")
    });

    assert!(out.is_null());
    assert_eq!(
        guarded.code,
        PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
    );
    assert_eq!(failure_parts(&guarded), failure_parts(&before));
    unsafe {
        crate::error::platform_wallet_ffi_result_free(&mut guarded);
        crate::error::platform_wallet_ffi_result_free(&mut before);
    }
}

/// No manager is registered under this handle.
const NO_MANAGER: Handle = Handle::MAX;

/// Each shielded write shares its body with its `_with_wait_result` form: the same inputs are
/// refused with the same code and message, and a refused call hands out no evidence. Every
/// call is refused before the mnemonic resolver is read, so one that points nowhere will do.
#[test]
fn should_refuse_the_same_inputs_in_both_forms_of_each_shielded_write() {
    let signer = refusing_signer();
    let resolver = ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
    let bytes = [7u8; 64];
    let bytes = bytes.as_ptr();
    let text = CString::new("a name").unwrap();
    let text = text.as_ptr();
    let mut balance_out = 0u64;
    let balance_out: *mut u64 = &mut balance_out;
    let mut identity_out = [0u8; 32];
    let identity_out: *mut [u8; 32] = &mut identity_out;

    let refused = unsafe {
        vec![
            refused_alike(
                "platform_wallet_manager_shielded_transfer",
                || platform_wallet_manager_shielded_transfer(NO_MANAGER, bytes, resolver, 0, bytes, 1_000, text),
                |out| platform_wallet_manager_shielded_transfer_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, 1_000, text, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_transfer_with_plan",
                || platform_wallet_manager_shielded_transfer_with_plan(NO_MANAGER, bytes, resolver, 0, bytes, 1_000, text, bytes),
                |out| platform_wallet_manager_shielded_transfer_with_plan_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, 1_000, text, bytes, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_unshield",
                || platform_wallet_manager_shielded_unshield(NO_MANAGER, bytes, resolver, 0, text, 1_000),
                |out| platform_wallet_manager_shielded_unshield_with_wait_result(NO_MANAGER, bytes, resolver, 0, text, 1_000, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_unshield_with_plan",
                || platform_wallet_manager_shielded_unshield_with_plan(NO_MANAGER, bytes, resolver, 0, text, 1_000, bytes),
                |out| platform_wallet_manager_shielded_unshield_with_plan_with_wait_result(NO_MANAGER, bytes, resolver, 0, text, 1_000, bytes, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_withdraw",
                || platform_wallet_manager_shielded_withdraw(NO_MANAGER, bytes, resolver, 0, text, 1_000, 0),
                |out| platform_wallet_manager_shielded_withdraw_with_wait_result(NO_MANAGER, bytes, resolver, 0, text, 1_000, 0, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_withdraw_with_plan",
                || platform_wallet_manager_shielded_withdraw_with_plan(NO_MANAGER, bytes, resolver, 0, text, 1_000, 0, bytes),
                |out| platform_wallet_manager_shielded_withdraw_with_plan_with_wait_result(NO_MANAGER, bytes, resolver, 0, text, 1_000, 0, bytes, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_identity_create_from_pool",
                || platform_wallet_manager_shielded_identity_create_from_pool(NO_MANAGER, bytes, resolver, 0, 0, ptr::null(), 0, 1_000, bytes, signer, identity_out),
                |out| platform_wallet_manager_shielded_identity_create_from_pool_with_wait_result(NO_MANAGER, bytes, resolver, 0, 0, ptr::null(), 0, 1_000, bytes, signer, identity_out, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_identity_create_from_pool_typed",
                || platform_wallet_manager_shielded_identity_create_from_pool_typed(NO_MANAGER, bytes, resolver, 0, 0, ptr::null(), 0, 1_000, bytes, 0, signer, identity_out),
                |out| platform_wallet_manager_shielded_identity_create_from_pool_typed_with_wait_result(NO_MANAGER, bytes, resolver, 0, 0, ptr::null(), 0, 1_000, bytes, 0, signer, identity_out, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield",
                || platform_wallet_manager_shielded_shield(NO_MANAGER, bytes, 0, 0, 1_000, signer),
                |out| platform_wallet_manager_shielded_shield_with_wait_result(NO_MANAGER, bytes, 0, 0, 1_000, signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_within_fee_limit",
                || platform_wallet_manager_shielded_shield_within_fee_limit(NO_MANAGER, bytes, 0, 0, 1_000, 1_000, signer),
                |out| platform_wallet_manager_shielded_shield_within_fee_limit_with_wait_result(NO_MANAGER, bytes, 0, 0, 1_000, 1_000, signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_with_mnemonic_resolver",
                || platform_wallet_manager_shielded_shield_with_mnemonic_resolver(NO_MANAGER, bytes, 0, 0, 1_000, signer, resolver),
                |out| platform_wallet_manager_shielded_shield_with_mnemonic_resolver_with_wait_result(NO_MANAGER, bytes, 0, 0, 1_000, signer, resolver, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver",
                || platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver(NO_MANAGER, bytes, 0, 0, 1_000, 1_000, signer, resolver),
                |out| platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver_with_wait_result(NO_MANAGER, bytes, 0, 0, 1_000, 1_000, signer, resolver, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_from_identity",
                || platform_wallet_manager_shielded_shield_from_identity(NO_MANAGER, bytes, 0, bytes, 1_000, signer, balance_out),
                |out| platform_wallet_manager_shielded_shield_from_identity_with_wait_result(NO_MANAGER, bytes, 0, bytes, 1_000, signer, balance_out, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_from_identity_to_recipient",
                || platform_wallet_manager_shielded_shield_from_identity_to_recipient(NO_MANAGER, bytes, 0, bytes, bytes, 1_000, text, signer, balance_out),
                |out| platform_wallet_manager_shielded_shield_from_identity_to_recipient_with_wait_result(NO_MANAGER, bytes, 0, bytes, bytes, 1_000, text, signer, balance_out, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_identity_top_up_from_pool",
                || platform_wallet_manager_shielded_identity_top_up_from_pool(NO_MANAGER, bytes, resolver, 0, bytes, 1_000),
                |out| platform_wallet_manager_shielded_identity_top_up_from_pool_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, 1_000, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan",
                || platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan(NO_MANAGER, bytes, resolver, 0, bytes, 1_000, bytes),
                |out| platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, 1_000, bytes, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_to_recipient",
                || platform_wallet_manager_shielded_shield_to_recipient(NO_MANAGER, bytes, 0, 0, bytes, 1_000, text, signer),
                |out| platform_wallet_manager_shielded_shield_to_recipient_with_wait_result(NO_MANAGER, bytes, 0, 0, bytes, 1_000, text, signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit",
                || platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit(NO_MANAGER, bytes, 0, 0, bytes, 1_000, text, 1_000, signer),
                |out| platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_wait_result(NO_MANAGER, bytes, 0, 0, bytes, 1_000, text, 1_000, signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver",
                || platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver(NO_MANAGER, bytes, 0, 0, bytes, 1_000, text, signer, resolver),
                |out| platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver_with_wait_result(NO_MANAGER, bytes, 0, 0, bytes, 1_000, text, signer, resolver, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver",
                || platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver(NO_MANAGER, bytes, 0, 0, bytes, 1_000, text, 1_000, signer, resolver),
                |out| platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver_with_wait_result(NO_MANAGER, bytes, 0, 0, bytes, 1_000, text, 1_000, signer, resolver, out),
            ),
            refused_alike(
                "platform_wallet_manager_send_shielded_tip",
                || platform_wallet_manager_send_shielded_tip(NO_MANAGER, bytes, resolver, bytes, 0, text, bytes, bytes, bytes, 1_000, text),
                |out| platform_wallet_manager_send_shielded_tip_with_wait_result(NO_MANAGER, bytes, resolver, bytes, 0, text, bytes, bytes, bytes, 1_000, text, out),
            ),
            refused_alike(
                "platform_wallet_manager_send_shielded_tip_with_plan",
                || platform_wallet_manager_send_shielded_tip_with_plan(NO_MANAGER, bytes, resolver, bytes, 0, text, bytes, bytes, bytes, 1_000, text, bytes),
                |out| platform_wallet_manager_send_shielded_tip_with_plan_with_wait_result(NO_MANAGER, bytes, resolver, bytes, 0, text, bytes, bytes, bytes, 1_000, text, bytes, out),
            ),
        ]
    };
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };

    assert_eq!(refused.len(), 22);
}
