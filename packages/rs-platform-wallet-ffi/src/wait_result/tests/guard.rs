//! The panic guard both forms of a write share ([`guarded_write`]), and which exported pairs
//! go through it.

use super::*;
use crate::error::{platform_wallet_ffi_result_free, PlatformWalletFFIPaymentDelivery};
use platform_wallet::PaymentDelivery;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// A pointer that is neither null nor a string: what an out-pointer holds when the host did
/// not clear it.
fn stale() -> *mut c_char {
    ptr::NonNull::<c_char>::dangling().as_ptr()
}

/// A write that keeps its evidence and then panics, as one whose bookkeeping fails after the
/// broadcast and the wait.
fn panics_after_keeping(evidence: &mut WaitEvidence) -> PlatformWalletFFIResult {
    keep(evidence, topped_up());
    panic!("the bookkeeping failed");
}

/// A panic in a write reaches the host as a result, in both forms: the code and the class of
/// a write that may have been sent, with the operation, the panic and the guidance in the
/// message. The form that hands out evidence leaves its pointer null, also when the write had
/// kept its evidence before it panicked.
#[test]
fn should_report_a_panicked_write_as_maybe_sent_in_both_forms() {
    let plain = unsafe {
        guarded_write(
            "the write",
            WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
            ptr::null_mut(),
            panics_after_keeping,
        )
    };
    let mut out = stale();
    let with_evidence = unsafe {
        guarded_write(
            "the write",
            WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
            &mut out,
            panics_after_keeping,
        )
    };

    assert!(out.is_null(), "a panicked write hands out no evidence");
    for mut result in [plain, with_evidence] {
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
        );
        assert_eq!(
            result.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(!result.retryable);
        assert_eq!(
            message(&result),
            format!("the write panicked: the bookkeeping failed. {WRITE_PANIC_GUIDANCE}")
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }
}

/// A family whose panic needs another report gives it: the code, the class and the guidance
/// are the caller's, here those of a write that holds an asset lock.
#[test]
fn should_report_a_panicked_write_with_the_code_and_class_its_family_gives() {
    let held = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([9; 32]), 2);
    let mut out = stale();

    let mut result = unsafe {
        guarded_write(
            "the funding",
            WritePanic {
                code: PlatformWalletFFIResultCode::ErrorWalletOperation,
                payment: (PaymentDelivery::LockHeld(held), false),
                guidance: "Resume the lock.",
            },
            &mut out,
            panics_after_keeping,
        )
    };

    assert!(out.is_null());
    assert_eq!(
        result.code,
        PlatformWalletFFIResultCode::ErrorWalletOperation
    );
    assert_eq!(
        result.payment_delivery,
        PlatformWalletFFIPaymentDelivery::LockHeld
    );
    assert_eq!(result.held_asset_lock.vout, 2);
    assert_eq!(
        message(&result),
        "the funding panicked: the bookkeeping failed. Resume the lock."
    );
    unsafe { platform_wallet_ffi_result_free(&mut result) };
}

/// A write that does not panic is what it was without the guard: a success hands out its
/// evidence where it is wanted, and a refusal leaves the pointer null.
#[test]
fn should_leave_a_write_that_does_not_panic_as_it_is() {
    let written = |evidence: &mut WaitEvidence| {
        keep(evidence, topped_up());
        PlatformWalletFFIResult::ok()
    };
    let refused = |_: &mut WaitEvidence| {
        PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::NotFound, "no such wallet")
    };
    let panic = || WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE);

    let plain = unsafe { guarded_write("the write", panic(), ptr::null_mut(), written) };
    assert_eq!(plain.code, PlatformWalletFFIResultCode::Success);

    let mut out = stale();
    let with_evidence = unsafe { guarded_write("the write", panic(), &mut out, written) };
    assert_eq!(with_evidence.code, PlatformWalletFFIResultCode::Success);
    assert_eq!(
        unsafe { take_string(out) },
        Some(write_evidence_to_json(&topped_up().evidence))
    );

    let mut out = stale();
    let mut result = unsafe { guarded_write("the write", panic(), &mut out, refused) };
    assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
    assert!(out.is_null());
    unsafe { platform_wallet_ffi_result_free(&mut result) };
}

