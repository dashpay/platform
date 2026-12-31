//! The `_with_wait_result` forms of the shielded writes: the transfers and tips, the unshields,
//! the withdrawals, the shields, the identity top-ups and the identity creates, the token pool
//! writes, and the shields from an asset lock with the seed pool and the wallet drain.

use super::keys_names_teams::refused_alike;
use super::shielded_operations::SHIELDED_OPERATIONS;
use super::*;
use crate::core_wallet_types::OutPointFFI;
use crate::shielded_send::*;
use crate::shielded_tip::*;
use crate::shielded_token_deposit::*;
use crate::shielded_token_identity_spend::*;
use crate::shielded_wallet_drain::*;
use platform_wallet::wallet::shielded::{
    SeedPoolOutcome, ShieldedTokenPurchaseOutcome, ShieldedTokenSpendOutcome,
};
use platform_wallet::{PlatformWalletError, StepEvidence, StepWait};
use rs_sdk_ffi::wait_result::WaitEvidence;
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
    (
        stringify!(TOKEN_PURCHASE_OPERATION),
        TOKEN_PURCHASE_OPERATION,
    ),
    (
        stringify!(TOKEN_TRANSFER_OPERATION),
        TOKEN_TRANSFER_OPERATION,
    ),
    (
        stringify!(TOKEN_UNSHIELD_OPERATION),
        TOKEN_UNSHIELD_OPERATION,
    ),
    (stringify!(TOKEN_SHIELD_OPERATION), TOKEN_SHIELD_OPERATION),
    (
        stringify!(TOKEN_PURCHASE_TO_POOL_OPERATION),
        TOKEN_PURCHASE_TO_POOL_OPERATION,
    ),
    (
        stringify!(TOKEN_MINT_TO_POOL_OPERATION),
        TOKEN_MINT_TO_POOL_OPERATION,
    ),
    (
        stringify!(TOKEN_TRANSFER_FROM_IDENTITY_OPERATION),
        TOKEN_TRANSFER_FROM_IDENTITY_OPERATION,
    ),
    (
        stringify!(TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION),
        TOKEN_UNSHIELD_FROM_IDENTITY_OPERATION,
    ),
    (
        stringify!(TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION),
        TOKEN_BURN_FROM_POOL_FROM_IDENTITY_OPERATION,
    ),
    (
        stringify!(FUND_FROM_ASSET_LOCK_OPERATION),
        FUND_FROM_ASSET_LOCK_OPERATION,
    ),
    (
        stringify!(COINJOIN_DRAIN_OPERATION),
        COINJOIN_DRAIN_OPERATION,
    ),
    (
        stringify!(RESUME_FUND_FROM_ASSET_LOCK_OPERATION),
        RESUME_FUND_FROM_ASSET_LOCK_OPERATION,
    ),
    (stringify!(SEED_POOL_OPERATION), SEED_POOL_OPERATION),
    (stringify!(WALLET_DRAIN_OPERATION), WALLET_DRAIN_OPERATION),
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
    assert_eq!(SHIELDED_OPERATIONS.len(), 36);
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
        (WriteStep::ShieldFromAssetLock, "shield_from_asset_lock"),
        (
            WriteStep::TokenPurchaseFromShieldedPool,
            "token_purchase_from_shielded_pool",
        ),
        (
            WriteStep::TokenShieldedTransferWithShieldedFee,
            "token_shielded_transfer_with_shielded_fee",
        ),
        (
            WriteStep::TokenUnshieldWithShieldedFee,
            "token_unshield_with_shielded_fee",
        ),
        (WriteStep::TokenShield, "token_shield"),
        (
            WriteStep::TokenDirectPurchaseToPool,
            "token_direct_purchase_to_pool",
        ),
        (WriteStep::TokenMintToPool, "token_mint_to_pool"),
        (WriteStep::TokenShieldedTransfer, "token_shielded_transfer"),
        (WriteStep::TokenUnshield, "token_unshield"),
        (WriteStep::TokenBurnFromPool, "token_burn_from_pool"),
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

/// Runs `tail`, a success exit the exports share, through the guard as an export runs it, in
/// the form that hands out the evidence and in the plain one, and returns the evidence the
/// first wrote. Both must report success.
fn evidence_handed_out(
    operation: &str,
    panic: fn() -> WritePanic,
    tail: impl Fn(&mut WaitEvidence) -> PlatformWalletFFIResult,
) -> Option<Value> {
    let mut out: *mut c_char = ptr::null_mut();
    let with_evidence = unsafe { guarded_write(operation, panic(), &mut out, &tail) };
    assert_eq!(
        with_evidence.code,
        PlatformWalletFFIResultCode::Success,
        "{operation}"
    );
    let plain = unsafe { guarded_write(operation, panic(), ptr::null_mut(), &tail) };
    assert_eq!(
        plain.code,
        PlatformWalletFFIResultCode::Success,
        "{operation}"
    );
    unsafe { take_string(out) }
}

