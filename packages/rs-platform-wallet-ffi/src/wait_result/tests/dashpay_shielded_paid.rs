//! The `_with_wait_result` forms of the DashPay writes paid from the shielded pool: the private
//! contact request and its accepts, the contact request through a key exchange and its accept,
//! the key exchange and the private document entry.

use super::keys_names_teams::refused_alike;
use super::*;
use crate::contact_request::contact_request_destroy;
use crate::dashpay::{
    kept_accepted_contact, kept_contact_request, MissingShieldedAddressFFI,
    CONTACT_REQUEST_OUTCOME_ALREADY_SENT, CONTACT_REQUEST_OUTCOME_SENT,
};
use crate::error::{platform_wallet_ffi_result_free, PlatformWalletFFIPaymentDelivery};
use crate::established_contact::established_contact_destroy;
use crate::key_exchange_contact_requests::*;
use crate::key_exchange_contact_requests::{
    kept_key_exchange_contact, kept_key_exchange_request,
    ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION, KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT,
    KEY_EXCHANGE_REQUEST_OUTCOME_SENT, SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION,
};
use crate::key_exchange_secret_store::KeyExchangeSecretStoreHandle;
use crate::key_exchanges::*;
use crate::key_exchanges::{kept_key_exchange, KeyExchangeSentFFI, KEY_EXCHANGE_OPERATION};
use crate::private_contact_request::*;
use crate::private_contact_request::{
    ACCEPT_PRIVATE_CONTACT_REQUEST_OPERATION, SEND_PRIVATE_CONTACT_REQUEST_OPERATION,
};
use crate::private_document_create::*;
use crate::private_document_create::{
    kept_private_document_entry, PrivateDocumentEntryCreatedFFI, CREATE_OPERATION,
};
use crate::shielded_send::{catch_spend_panic, spend_panic};
use platform_wallet::{
    AcceptedContactRequest, ContactRequest, ContactRequestOutcome, EstablishedContact,
    KeyExchangeRequestOutcome, KeyExchangeSendOutcome, KeyExchangeSent,
    PrivateDocumentEntryCreated,
};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};
use std::path::Path;

/// A request from identity `from` to identity `to`.
fn request(from: u8, to: u8) -> ContactRequest {
    ContactRequest::new(
        Identifier::new([from; 32]),
        Identifier::new([to; 32]),
        0,
        1,
        7,
        vec![7; 96],
        100,
        1_800_000_000_000,
    )
}

/// The evidence of a write whose one payment was waited for, under `step`.
fn paid(step: WriteStep) -> WriteEvidence {
    WriteEvidence::waited(step, wait())
}

/// The JSON a host reads for [`paid`].
fn paid_json(step: &str) -> Value {
    json!({"steps": [{
        "step": step,
        "wait_result": wait_result_to_json(&wait()),
        "absent": null,
    }]})
}

/// Runs `tail`, the success exit of an export, as both of its forms run it: under the guard,
/// once with a pointer for the evidence and once without. Returns the evidence the first form
/// wrote. Both must succeed.
fn run_both_forms(
    operation: &str,
    mut tail: impl FnMut(&mut WaitEvidence) -> PlatformWalletFFIResult,
) -> Option<Value> {
    let mut out: *mut c_char = ptr::null_mut();
    let with_evidence = unsafe { guarded_write(operation, spend_panic(), &mut out, &mut tail) };
    assert_eq!(with_evidence.code, PlatformWalletFFIResultCode::Success);
    assert!(
        !out.is_null(),
        "{operation}: a success hands out its evidence"
    );
    let evidence = unsafe { take_string(out) };

    let plain = unsafe { guarded_write(operation, spend_panic(), ptr::null_mut(), &mut tail) };
    assert_eq!(plain.code, PlatformWalletFFIResultCode::Success);
    evidence
}

