//! The `_with_wait_result` forms of the DashPay writes that publish a document or claim an
//! invitation: the public contact requests and their accept, the contact info, the profile and
//! the claim of an invitation.

use super::guard::assert_family_report;
use super::keys_names_teams::refused_alike;
use super::*;
use crate::contact_info::*;
use crate::contact_request::contact_request_destroy;
use crate::dashpay::*;
use crate::dashpay_profile::*;
use crate::error::{
    catch_panic_to_code, platform_wallet_ffi_result_free, PlatformWalletFFIPaymentDelivery,
};
use crate::identity_registration_with_signer::IdentityPubkeyFFI;
use crate::invitation::*;
use platform_wallet::{
    panicked_payment_class, ContactRequest, ContactRequestOutcome, PlatformWalletError,
};
use rs_sdk_ffi::{dash_sdk_signer_destroy, MnemonicResolverHandle};

/// One DashPay export with the name it reports a panic under: the constant its source gives
/// the panic guard, as written and as valued, and the name a host reads in the message.
struct DashPayOperation {
    export: &'static str,
    constant: &'static str,
    value: &'static str,
    read_by_hosts: &'static str,
}

macro_rules! operation {
    ($export:literal, $constant:ident, $read_by_hosts:literal) => {
        DashPayOperation {
            export: $export,
            constant: stringify!($constant),
            value: $constant,
            read_by_hosts: $read_by_hosts,
        }
    };
}

/// A contact request, a contact info save and a claim had no panic guard before the helper,
/// and report a panic under their own name, as every other write that is new to the helper
/// does. The profile write had one, and both its exports keep the name it gave.
const DASHPAY_OPERATIONS: &[DashPayOperation] = &[
    operation!(
        "platform_wallet_send_contact_request_with_signer",
        SEND_CONTACT_REQUEST_OPERATION,
        "platform_wallet_send_contact_request_with_signer"
    ),
    operation!(
        "platform_wallet_send_contact_request_from_qr",
        SEND_CONTACT_REQUEST_FROM_CODE_OPERATION,
        "platform_wallet_send_contact_request_from_qr"
    ),
    operation!(
        "platform_wallet_accept_contact_request_with_signer",
        ACCEPT_CONTACT_REQUEST_OPERATION,
        "platform_wallet_accept_contact_request_with_signer"
    ),
    operation!(
        "platform_wallet_set_dashpay_contact_info_with_signer",
        SET_CONTACT_INFO_OPERATION,
        "platform_wallet_set_dashpay_contact_info_with_signer"
    ),
    operation!(
        "platform_wallet_create_or_update_dashpay_profile_with_signer",
        PROFILE_WRITE_OPERATION,
        "profile write"
    ),
    operation!(
        "platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer",
        PROFILE_WRITE_OPERATION,
        "profile write"
    ),
    operation!(
        "platform_wallet_claim_invitation",
        CLAIM_INVITATION_OPERATION,
        "platform_wallet_claim_invitation"
    ),
];

/// The DashPay exports that are paid from the shielded pool, with the constant each gives the
/// panic guard, as written, and the name a host has seen in a refusal of its spend and in a
/// panic's message: the one its own guard gave before the helper.
///
/// The source check in `guard` reads every source file as text, whatever features the crate is
/// built with, so this table is text too, and is compiled without the `shielded` feature. The
/// constants of all but the accept in kind exist only with the feature;
/// [`should_report_each_shielded_paid_write_under_the_name_hosts_have_seen`] holds each to the
/// name here.
const SHIELDED_PAID_OPERATIONS: &[(&str, &str, &str)] = &[
    (
        "platform_wallet_manager_send_private_contact_request",
        "SEND_PRIVATE_CONTACT_REQUEST_OPERATION",
        "private contact request",
    ),
    (
        "platform_wallet_manager_accept_private_contact_request",
        "ACCEPT_PRIVATE_CONTACT_REQUEST_OPERATION",
        "private contact request accept",
    ),
    (
        "platform_wallet_manager_accept_contact_request_replying_in_kind",
        "ACCEPT_IN_KIND_OPERATION",
        "contact request accept",
    ),
    (
        "platform_wallet_manager_send_private_contact_request_v2",
        "SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION",
        "contact request",
    ),
    (
        "platform_wallet_manager_send_private_contact_request_v2_from_code",
        "SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION",
        "contact request",
    ),
    (
        "platform_wallet_manager_accept_contact_request_v2",
        "ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION",
        "contact request accept",
    ),
    (
        "platform_wallet_manager_send_key_exchange",
        "KEY_EXCHANGE_OPERATION",
        "key exchange",
    ),
    (
        "platform_wallet_manager_create_private_document_entry",
        "CREATE_OPERATION",
        "private document create",
    ),
];

