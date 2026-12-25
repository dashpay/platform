//! The hex below is what `AppTransitionCodecTest.kt` decodes; change both together.

use super::*;
use platform_wallet_ffi::app_transition::{
    APP_TRANSITION_OUTCOME_REJECTED, APP_TRANSITION_STATUS_KEY_CHANGED,
};
use platform_wallet_ffi::parse_state_transition::{
    ParsedStateTransitionFFI, PARSED_STATE_TRANSITION_KIND_OTHER,
};
use std::ffi::CString;

const REFUSAL: &str = "05\
     00000003666f6f\
     0000000000000000000000000000000000000000000000000000000000000000\
     00000002";
const REVIEW: &str = "00\
     0707070707070707070707070707070707070707070707070707070707070707\
     0808080808080808080808080808080808080808080808080808080808080808\
     00000004030102\
     ff00000004566f746501\
     0707070707070707070707070707070707070707070707070707070707070707\
     000003000000000208000000000476306572";
const SIGNED: &str = "00\
     0909090909090909090909090909090909090909090909090909090909090909\
     00000003010203";
const REJECTED: &str = "05000000026e6f";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn should_lay_out_a_refusal() {
    let message = CString::new("foo").unwrap();
    let refusal = || AppTransitionRefusalFFI {
        status: APP_TRANSITION_STATUS_KEY_CHANGED,
        message: message.as_ptr() as *mut c_char,
        owner_id: [0; 32],
        current_key_id: 2,
    };
    let review = AppTransitionReviewFFI {
        refusal: refusal(),
        ..Default::default()
    };
    assert_eq!(hex(&unsafe { encode_review(&review) }.unwrap()), REFUSAL);
    let signed = SignedAppTransitionFFI {
        refusal: refusal(),
        ..Default::default()
    };
    assert_eq!(hex(&unsafe { encode_signed(&signed) }.unwrap()), REFUSAL);
}

#[test]
fn should_lay_out_a_review() {
    let kind_name = CString::new("Vote").unwrap();
    let details = CString::new("v0er").unwrap();
    let mut serialized = [8u8, 0];
    let review = AppTransitionReviewFFI {
        owner_id: [7; 32],
        transition_hash: [8; 32],
        key_id: 4,
        key_purpose: 3,
        key_security_level: 1,
        key_type: 2,
        summary: ParsedStateTransitionFFI {
            kind: PARSED_STATE_TRANSITION_KIND_OTHER,
            kind_name: kind_name.as_ptr() as *mut c_char,
            has_owner_id: true,
            owner_id: [7; 32],
            user_fee_increase: 3,
            serialized: serialized.as_mut_ptr(),
            serialized_len: serialized.len(),
            details: details.as_ptr() as *mut c_char,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(hex(&unsafe { encode_review(&review) }.unwrap()), REVIEW);
}

#[test]
fn should_lay_out_signed_bytes_and_an_outcome() {
    let mut bytes = [1u8, 2, 3];
    let signed = SignedAppTransitionFFI {
        signed_bytes: bytes.as_mut_ptr(),
        signed_bytes_len: bytes.len(),
        transaction_id: [9; 32],
        ..Default::default()
    };
    assert_eq!(hex(&unsafe { encode_signed(&signed) }.unwrap()), SIGNED);
    assert!(unsafe { encode_signed(&SignedAppTransitionFFI::default()) }.is_err());

    let message = CString::new("no").unwrap();
    let outcome = AppTransitionOutcomeFFI {
        outcome: APP_TRANSITION_OUTCOME_REJECTED,
        message: message.as_ptr() as *mut c_char,
    };
    assert_eq!(hex(&unsafe { encode_outcome(&outcome) }.unwrap()), REJECTED);
}