/// One waited step of `step`, as it is written.
fn one_step(step: &str) -> Value {
    json!({"steps": [{
        "step": step,
        "wait_result": wait_result_to_json(&wait()),
        "absent": null,
    }]})
}

fn waited_as<T>(step: WriteStep, value: T) -> Result<Written<T>, PlatformWalletError> {
    Ok(Written {
        value,
        evidence: WriteEvidence::waited(step, wait()),
    })
}

/// Every success exit the shielded exports share hands out the evidence of the write it ends,
/// in both forms' guard: the identity create (with its id), the tip, the token pool writes,
/// the shields from an asset lock and the drains. No shielded export keeps the evidence
/// anywhere else ([`should_keep_the_evidence_of_a_shielded_write_only_in_a_shared_success_exit`]).
#[test]
fn should_hand_out_the_evidence_from_every_shared_success_exit() {
    use ShieldedTokenPurchaseOutcome::Submitted as Purchased;
    use ShieldedTokenSpendOutcome::Submitted as Spent;

    let created = Identifier::new([9; 32]);
    let mut id_out = [0u8; 32];
    let id_ptr: *mut [u8; 32] = &mut id_out;
    assert_eq!(
        evidence_handed_out(
            IDENTITY_CREATE_FROM_POOL_OPERATION,
            spend_panic,
            |evidence| unsafe {
                kept_identity_create_result(
                    evidence,
                    waited_as(WriteStep::IdentityCreateFromShieldedPool, created),
                    id_ptr,
                )
            }
        ),
        Some(one_step("identity_create_from_shielded_pool"))
    );
    assert_eq!(id_out, created.to_buffer(), "the id is written beside it");

    assert_eq!(
        evidence_handed_out(SEND_TIP_OPERATION, spend_panic, |evidence| {
            kept_tip_send_result(evidence, waited_as(WriteStep::ShieldedTransfer, ()))
        }),
        Some(one_step("shielded_transfer"))
    );
    assert_eq!(
        evidence_handed_out(TOKEN_PURCHASE_OPERATION, spend_panic, |evidence| {
            kept_token_purchase_result(
                evidence,
                waited_as(WriteStep::TokenPurchaseFromShieldedPool, Purchased),
            )
        }),
        Some(one_step("token_purchase_from_shielded_pool"))
    );
    assert_eq!(
        evidence_handed_out(TOKEN_TRANSFER_OPERATION, spend_panic, |evidence| {
            kept_token_spend_result(
                evidence,
                TOKEN_TRANSFER_OPERATION,
                waited_as(WriteStep::TokenShieldedTransferWithShieldedFee, Spent),
            )
        }),
        Some(one_step("token_shielded_transfer_with_shielded_fee"))
    );
    assert_eq!(
        evidence_handed_out(
            FUND_FROM_ASSET_LOCK_OPERATION,
            WritePanic::funding,
            |evidence| {
                kept_asset_lock_funding_result(
                    evidence,
                    waited_as(WriteStep::ShieldFromAssetLock, ()),
                    FUND_FROM_ASSET_LOCK_OPERATION,
                )
            }
        ),
        Some(one_step("shield_from_asset_lock"))
    );
    assert_eq!(
        evidence_handed_out(WALLET_DRAIN_OPERATION, WritePanic::funding, |evidence| {
            kept_typed_result(evidence, waited_as(WriteStep::ShieldFromAssetLock, ()))
        }),
        Some(one_step("shield_from_asset_lock"))
    );
}

/// A wallet drain that completed with no wait of this call says why, in both of the ways it
/// can: nothing was sent and an earlier attempt's result was taken over, or this call's
/// submission was refused and a read then proved the lock consumed.
#[test]
fn should_write_the_reason_a_drain_completed_without_a_wait() {
    for (reason, written) in [
        (
            AbsentWait::EarlierResultAdopted,
            json!({"type": "earlier_result_adopted", "tag": 0}),
        ),
        (
            AbsentWait::ProvedByLaterRead,
            json!({"type": "proved_by_later_read", "tag": 1}),
        ),
    ] {
        assert_eq!(
            evidence_handed_out(WALLET_DRAIN_OPERATION, WritePanic::funding, |evidence| {
                kept_typed_result(
                    evidence,
                    Ok(Written {
                        value: (),
                        evidence: WriteEvidence::absent(WriteStep::ShieldFromAssetLock, reason),
                    }),
                )
            }),
            Some(json!({"steps": [{
                "step": "shield_from_asset_lock",
                "wait_result": null,
                "absent": written,
            }]}))
        );
    }
}

