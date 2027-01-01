//! FFI bindings for signing and broadcasting a state transition an app built
//! (App Connect `dashpay://sign`), driven by an external `SignerHandle`.
//!
//! [`platform_wallet_review_app_transition`] checks and describes it,
//! [`platform_wallet_sign_app_transition`] signs what was reviewed, and
//! [`platform_wallet_submit_app_transition`] sends those bytes and reports
//! their result. `platform_wallet::IdentityWallet` owns every decision.
//!
//! A refusal the wallet answers with is not an error result: the call returns
//! `Success` and `refusal.status` says what it is. An error result means the
//! call itself could not run (a null pointer, an unknown handle, a call from
//! inside a Tokio runtime).

use std::ffi::CString;
use std::os::raw::c_char;
use std::ptr;
use std::slice;

use platform_wallet::error::PlatformWalletError;
use platform_wallet::wallet::identity::network::{
    AppTransitionError, AppTransitionOutcome, AppTransitionReview, SignedAppTransition,
};
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::parse_state_transition::{
    platform_wallet_parse_state_transition_free, project_parsed_state_transition,
    ParsedStateTransitionFFI,
};
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
use crate::utils::platform_wallet_bytes_free;
use crate::wait_result::{guarded_write, keep, WritePanic};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// `AppTransitionRefusalFFI::status`: not refused.
pub const APP_TRANSITION_STATUS_OK: u8 = 0;
/// `AppTransitionRefusalFFI::status`: a type or version this build does not
/// know, one no identity key signs, or one not active on the network.
pub const APP_TRANSITION_STATUS_UNSUPPORTED: u8 = 1;
/// `AppTransitionRefusalFFI::status`: malformed, already signed, not in its
/// canonical encoding, or asking for a key, key limits or a recipient address
/// type that Platform refuses.
pub const APP_TRANSITION_STATUS_INVALID: u8 = 2;
/// `AppTransitionRefusalFFI::status`: `owner_id` is not held by this wallet.
pub const APP_TRANSITION_STATUS_NOT_HELD: u8 = 3;
/// `AppTransitionRefusalFFI::status`: the wallet holds no key that may sign.
pub const APP_TRANSITION_STATUS_NO_ELIGIBLE_KEY: u8 = 4;
/// `AppTransitionRefusalFFI::status`: `current_key_id` would sign now, not the
/// reviewed key. Review again.
pub const APP_TRANSITION_STATUS_KEY_CHANGED: u8 = 5;
/// `AppTransitionRefusalFFI::status`: Platform could not be read. Safe to try
/// again.
pub const APP_TRANSITION_STATUS_READ_FAILED: u8 = 6;
/// `AppTransitionRefusalFFI::status`: the signer did not sign.
pub const APP_TRANSITION_STATUS_SIGNING_FAILED: u8 = 7;

/// `AppTransitionOutcomeFFI::outcome`: proved to have executed on Platform.
pub const APP_TRANSITION_OUTCOME_CONFIRMED: u8 = 0;
/// `AppTransitionOutcomeFFI::outcome`: a copy may have reached a node and its
/// result is not known. Submit the same bytes again.
pub const APP_TRANSITION_OUTCOME_PENDING: u8 = 1;
/// `AppTransitionOutcomeFFI::outcome`: no node took it and no earlier copy was
/// sent. Submitting the same bytes again is safe.
pub const APP_TRANSITION_OUTCOME_NOT_SENT: u8 = 2;
/// `AppTransitionOutcomeFFI::outcome`: its nonce or revision is out of date,
/// and the app has to rebuild it. Answered from a node's refusal alone only
/// for a submission passed as the first of its bytes
/// (`may_have_been_sent` false); never pass that after
/// [`platform_wallet_submit_app_transition`] returned the error of a panic.
pub const APP_TRANSITION_OUTCOME_STALE: u8 = 3;
/// `AppTransitionOutcomeFFI::outcome`: the identity cannot pay for it.
pub const APP_TRANSITION_OUTCOME_INSUFFICIENT_CREDITS: u8 = 4;
/// `AppTransitionOutcomeFFI::outcome`: Platform refused it; `message` says why.
pub const APP_TRANSITION_OUTCOME_REJECTED: u8 = 5;

