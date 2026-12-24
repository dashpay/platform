use super::*;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use platform_wallet::wallet::identity::network::{
    AppTransitionSigningKey, StateTransitionSummary, StateTransitionSummaryKind,
};
use std::ffi::CStr;
use std::ptr::NonNull;

/// Never dereferenced: every call below returns before the signer is asked.
fn unreachable_signer() -> *mut SignerHandle {
    NonNull::<SignerHandle>::dangling().as_ptr()
}

fn text(message: *const c_char) -> String {
    unsafe { CStr::from_ptr(message) }
        .to_str()
        .unwrap()
        .to_string()
}

fn review() -> AppTransitionReview {
    let owner_id = Identifier::from([7; 32]);
    AppTransitionReview {
        owner_id,
        transition_hash: [8; 32],
        signing_key: AppTransitionSigningKey {
            id: u32::MAX,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ECDSA_HASH160,
        },
        summary: StateTransitionSummary {
            kind_name: "MasternodeVote".to_string(),
            owner_id: Some(owner_id),
            is_signed: false,
            user_fee_increase: 3,
            serialized: vec![8, 0],
            kind: StateTransitionSummaryKind::Other {
                details: "vote".to_string(),
            },
        },
    }
}

#[test]
fn should_project_a_review_and_release_it() {
    let mut out = project_review(Ok(review())).unwrap();
    assert_eq!(out.refusal, AppTransitionRefusalFFI::default());
    assert_eq!((out.owner_id, out.transition_hash), ([7; 32], [8; 32]));
    assert_eq!(
        (
            out.key_id,
            out.key_purpose,
            out.key_security_level,
            out.key_type
        ),
        (u32::MAX, 3, 1, 2)
    );
    assert_eq!(text(out.summary.kind_name), "MasternodeVote");
    assert_eq!(text(out.summary.details), "vote");
    assert!(!out.summary.complete);

    unsafe { platform_wallet_app_transition_review_free(&mut out) };
    assert!(out.summary.kind_name.is_null() && out.summary.serialized.is_null());
    unsafe { platform_wallet_app_transition_review_free(&mut out) };
}

#[test]
fn should_give_each_refusal_its_own_status() {
    let owner_id = Identifier::from([5; 32]);
    for (error, status) in [
        (
            AppTransitionError::Unsupported("new".to_string()),
            APP_TRANSITION_STATUS_UNSUPPORTED,
        ),
        (
            AppTransitionError::Invalid("bad".to_string()),
            APP_TRANSITION_STATUS_INVALID,
        ),
        (
            AppTransitionError::NotHeld { owner_id },
            APP_TRANSITION_STATUS_NOT_HELD,
        ),
        (
            AppTransitionError::NoEligibleKey,
            APP_TRANSITION_STATUS_NO_ELIGIBLE_KEY,
        ),
        (
            AppTransitionError::KeyChanged {
                reviewed: 1,
                current: 2,
            },
            APP_TRANSITION_STATUS_KEY_CHANGED,
        ),
        (
            AppTransitionError::ReadFailed("offline".to_string()),
            APP_TRANSITION_STATUS_READ_FAILED,
        ),
        (
            AppTransitionError::SigningFailed("cancelled".to_string()),
            APP_TRANSITION_STATUS_SIGNING_FAILED,
        ),
    ] {
        let mut out = project_signed(Err(error.clone()));
        assert_eq!(out.refusal.status, status);
        assert_eq!(text(out.refusal.message), error.to_string());
        let named = matches!(error, AppTransitionError::NotHeld { .. });
        assert_eq!(out.refusal.owner_id, if named { [5; 32] } else { [0; 32] });
        let changed = matches!(error, AppTransitionError::KeyChanged { .. });
        assert_eq!(out.refusal.current_key_id, if changed { 2 } else { 0 });
        assert!(out.signed_bytes.is_null());

        unsafe { platform_wallet_signed_app_transition_free(&mut out) };
        assert_eq!(out, SignedAppTransitionFFI::default());
    }
}

#[test]
fn should_hand_over_signed_bytes_and_release_them() {
    let mut out = project_signed(Ok(SignedAppTransition {
        signed_bytes: vec![1, 2, 3],
        transaction_id: [9; 32],
    }));
    let bytes = unsafe { slice::from_raw_parts(out.signed_bytes, out.signed_bytes_len) };
    assert_eq!((bytes, out.transaction_id), (&[1, 2, 3][..], [9; 32]));
    unsafe { platform_wallet_signed_app_transition_free(&mut out) };
    assert_eq!(out, SignedAppTransitionFFI::default());
}