/// A private contact request that was paid for hands out its request, its outcome and the
/// evidence of the payment's wait; one the wallet tracked as sent hands out the same outputs
/// with evidence that has no step. The plain form writes the outputs and nothing else.
///
/// No fixture of this crate reaches these exits through an export: the payment is an Orchard
/// bundle, random at every build, and the mock node answers a wait only for bytes it was told
/// of. The wallet crate's tests run the sends with a scripted payment.
#[test]
fn should_hand_out_the_request_and_the_evidence_of_a_private_send_that_succeeded() {
    for (sent, outcome_number, steps) in [
        (
            Written {
                value: ContactRequestOutcome::Sent {
                    request: request(1, 2),
                    missing_shielded_address: None,
                },
                evidence: paid(WriteStep::DashPayPrivateContactRequest),
            },
            CONTACT_REQUEST_OUTCOME_SENT,
            paid_json("dashpay_private_contact_request"),
        ),
        (
            Written {
                value: ContactRequestOutcome::AlreadySent(request(1, 2)),
                evidence: WriteEvidence::none(),
            },
            CONTACT_REQUEST_OUTCOME_ALREADY_SENT,
            json!({"steps": []}),
        ),
    ] {
        let mut sent = Some(sent);
        let mut again = None;
        let (mut handles, mut outcomes) = (Vec::new(), Vec::new());
        let evidence = run_both_forms(SEND_PRIVATE_CONTACT_REQUEST_OPERATION, |evidence| {
            // The same answer for both forms: the second run takes a copy of the first.
            let answer = sent.take().or_else(|| again.take()).expect("two runs");
            again = Some(Written {
                value: answer.value.clone(),
                evidence: WriteEvidence::none(),
            });
            let (mut handle, mut outcome) = (NULL_HANDLE, u8::MAX);
            let mut missing = MissingShieldedAddressFFI::default();
            let result = unsafe {
                kept_contact_request(
                    evidence,
                    Ok(answer),
                    &mut handle,
                    &mut outcome,
                    &mut missing,
                )
            };
            handles.push(handle);
            outcomes.push(outcome);
            result
        });
        assert_eq!(evidence, Some(steps));
        assert_eq!(outcomes, [outcome_number, outcome_number]);
        for handle in handles {
            assert_ne!(handle, NULL_HANDLE, "both forms hand out the request");
            contact_request_destroy(handle);
        }
    }
}

/// An accept that paid for its private reply hands out the contact and the evidence of the
/// reply's wait. The plain form hands out the contact and nothing else.
#[test]
fn should_hand_out_the_contact_and_the_evidence_of_an_accept_that_succeeded() {
    let accepted = || AcceptedContactRequest {
        contact: EstablishedContact::new(Identifier::new([1; 32]), request(2, 1), request(1, 2)),
        missing_shielded_address: None,
    };
    let mut handles = Vec::new();
    let evidence = run_both_forms(ACCEPT_PRIVATE_CONTACT_REQUEST_OPERATION, |evidence| {
        let mut handle = NULL_HANDLE;
        let mut missing = MissingShieldedAddressFFI::default();
        let result = unsafe {
            kept_accepted_contact(
                evidence,
                Written {
                    value: accepted(),
                    evidence: paid(WriteStep::DashPayPrivateContactRequest),
                },
                &mut handle,
                &mut missing,
            )
        };
        handles.push(handle);
        result
    });
    assert_eq!(evidence, Some(paid_json("dashpay_private_contact_request")));
    for handle in handles {
        assert_ne!(handle, NULL_HANDLE, "both forms hand out the contact");
        let mut destroyed = unsafe { established_contact_destroy(handle) };
        unsafe { platform_wallet_ffi_result_free(&mut destroyed) };
    }
}