/// Why a review or a signature was refused.
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct AppTransitionRefusalFFI {
    /// One of `APP_TRANSITION_STATUS_*`.
    pub status: u8,
    /// The reason in English, NUL-terminated UTF-8; null when not refused.
    pub message: *mut c_char,
    /// The identity that has to sign; only for `NOT_HELD`.
    pub owner_id: [u8; 32],
    /// The key that would sign now; only for `KEY_CHANGED`.
    pub current_key_id: u32,
}

impl Default for AppTransitionRefusalFFI {
    fn default() -> Self {
        Self {
            status: APP_TRANSITION_STATUS_OK,
            message: ptr::null_mut(),
            owner_id: [0; 32],
            current_key_id: 0,
        }
    }
}

/// What an app's transition asks for and the key that would sign it. Every
/// field after `refusal` is meaningful only when `refusal.status` is `OK`.
/// Release with [`platform_wallet_app_transition_review_free`].
#[repr(C)]
#[derive(Default)]
pub struct AppTransitionReviewFFI {
    pub refusal: AppTransitionRefusalFFI,
    /// The identity whose key signs.
    pub owner_id: [u8; 32],
    /// SHA-256 of the unsigned transition as given.
    pub transition_hash: [u8; 32],
    /// The signing key's id: what the sign call takes as `reviewed_key_id`.
    pub key_id: u32,
    /// The signing key's `Purpose` discriminant.
    pub key_purpose: u8,
    /// The signing key's `SecurityLevel` discriminant (0 = MASTER).
    pub key_security_level: u8,
    /// The signing key's `KeyType` discriminant.
    pub key_type: u8,
    pub summary: ParsedStateTransitionFFI,
}

/// A signed transition that has not been sent. Every field after `refusal` is
/// meaningful only when `refusal.status` is `OK`. Release with
/// [`platform_wallet_signed_app_transition_free`].
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct SignedAppTransitionFFI {
    pub refusal: AppTransitionRefusalFFI,
    pub signed_bytes: *mut u8,
    pub signed_bytes_len: usize,
    /// SHA-256 of the signed bytes.
    pub transaction_id: [u8; 32],
}

impl Default for SignedAppTransitionFFI {
    fn default() -> Self {
        Self {
            refusal: AppTransitionRefusalFFI::default(),
            signed_bytes: ptr::null_mut(),
            signed_bytes_len: 0,
            transaction_id: [0; 32],
        }
    }
}

/// How a submission ended. Release with
/// [`platform_wallet_app_transition_outcome_free`].
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct AppTransitionOutcomeFFI {
    /// One of `APP_TRANSITION_OUTCOME_*`.
    pub outcome: u8,
    /// Platform's reason, NUL-terminated UTF-8; null unless `REJECTED`.
    pub message: *mut c_char,
}

impl Default for AppTransitionOutcomeFFI {
    fn default() -> Self {
        Self {
            outcome: APP_TRANSITION_OUTCOME_PENDING,
            message: ptr::null_mut(),
        }
    }
}

/// A C string of `message`, which can quote text an app chose, without the NUL
/// bytes a C string cannot carry.
fn message_c_string(message: String) -> *mut c_char {
    CString::new(message.replace('\0', "\u{FFFD}"))
        .unwrap_or_default()
        .into_raw()
}

unsafe fn free_message(message: &mut *mut c_char) {
    if !message.is_null() {
        drop(CString::from_raw(*message));
        *message = ptr::null_mut();
    }
}

impl From<AppTransitionError> for AppTransitionRefusalFFI {
    fn from(error: AppTransitionError) -> Self {
        let message = message_c_string(error.to_string());
        let (status, owner_id, current_key_id) = match error {
            AppTransitionError::Unsupported(_) => (APP_TRANSITION_STATUS_UNSUPPORTED, [0; 32], 0),
            AppTransitionError::Invalid(_) => (APP_TRANSITION_STATUS_INVALID, [0; 32], 0),
            AppTransitionError::NotHeld { owner_id } => {
                (APP_TRANSITION_STATUS_NOT_HELD, owner_id.to_buffer(), 0)
            }
            AppTransitionError::NoEligibleKey => {
                (APP_TRANSITION_STATUS_NO_ELIGIBLE_KEY, [0; 32], 0)
            }
            AppTransitionError::KeyChanged { current, .. } => {
                (APP_TRANSITION_STATUS_KEY_CHANGED, [0; 32], current)
            }
            AppTransitionError::ReadFailed(_) => (APP_TRANSITION_STATUS_READ_FAILED, [0; 32], 0),
            AppTransitionError::SigningFailed(_) => {
                (APP_TRANSITION_STATUS_SIGNING_FAILED, [0; 32], 0)
            }
        };
        Self {
            status,
            message,
            owner_id,
            current_key_id,
        }
    }
}