/// Pairs that have a panic guard of their own, from before [`guarded_write`]: the guard is
/// around both forms, in a function this check does not read.
const GUARDED_BEFORE_THE_HELPER: &[&str] = &[
    "platform_wallet_contract_fee_claim",
    "platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver",
    "platform_wallet_register_identity_with_funding_signer",
    "platform_wallet_resume_identity_top_up_to_recorded_recipient_signer",
    "platform_wallet_resume_identity_with_existing_asset_lock_signer",
    "platform_wallet_top_up_external_identity_from_addresses_with_signer",
    "platform_wallet_top_up_external_identity_with_funding_signer",
    "platform_wallet_top_up_from_addresses_with_signer",
    "platform_wallet_top_up_identity_from_account_addresses_with_mnemonic_resolver",
    "platform_wallet_top_up_identity_from_addresses_with_signer",
    "platform_wallet_top_up_identity_with_funding_signer",
    "platform_wallet_topup_identity_with_existing_asset_lock_signer",
];

/// Pairs exported before [`guarded_write`] whose forms have no panic guard yet. A name is
/// taken off this list when its pair moves to the helper, and none is added: a new pair goes
/// through the helper from the start.
const NOT_GUARDED_YET: &[&str] = &[
    "platform_wallet_create_data_contract_with_signer",
    "platform_wallet_create_document_with_signer",
    "platform_wallet_document_delete",
    "platform_wallet_document_delete_by_values",
    "platform_wallet_document_erase_and_observe",
    "platform_wallet_document_purchase",
    "platform_wallet_document_replace",
    "platform_wallet_document_set_price",
    "platform_wallet_document_transfer",
    "platform_wallet_register_identity_with_signer",
    "platform_wallet_register_identity_with_signer_auto",
    "platform_wallet_register_identity_with_signer_typed",
    "platform_wallet_submit_app_transition",
    "platform_wallet_token_burn",
    "platform_wallet_token_claim",
    "platform_wallet_token_destroy_frozen_funds",
    "platform_wallet_token_freeze",
    "platform_wallet_token_mint",
    "platform_wallet_token_pause",
    "platform_wallet_token_purchase",
    "platform_wallet_token_resume",
    "platform_wallet_token_set_price",
    "platform_wallet_token_set_price_tiers",
    "platform_wallet_token_transfer",
    "platform_wallet_token_unfreeze",
    "platform_wallet_token_update_config_and_refresh",
    "platform_wallet_transfer_credits_to_addresses_with_signer",
    "platform_wallet_transfer_credits_to_addresses_with_signer_typed",
    "platform_wallet_transfer_credits_with_signer",
    "platform_wallet_update_data_contract_with_signer",
    "platform_wallet_withdraw_credits_with_signer",
];

const WITH_WAIT_RESULT: &str = "_with_wait_result";

/// Every `.rs` file under `directory`.
fn rust_sources(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("the crate's sources are readable") {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            rust_sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// The body of every exported function of `source`, by its name: from the end of its
/// signature to the brace that closes it. The lines of `source` end as its checkout wrote
/// them, with a line feed or with a carriage return before it, and a body is the same either
/// way: it is returned with line feeds.
fn exported_bodies(source: &str) -> BTreeMap<String, String> {
    const EXPORT: &str = "pub unsafe extern \"C\" fn ";
    const BODY: &str = ") -> PlatformWalletFFIResult {";
    let source = source.replace("\r\n", "\n");
    let mut bodies = BTreeMap::new();
    let mut rest = source.as_str();
    while let Some(at) = rest.find(EXPORT) {
        rest = &rest[at + EXPORT.len()..];
        let name = rest.split('(').next().unwrap_or_default().to_string();
        let Some(body) = rest.find(BODY) else {
            continue;
        };
        let body = &rest[body + BODY.len()..];
        let end = body.find("\n}\n").unwrap_or(body.len());
        bodies.insert(name, body[..end].to_string());
    }
    bodies
}

/// Two exported functions as a checkout with line feeds holds them: a pair on the helper.
const A_PAIR: &str = "/// The plain form.
#[no_mangle]
pub unsafe extern \"C\" fn platform_wallet_x(
    handle: Handle,
) -> PlatformWalletFFIResult {
    guarded_write(
        \"platform_wallet_x\",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe { x(handle, evidence) },
    )
}

#[no_mangle]
pub unsafe extern \"C\" fn platform_wallet_x_with_wait_result(
    handle: Handle,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        \"platform_wallet_x\",
        WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe { x(handle, evidence) },
    )
}
";

