//! How DashPay payment history reaches the Kotlin store.
//!
//! Rust writes every row, on its own when a payment changes and again when the host asks for a
//! refresh, so a write is always in order with the chain forks that take a confirmation back.

use crate::dpns_marketplace::read_id32;
use crate::persistence::{cstr, cstr_opt, id32, slice_or_fail, with_bridge};
use crate::support::{guard, take_pwffi_error};
use jni::objects::{JByteArray, JClass, JValue};
use jni::sys::jlong;
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    platform_wallet_store_dashpay_payments_again, DashpayPaymentPersistEntryFFI,
};
use std::ffi::c_void;

/// `onPersistDashpayPayment(walletId, ownerId, counterpartyId, amountDuffs, direction, status,
/// txid, memo)`.
pub(crate) const PERSIST_DASHPAY_PAYMENT_DESCRIPTOR: &str =
    "([B[B[BJIILjava/lang/String;Ljava/lang/String;)I";

/// The payments slot (see `on_persist_dashpay_payments_fn`), one call per payment.
pub(crate) unsafe extern "C" fn tramp_persist_dashpay_payments(
    context: *mut c_void,
    wallet_id: *const u8,
    entries: *const DashpayPaymentPersistEntryFFI,
    count: usize,
) -> i32 {
    with_bridge(context, |env, bridge| {
        let wid = id32(env, wallet_id)?;
        for entry in slice_or_fail(entries, count)? {
            // A frame per payment: a long history must not pile up local refs.
            let code = env.with_local_frame(8, |env| {
                let owner = env.byte_array_from_slice(&entry.owner_identity_id)?;
                let counterparty = env.byte_array_from_slice(&entry.counterparty_id)?;
                let txid = cstr(env, entry.txid)?;
                let memo = cstr_opt(env, entry.memo)?;
                env.call_method(
                    bridge,
                    "onPersistDashpayPayment",
                    PERSIST_DASHPAY_PAYMENT_DESCRIPTOR,
                    &[
                        (&wid).into(),
                        (&owner).into(),
                        (&counterparty).into(),
                        JValue::Long(entry.amount_duffs as i64),
                        JValue::Int(entry.direction_raw.into()),
                        JValue::Int(entry.status_raw.into()),
                        (&txid).into(),
                        (&memo).into(),
                    ],
                )?
                .i()
            })?;
            if code != 0 {
                return Ok(code);
            }
        }
        Ok(0)
    })
}

/// `DashpayNative.storeDashPayPaymentsAgain`: `platform_wallet_store_dashpay_payments_again`. The
/// round runs before this returns, and its callbacks reach the bridge from another thread.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_storeDashPayPaymentsAgain(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
) {
    guard(&mut env, (), |env| {
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return;
        };
        // SAFETY: `identity` holds the 32 bytes the call reads.
        let result = unsafe {
            platform_wallet_store_dashpay_payments_again(wallet_handle as Handle, identity.as_ptr())
        };
        take_pwffi_error(env, result);
    })
}

#[cfg(test)]
mod tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    /// JNI binds the export by its name alone, so a drifted declaration would hand it wrong values.
    #[test]
    fn should_declare_the_refresh_as_the_export_takes_it() {
        let kotlin = include_str!(
            "../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/DashpayNative.kt"
        );
        assert_eq!(
            kotlin_signature_in(kotlin, "storeDashPayPaymentsAgain"),
            (
                vec!["Long".to_string(), "ByteArray".to_string()],
                "Unit".to_string()
            )
        );
    }
}