fn project_review(
    review: Result<AppTransitionReview, AppTransitionError>,
) -> Result<AppTransitionReviewFFI, PlatformWalletFFIResult> {
    let review = match review {
        Ok(review) => review,
        Err(error) => {
            return Ok(AppTransitionReviewFFI {
                refusal: error.into(),
                ..Default::default()
            })
        }
    };
    Ok(AppTransitionReviewFFI {
        refusal: AppTransitionRefusalFFI::default(),
        owner_id: review.owner_id.to_buffer(),
        transition_hash: review.transition_hash,
        key_id: review.signing_key.id,
        key_purpose: review.signing_key.purpose as u8,
        key_security_level: review.signing_key.security_level as u8,
        key_type: review.signing_key.key_type as u8,
        summary: project_parsed_state_transition(review.summary)?,
    })
}

fn project_signed(
    signed: Result<SignedAppTransition, AppTransitionError>,
) -> SignedAppTransitionFFI {
    match signed {
        Ok(signed) => SignedAppTransitionFFI {
            refusal: AppTransitionRefusalFFI::default(),
            signed_bytes_len: signed.signed_bytes.len(),
            signed_bytes: Box::into_raw(signed.signed_bytes.into_boxed_slice()) as *mut u8,
            transaction_id: signed.transaction_id,
        },
        Err(error) => SignedAppTransitionFFI {
            refusal: error.into(),
            ..Default::default()
        },
    }
}

impl From<AppTransitionOutcome> for AppTransitionOutcomeFFI {
    fn from(outcome: AppTransitionOutcome) -> Self {
        let (outcome, message) = match outcome {
            AppTransitionOutcome::Confirmed => (APP_TRANSITION_OUTCOME_CONFIRMED, None),
            AppTransitionOutcome::Pending => (APP_TRANSITION_OUTCOME_PENDING, None),
            AppTransitionOutcome::NotSent => (APP_TRANSITION_OUTCOME_NOT_SENT, None),
            AppTransitionOutcome::Stale => (APP_TRANSITION_OUTCOME_STALE, None),
            AppTransitionOutcome::InsufficientCredits => {
                (APP_TRANSITION_OUTCOME_INSUFFICIENT_CREDITS, None)
            }
            AppTransitionOutcome::Rejected { message } => {
                (APP_TRANSITION_OUTCOME_REJECTED, Some(message))
            }
        };
        Self {
            outcome,
            message: message.map_or(ptr::null_mut(), message_c_string),
        }
    }
}

/// Bytes that are no signed transition keep the code a transition that does not decode has.
fn submit_error(error: PlatformWalletError) -> PlatformWalletFFIResult {
    match error {
        PlatformWalletError::InvalidParameter(message) => {
            PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorDeserialization, message)
        }
        error => error.into(),
    }
}

/// What a host should know after a submission panicked. An error from the submit call
/// otherwise means nothing was sent, and this one does not: it is to be read as `PENDING`.
pub(crate) const SUBMIT_PANIC_GUIDANCE: &str = "The transition may or may not have been sent, so \
     this is not NOT_SENT. Treat it as PENDING: submit the same signed bytes again with \
     may_have_been_sent set, which looks up what became of the earlier copy with a proof. Do \
     not pass may_have_been_sent as false for these bytes again, and do not sign a new \
     transition for the same change before that.";