/// A checkout that ends its lines with a carriage return and a line feed is read as one that
/// ends them with a line feed: the same functions, with the same bodies.
#[test]
fn should_read_the_same_bodies_whatever_ends_the_lines_of_a_source() {
    let with_line_feeds = exported_bodies(A_PAIR);
    let with_carriage_returns = exported_bodies(&A_PAIR.replace('\n', "\r\n"));

    assert_eq!(with_carriage_returns, with_line_feeds);
    assert_eq!(
        with_line_feeds.keys().collect::<Vec<_>>(),
        ["platform_wallet_x", "platform_wallet_x_with_wait_result"]
    );
    for body in with_line_feeds.values() {
        assert!(body
            .trim_start()
            .starts_with("guarded_write(\n        \"platform_wallet_x\","));
        assert!(body.trim_end().ends_with(')'), "the body is whole: {body}");
    }
}

/// What `body`, the body of an exported function, names its operation to [`guarded_write`]:
/// the first argument, a name in quotes or the constant that holds one, as it is written.
/// `None` when the body is not one call of it.
fn guarded_operation(body: &str) -> Option<&str> {
    let operation = body.trim_start().strip_prefix("guarded_write(")?;
    operation.trim_start().split(',').next()
}

/// Every exported write with a `_with_wait_result` form runs both its forms through
/// [`guarded_write`] under one name, and reaches its inner function nowhere else, so the two
/// forms differ in the out-pointer alone. The name is the plain form's, or the constant with
/// the name a family reported its panics under before the helper
/// (`platform_addresses::operation_of`). The pairs exported before the
/// helper are named above; a pair that is in neither list and not on the helper fails here.
#[test]
fn should_run_both_forms_of_every_write_through_the_panic_guard() {
    let mut sources = Vec::new();
    rust_sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut sources,
    );
    let mut through_the_helper = Vec::new();
    let mut listed = Vec::new();
    for path in sources {
        let source = fs::read_to_string(&path).expect("a source file is readable");
        let bodies = exported_bodies(&source);
        for (with_evidence, body) in &bodies {
            let Some(plain) = with_evidence.strip_suffix(WITH_WAIT_RESULT) else {
                continue;
            };
            let plain_body = bodies
                .get(plain)
                .unwrap_or_else(|| panic!("{with_evidence} has no plain form beside it"));
            if GUARDED_BEFORE_THE_HELPER.contains(&plain) || NOT_GUARDED_YET.contains(&plain) {
                listed.push(plain.to_string());
                continue;
            }
            let operation = guarded_operation(plain_body)
                .unwrap_or_else(|| panic!("{plain} does not run through guarded_write"));
            for (form, body, out) in [
                (plain, plain_body, "ptr::null_mut(),"),
                (with_evidence.as_str(), body, "wait_result_json_out,"),
            ] {
                assert_eq!(
                    guarded_operation(body),
                    Some(operation),
                    "{form} does not run through guarded_write under the name of {plain}"
                );
                assert_eq!(
                    operation,
                    super::platform_addresses::operation_of(plain),
                    "{form} reports a panic under another name than it is known by"
                );
                assert!(
                    body.contains(out),
                    "{form} does not give guarded_write {out}"
                );
                assert_eq!(
                    body.matches("evidence").count(),
                    2,
                    "{form} reaches its inner function outside the guard's closure"
                );
                assert!(
                    !body.contains("WaitEvidence::discard") && !body.contains("with_wait_result("),
                    "{form} makes its own evidence"
                );
            }
            through_the_helper.push(plain.to_string());
        }
    }

    listed.sort();
    let mut expected: Vec<String> = GUARDED_BEFORE_THE_HELPER
        .iter()
        .chain(NOT_GUARDED_YET)
        .map(|name| name.to_string())
        .collect();
    expected.sort();
    assert_eq!(
        listed, expected,
        "a pair on a list is exported no more, or is listed twice"
    );
    assert_eq!(
        through_the_helper.len(),
        48,
        "the pairs on the helper: {through_the_helper:?}"
    );
}
