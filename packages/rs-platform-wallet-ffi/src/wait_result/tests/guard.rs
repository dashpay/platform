//! The panic guard both forms of a write share ([`guarded_write`]), and which exported pairs
//! go through it.

use super::*;
use crate::app_transition::SUBMIT_PANIC_GUIDANCE;
use crate::error::{platform_wallet_ffi_result_free, PlatformWalletFFIPaymentDelivery};
use crate::identity_registration_with_signer::REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE;
use crate::pending_operations::PENDING_OPERATION_PANIC_GUIDANCE;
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

/// The body of every exported function of the crate, by its name.
fn every_exported_body() -> BTreeMap<String, String> {
    let mut sources = Vec::new();
    rust_sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut sources,
    );
    sources
        .iter()
        .flat_map(|path| {
            exported_bodies(&fs::read_to_string(path).expect("a source file is readable"))
        })
        .collect()
}

/// A family that has more to tell a host than [`WRITE_PANIC_GUIDANCE`] reports a panic with
/// its own text: both forms of each of `exports` name `constant` as their report, and that
/// report, given to the guard with an inner function that panics after keeping its evidence,
/// comes back from both forms as a write that may have been sent, with `guidance` after the
/// panic and no evidence handed out.
pub(super) fn assert_family_report(constant: &str, guidance: &'static str, exports: &[&str]) {
    assert!(!guidance.contains("  "), "{guidance:?}");
    assert_ne!(guidance, WRITE_PANIC_GUIDANCE);

    let bodies = every_exported_body();
    let report = format!("WritePanic::maybe_sent({constant}),");
    for plain in exports {
        for form in [plain.to_string(), format!("{plain}{WITH_WAIT_RESULT}")] {
            let body = bodies
                .get(&form)
                .unwrap_or_else(|| panic!("{form} is not exported"));
            assert!(body.contains(&report), "{form} does not report {constant}");
        }
    }

    let plain = unsafe {
        guarded_write(
            exports[0],
            WritePanic::maybe_sent(guidance),
            ptr::null_mut(),
            panics_after_keeping,
        )
    };
    let mut out = stale();
    let with_evidence = unsafe {
        guarded_write(
            exports[0],
            WritePanic::maybe_sent(guidance),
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
            format!(
                "{} panicked: the bookkeeping failed. {guidance}",
                exports[0]
            )
        );
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }
}

/// A credit transfer to an identity and a credit withdrawal are pending operations: after a
/// panic the host is told that the wallet may hold a record of the write and goes on looking,
/// and where to read it.
#[test]
fn should_point_a_panicked_pending_operation_at_the_wallets_record_of_it() {
    assert_family_report(
        "PENDING_OPERATION_PANIC_GUIDANCE",
        PENDING_OPERATION_PANIC_GUIDANCE,
        &[
            "platform_wallet_transfer_credits_with_signer",
            "platform_wallet_withdraw_credits_with_signer",
        ],
    );
    assert!(PENDING_OPERATION_PANIC_GUIDANCE.contains("pending operations"));
    assert!(PENDING_OPERATION_PANIC_GUIDANCE.contains("do NOT send it again"));
}

/// A registration paid from Platform addresses says the same after a panic whichever export
/// started it: the identity's and the addresses' state decide, not a second registration.
#[test]
fn should_tell_a_panicked_registration_from_addresses_to_read_the_identity_and_the_addresses() {
    assert_family_report(
        "REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE",
        REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE,
        &[
            "platform_wallet_register_identity_with_signer",
            "platform_wallet_register_identity_with_signer_auto",
            "platform_wallet_register_identity_with_signer_typed",
            "platform_wallet_register_identity_from_account_addresses_with_mnemonic_resolver",
        ],
    );
    assert!(REGISTRATION_FROM_ADDRESSES_PANIC_GUIDANCE.contains("do NOT submit it again"));
}

