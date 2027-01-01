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
const FUNDING_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/FundingNative.kt"
));
const SHIELD_P2PQKH_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ShieldP2pqkhNative.kt"
));
const SHIELDED_TOKEN_PURCHASE_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ShieldedTokenPurchaseNative.kt"
));
const SHIELDED_TOKEN_POOL_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ShieldedTokenPoolNative.kt"
));
const WALLET_DRAIN_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/WalletDrainNative.kt"
));
const WALLET_MANAGER_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/WalletManagerNative.kt"
));
const P2PQKH_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/P2pqkhNative.kt"
));
const PLATFORM_ADDRESS_AMOUNTS_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/PlatformAddressAmountsNative.kt"
));
const CONTRACT_FEE_SHARES_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ContractFeeSharesNative.kt"
));
const DECISION_PROPOSALS_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/DecisionProposalsNative.kt"
));
const MULTIPLE_CHOICE_PROPOSALS_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/MultipleChoiceProposalsNative.kt"
));
const DPNS_MARKETPLACE_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/DpnsMarketplaceNative.kt"
));
const DPNS_GIVE_UP_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/DpnsGiveUpNative.kt"
));
const MASTERNODE_VOTE_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/MasternodeVoteNative.kt"
));
const MASTERNODES_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/MasternodesNative.kt"
));
const TRACKED_MASTERNODES_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/TrackedMasternodesNative.kt"
));
const IDENTITY_KEY_LIMITS_NATIVE_KT: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/IdentityKeyLimitsNative.kt"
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
            "documentPurchaseV2",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "Long",
                "String?",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentSetPriceV2",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "Long",
                "String?",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentCreateV2",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "String",
                "Long",
                "String?",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentReplaceV2",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "String",
                "String?",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "documentDeleteV2",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "String?",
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
            "documentTransferV2",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "ByteArray",
                "String?",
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
            "documentDeleteByValuesV2",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "String",
                "String?",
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