/// A contact request through a key exchange that was paid for, and its accept, hand out their
/// request or contact and the evidence of the payment's wait. A request the wallet had sent
/// hands out evidence with no step.
#[test]
fn should_hand_out_the_evidence_of_a_key_exchange_contact_request_that_succeeded() {
    for (outcome, outcome_number, written, steps) in [
        (
            KeyExchangeRequestOutcome::Sent(request(1, 2)),
            KEY_EXCHANGE_REQUEST_OUTCOME_SENT,
            paid as fn(WriteStep) -> WriteEvidence,
            paid_json("dashpay_key_exchange_contact_request"),
        ),
        (
            KeyExchangeRequestOutcome::AlreadySent(request(1, 2)),
            KEY_EXCHANGE_REQUEST_OUTCOME_ALREADY_SENT,
            |_| WriteEvidence::none(),
            json!({"steps": []}),
        ),
    ] {
        let (mut handles, mut outcomes) = (Vec::new(), Vec::new());
        let evidence = run_both_forms(SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION, |evidence| {
            let (mut handle, mut number) = (NULL_HANDLE, u8::MAX);
            let result = unsafe {
                kept_key_exchange_request(
                    evidence,
                    Written {
                        value: outcome.clone(),
                        evidence: written(WriteStep::DashPayKeyExchangeContactRequest),
                    },
                    &mut handle,
                    &mut number,
                )
            };
            handles.push(handle);
            outcomes.push(number);
            result
        });
        assert_eq!(evidence, Some(steps));
        assert_eq!(outcomes, [outcome_number, outcome_number]);
        for handle in handles {
            assert_ne!(handle, NULL_HANDLE);
            contact_request_destroy(handle);
        }
    }

    let mut handles = Vec::new();
    let evidence = run_both_forms(ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION, |evidence| {
        let mut handle = NULL_HANDLE;
        let result = unsafe {
            kept_key_exchange_contact(
                evidence,
                Written {
                    value: EstablishedContact::new(
                        Identifier::new([1; 32]),
                        request(2, 1),
                        request(1, 2),
                    ),
                    evidence: paid(WriteStep::DashPayKeyExchangeContactRequest),
                },
                &mut handle,
            )
        };
        handles.push(handle);
        result
    });
    assert_eq!(
        evidence,
        Some(paid_json("dashpay_key_exchange_contact_request"))
    );
    for handle in handles {
        assert_ne!(handle, NULL_HANDLE);
        let mut destroyed = unsafe { established_contact_destroy(handle) };
        unsafe { platform_wallet_ffi_result_free(&mut destroyed) };
    }
}

/// A key exchange and a private document entry that were paid for hand out what they came to
/// and the evidence of the payment's wait, each under its own step.
#[test]
fn should_hand_out_the_evidence_of_a_key_exchange_and_of_a_private_document_entry() {
    let mut sent = Vec::new();
    let evidence = run_both_forms(KEY_EXCHANGE_OPERATION, |evidence| {
        let mut out = KeyExchangeSentFFI {
            initiator_key_id: 0,
            recipient_key_id: 0,
            bucket: 0,
            proved: false,
        };
        let result = unsafe {
            kept_key_exchange(
                evidence,
                Written {
                    value: KeyExchangeSendOutcome::Proved(KeyExchangeSent {
                        exchange_id: [3; 32],
                        bucket: 9,
                        initiator_key_id: 4,
                        recipient_key_id: 5,
                    }),
                    evidence: paid(WriteStep::KeyExchange),
                },
                &mut out,
            )
        };
        sent.push((
            out.initiator_key_id,
            out.recipient_key_id,
            out.bucket,
            out.proved,
        ));
        result
    });
    assert_eq!(evidence, Some(paid_json("key_exchange")));
    assert_eq!(sent, [(4, 5, 9, true), (4, 5, 9, true)]);

    let mut created = Vec::new();
    let evidence = run_both_forms(CREATE_OPERATION, |evidence| {
        let mut out = PrivateDocumentEntryCreatedFFI::default();
        let result = unsafe {
            kept_private_document_entry(
                evidence,
                Written {
                    value: PrivateDocumentEntryCreated {
                        commitment: [6; 32],
                        sender_key_id: 2,
                    },
                    evidence: paid(WriteStep::PrivateDocumentCreate),
                },
                &mut out,
            )
        };
        created.push((out.commitment, out.sender_key_id));
        result
    });
    assert_eq!(evidence, Some(paid_json("private_document_create")));
    assert_eq!(created, [([6; 32], 2), ([6; 32], 2)]);
}