/// The constant a DashPay export gives the panic guard as its operation, as its source writes
/// it. `None` for an export that is not one of these.
pub(super) fn named_operation(plain: &str) -> Option<&'static str> {
    DASHPAY_OPERATIONS
        .iter()
        .map(|operation| (operation.export, operation.constant))
        .chain(
            SHIELDED_PAID_OPERATIONS
                .iter()
                .map(|(export, constant, _)| (*export, *constant)),
        )
        .find(|(export, _)| *export == plain)
        .map(|(_, constant)| constant)
}

/// The name in a refusal and in a panic's message is read by hosts and by people: each
/// shielded-paid DashPay export keeps the one it had. The source check holds an export to its
/// constant, and this holds the constant to the name.
#[cfg(feature = "shielded")]
#[test]
fn should_report_each_shielded_paid_write_under_the_name_hosts_have_seen() {
    use crate::key_exchange_contact_requests::{
        ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION, SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
    };
    use crate::key_exchanges::KEY_EXCHANGE_OPERATION;
    use crate::private_contact_request::{
        ACCEPT_IN_KIND_OPERATION, ACCEPT_PRIVATE_CONTACT_REQUEST_OPERATION,
        SEND_PRIVATE_CONTACT_REQUEST_OPERATION,
    };
    use crate::private_document_create::CREATE_OPERATION;

    let values = [
        (
            stringify!(SEND_PRIVATE_CONTACT_REQUEST_OPERATION),
            SEND_PRIVATE_CONTACT_REQUEST_OPERATION,
        ),
        (
            stringify!(ACCEPT_PRIVATE_CONTACT_REQUEST_OPERATION),
            ACCEPT_PRIVATE_CONTACT_REQUEST_OPERATION,
        ),
        (
            stringify!(ACCEPT_IN_KIND_OPERATION),
            ACCEPT_IN_KIND_OPERATION,
        ),
        (
            stringify!(SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION),
            SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        ),
        (
            stringify!(ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION),
            ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
        ),
        (stringify!(KEY_EXCHANGE_OPERATION), KEY_EXCHANGE_OPERATION),
        (stringify!(CREATE_OPERATION), CREATE_OPERATION),
    ];
    assert_eq!(SHIELDED_PAID_OPERATIONS.len(), 8);
    for (export, constant, seen_by_hosts) in SHIELDED_PAID_OPERATIONS {
        let value = values
            .iter()
            .find(|(name, _)| name == constant)
            .map(|(_, value)| *value)
            .unwrap_or_else(|| panic!("{constant} is not one of these constants"));
        assert_eq!(value, *seen_by_hosts, "{export} reports as {constant}");
    }
}

/// The name in a panic's message is read by hosts and by people. The source check holds an
/// export to its constant, and this holds the constant to the name.
#[test]
fn should_report_a_panic_in_each_dashpay_write_under_the_name_hosts_read() {
    assert_eq!(DASHPAY_OPERATIONS.len(), 7);
    for operation in DASHPAY_OPERATIONS {
        assert_eq!(
            operation.value, operation.read_by_hosts,
            "{} reports a panic as {}",
            operation.export, operation.constant
        );
    }
}