/// An error from the app transition's submit otherwise means that nothing was sent. A panic
/// is the one that does not: it is classed as maybe sent and tells the app to treat it as
/// `PENDING`, which is to submit the same bytes again, never a new transition.
#[test]
fn should_tell_a_panicked_app_transition_submission_to_be_read_as_pending() {
    assert_family_report(
        "SUBMIT_PANIC_GUIDANCE",
        SUBMIT_PANIC_GUIDANCE,
        &["platform_wallet_submit_app_transition"],
    );
    assert!(SUBMIT_PANIC_GUIDANCE.contains("not NOT_SENT"));
    assert!(SUBMIT_PANIC_GUIDANCE.contains("Treat it as PENDING"));
    assert!(SUBMIT_PANIC_GUIDANCE.contains("same signed bytes"));
}

/// Pairs that keep a panic guard of their own, from before [`guarded_write`]: the guard is
/// around both forms, in a function this check does not read. They are the writes paid by an
/// asset lock. Their guard reports a panic under the name of the operation, not of the
/// export, with the guidance that names the lock's resume, and the top-up of another
/// identity writes the outpoint of the lock it built after the guard has returned. None is
/// added: a new pair goes through the helper from the start.
const WITH_A_GUARD_OF_THEIR_OWN: &[&str] = &[
    "platform_wallet_register_identity_with_funding_signer",
    "platform_wallet_resume_identity_top_up_to_recorded_recipient_signer",
    "platform_wallet_resume_identity_with_existing_asset_lock_signer",
    "platform_wallet_top_up_external_identity_with_funding_signer",
    "platform_wallet_top_up_identity_with_funding_signer",
    "platform_wallet_topup_identity_with_existing_asset_lock_signer",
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

/// The C interface names no reason a step has no wait: it writes the name and the tag the
/// reason gives itself (`AbsentWait::name` and `tag`), so it can neither pick one nor claim
/// the strong one. Outside its tests, no source of this crate writes either of the two reasons
/// of a step the call sent, or the wallet's function that builds the strong one.
///
/// The names are matched bare, as whole words, on every line that is not a comment, so an
/// import, an alias or a call split over lines is seen. Only a macro that puts a name together
/// from pieces would write it nowhere.
#[test]
fn should_name_no_reason_of_a_sent_step_in_the_c_interface() {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut sources = Vec::new();
    rust_sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut sources,
    );
    let mut read = 0;
    for path in sources {
        let is_test = path.components().any(|part| part.as_os_str() == "tests")
            || path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == "tests.rs" || name.ends_with("_tests.rs"));
        if is_test {
            continue;
        }
        read += 1;
        let source = fs::read_to_string(&path).expect("a source file is readable");
        for name in [
            "ProvedByLaterRead",
            "EffectProvedByLaterRead",
            "of_sent_and_landed",
        ] {
            for line in source
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
            {
                let written = line.match_indices(name).any(|(at, _)| {
                    let before = line[..at].chars().next_back();
                    let after = line[at + name.len()..].chars().next();
                    !before.is_some_and(is_word) && !after.is_some_and(is_word)
                });
                assert!(!written, "{} writes {name}: {line}", path.display());
            }
        }
    }
    assert!(read > 50, "the crate's sources were read");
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

/// `body` with nothing between its tokens, so that two bodies laid out differently compare as
/// the same code.
fn without_whitespace(body: &str) -> String {
    body.split_whitespace().collect()
}

/// Whether the two forms of a pair on the helper are one call but for the evidence pointer:
/// the plain form's body, with its null pointer replaced by `wait_result_json_out`, is the
/// other form's body. So they name the same operation and report of a panic, call the same
/// inner function and hand it the same arguments in the same order.
fn differ_in_the_evidence_pointer_alone(plain_body: &str, with_evidence_body: &str) -> bool {
    without_whitespace(plain_body).replacen("ptr::null_mut(),", "wait_result_json_out,", 1)
        == without_whitespace(with_evidence_body)
}

/// The body of one form of a pair on the helper, as an export writes it.
fn a_form(guidance: &str, out: &str, inner: &str, arguments: &str) -> String {
    format!(
        "
    guarded_write(
        \"platform_wallet_x\",
        WritePanic::maybe_sent({guidance}),
        {out},
        |evidence| unsafe {{ {inner}({arguments}, evidence) }},
    )"
    )
}