/// A seed pool run hands out one step per batch, all of one name, in the order the batches
/// were sent, and a run that sent nothing hands out an empty list: a host reads the list.
#[test]
fn should_hand_out_a_step_for_each_batch_of_a_seed_pool_run() {
    let outcome = |batches_submitted| SeedPoolOutcome {
        final_pool_notes: 250,
        batches_submitted,
        target: 250,
    };
    let batch_at = |height| StepEvidence {
        step: WriteStep::ShieldFromAssetLock,
        wait: StepWait::Waited(TypedWaitResult {
            metadata: metadata(height),
            ..wait()
        }),
    };
    let seeded = evidence_handed_out(SEED_POOL_OPERATION, WritePanic::funding, |evidence| {
        kept_seed_pool_result(
            evidence,
            Ok(Written {
                value: outcome(3),
                evidence: WriteEvidence::new(vec![batch_at(50), batch_at(51), batch_at(52)]),
            }),
        )
    })
    .expect("a run hands out its evidence");
    let steps = seeded["steps"].as_array().expect("the steps");
    assert_eq!(steps.len(), 3);
    for (step, height) in steps.iter().zip([50u64, 51, 52]) {
        assert_eq!(step["step"], "shield_from_asset_lock");
        assert_eq!(
            step["wait_result"]["metadata"]["height"]
                .as_u64()
                .or_else(|| step["wait_result"]["metadata"]["height"]
                    .as_str()
                    .and_then(|height| height.parse().ok())),
            Some(height),
            "the batches in the order they were sent: {step}"
        );
    }

    assert_eq!(
        evidence_handed_out(SEED_POOL_OPERATION, WritePanic::funding, |evidence| {
            kept_seed_pool_result(
                evidence,
                Ok(Written {
                    value: outcome(0),
                    evidence: WriteEvidence::none(),
                }),
            )
        }),
        Some(json!({"steps": []})),
        "a run that found the pool at its target sent nothing"
    );
}

