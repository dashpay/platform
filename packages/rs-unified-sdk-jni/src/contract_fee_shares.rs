//! JNI exports for the fee shares of a data contract (protocol version 16): the four reads
//! (one identity's holding, a page of holders, a page of open offers, one seller's offer) and
//! the four wallet writes (transfer shares, offer them for sale, withdraw the offer, buy from
//! an offer).
//!
//! Each export marshals ONE C function: a read one of rs-sdk-ffi's
//! `dash_sdk_contract_get_fee_share_*`, a write one of platform-wallet-ffi's
//! `platform_wallet_contract_fee_share_*`. It reads the JVM arguments, calls the C function,
//! copies the JSON it wrote into a JVM string and frees the Rust string.
//!
//! rs-sdk, the wallet and Platform decide everything: the page caps, the signing key, the
//! number of shares and the price a transition may name, and what a refusal is. A JVM value
//! the C type cannot hold (an id that is not 32 bytes, a number of shares outside `u32`, a
//! string holding a NUL) throws code 1 (`InvalidParameter`) before any C call. Every number
//! the C type does hold is passed as it is: 0 shares and a price of 0 are dpp's to refuse.
//!
//! # 64-bit numbers
//!
//! A price is an unsigned 64-bit amount of credits and crosses as its two's-complement
//! `long`, as a time does in `contract_moderation_wallet`: Kotlin passes `ULong.toLong()`. A
//! number of shares is an unsigned 32-bit number and crosses as a `long` that must fit it.
//!
//! A write is sent once the C function returned success, so an output that cannot reach
//! Kotlin throws the handback failure (Rust's payment class) rather than a plain error.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.ContractFeeSharesNative`.

use crate::contract_moderation::{limit_ptr, read_limit};
use crate::contract_moderation_wallet::{paid_output, read_signer};
use crate::decision_proposals::{
    c_ptr, read_cstring, read_fixed_bytes, read_optional_cstring, string_or_null, to_unsigned,
};
use crate::support::guard;
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    platform_wallet_contract_fee_share_offer_with_wait_result,
    platform_wallet_contract_fee_share_purchase_with_wait_result,
    platform_wallet_contract_fee_share_transfer_with_wait_result,
    platform_wallet_contract_fee_share_withdraw_offer_with_wait_result,
};
use rs_sdk_ffi::{
    dash_sdk_contract_get_fee_share_holders, dash_sdk_contract_get_fee_share_holding,
    dash_sdk_contract_get_fee_share_offer, dash_sdk_contract_get_fee_share_offers, SDKHandle,
};
use std::os::raw::c_char;
use std::ptr;

/// What one identity holds of a contract's fee shares, with the owner pot's credits and what
/// was paid out (`dash_sdk_contract_get_fee_share_holding`), as its JSON object; null when
/// rs-sdk returns none, and after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractFeeSharesNative_getHolding(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    identity_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_cstring(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        unsafe {
            let result = dash_sdk_contract_get_fee_share_holding(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                identity.as_ptr(),
            );
            string_or_null(env, result)
        }
    })
}

/// One page of the holders of a contract's fee shares, in identity id order
/// (`dash_sdk_contract_get_fee_share_holders`), as its JSON object; null after throwing.
/// `startAfter` is null for the first page, and `limit` is `NO_LIMIT` for the page cap of the
/// network queried.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractFeeSharesNative_getHolders(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    start_after: JString,
    limit: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(start_after) = read_optional_cstring(env, &start_after, "startAfter") else {
            return ptr::null_mut();
        };
        let Some(limit) = read_limit(env, limit) else {
            return ptr::null_mut();
        };
        unsafe {
            let result = dash_sdk_contract_get_fee_share_holders(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                c_ptr(&start_after),
                limit_ptr(&limit),
            );
            string_or_null(env, result)
        }
    })
}

/// One page of the open offers of a contract's fee shares, in seller id order
/// (`dash_sdk_contract_get_fee_share_offers`), as its JSON object; null after throwing.
/// `startAfter` is null for the first page, and `limit` is `NO_LIMIT` for the page cap of the
/// network queried.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractFeeSharesNative_getOffers(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    start_after: JString,
    limit: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(start_after) = read_optional_cstring(env, &start_after, "startAfter") else {
            return ptr::null_mut();
        };
        let Some(limit) = read_limit(env, limit) else {
            return ptr::null_mut();
        };
        unsafe {
            let result = dash_sdk_contract_get_fee_share_offers(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                c_ptr(&start_after),
                limit_ptr(&limit),
            );
            string_or_null(env, result)
        }
    })
}

/// The offer one identity has open of a contract's fee shares
/// (`dash_sdk_contract_get_fee_share_offer`), as its JSON object; null when the seller has
/// none, and after throwing.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractFeeSharesNative_getOffer(
    mut env: JNIEnv,
    _class: JClass,
    sdk: jlong,
    contract_id: JString,
    seller_id: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(seller) = read_cstring(env, &seller_id, "sellerId") else {
            return ptr::null_mut();
        };
        unsafe {
            let result = dash_sdk_contract_get_fee_share_offer(
                sdk as *const SDKHandle,
                contract.as_ptr(),
                seller.as_ptr(),
            );
            string_or_null(env, result)
        }
    })
}