/// A `_with_wait_result` form that is not its plain form with the evidence pointer is told
/// apart, although each of the two runs through the guard under the right name: one that hands
/// its inner function two arguments the other way round, one that calls another inner function,
/// and one that reports a panic with another text. A form that is only laid out differently is
/// the same.
#[test]
fn should_tell_a_pair_whose_forms_differ_in_more_than_the_evidence_pointer() {
    let plain = a_form("WRITE_PANIC_GUIDANCE", "ptr::null_mut()", "x", "from, to");
    let twin =
        |guidance, inner, arguments| a_form(guidance, "wait_result_json_out", inner, arguments);

    assert!(differ_in_the_evidence_pointer_alone(
        &plain,
        &twin("WRITE_PANIC_GUIDANCE", "x", "from, to")
    ));
    assert!(differ_in_the_evidence_pointer_alone(
        &plain,
        &twin("WRITE_PANIC_GUIDANCE", "x", "from,\n                to")
    ));

    for (case, with_evidence) in [
        (
            "two arguments swapped",
            twin("WRITE_PANIC_GUIDANCE", "x", "to, from"),
        ),
        (
            "another inner function",
            twin("WRITE_PANIC_GUIDANCE", "y", "from, to"),
        ),
        (
            "another report of a panic",
            twin("PENDING_OPERATION_PANIC_GUIDANCE", "x", "from, to"),
        ),
        (
            "no evidence pointer",
            a_form("WRITE_PANIC_GUIDANCE", "ptr::null_mut()", "x", "from, to"),
        ),
    ] {
        // Each of them passes what is asked of one form by itself.
        assert!(with_evidence
            .trim_start()
            .starts_with("guarded_write(\n        \"platform_wallet_x\","));
        assert_eq!(with_evidence.matches("evidence").count(), 2, "{case}");
        assert!(
            !differ_in_the_evidence_pointer_alone(&plain, &with_evidence),
            "{case}: taken for the plain form with the evidence pointer"
        );
    }
}

/// What `body`, the body of an exported function, names its operation to [`guarded_write`]:
/// the first argument, a name in quotes or the constant that holds one, as it is written.
/// `None` when the body is not one call of it.
fn guarded_operation(body: &str) -> Option<&str> {
    let operation = body.trim_start().strip_prefix("guarded_write(")?;
    operation.trim_start().split(',').next()
}

/// What the write exported as `plain` gives the panic guard as its operation, as its source
/// writes it: the constant that holds the name, for an address write, a shielded one and a
/// DashPay one, and for any other its own name in quotes.
fn known_operation(plain: &str) -> String {
    if let Some(constant) = super::dashpay::named_operation(plain) {
        return constant.to_string();
    }
    if let Some(constant) = super::shielded_operations::named_operation(plain) {
        return constant.to_string();
    }
    super::platform_addresses::operation_of(plain)
}

/// Every exported write with a `_with_wait_result` form runs both its forms through
/// [`guarded_write`] under one name, and reaches its inner function nowhere else, and the two
/// forms are the same code but for the out-pointer ([`differ_in_the_evidence_pointer_alone`]).
/// The name is the plain form's, or the constant that holds the name a family reports its
/// panics under ([`known_operation`]). The pairs that keep a guard
/// of their own are named above; any other pair that is not on the helper fails here.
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
            if WITH_A_GUARD_OF_THEIR_OWN.contains(&plain) {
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
                    known_operation(plain),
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
            assert!(
                differ_in_the_evidence_pointer_alone(plain_body, body),
                "{plain} and {with_evidence} differ in more than the evidence pointer"
            );
            through_the_helper.push(plain.to_string());
        }
    }

    listed.sort();
    let mut expected: Vec<String> = WITH_A_GUARD_OF_THEIR_OWN
        .iter()
        .map(|name| name.to_string())
        .collect();
    expected.sort();
    assert_eq!(
        listed, expected,
        "a pair on the list is exported no more, or is listed twice"
    );
    assert_eq!(
        through_the_helper.len(),
        136,
        "the pairs on the helper: {through_the_helper:?}"
    );
}