/// The part 3a writes: key updates, DPNS, the marketplace, proposals, moderation,
/// masternode writes and fee shares. The two that return nothing take the flag and return
/// the evidence; the others keep their value and take the evidence's slot last.
#[test]
fn should_declare_the_key_dpns_proposal_moderation_masternode_and_fee_share_writes_as_the_exports_take_them(
) {
    for (kotlin, name, parameters, returns) in [
        (
            CONTRACT_MODERATION_NATIVE_KT,
            "userModerate",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "ByteArray",
                "Int",
                "Boolean",
                "Long",
                "String",
                "ByteArray?",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            CONTRACT_MODERATION_NATIVE_KT,
            "documentDelete",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "String",
                "ByteArray?",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            CONTRACT_MODERATION_NATIVE_KT,
            "documentRestore",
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
            CONTRACT_MODERATION_NATIVE_KT,
            "documentChangeFields",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "String",
                "String",
                "ByteArray?",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            CONTRACT_MODERATION_NATIVE_KT,
            "documentProposeSettledDeletion",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "String",
                "ByteArray?",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            CONTRACT_MODERATION_NATIVE_KT,
            "teamActionApprove",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "ByteArray",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            CONTRACT_FEE_SHARES_NATIVE_KT,
            "transfer",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "ByteArray",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            CONTRACT_FEE_SHARES_NATIVE_KT,
            "offer",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Long",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            CONTRACT_FEE_SHARES_NATIVE_KT,
            "withdrawOffer",
            types(&["Long", "ByteArray", "ByteArray", "Long", "Array<String?>?"]),
            "String",
        ),
        (
            CONTRACT_FEE_SHARES_NATIVE_KT,
            "purchase",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "ByteArray",
                "Long",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            DECISION_PROPOSALS_NATIVE_KT,
            "create",
            types(&[
                "Long",
                "ByteArray",
                "String",
                "String",
                "String?",
                "Int",
                "Int",
                "Long",
                "Long",
                "ByteArray",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            DECISION_PROPOSALS_NATIVE_KT,
            "edit",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String?",
                "String?",
                "String?",
                "Boolean",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            MULTIPLE_CHOICE_PROPOSALS_NATIVE_KT,
            "create",
            types(&[
                "Long",
                "ByteArray",
                "String",
                "ByteArray?",
                "ByteArray?",
                "String?",
                "String?",
                "Boolean",
                "Long",
                "ByteArray",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            MULTIPLE_CHOICE_PROPOSALS_NATIVE_KT,
            "edit",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String?",
                "ByteArray?",
                "ByteArray?",
                "String?",
                "Boolean",
                "String?",
                "Boolean",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            MULTIPLE_CHOICE_PROPOSALS_NATIVE_KT,
            "enterChoice",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "String?",
                "Long",
                "ByteArray",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            DPNS_MARKETPLACE_NATIVE_KT,
            "setPrice",
            types(&[
                "Long",
                "ByteArray",
                "String",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            DPNS_MARKETPLACE_NATIVE_KT,
            "delist",
            types(&["Long", "ByteArray", "String", "Long", "Array<String?>?"]),
            "String",
        ),
        (
            DPNS_MARKETPLACE_NATIVE_KT,
            "transfer",
            types(&[
                "Long",
                "ByteArray",
                "String",
                "ByteArray",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            DPNS_MARKETPLACE_NATIVE_KT,
            "purchase",
            types(&[
                "Long",
                "ByteArray",
                "String",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            DPNS_GIVE_UP_NATIVE_KT,
            "giveUp",
            types(&[
                "Long",
                "ByteArray",
                "String",
                "ByteArray",
                "Int",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            MASTERNODE_VOTE_NATIVE_KT,
            "castContestedResourceVote",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "String",
                "String",
                "String",
                "Int",
                "String?",
                "Boolean",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "Long",
        ),
        (
            MASTERNODES_NATIVE_KT,
            "withdraw",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Long",
                "Boolean",
                "String?",
                "Boolean",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "Long",
        ),
        (
            TRACKED_MASTERNODES_NATIVE_KT,
            "withdraw",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "ByteArray",
                "String?",
                "Array<String?>?",
            ]),
            "Long",
        ),
        (
            IDENTITY_NATIVE_KT,
            "registerDpnsName",
            types(&[
                "Long",
                "ByteArray",
                "String",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "String",
        ),
        (
            IDENTITY_KEY_LIMITS_NATIVE_KT,
            "updateKeyLimitsAsReviewed",
            types(&["Long", "ByteArray", "Int", "LongArray", "Long", "Boolean"]),
            "String?",
        ),
        (
            TRANSACTIONS_NATIVE_KT,
            "updateIdentity",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "IntArray",
                "Long",
                "IntArray",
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

/// The direct key limits update has no SwiftExampleApp caller (the app calls only the
/// reviewed form), so its evidence form waits on the bridging rule: no flag, no slot.
#[test]
fn should_leave_the_direct_key_limits_update_as_it_was() {
    assert_eq!(
        kotlin_signature_in(TRANSACTIONS_NATIVE_KT, "updateIdentityKeyLimits"),
        (
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Boolean",
                "Long",
                "Boolean",
                "Long",
                "Long"
            ]),
            "Unit".to_string()
        ),
    );
}

/// The Platform address writes whose evidence form SwiftExampleApp reaches: the fundings and
/// resume to typed destinations of this wallet, the resume to recorded recipients, the refund of
/// an unpayable external funding and the withdrawal within a fee limit. Each keeps its changeset
/// and takes the evidence's slot last.
#[test]
fn should_declare_the_platform_address_writes_as_the_exports_take_them() {
    for (kotlin, name, parameters, returns) in [
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletFundFromAssetLockTyped",
            types(&[
                "Long",
                "Long",
                "Boolean",
                "Long",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletResumeFundFromAssetLockTyped",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletResumeFundFromAssetLockToRecordedRecipients",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletRefundUnpayableExternalFunding",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "ByteArray",
        ),
        (
            P2PQKH_NATIVE_KT,
            "withdrawWithinFeeLimit",
            types(&[
                "Long",
                "Int",
                "String",
                "Int",
                "Long",
                "Long",
                "Long",
                "Array<String?>?",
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

/// The Platform address writes whose evidence form no SwiftExampleApp caller reaches keep their
/// declarations, no slot, and their JNI exports call the plain C form.
#[test]
fn should_leave_the_platform_address_writes_that_wait_on_the_bridging_rule_as_they_were() {
    for (kotlin, name, parameters, returns) in [
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletPlatformAddressTransfer",
            types(&["Long", "Int", "ByteArray", "Long"]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletPlatformAddressTransferTyped",
            types(&["Long", "Int", "ByteArray", "Long"]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletPlatformAddressWithdraw",
            types(&["Long", "Int", "String", "Int", "Long"]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletPlatformAddressWithdrawExplicit",
            types(&["Long", "Int", "ByteArray", "String", "Int", "Long"]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletFundFromAssetLock",
            types(&[
                "Long",
                "Long",
                "Boolean",
                "Long",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
            ]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletResumeFundFromAssetLock",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
            ]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletFundFromAssetLockExternal",
            types(&[
                "Long",
                "Long",
                "Boolean",
                "Long",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "AssetLockBuiltBridge?",
            ]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletResumeFundFromAssetLockExternal",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
            ]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletFundFromAssetLockExternalTyped",
            types(&[
                "Long",
                "Long",
                "Boolean",
                "Long",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "AssetLockBuiltBridge?",
            ]),
            "ByteArray",
        ),
        (
            WALLET_MANAGER_NATIVE_KT,
            "walletResumeFundFromAssetLockExternalTyped",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "Long",
            ]),
            "ByteArray",
        ),
        (
            P2PQKH_NATIVE_KT,
            "transfer",
            types(&["Long", "Int", "ByteArray?", "ByteArray", "Long", "Long"]),
            "ByteArray",
        ),
        (
            P2PQKH_NATIVE_KT,
            "withdraw",
            types(&["Long", "Int", "ByteArray?", "String", "Int", "Long", "Long"]),
            "ByteArray",
        ),
        (
            P2PQKH_NATIVE_KT,
            "withdrawAmount",
            types(&["Long", "Int", "Long", "String", "Int", "Long", "Long"]),
            "ByteArray",
        ),
        (
            PLATFORM_ADDRESS_AMOUNTS_NATIVE_KT,
            "withdrawAmount",
            types(&["Long", "Int", "Long", "String", "Int", "Long"]),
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

/// The shielded spends and shields whose evidence form SwiftExampleApp reaches. Those that return
/// nothing take the flag and return the evidence; the shield from an identity and the identity
/// create keep their value and take the evidence's slot last.
#[test]
fn should_declare_the_shielded_writes_as_the_exports_take_them() {
    for (kotlin, name, parameters, returns) in [
        (
            FUNDING_NATIVE_KT,
            "shieldedTransfer",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "ByteArray",
                "Long",
                "String?",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedTransferWithPlan",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "ByteArray",
                "Long",
                "String?",
                "ByteArray",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedUnshield",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "String",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedIdentityTopUpFromPool",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "ByteArray",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedWithdraw",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "String",
                "Long",
                "Int",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "sendShieldedTip",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "ByteArray?",
                "Int",
                "String",
                "ByteArray",
                "ByteArray",
                "ByteArray?",
                "Long",
                "String?",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedShieldFromIdentity",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "Array<String?>?",
            ]),
            "Long",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedIdentityCreateFromPool",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "ByteArray",
                "Long",
                "Array<String?>?",
            ]),
            "ByteArray",
        ),
        (
            SHIELD_P2PQKH_NATIVE_KT,
            "shield",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Int",
                "Long",
                "Boolean",
                "Long",
                "Long",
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

/// The shielded writes whose evidence form no SwiftExampleApp caller reaches keep their
/// declarations, no flag and no slot, and their JNI exports call the plain C form.
#[test]
fn should_leave_the_shielded_writes_that_wait_on_the_bridging_rule_as_they_were() {
    for (kotlin, name, parameters, returns) in [
        (
            FUNDING_NATIVE_KT,
            "shieldedUnshieldWithPlan",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "String",
                "Long",
                "ByteArray",
            ]),
            "Unit",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedIdentityTopUpFromPoolWithPlan",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "ByteArray",
                "Long",
                "ByteArray",
            ]),
            "Unit",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedWithdrawWithPlan",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "String",
                "Long",
                "Int",
                "ByteArray",
            ]),
            "Unit",
        ),
        (
            FUNDING_NATIVE_KT,
            "sendShieldedTipWithPlan",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "ByteArray?",
                "Int",
                "String",
                "ByteArray",
                "ByteArray",
                "ByteArray?",
                "Long",
                "String?",
                "ByteArray",
            ]),
            "Unit",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedShield",
            types(&["Long", "ByteArray", "Int", "Int", "Long", "Long"]),
            "Unit",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedShieldToRecipient",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Int",
                "ByteArray",
                "Long",
                "String?",
                "Long",
            ]),
            "Unit",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedShieldFromIdentityToRecipient",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "ByteArray",
                "ByteArray",
                "Long",
                "String?",
                "Long",
            ]),
            "Long",
        ),
    ] {
        assert_eq!(
            kotlin_signature_in(kotlin, name),
            (parameters, returns.to_string()),
            "{name}"
        );
    }
}

/// The token pool writes paid from the credit pool and the writes that hold an asset lock, whose
/// evidence form SwiftExampleApp reaches. The ones that return nothing take the flag and return
/// the evidence; the wallet drain keeps its packed outcome and takes the evidence's slot last,
/// under a new name, so a library that does not match fails at link time. The identity-signed
/// token writes are pinned in `shielded_token_identity.rs`.
#[test]
fn should_declare_the_token_pool_and_asset_lock_writes_as_the_exports_take_them() {
    for (kotlin, name, parameters, returns) in [
        (
            SHIELDED_TOKEN_PURCHASE_NATIVE_KT,
            "purchaseFromPoolV2",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "ByteArray",
                "Int",
                "Long",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            SHIELDED_TOKEN_POOL_NATIVE_KT,
            "transferV2",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "ByteArray",
                "Int",
                "ByteArray",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            SHIELDED_TOKEN_POOL_NATIVE_KT,
            "unshieldV2",
            types(&[
                "Long",
                "ByteArray",
                "Long",
                "Int",
                "ByteArray",
                "Int",
                "ByteArray",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedFundFromAssetLockV2",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Long",
                "ByteArray",
                "ByteArray?",
                "Long",
                "AssetLockBuiltBridge?",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedResumeFundFromAssetLockV2",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "ByteArray",
                "ByteArray?",
                "Long",
                "Boolean",
            ]),
            "String?",
        ),
        (
            FUNDING_NATIVE_KT,
            "shieldedSeedPoolNotesV2",
            types(&[
                "Long",
                "ByteArray",
                "Int",
                "Long",
                "Int",
                "Long",
                "SeedPoolProgressBridge?",
                "Boolean",
            ]),
            "String?",
        ),
        (
            WALLET_DRAIN_NATIVE_KT,
            "fundFromWalletDrainV6",
            types(&[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "ByteArray",
                "Long",
                "Long",
                "Long",
                "Array<String?>?",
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

/// The CoinJoin drain shield, whose evidence form no SwiftExampleApp caller reaches, keeps its
/// declaration, no flag, and its JNI export calls the plain C form.
#[test]
fn should_leave_the_coinjoin_drain_shield_as_it_was() {
    assert_eq!(
        kotlin_signature_in(FUNDING_NATIVE_KT, "shieldedFundFromCoinJoinDrain"),
        (
            types(&["Long", "ByteArray", "Int", "ByteArray", "Long"]),
            "Unit".to_string()
        )
    );
}
