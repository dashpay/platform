//! The `_with_wait_result` forms of the shielded writes that spend the credit pool's notes or
//! shield into it: the transfers and tips, the unshields, the withdrawals, the shields, the
//! identity top-ups and the identity creates.

use super::keys_names_teams::refused_alike;
use super::*;
use crate::shielded_send::*;
use crate::shielded_tip::*;
use rs_sdk_ffi::MnemonicResolverHandle;

/// One shielded export with the name it reports a refusal and a panic under: the constant its
/// source gives the panic guard, as written and as valued, and the name a host has seen.
struct ShieldedOperation {
    export: &'static str,
    constant: &'static str,
    value: &'static str,
    seen_by_hosts: &'static str,
}

macro_rules! operation {
    ($export:literal, $constant:ident, $seen_by_hosts:literal) => {
        ShieldedOperation {
            export: $export,
            constant: stringify!($constant),
            value: $constant,
            seen_by_hosts: $seen_by_hosts,
        }
    };
}

/// The shielded exports report a panic under the name of what they do, as they did when each
/// had a guard of its own, and not under their own name.
const SHIELDED_OPERATIONS: &[ShieldedOperation] = &[
    operation!(
        "platform_wallet_manager_shielded_transfer",
        SHIELDED_TRANSFER_OPERATION,
        "shielded transfer"
    ),
    operation!(
        "platform_wallet_manager_shielded_transfer_with_plan",
        SHIELDED_TRANSFER_OPERATION,
        "shielded transfer"
    ),
    operation!(
        "platform_wallet_manager_shielded_unshield",
        SHIELDED_UNSHIELD_OPERATION,
        "shielded unshield"
    ),
    operation!(
        "platform_wallet_manager_shielded_unshield_with_plan",
        SHIELDED_UNSHIELD_OPERATION,
        "shielded unshield"
    ),
    operation!(
        "platform_wallet_manager_shielded_withdraw",
        SHIELDED_WITHDRAW_OPERATION,
        "shielded withdraw"
    ),
    operation!(
        "platform_wallet_manager_shielded_withdraw_with_plan",
        SHIELDED_WITHDRAW_OPERATION,
        "shielded withdraw"
    ),
    operation!(
        "platform_wallet_manager_shielded_identity_create_from_pool",
        IDENTITY_CREATE_FROM_POOL_OPERATION,
        "shielded identity-create-from-pool"
    ),
    operation!(
        "platform_wallet_manager_shielded_identity_create_from_pool_typed",
        IDENTITY_CREATE_FROM_POOL_OPERATION,
        "shielded identity-create-from-pool"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield",
        SHIELD_OPERATION,
        "shielded shield"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_within_fee_limit",
        SHIELD_OPERATION,
        "shielded shield"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_with_mnemonic_resolver",
        SHIELD_OPERATION,
        "shielded shield"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_within_fee_limit_with_mnemonic_resolver",
        SHIELD_OPERATION,
        "shielded shield"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_from_identity",
        SHIELD_FROM_IDENTITY_OPERATION,
        "shielded shield from identity"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_from_identity_to_recipient",
        SHIELD_FROM_IDENTITY_TO_RECIPIENT_OPERATION,
        "shielded shield from identity to recipient"
    ),
    operation!(
        "platform_wallet_manager_shielded_identity_top_up_from_pool",
        IDENTITY_TOP_UP_FROM_POOL_OPERATION,
        "shielded identity top up from pool"
    ),
    operation!(
        "platform_wallet_manager_shielded_identity_top_up_from_pool_with_plan",
        IDENTITY_TOP_UP_FROM_POOL_OPERATION,
        "shielded identity top up from pool"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_to_recipient",
        SHIELD_TO_RECIPIENT_OPERATION,
        "shielded shield to recipient"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit",
        SHIELD_TO_RECIPIENT_OPERATION,
        "shielded shield to recipient"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_to_recipient_with_mnemonic_resolver",
        SHIELD_TO_RECIPIENT_OPERATION,
        "shielded shield to recipient"
    ),
    operation!(
        "platform_wallet_manager_shielded_shield_to_recipient_within_fee_limit_with_mnemonic_resolver",
        SHIELD_TO_RECIPIENT_OPERATION,
        "shielded shield to recipient"
    ),
    operation!(
        "platform_wallet_manager_send_shielded_tip",
        SEND_TIP_OPERATION,
        "shielded tip"
    ),
    operation!(
        "platform_wallet_manager_send_shielded_tip_with_plan",
        SEND_TIP_OPERATION,
        "shielded tip"
    ),
];

/// The constant a shielded export gives the panic guard as its operation, as its source
/// writes it. `None` for an export that is not one of these.
pub(super) fn named_operation(plain: &str) -> Option<&'static str> {
    SHIELDED_OPERATIONS
        .iter()
        .find(|operation| operation.export == plain)
        .map(|operation| operation.constant)
}

/// The name in a refusal and in a panic's message is read by hosts and by people: each
/// shielded export keeps the one it had. The source check holds an export to its constant, and
/// this holds the constant to the name.
#[test]
fn should_report_each_shielded_write_under_the_name_hosts_have_seen() {
    assert_eq!(SHIELDED_OPERATIONS.len(), 22);
    for operation in SHIELDED_OPERATIONS {
        assert_eq!(
            operation.value, operation.seen_by_hosts,
            "{} reports as {}",
            operation.export, operation.constant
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