/// A shielded-paid DashPay write that panics is reported through the helper exactly as the
/// guard each of these exports had reported it: the code of a spend whose outcome is not
/// known, with the same message, class and retry answer, and no evidence.
#[test]
fn should_report_a_panicked_shielded_paid_write_as_its_own_guard_did() {
    // The accept in kind takes its report from a function of its own, which is the spend's
    // where the build has shielded support, as here.
    for (operation, report) in [
        (
            SEND_PRIVATE_CONTACT_REQUEST_OPERATION,
            spend_panic as fn() -> WritePanic,
        ),
        (ACCEPT_PRIVATE_CONTACT_REQUEST_OPERATION, spend_panic),
        (ACCEPT_IN_KIND_OPERATION, in_kind_accept_panic),
        (SEND_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION, spend_panic),
        (ACCEPT_KEY_EXCHANGE_CONTACT_REQUEST_OPERATION, spend_panic),
        (KEY_EXCHANGE_OPERATION, spend_panic),
        (CREATE_OPERATION, spend_panic),
    ] {
        let mut out: *mut c_char = ptr::NonNull::dangling().as_ptr();
        let mut guarded = unsafe {
            guarded_write(operation, report(), &mut out, |_| {
                panic!("the proof panicked")
            })
        };
        let mut before = catch_spend_panic(operation, || panic!("the proof panicked"));

        assert!(out.is_null(), "{operation}");
        assert_eq!(
            guarded.code,
            PlatformWalletFFIResultCode::ErrorShieldedSpendUnconfirmed
        );
        assert_eq!(
            guarded.payment_delivery,
            PlatformWalletFFIPaymentDelivery::MaybeSent
        );
        assert!(!guarded.retryable);
        assert_eq!(message(&guarded), message(&before), "{operation}");
        assert_eq!(guarded.payment_delivery, before.payment_delivery);
        assert_eq!(guarded.retryable, before.retryable);
        unsafe {
            platform_wallet_ffi_result_free(&mut guarded);
            platform_wallet_ffi_result_free(&mut before);
        }
    }
}