/// The evidence of a shielded write is kept in a shared success exit and nowhere else: in the
/// sources of the shielded exports, every `keep(evidence` stands in a function named
/// `kept_...`. So no export has a success tail of its own that the tests above do not reach.
#[test]
fn should_keep_the_evidence_of_a_shielded_write_only_in_a_shared_success_exit() {
    const KEEP: &str = "keep(evidence";
    let mut exits = std::collections::BTreeSet::new();
    for file in [
        "shielded_send.rs",
        "shielded_tip.rs",
        "shielded_token_deposit.rs",
        "shielded_token_identity_spend.rs",
        "shielded_wallet_drain.rs",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(file);
        let source = std::fs::read_to_string(&path)
            .expect("a source file is readable")
            .replace("\r\n", "\n");
        let exports = source.split("#[cfg(test)]").next().unwrap_or_default();
        let mut searched = 0;
        while let Some(at) = exports[searched..].find(KEEP) {
            let at = searched + at;
            searched = at + KEEP.len();
            let function = exports[..at]
                .rmatch_indices("fn ")
                .map(|(start, _)| &exports[start + 3..])
                .find_map(|rest| {
                    let name = rest.split(['(', '<']).next()?;
                    name.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                        .then_some(name)
                })
                .expect("a function holds the call");
            assert!(
                function.starts_with("kept_"),
                "{file}: {function} keeps the evidence of a write outside a shared success exit"
            );
            exits.insert(function.to_string());
        }
    }
    assert_eq!(
        exits.into_iter().collect::<Vec<_>>(),
        [
            "kept_asset_lock_funding_result",
            "kept_identity_create_result",
            "kept_seed_pool_result",
            "kept_shield_from_identity_result",
            "kept_spend_result",
            "kept_tip_send_result",
            "kept_token_purchase_result",
            "kept_token_spend_result",
            "kept_typed_result",
        ]
    );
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
    let out_point = OutPointFFI {
        txid: [7; 32],
        vout: 0,
    };
    let mut drain_out = WalletDrainOutcomeFFI::default();
    let drain_out: *mut WalletDrainOutcomeFFI = &mut drain_out;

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
            refused_alike(
                "platform_wallet_manager_shielded_token_purchase_from_pool",
                || platform_wallet_manager_shielded_token_purchase_from_pool(NO_MANAGER, bytes, resolver, 0, bytes, 0, 10, 1_000),
                |out| platform_wallet_manager_shielded_token_purchase_from_pool_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, 0, 10, 1_000, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_token_transfer",
                || platform_wallet_manager_shielded_token_transfer(NO_MANAGER, bytes, resolver, 0, bytes, 0, bytes, 1_000),
                |out| platform_wallet_manager_shielded_token_transfer_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, 0, bytes, 1_000, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_token_unshield",
                || platform_wallet_manager_shielded_token_unshield(NO_MANAGER, bytes, resolver, 0, bytes, 0, bytes, 1_000),
                |out| platform_wallet_manager_shielded_token_unshield_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, 0, bytes, 1_000, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_token_shield_from_identity",
                || platform_wallet_manager_shielded_token_shield_from_identity(NO_MANAGER, bytes, 0, bytes, bytes, 0, 1_000, signer, balance_out),
                |out| platform_wallet_manager_shielded_token_shield_from_identity_with_wait_result(NO_MANAGER, bytes, 0, bytes, bytes, 0, 1_000, signer, balance_out, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_token_purchase_to_pool_from_identity",
                || platform_wallet_manager_shielded_token_purchase_to_pool_from_identity(NO_MANAGER, bytes, 0, bytes, bytes, 0, 10, 1_000, signer),
                |out| platform_wallet_manager_shielded_token_purchase_to_pool_from_identity_with_wait_result(NO_MANAGER, bytes, 0, bytes, bytes, 0, 10, 1_000, signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_token_mint_to_pool_from_identity",
                || platform_wallet_manager_shielded_token_mint_to_pool_from_identity(NO_MANAGER, bytes, 0, bytes, bytes, 0, 1_000, ptr::null(), signer),
                |out| platform_wallet_manager_shielded_token_mint_to_pool_from_identity_with_wait_result(NO_MANAGER, bytes, 0, bytes, bytes, 0, 1_000, ptr::null(), signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_token_transfer_from_identity",
                || platform_wallet_manager_shielded_token_transfer_from_identity(NO_MANAGER, bytes, resolver, 0, bytes, bytes, 0, bytes, 1_000, signer),
                |out| platform_wallet_manager_shielded_token_transfer_from_identity_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, bytes, 0, bytes, 1_000, signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_token_unshield_from_identity",
                || platform_wallet_manager_shielded_token_unshield_from_identity(NO_MANAGER, bytes, resolver, 0, bytes, bytes, 0, bytes, 1_000, signer),
                |out| platform_wallet_manager_shielded_token_unshield_from_identity_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, bytes, 0, bytes, 1_000, signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_token_burn_from_pool_from_identity",
                || platform_wallet_manager_shielded_token_burn_from_pool_from_identity(NO_MANAGER, bytes, resolver, 0, bytes, bytes, 0, 1_000, signer),
                |out| platform_wallet_manager_shielded_token_burn_from_pool_from_identity_with_wait_result(NO_MANAGER, bytes, resolver, 0, bytes, bytes, 0, 1_000, signer, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_fund_from_asset_lock",
                || platform_wallet_manager_shielded_fund_from_asset_lock(NO_MANAGER, bytes, 0, 100_000, 0, bytes, ptr::null(), 0, resolver, None, ptr::null_mut()),
                |out| platform_wallet_manager_shielded_fund_from_asset_lock_with_wait_result(NO_MANAGER, bytes, 0, 100_000, 0, bytes, ptr::null(), 0, resolver, None, ptr::null_mut(), out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain",
                || platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain(NO_MANAGER, bytes, 0, bytes, resolver, None, ptr::null_mut()),
                |out| platform_wallet_manager_shielded_fund_from_asset_lock_coinjoin_drain_with_wait_result(NO_MANAGER, bytes, 0, bytes, resolver, None, ptr::null_mut(), out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_resume_fund_from_asset_lock",
                || platform_wallet_manager_shielded_resume_fund_from_asset_lock(NO_MANAGER, bytes, &out_point, bytes, ptr::null(), 0, resolver),
                |out| platform_wallet_manager_shielded_resume_fund_from_asset_lock_with_wait_result(NO_MANAGER, bytes, &out_point, bytes, ptr::null(), 0, resolver, out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_seed_pool_notes",
                || platform_wallet_manager_shielded_seed_pool_notes(NO_MANAGER, bytes, 0, 250, 0, resolver, None, ptr::null_mut()),
                |out| platform_wallet_manager_shielded_seed_pool_notes_with_wait_result(NO_MANAGER, bytes, 0, 250, 0, resolver, None, ptr::null_mut(), out),
            ),
            refused_alike(
                "platform_wallet_manager_shielded_fund_from_wallet_drain_v2",
                || platform_wallet_manager_shielded_fund_from_wallet_drain_v2(NO_MANAGER, bytes, bytes, 0, bytes, 0, 0, resolver, drain_out),
                |out| platform_wallet_manager_shielded_fund_from_wallet_drain_v2_with_wait_result(NO_MANAGER, bytes, bytes, 0, bytes, 0, 0, resolver, drain_out, out),
            ),
        ]
    };
    unsafe { rs_sdk_ffi::dash_sdk_signer_destroy(signer) };

    assert_eq!(refused.len(), 36);
}