/// Hand `shares` of the fee shares `senderIdentityId` holds of `contractId` to
/// `recipientIdentityId` (`platform_wallet_contract_fee_share_transfer`):
/// `{"contractId", "senderId", "senderHolding", "senderOffer", "recipientId",
/// "recipientHolding"}`.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractFeeSharesNative_transfer(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    sender_identity_id: JByteArray,
    contract_id: JByteArray,
    recipient_identity_id: JByteArray,
    shares: jlong,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(sender) = read_fixed_bytes::<32>(env, &sender_identity_id, "senderIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(recipient) =
            read_fixed_bytes::<32>(env, &recipient_identity_id, "recipientIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(shares) = to_unsigned::<u32>(env, shares, "shares") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_fee_share_transfer_with_wait_result(
                wallet_handle as Handle,
                sender.as_ptr(),
                contract.as_ptr(),
                recipient.as_ptr(),
                shares,
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_fee_share_transfer",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

/// Offer `shares` of the fee shares `sellerIdentityId` holds of `contractId` for sale at
/// `pricePerShare` credits each (`platform_wallet_contract_fee_share_offer`):
/// `{"contractId", "sellerId", "offer"}`. `pricePerShare` is the unsigned 64-bit amount as
/// its two's-complement `long`.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractFeeSharesNative_offer(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    seller_identity_id: JByteArray,
    contract_id: JByteArray,
    shares: jlong,
    price_per_share: jlong,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(seller) = read_fixed_bytes::<32>(env, &seller_identity_id, "sellerIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(shares) = to_unsigned::<u32>(env, shares, "shares") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_fee_share_offer_with_wait_result(
                wallet_handle as Handle,
                seller.as_ptr(),
                contract.as_ptr(),
                shares,
                price_per_share as u64,
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_fee_share_offer",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

/// Withdraw the offer `sellerIdentityId` has of the fee shares of `contractId`
/// (`platform_wallet_contract_fee_share_withdraw_offer`):
/// `{"contractId", "sellerId", "offer"}`.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractFeeSharesNative_withdrawOffer(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    seller_identity_id: JByteArray,
    contract_id: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(seller) = read_fixed_bytes::<32>(env, &seller_identity_id, "sellerIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_fee_share_withdraw_offer_with_wait_result(
                wallet_handle as Handle,
                seller.as_ptr(),
                contract.as_ptr(),
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_fee_share_withdraw_offer",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

/// Buy `shares` of the fee shares `sellerIdentityId` offers of `contractId`, for
/// `buyerIdentityId` and for at most `totalAgreedPrice` credits in all
/// (`platform_wallet_contract_fee_share_purchase`): `{"contractId", "buyerId",
/// "buyerHolding", "buyerBalance", "sellerId", "sellerHolding", "sellerOffer",
/// "sellerBalance"}`. `totalAgreedPrice` is the caller's own limit, the unsigned 64-bit
/// amount as its two's-complement `long`, passed on as it is.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractFeeSharesNative_purchase(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    buyer_identity_id: JByteArray,
    contract_id: JByteArray,
    seller_identity_id: JByteArray,
    shares: jlong,
    total_agreed_price: jlong,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(buyer) = read_fixed_bytes::<32>(env, &buyer_identity_id, "buyerIdentityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(seller) = read_fixed_bytes::<32>(env, &seller_identity_id, "sellerIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(shares) = to_unsigned::<u32>(env, shares, "shares") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_fee_share_purchase_with_wait_result(
                wallet_handle as Handle,
                buyer.as_ptr(),
                contract.as_ptr(),
                seller.as_ptr(),
                shares,
                total_agreed_price as u64,
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_fee_share_purchase",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    const CONTRACT_FEE_SHARES_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ContractFeeSharesNative.kt"
    ));

    fn assert_declared(name: &str, parameters: &[&str], returns: &str) {
        assert_eq!(
            kotlin_signature_in(CONTRACT_FEE_SHARES_NATIVE_KT, name),
            (
                parameters.iter().map(|kind| kind.to_string()).collect(),
                returns.to_string()
            ),
            "the Kotlin declaration of {name}"
        );
    }

    /// JNI binds an export by its name alone: a Kotlin declaration whose parameters drifted
    /// from the export's would hand it the wrong JVM values at run time, which only an
    /// instrumented test would catch.
    #[test]
    fn should_declare_the_reads_as_the_exports_take_them() {
        assert_declared("getHolding", &["Long", "String", "String"], "String?");
        assert_declared("getOffer", &["Long", "String", "String"], "String?");
        for page in ["getHolders", "getOffers"] {
            assert_declared(page, &["Long", "String", "String?", "Long"], "String?");
        }
    }

    #[test]
    fn should_declare_the_writes_as_the_exports_take_them() {
        assert_declared(
            "transfer",
            &[
                "Long",            // wallet_handle
                "ByteArray",       // sender_identity_id
                "ByteArray",       // contract_id
                "ByteArray",       // recipient_identity_id
                "Long",            // shares
                "Long",            // signer_handle
                "Array<String?>?", // wait_result_out,
            ],
            "String",
        );
        assert_declared(
            "offer",
            &[
                "Long",            // wallet_handle
                "ByteArray",       // seller_identity_id
                "ByteArray",       // contract_id
                "Long",            // shares
                "Long",            // price_per_share
                "Long",            // signer_handle
                "Array<String?>?", // wait_result_out,
            ],
            "String",
        );
        assert_declared(
            "withdrawOffer",
            &["Long", "ByteArray", "ByteArray", "Long", "Array<String?>?"],
            "String",
        );
        assert_declared(
            "purchase",
            &[
                "Long",            // wallet_handle
                "ByteArray",       // buyer_identity_id
                "ByteArray",       // contract_id
                "ByteArray",       // seller_identity_id
                "Long",            // shares
                "Long",            // total_agreed_price
                "Long",            // signer_handle
                "Array<String?>?", // wait_result_out,
            ],
            "String",
        );
    }
}