/// Check the unsigned transition in `transition_bytes` (tagged
/// `StateTransition` bytes) and describe it for approval, with the key that
/// would sign it. Signs and sends nothing. Reads Platform.
///
/// On `Success`, release `*out_review` with
/// [`platform_wallet_app_transition_review_free`], refused or not.
///
/// # Safety
/// `transition_bytes` must point to `transition_len` readable bytes,
/// `signer_handle` must be a live signer for the whole call, and `out_review`
/// must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_review_app_transition(
    wallet_handle: Handle,
    transition_bytes: *const u8,
    transition_len: usize,
    signer_handle: *mut SignerHandle,
    out_review: *mut AppTransitionReviewFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_review);
    ptr::write(out_review, AppTransitionReviewFFI::default());
    unwrap_result_or_return!(ensure_not_on_runtime("app transition review"));
    check_ptr!(transition_bytes);
    check_ptr!(signer_handle);
    let bytes = slice::from_raw_parts(transition_bytes, transition_len).to_vec();
    let signer_addr = signer_handle as usize;

    // Run outside the registry guard: the review calls back into the host signer.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let review = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        identity_wallet.review_app_transition(&bytes, signer).await
    });
    *out_review = unwrap_result_or_return!(project_review(review));
    PlatformWalletFFIResult::ok()
}

/// Sign the transition [`platform_wallet_review_app_transition`] described,
/// after the same checks, with the key `reviewed_key_id` it returned or not at
/// all (`KEY_CHANGED`). `reviewed_hash` is the review's `transition_hash`:
/// other bytes, or a hash that is not 32 bytes long, are `INVALID` before the
/// signer is asked. Sends nothing: store the signed bytes, then pass them
/// to [`platform_wallet_submit_app_transition`].
///
/// On `Success`, release `*out_signed` with
/// [`platform_wallet_signed_app_transition_free`], refused or not.
///
/// # Safety
/// As [`platform_wallet_review_app_transition`], with `out_signed` writable and
/// `reviewed_hash` pointing to `reviewed_hash_len` readable bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_sign_app_transition(
    wallet_handle: Handle,
    transition_bytes: *const u8,
    transition_len: usize,
    reviewed_key_id: u32,
    reviewed_hash: *const u8,
    reviewed_hash_len: usize,
    signer_handle: *mut SignerHandle,
    out_signed: *mut SignedAppTransitionFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_signed);
    ptr::write(out_signed, SignedAppTransitionFFI::default());
    unwrap_result_or_return!(ensure_not_on_runtime("app transition signing"));
    check_ptr!(transition_bytes);
    check_ptr!(reviewed_hash);
    check_ptr!(signer_handle);
    let bytes = slice::from_raw_parts(transition_bytes, transition_len).to_vec();
    let reviewed_hash = slice::from_raw_parts(reviewed_hash, reviewed_hash_len).to_vec();
    let signer_addr = signer_handle as usize;

    // Run outside the registry guard, as the review does: signing calls back into the host.
    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let signed = block_on_worker(async move {
        let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
        identity_wallet
            .sign_app_transition(&bytes, reviewed_key_id, &reviewed_hash, signer)
            .await
    });
    *out_signed = project_signed(signed);
    PlatformWalletFFIResult::ok()
}

