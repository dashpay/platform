use super::*;
use crate::decision_proposals::tests::kotlin_signature_in;
use jni::sys::JNI_TRUE;
use std::ffi::CString;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn should_pass_no_slot_unless_the_evidence_is_asked_for_and_free_what_was_written() {
    let mut out = WaitResultOut::new();
    assert!(out.slot(JNI_FALSE).is_null());
    let slot = out.slot(JNI_TRUE);
    assert!(!slot.is_null());
    unsafe { *slot = CString::new("{\"a\":1}").unwrap().into_raw() };
    assert_eq!(out.text().as_deref(), Some("{\"a\":1}"));
    // Dropping frees the string through the FFI's own free.
}

/// The wallet's text is freed by the wallet's own free, as its C interface says.
#[test]
fn should_free_a_wallet_writes_text_with_the_wallets_free() {
    let mut out = WaitResultOut::wallet();
    let slot = out.slot(JNI_TRUE);
    unsafe { *slot = CString::new("{\"steps\":[]}").unwrap().into_raw() };
    assert_eq!(out.text().as_deref(), Some("{\"steps\":[]}"));
    // Dropping frees it through `platform_wallet_string_free`.
}

static FREED: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn counting_free(text: *mut c_char) {
    FREED.fetch_add(1, Ordering::SeqCst);
    drop(unsafe { CString::from_raw(text) });
}

/// One test owns the counter, so the cases run in order.
#[test]
fn should_free_the_text_exactly_once_and_nothing_when_none_was_written() {
    FREED.store(0, Ordering::SeqCst);

    // Asked for and written: freed once, when the owner goes, whatever the hand-off did.
    let mut written = WaitResultOut::freed_by(counting_free);
    let slot = written.slot(JNI_TRUE);
    unsafe { *slot = CString::new("{}").unwrap().into_raw() };
    assert_eq!(written.text().as_deref(), Some("{}"));
    assert_eq!(written.text().as_deref(), Some("{}"));
    drop(written);
    assert_eq!(FREED.load(Ordering::SeqCst), 1);

    // Not asked for: the C function got a null slot and wrote nothing, so nothing is freed.
    let mut plain = WaitResultOut::freed_by(counting_free);
    assert!(plain.slot(JNI_FALSE).is_null());
    drop(plain);
    assert_eq!(FREED.load(Ordering::SeqCst), 1);
}

/// A write that succeeded and wrote no evidence (a bug Rust logs) leaves the slot null: there
/// is no text to hand back, Kotlin gets null and reads "not written", and the write's value
/// is returned as on any success.
#[test]
fn should_hand_back_no_text_for_a_success_that_wrote_none() {
    let mut out = WaitResultOut::wallet();
    assert!(!out.slot(JNI_TRUE).is_null());
    assert_eq!(out.text(), None);
}

#[test]
fn should_ask_for_the_evidence_only_through_a_one_element_slot() {
    assert_eq!(evidence_wanted(None), Ok(JNI_FALSE));
    assert_eq!(evidence_wanted(Some(Some(1))), Ok(JNI_TRUE));
    for length in [Some(0), Some(2), Some(-1), None] {
        assert!(evidence_wanted(Some(length)).is_err(), "{length:?}");
    }
}

const CREDITS_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/CreditsNative.kt"
));
const IDENTITY_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/IdentityNative.kt"
));
const P2PQKH_FUNDING_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/P2pqkhFundingNative.kt"
));

fn types(types: &[&str]) -> Vec<String> {
    types.iter().map(|kind| kind.to_string()).collect()
}

/// JNI binds an export by its name alone, so a Kotlin declaration that drifted from the
/// export's parameters would only fail on a device. The two wallet writes that return nothing
/// take the flag and return the evidence, as the votes do.
#[test]
fn should_declare_the_wallet_writes_without_a_value_as_the_exports_take_them() {
    assert_eq!(
        kotlin_signature_in(CREDITS_NATIVE_KT, "transferCredits"),
        (
            types(&[
                "Long",      // wallet_handle
                "ByteArray", // from_identity_id
                "ByteArray", // to_identity_id
                "Long",      // amount
                "Long",      // signer_handle
                "Boolean",   // want_wait_result
            ]),
            "String?".to_string()
        )
    );
    assert_eq!(
        kotlin_signature_in(CREDITS_NATIVE_KT, "withdrawCredits"),
        (
            types(&[
                "Long",      // wallet_handle
                "ByteArray", // identity_id
                "Long",      // amount
                "String",    // to_address
                "Long",      // signer_handle
                "Boolean",   // want_wait_result
            ]),
            "String?".to_string()
        )
    );
}