/// A write of each of these families hands its host the evidence in the one shape, under its
/// own step.
#[test]
fn should_write_a_step_of_each_dashpay_write_under_its_own_name() {
    for (step, name) in [
        (WriteStep::DashPayContactRequest, "dashpay_contact_request"),
        (
            WriteStep::DashPayContactInfoCreate,
            "dashpay_contact_info_create",
        ),
        (
            WriteStep::DashPayContactInfoReplace,
            "dashpay_contact_info_replace",
        ),
        (WriteStep::DashPayProfileCreate, "dashpay_profile_create"),
        (WriteStep::DashPayProfileReplace, "dashpay_profile_replace"),
        (
            WriteStep::DashPayPrivateContactRequest,
            "dashpay_private_contact_request",
        ),
        (
            WriteStep::DashPayKeyExchangeContactRequest,
            "dashpay_key_exchange_contact_request",
        ),
        (WriteStep::KeyExchange, "key_exchange"),
        (WriteStep::PrivateDocumentCreate, "private_document_create"),
    ] {
        let written = Written {
            value: 7u64,
            evidence: WriteEvidence::waited(step, wait()),
        };
        let mut out: *mut c_char = ptr::null_mut();

        let result = unsafe {
            guarded_write(
                "the write",
                WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
                &mut out,
                |evidence| {
                    assert_eq!(keep(evidence, written), 7);
                    PlatformWalletFFIResult::ok()
                },
            )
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

/// A contact request this call found on Platform and took over names its step with the reason
/// it holds no wait, and one the wallet tracked as sent already has no step at all. Both are
/// a success, and both hand out evidence: empty steps are an answer, not a missing one.
#[test]
fn should_tell_an_adopted_contact_request_from_one_the_wallet_tracked() {
    let adopted = Written {
        value: (),
        evidence: WriteEvidence::absent(
            WriteStep::DashPayContactRequest,
            AbsentWait::EarlierResultAdopted,
        ),
    };
    let tracked = Written {
        value: (),
        evidence: WriteEvidence::none(),
    };

    for (written, steps) in [
        (
            adopted,
            json!([{
                "step": "dashpay_contact_request",
                "wait_result": null,
                "absent": {"type": "earlier_result_adopted", "tag": 0},
            }]),
        ),
        (tracked, json!([])),
    ] {
        let mut out: *mut c_char = ptr::null_mut();
        let result = unsafe {
            guarded_write(
                SEND_CONTACT_REQUEST_OPERATION,
                WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
                &mut out,
                |evidence| {
                    keep(evidence, written);
                    PlatformWalletFFIResult::ok()
                },
            )
        };

        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert_eq!(unsafe { take_string(out) }, Some(json!({ "steps": steps })));
    }
}

/// The wallet's answer to a public contact request that this call sent and waited for.
fn sent_contact_request() -> Result<Written<ContactRequestOutcome>, PlatformWalletError> {
    Ok(Written {
        value: ContactRequestOutcome::Sent {
            request: ContactRequest::new(
                Identifier::new([1; 32]),
                Identifier::new([2; 32]),
                0,
                1,
                7,
                vec![7; 96],
                100,
                1_800_000_000_000,
            ),
            missing_shielded_address: None,
        },
        evidence: WriteEvidence::waited(WriteStep::DashPayContactRequest, wait()),
    })
}

/// The tail both forms of a contact request send end in, run as the export runs it, with the
/// wallet's success scripted: the form with the evidence gets its ordinary output and a JSON it
/// can read, the plain form the same output and nothing else. A send that failed hands out
/// neither.
///
/// No fixture of this crate reaches that tail through an export: the mock node answers a
/// broadcast and a wait for the exact bytes it was told of, and a contact request document is
/// created with fresh entropy at every send.
#[test]
fn should_hand_out_the_request_and_the_evidence_of_a_send_that_succeeded() {
    let export = |out: *mut *mut c_char,
                  sent: Result<Written<ContactRequestOutcome>, PlatformWalletError>,
                  handle: *mut Handle,
                  outcome: *mut u8| unsafe {
        let mut missing = MissingShieldedAddressFFI::default();
        guarded_write(
            SEND_CONTACT_REQUEST_OPERATION,
            WritePanic::maybe_sent(WRITE_PANIC_GUIDANCE),
            out,
            |evidence| kept_contact_request(evidence, sent, handle, outcome, &mut missing),
        )
    };

    let mut out: *mut c_char = ptr::null_mut();
    let (mut handle, mut outcome) = (NULL_HANDLE, u8::MAX);
    let result = export(&mut out, sent_contact_request(), &mut handle, &mut outcome);
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert_ne!(handle, NULL_HANDLE);
    assert_eq!(outcome, CONTACT_REQUEST_OUTCOME_SENT);
    assert!(!out.is_null(), "a success hands out its evidence");
    assert_eq!(
        unsafe { take_string(out) },
        Some(json!({"steps": [{
            "step": "dashpay_contact_request",
            "wait_result": wait_result_to_json(&wait()),
            "absent": null,
        }]}))
    );
    contact_request_destroy(handle);

    let (mut handle, mut outcome) = (NULL_HANDLE, u8::MAX);
    let result = export(
        ptr::null_mut(),
        sent_contact_request(),
        &mut handle,
        &mut outcome,
    );
    assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
    assert_ne!(handle, NULL_HANDLE, "the plain form writes the same output");
    assert_eq!(outcome, CONTACT_REQUEST_OUTCOME_SENT);
    contact_request_destroy(handle);

    let mut out: *mut c_char = ptr::null_mut();
    let (mut handle, mut outcome) = (NULL_HANDLE, u8::MAX);
    let mut refused = export(
        &mut out,
        Err(PlatformWalletError::ContactRequestNotFound(
            Identifier::new([2; 32]),
        )),
        &mut handle,
        &mut outcome,
    );
    assert_ne!(refused.code, PlatformWalletFFIResultCode::Success);
    assert!(out.is_null(), "a failure hands out no evidence");
    assert_eq!(handle, NULL_HANDLE, "a failure hands out no request");
    assert_eq!(outcome, u8::MAX);
    unsafe { platform_wallet_ffi_result_free(&mut refused) };
}

/// A profile write that panics is reported as its own guard reported it before the helper:
/// the same code, message, class and retry answer, from both exports.
#[test]
fn should_report_a_panicked_profile_write_as_it_was_reported_before_the_helper() {
    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();

    let mut guarded = unsafe {
        guarded_write(
            PROFILE_WRITE_OPERATION,
            profile_write_panic(),
            &mut out,
            |_| panic!("the store was poisoned"),
        )
    };
    let mut before = catch_panic_to_code(
        "profile write",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        Some(panicked_payment_class()),
        "The profile may or may not have been written; sync profiles before retrying.",
        || panic!("the store was poisoned"),
    );

    assert!(out.is_null());
    assert_eq!(
        guarded.code,
        PlatformWalletFFIResultCode::ErrorWalletOperation
    );
    assert_eq!(
        guarded.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    assert!(!guarded.retryable);
    assert_eq!(message(&guarded), message(&before));
    assert_eq!(guarded.payment_delivery, before.payment_delivery);
    assert_eq!(guarded.retryable, before.retryable);
    unsafe {
        platform_wallet_ffi_result_free(&mut guarded);
        platform_wallet_ffi_result_free(&mut before);
    }
}

/// An accept that replies in kind can only reply publicly in a build without shielded support,
/// and a panic in it is then reported as the public accept's: the code of a write that may have
/// been broadcast, maybe sent, not retried, with the default guidance and no evidence.
#[cfg(not(feature = "shielded"))]
#[test]
fn should_report_a_panicked_accept_in_kind_as_the_public_accept_without_shielded_support() {
    use crate::private_contact_request::{in_kind_accept_panic, ACCEPT_IN_KIND_OPERATION};

    let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
    let mut guarded = unsafe {
        guarded_write(
            ACCEPT_IN_KIND_OPERATION,
            in_kind_accept_panic(),
            &mut out,
            |_| panic!("the store was poisoned"),
        )
    };

    assert!(out.is_null());
    assert_eq!(
        guarded.code,
        PlatformWalletFFIResultCode::ErrorTransactionBroadcastUnconfirmed
    );
    assert_eq!(
        guarded.payment_delivery,
        PlatformWalletFFIPaymentDelivery::MaybeSent
    );
    assert!(!guarded.retryable);
    assert_eq!(
        message(&guarded),
        format!(
            "{ACCEPT_IN_KIND_OPERATION} panicked: the store was poisoned. {WRITE_PANIC_GUIDANCE}"
        )
    );
    unsafe { platform_wallet_ffi_result_free(&mut guarded) };
}

/// A claim spends the voucher of the link, which is no lock of this wallet: after a panic the
/// host is told to read the invitation's claim status, not to resume a lock.
#[test]
fn should_point_a_panicked_claim_at_the_invitations_claim_status() {
    assert_family_report(
        "CLAIM_INVITATION_PANIC_GUIDANCE",
        CLAIM_INVITATION_PANIC_GUIDANCE,
        &["platform_wallet_claim_invitation"],
    );
    assert!(CLAIM_INVITATION_PANIC_GUIDANCE.contains("Do not claim again"));
    assert!(CLAIM_INVITATION_PANIC_GUIDANCE.contains("claim status"));
    assert!(!CLAIM_INVITATION_PANIC_GUIDANCE.contains("resume"));
}

/// Each of these writes shares its body with its `_with_wait_result` form: the same inputs are
/// refused with the same code and message, and a refused call hands out no evidence. A real
/// signer and an unknown wallet take the calls past their marshalling to the wallet lookup:
/// the mnemonic resolver is never read before that lookup, so one that points nowhere will do.
/// The accept is refused for a request handle that is none, and the claim for no key.
#[test]
fn should_refuse_the_same_inputs_in_both_forms_of_each_dashpay_write() {
    use PlatformWalletFFIResultCode::{ErrorInvalidParameter, NotFound};

    let id = [7u8; 32];
    let id = id.as_ptr();
    let signer = refusing_signer();
    let resolver = ptr::NonNull::<MnemonicResolverHandle>::dangling().as_ptr();
    let text = CString::new("dash:?du=alice").unwrap();
    let text = text.as_ptr();
    let no_text: *const c_char = ptr::null();
    let no_keys = ptr::NonNull::<IdentityPubkeyFFI>::dangling().as_ptr();
    let mut handle = NULL_HANDLE;
    let handle: *mut Handle = &mut handle;
    let mut outcome = 0u8;
    let outcome: *mut u8 = &mut outcome;
    let mut missing = MissingShieldedAddressFFI::default();
    let missing: *mut MissingShieldedAddressFFI = &mut missing;
    let mut profile = DashPayProfileFFI::empty();
    let profile: *mut DashPayProfileFFI = &mut profile;
    let mut identity_id = [0u8; 32];
    let identity_id: *mut [u8; 32] = &mut identity_id;
    let first = CONTACT_REQUEST_INTENT_FIRST;

    let refused = unsafe {
        vec![
            refused_alike(
                "send contact request",
                || {
                    platform_wallet_send_contact_request_with_signer(
                        NO_WALLET,
                        id,
                        id,
                        first,
                        false,
                        no_text,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        handle,
                        outcome,
                        missing,
                    )
                },
                |out| {
                    platform_wallet_send_contact_request_with_signer_with_wait_result(
                        NO_WALLET,
                        id,
                        id,
                        first,
                        false,
                        no_text,
                        ptr::null(),
                        0,
                        signer,
                        resolver,
                        handle,
                        outcome,
                        missing,
                        out,
                    )
                },
            ),
            refused_alike(
                "send contact request from a code",
                || {
                    platform_wallet_send_contact_request_from_qr(
                        NO_WALLET, id, text, first, false, signer, resolver, handle, outcome,
                        missing,
                    )
                },
                |out| {
                    platform_wallet_send_contact_request_from_qr_with_wait_result(
                        NO_WALLET, id, text, first, false, signer, resolver, handle, outcome,
                        missing, out,
                    )
                },
            ),
            refused_alike(
                "accept contact request",
                || {
                    platform_wallet_accept_contact_request_with_signer(
                        NO_WALLET, NO_WALLET, false, signer, resolver, handle, missing,
                    )
                },
                |out| {
                    platform_wallet_accept_contact_request_with_signer_with_wait_result(
                        NO_WALLET, NO_WALLET, false, signer, resolver, handle, missing, out,
                    )
                },
            ),
            refused_alike(
                "set contact info",
                || {
                    platform_wallet_set_dashpay_contact_info_with_signer(
                        NO_WALLET, id, id, no_text, no_text, false, signer, resolver, outcome,
                    )
                },
                |out| {
                    platform_wallet_set_dashpay_contact_info_with_signer_with_wait_result(
                        NO_WALLET, id, id, no_text, no_text, false, signer, resolver, outcome, out,
                    )
                },
            ),
            refused_alike(
                "write profile",
                || {
                    platform_wallet_create_or_update_dashpay_profile_with_signer(
                        NO_WALLET,
                        id,
                        no_text,
                        no_text,
                        no_text,
                        ptr::null(),
                        0,
                        true,
                        signer,
                        profile,
                    )
                },
                |out| {
                    platform_wallet_create_or_update_dashpay_profile_with_signer_with_wait_result(
                        NO_WALLET,
                        id,
                        no_text,
                        no_text,
                        no_text,
                        ptr::null(),
                        0,
                        true,
                        signer,
                        profile,
                        out,
                    )
                },
            ),
            refused_alike(
                "write profile with addresses",
                || {
                    platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer(
                        NO_WALLET,
                        id,
                        no_text,
                        no_text,
                        no_text,
                        ptr::null(),
                        0,
                        ptr::null(),
                        ptr::null(),
                        ptr::null(),
                        true,
                        signer,
                        profile,
                    )
                },
                |out| {
                    platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result(
                        NO_WALLET,
                        id,
                        no_text,
                        no_text,
                        no_text,
                        ptr::null(),
                        0,
                        ptr::null(),
                        ptr::null(),
                        ptr::null(),
                        true,
                        signer,
                        profile,
                        out,
                    )
                },
            ),
            refused_alike(
                "claim invitation",
                || {
                    platform_wallet_claim_invitation(
                        NO_WALLET,
                        text,
                        0,
                        no_keys,
                        0,
                        signer,
                        0,
                        identity_id,
                        handle,
                    )
                },
                |out| {
                    platform_wallet_claim_invitation_with_wait_result(
                        NO_WALLET,
                        text,
                        0,
                        no_keys,
                        0,
                        signer,
                        0,
                        identity_id,
                        handle,
                        out,
                    )
                },
            ),
        ]
    };
    unsafe { dash_sdk_signer_destroy(signer) };

    assert_eq!(
        refused,
        vec![
            ("send contact request", NotFound),
            ("send contact request from a code", NotFound),
            ("accept contact request", NotFound),
            ("set contact info", NotFound),
            ("write profile", NotFound),
            ("write profile with addresses", NotFound),
            ("claim invitation", ErrorInvalidParameter),
        ]
    );
}