/// Send exactly the bytes [`platform_wallet_sign_app_transition`] returned and
/// wait for their result, for up to about a minute after the broadcast.
///
/// Pass `may_have_been_sent` as `true` unless this is known to be the first
/// submission of these bytes: a refusal then says nothing about the earlier
/// copy, so its result is looked up, and `PENDING` is what remains unknown.
/// With `false`, a node's refusal of the nonce or the revision is answered
/// as `STALE`, which tells the app to rebuild the transition: right only
/// when no earlier copy can have executed.
///
/// An error result means nothing was sent (`NotFound` when the wallet was
/// removed), with one exception, which is a change of this call's behaviour
/// where panics unwind (Android, host builds): a panic in the submission is
/// now returned as `ErrorTransactionBroadcastUnconfirmed` (20), classed as
/// maybe sent, where it used to end the process. The bytes may or may not
/// have reached a node then, and the wallet keeps no record that would
/// tell. A host that reads every error of this call as "not sent" has to
/// read the payment class first. After this error the bytes are no longer
/// known to be a first submission: submit the same bytes again with
/// `may_have_been_sent` set, so that their result is looked up with a
/// proof, and neither pass `false` again nor sign a new transition for the
/// same change before that. An iOS build aborts on a panic and never
/// returns this error.
///
/// On `Success`, release `*out_outcome` with
/// [`platform_wallet_app_transition_outcome_free`]; after an error it holds
/// nothing to release.
///
/// # Safety
/// `signed_bytes` must point to `signed_len` readable bytes and `out_outcome`
/// must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_submit_app_transition(
    wallet_handle: Handle,
    signed_bytes: *const u8,
    signed_len: usize,
    may_have_been_sent: bool,
    out_outcome: *mut AppTransitionOutcomeFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_submit_app_transition",
        WritePanic::maybe_sent(SUBMIT_PANIC_GUIDANCE),
        ptr::null_mut(),
        |evidence| unsafe {
            submit_app_transition(
                wallet_handle,
                signed_bytes,
                signed_len,
                may_have_been_sent,
                out_outcome,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_submit_app_transition`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// A confirmed submission whose wait returned no verified result carries no wait and
/// `proved_by_later_read`: a proved block holds exactly the submitted bytes with result code
/// 0, so the read pins this transition and no other.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_submit_app_transition_with_wait_result(
    wallet_handle: Handle,
    signed_bytes: *const u8,
    signed_len: usize,
    may_have_been_sent: bool,
    out_outcome: *mut AppTransitionOutcomeFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        "platform_wallet_submit_app_transition",
        WritePanic::maybe_sent(SUBMIT_PANIC_GUIDANCE),
        wait_result_json_out,
        |evidence| unsafe {
            submit_app_transition(
                wallet_handle,
                signed_bytes,
                signed_len,
                may_have_been_sent,
                out_outcome,
                evidence,
            )
        },
    )
}

/// Body of
/// [`platform_wallet_submit_app_transition`]
/// and of its `_with_wait_result` form, which hands out the evidence kept in `evidence`.
///
/// # Safety
/// The contract of the exports that call it.
unsafe fn submit_app_transition(
    wallet_handle: Handle,
    signed_bytes: *const u8,
    signed_len: usize,
    may_have_been_sent: bool,
    out_outcome: *mut AppTransitionOutcomeFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_outcome);
    ptr::write(out_outcome, AppTransitionOutcomeFFI::default());
    unwrap_result_or_return!(ensure_not_on_runtime("app transition submission"));
    check_ptr!(signed_bytes);
    let bytes = slice::from_raw_parts(signed_bytes, signed_len).to_vec();

    let option =
        PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| wallet.identity().clone());
    let identity_wallet = unwrap_option_or_return!(option);
    let result = block_on_worker(async move {
        identity_wallet
            .submit_app_transition(&bytes, may_have_been_sent)
            .await
    });
    let outcome = keep(
        evidence,
        unwrap_result_or_return!(result.map_err(submit_error)),
    );
    *out_outcome = outcome.into();
    PlatformWalletFFIResult::ok()
}

/// Release a review and reset it to its empty state. Null is a no-op.
///
/// # Safety
/// `review` must be null or written by [`platform_wallet_review_app_transition`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_app_transition_review_free(
    review: *mut AppTransitionReviewFFI,
) {
    if review.is_null() {
        return;
    }
    let review = &mut *review;
    free_message(&mut review.refusal.message);
    platform_wallet_parse_state_transition_free(&mut review.summary);
    *review = AppTransitionReviewFFI::default();
}

/// Release a signed transition and reset it to its empty state. Null is a no-op.
///
/// # Safety
/// `signed` must be null or written by [`platform_wallet_sign_app_transition`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_signed_app_transition_free(
    signed: *mut SignedAppTransitionFFI,
) {
    if signed.is_null() {
        return;
    }
    let signed = &mut *signed;
    free_message(&mut signed.refusal.message);
    platform_wallet_bytes_free(signed.signed_bytes, signed.signed_bytes_len);
    *signed = SignedAppTransitionFFI::default();
}

/// Release an outcome and reset it to its empty state. Null is a no-op.
///
/// # Safety
/// `outcome` must be null or written by [`platform_wallet_submit_app_transition`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_app_transition_outcome_free(
    outcome: *mut AppTransitionOutcomeFFI,
) {
    if outcome.is_null() {
        return;
    }
    let outcome = &mut *outcome;
    free_message(&mut outcome.message);
    *outcome = AppTransitionOutcomeFFI::default();
}

#[cfg(test)]
mod tests;