/// The wallet writes that return a value keep it and take the evidence's slot last.
#[test]
fn should_declare_the_wallet_writes_with_a_value_as_the_exports_take_them() {
    const SLOT: &str = "Array<String?>?";
    for (kotlin, name, parameters, returns) in [
        (
            CREDITS_NATIVE_KT,
            "transferCreditsToAddressesTyped",
            types(&["Long", "ByteArray", "ByteArray", "Long", SLOT]),
            "Long",
        ),
        (
            CREDITS_NATIVE_KT,
            "topUpIdentityFromAddresses",
            types(&["Long", "ByteArray", "ByteArray", "Long", SLOT]),
            "Long",
        ),
        (
            CREDITS_NATIVE_KT,
            "topUpIdentityWithExistingAssetLock",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "ByteArray",
                "Long",
                "Boolean",
                SLOT,
            ]),
            "Long",
        ),
        (
            CREDITS_NATIVE_KT,
            "topUpIdentityFromCore",
            types(&["Long", "ByteArray", "Long", "Int", "Long", SLOT]),
            "Long",
        ),
        (
            CREDITS_NATIVE_KT,
            "resumeTopUpToRecordedRecipient",
            types(&["Long", "ByteArray", "Int", "Long", SLOT]),
            "IdentityTopUpNativeResult",
        ),
        (
            IDENTITY_NATIVE_KT,
            "resumeIdentityWithExistingAssetLock",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "Boolean",
                SLOT,
            ]),
            "IdentityRegistrationNativeResult",
        ),
        (
            IDENTITY_NATIVE_KT,
            "registerIdentityWithFunding",
            types(&[
                "Long",
                "Long",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                SLOT,
            ]),
            "ByteArray",
        ),
        (
            P2PQKH_FUNDING_NATIVE_KT,
            "topUpIdentity",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Long",
                "Long",
                "Long",
                "Long",
                SLOT,
            ]),
            "Long",
        ),
        (
            P2PQKH_FUNDING_NATIVE_KT,
            "registerIdentity",
            types(&[
                "Long",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "Int",
                "Long",
                SLOT,
            ]),
            "ByteArray",
        ),
    ] {
        assert_eq!(
            kotlin_signature_in(kotlin, name),
            (parameters, returns.to_string()),
            "{name}"
        );
    }
}

/// The plain writes that wait on the bridging rule keep their declarations: no evidence slot.
#[test]
fn should_leave_the_writes_that_hand_out_no_evidence_as_they_were() {
    assert_eq!(
        kotlin_signature_in(CREDITS_NATIVE_KT, "topUpFromAddresses"),
        (
            types(&["Long", "ByteArray", "ByteArray", "Long"]),
            "Long".to_string()
        )
    );
    assert_eq!(
        kotlin_signature_in(CREDITS_NATIVE_KT, "transferCreditsToAddresses"),
        (
            types(&["Long", "ByteArray", "ByteArray", "Long"]),
            "Long".to_string()
        )
    );
}

const TOKENS_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/TokensNative.kt"
));
const TOKEN_PRICE_TIERS_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/TokenPriceTiersNative.kt"
));
const TRANSACTIONS_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/TransactionsNative.kt"
));
const CONTRACT_MODERATION_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ContractModerationNative.kt"
));
const APP_TRANSITION_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/AppTransitionNative.kt"
));

/// The token writes: those that return nothing take the flag and return the evidence, the
/// others keep their value and take the evidence's slot last.
#[test]
fn should_declare_the_token_writes_as_the_exports_take_them() {
    for (kotlin, name, parameters, returns) in [
        (
            TOKENS_NATIVE_KT,
            "tokenMint",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "ByteArray?",
                "Long",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Array<String?>?",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenBurn",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "Long",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Array<String?>?",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenTransfer",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "ByteArray",
                "Long",
                "String?",
                "Int",
                "Long",
                "Array<String?>?",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenFreeze",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "ByteArray",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenUnfreeze",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "ByteArray",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenDestroyFrozenFunds",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "ByteArray",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenPause",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenResume",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenSetPrice",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "Long",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenPurchase",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "Long",
                "Long",
                "Int",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenClaim",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "Int",
                "String?",
                "Int",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            TOKENS_NATIVE_KT,
            "tokenUpdateConfigAndRefresh",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "Int",
                "String",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Int",
                "Long",
                "Array<String?>?",
            ]),
            "String?",
        ),
        (
            TOKEN_PRICE_TIERS_NATIVE_KT,
            "setPriceTiers",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "LongArray",
                "LongArray",
                "String?",
                "Int",
                "Int",
                "ByteArray?",
                "Boolean",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
    ] {
        assert_eq!(
            kotlin_signature_in(kotlin, name),
            (parameters, returns.to_string()),
            "{name}"
        );
    }
}

/// The document and contract writes all return a value, so each takes the evidence's slot last.
#[test]
fn should_declare_the_document_and_contract_writes_as_the_exports_take_them() {
    for (kotlin, name, parameters, returns) in [
        (
            TRANSACTIONS_NATIVE_KT,
            "documentPurchase",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentSetPrice",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentCreate",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "String",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentReplace",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "String",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentDelete",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "Long",
                "Array<String?>?",
            ]),
            "ByteArray",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentEraseAndObserve",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentTransfer",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "ByteArray",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            IDENTITY_NATIVE_KT,
            "createDataContract",
            types(&[
                "Long",
                "ByteArray",
                "String",
                "String?",
                "String?",
                "String?",
                "String?",
                "String?",
                "Long",
                "Array<String?>?",
            ]),
            "ByteArray",
        ),
        (
            IDENTITY_NATIVE_KT,
            "updateDataContractAtReviewedVersion",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "String?",
                "String?",
                "String?",
                "String?",
                "String?",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "ByteArray",
        ),
        (
            CONTRACT_MODERATION_NATIVE_KT,
            "feeClaim",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
    ] {
        assert_eq!(
            kotlin_signature_in(kotlin, name),
            (parameters, returns.to_string()),
            "{name}"
        );
    }
}

/// The two writes whose evidence form no SwiftExampleApp caller reaches keep their
/// declarations: no flag, no slot.
#[test]
fn should_leave_the_document_and_app_writes_that_wait_on_the_bridging_rule_as_they_were() {
    for (kotlin, name, parameters, returns) in [
        (
            TRANSACTIONS_NATIVE_KT,
            "documentDeleteByValues",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "String",
                "Long",
            ]),
            "ByteArray",
        ),
        (
            APP_TRANSITION_NATIVE_KT,
            "submit",
            types(&["Long", "ByteArray", "Boolean"]),
            "ByteArray",
        ),
    ] {
        assert_eq!(
            kotlin_signature_in(kotlin, name),
            (parameters, returns.to_string()),
            "{name}"
        );
    }
}