#[test]
fn should_give_each_outcome_its_own_code_and_only_a_rejection_a_message() {
    for (outcome, code) in [
        (
            AppTransitionOutcome::Confirmed,
            APP_TRANSITION_OUTCOME_CONFIRMED,
        ),
        (
            AppTransitionOutcome::Pending,
            APP_TRANSITION_OUTCOME_PENDING,
        ),
        (
            AppTransitionOutcome::NotSent,
            APP_TRANSITION_OUTCOME_NOT_SENT,
        ),
        (AppTransitionOutcome::Stale, APP_TRANSITION_OUTCOME_STALE),
        (
            AppTransitionOutcome::InsufficientCredits,
            APP_TRANSITION_OUTCOME_INSUFFICIENT_CREDITS,
        ),
    ] {
        let out = AppTransitionOutcomeFFI::from(outcome);
        assert_eq!((out.outcome, out.message.is_null()), (code, true));
    }
    let mut out = AppTransitionOutcomeFFI::from(AppTransitionOutcome::Rejected {
        message: "no\0way".to_string(),
    });
    assert_eq!(out.outcome, APP_TRANSITION_OUTCOME_REJECTED);
    assert_eq!(text(out.message), "no\u{FFFD}way");
    unsafe { platform_wallet_app_transition_outcome_free(&mut out) };
    assert_eq!(out, AppTransitionOutcomeFFI::default());
}

#[test]
fn should_refuse_null_pointers_and_an_unknown_wallet() {
    let bytes = [6u8, 0];
    let mut review = AppTransitionReviewFFI::default();
    let mut signed = SignedAppTransitionFFI::default();
    let mut outcome = AppTransitionOutcomeFFI::default();
    let unknown = Handle::MAX;

    let nulls = unsafe {
        [
            platform_wallet_review_app_transition(
                unknown,
                ptr::null(),
                0,
                unreachable_signer(),
                &mut review,
            ),
            platform_wallet_review_app_transition(
                unknown,
                bytes.as_ptr(),
                2,
                ptr::null_mut(),
                &mut review,
            ),
            platform_wallet_sign_app_transition(
                unknown,
                bytes.as_ptr(),
                2,
                0,
                [0; 32].as_ptr(),
                32,
                unreachable_signer(),
                ptr::null_mut(),
            ),
            platform_wallet_sign_app_transition(
                unknown,
                bytes.as_ptr(),
                2,
                0,
                ptr::null(),
                32,
                unreachable_signer(),
                &mut signed,
            ),
            platform_wallet_submit_app_transition(unknown, ptr::null(), 0, false, &mut outcome),
        ]
    };
    for result in nulls {
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
    }
    let unknown_wallet = unsafe {
        [
            platform_wallet_review_app_transition(
                unknown,
                bytes.as_ptr(),
                2,
                unreachable_signer(),
                &mut review,
            ),
            platform_wallet_sign_app_transition(
                unknown,
                bytes.as_ptr(),
                2,
                0,
                [0; 32].as_ptr(),
                32,
                unreachable_signer(),
                &mut signed,
            ),
            platform_wallet_submit_app_transition(unknown, bytes.as_ptr(), 2, true, &mut outcome),
        ]
    };
    for result in unknown_wallet {
        assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);
    }
    unsafe {
        platform_wallet_app_transition_review_free(ptr::null_mut());
        platform_wallet_signed_app_transition_free(ptr::null_mut());
        platform_wallet_app_transition_outcome_free(ptr::null_mut());
    }
}

#[test]
fn should_refuse_to_block_inside_a_tokio_runtime() {
    let bytes = [6u8, 0];
    let mut review = AppTransitionReviewFFI::default();
    let mut signed = SignedAppTransitionFFI::default();
    let mut outcome = AppTransitionOutcomeFFI::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let results = runtime.block_on(async {
        unsafe {
            [
                platform_wallet_review_app_transition(
                    Handle::MAX,
                    bytes.as_ptr(),
                    2,
                    unreachable_signer(),
                    &mut review,
                ),
                platform_wallet_sign_app_transition(
                    Handle::MAX,
                    bytes.as_ptr(),
                    2,
                    0,
                    [0; 32].as_ptr(),
                    32,
                    unreachable_signer(),
                    &mut signed,
                ),
                platform_wallet_submit_app_transition(
                    Handle::MAX,
                    bytes.as_ptr(),
                    2,
                    false,
                    &mut outcome,
                ),
            ]
        }
    });
    for result in results {
        assert_eq!(
            result.code,
            PlatformWalletFFIResultCode::ErrorWalletOperation
        );
    }
}

#[test]
fn should_report_a_removed_wallet_apart_from_bytes_that_do_not_decode() {
    let removed = submit_error(PlatformWalletError::WalletRemovedBeforeSend("00".into()));
    assert_eq!(removed.code, PlatformWalletFFIResultCode::NotFound);
    let undecodable = submit_error(PlatformWalletError::InvalidParameter("bad".into()));
    assert_eq!(
        undecodable.code,
        PlatformWalletFFIResultCode::ErrorDeserialization
    );
}