/// The evidence of a shielded-paid DashPay write is kept in a shared success exit and nowhere
/// else: in the sources of these exports, every `keep(evidence` stands in a function named
/// `kept_...`. So no export has a success tail of its own that the tests above do not reach.
#[test]
fn should_keep_the_evidence_of_a_shielded_paid_write_only_in_a_shared_success_exit() {
    const KEEP: &str = "keep(evidence";
    let mut exits = std::collections::BTreeSet::new();
    for file in [
        "private_contact_request.rs",
        "key_exchange_contact_requests.rs",
        "key_exchanges.rs",
        "private_document_create.rs",
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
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
    // The private contact request exports use the exits of the public ones, in `dashpay.rs`.
    assert_eq!(
        exits.into_iter().collect::<Vec<_>>(),
        [
            "kept_key_exchange",
            "kept_key_exchange_contact",
            "kept_key_exchange_request",
            "kept_private_document_entry",
        ]
    );
}

/// Each of these writes shares its body with its `_with_wait_result` form: the same inputs are
/// refused with the same code and message, and a refused call hands out no evidence. Every call
/// here is refused for a pointer it needs and was not given, before anything is read.
#[test]
fn should_refuse_the_same_inputs_in_both_forms_of_each_shielded_paid_write() {
    let no_id: *const u8 = ptr::null();
    let no_text: *const c_char = ptr::null();
    let no_resolver: *mut MnemonicResolverHandle = ptr::null_mut();
    let no_store: *const KeyExchangeSecretStoreHandle = ptr::null();
    let no_signer: *mut SignerHandle = ptr::null_mut();
    let mut handle = NULL_HANDLE;
    let handle: *mut Handle = &mut handle;
    let mut outcome = 0u8;
    let outcome: *mut u8 = &mut outcome;
    let mut missing = MissingShieldedAddressFFI::default();
    let missing: *mut MissingShieldedAddressFFI = &mut missing;
    let mut sent = KeyExchangeSentFFI {
        initiator_key_id: 0,
        recipient_key_id: 0,
        bucket: 0,
        proved: false,
    };
    let sent: *mut KeyExchangeSentFFI = &mut sent;
    let mut created = PrivateDocumentEntryCreatedFFI::default();
    let created: *mut PrivateDocumentEntryCreatedFFI = &mut created;

    let refused = unsafe {
        vec![
            refused_alike(
                "send private contact request",
                || {
                    platform_wallet_manager_send_private_contact_request(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        0,
                        no_id,
                        no_id,
                        0,
                        false,
                        no_text,
                        no_id,
                        0,
                        no_signer,
                        handle,
                        outcome,
                        missing,
                    )
                },
                |out| {
                    platform_wallet_manager_send_private_contact_request_with_wait_result(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        0,
                        no_id,
                        no_id,
                        0,
                        false,
                        no_text,
                        no_id,
                        0,
                        no_signer,
                        handle,
                        outcome,
                        missing,
                        out,
                    )
                },
            ),
            refused_alike(
                "accept private contact request",
                || {
                    platform_wallet_manager_accept_private_contact_request(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        0,
                        NO_WALLET,
                        false,
                        no_signer,
                        handle,
                        missing,
                    )
                },
                |out| {
                    platform_wallet_manager_accept_private_contact_request_with_wait_result(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        0,
                        NO_WALLET,
                        false,
                        no_signer,
                        handle,
                        missing,
                        out,
                    )
                },
            ),
            refused_alike(
                "accept replying in kind",
                || {
                    platform_wallet_manager_accept_contact_request_replying_in_kind(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        0,
                        NO_WALLET,
                        false,
                        no_signer,
                        handle,
                        missing,
                    )
                },
                |out| {
                    platform_wallet_manager_accept_contact_request_replying_in_kind_with_wait_result(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        0,
                        NO_WALLET,
                        false,
                        no_signer,
                        handle,
                        missing,
                        out,
                    )
                },
            ),
            refused_alike(
                "send contact request through a key exchange",
                || {
                    platform_wallet_manager_send_private_contact_request_v2(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        no_store,
                        0,
                        no_id,
                        no_id,
                        0,
                        no_text,
                        handle,
                        outcome,
                    )
                },
                |out| {
                    platform_wallet_manager_send_private_contact_request_v2_with_wait_result(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        no_store,
                        0,
                        no_id,
                        no_id,
                        0,
                        no_text,
                        handle,
                        outcome,
                        out,
                    )
                },
            ),
            refused_alike(
                "send contact request through a key exchange from a code",
                || {
                    platform_wallet_manager_send_private_contact_request_v2_from_code(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        no_store,
                        0,
                        no_id,
                        no_id,
                        no_text,
                        handle,
                        outcome,
                    )
                },
                |out| {
                    platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result(
                        NO_WALLET, no_id, no_resolver, no_store, 0, no_id, no_id, no_text, handle,
                        outcome, out,
                    )
                },
            ),
            refused_alike(
                "accept with a request through a key exchange",
                || {
                    platform_wallet_manager_accept_contact_request_v2(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        no_store,
                        0,
                        NO_WALLET,
                        handle,
                    )
                },
                |out| {
                    platform_wallet_manager_accept_contact_request_v2_with_wait_result(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        no_store,
                        0,
                        NO_WALLET,
                        handle,
                        out,
                    )
                },
            ),
            refused_alike(
                "send key exchange",
                || {
                    platform_wallet_manager_send_key_exchange(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        no_store,
                        0,
                        no_id,
                        no_id,
                        sent,
                    )
                },
                |out| {
                    platform_wallet_manager_send_key_exchange_with_wait_result(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        no_store,
                        0,
                        no_id,
                        no_id,
                        sent,
                        out,
                    )
                },
            ),
            refused_alike(
                "create private document entry",
                || {
                    platform_wallet_manager_create_private_document_entry(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        0,
                        no_id,
                        no_text,
                        no_id,
                        no_id,
                        0,
                        0,
                        no_text,
                        created,
                    )
                },
                |out| {
                    platform_wallet_manager_create_private_document_entry_with_wait_result(
                        NO_WALLET,
                        no_id,
                        no_resolver,
                        0,
                        no_id,
                        no_text,
                        no_id,
                        no_id,
                        0,
                        0,
                        no_text,
                        created,
                        out,
                    )
                },
            ),
        ]
    };
    assert_eq!(refused.len(), 8);
}
