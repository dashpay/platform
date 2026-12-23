//! JNI export turning a bech32m platform address string into the address's
//! storage bytes (`dash_sdk_decode_platform_address`, Swift
//! `PlatformAddressText.storageBytes(fromBech32m:)`).
//!
//! The export reads the Java string and hands it to the C function, which
//! parses it with rs-dpp's `PlatformAddress::from_bech32m_string`: the HRP,
//! the checksum, the type byte and the hash length are Rust's to judge.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.PlatformAddressTextNative`.

use crate::results::unwrap_binary;
use crate::support::{guard, read_jcstring, throw_sdk_exception, JCStringError};
use jni::objects::{JClass, JString};
use jni::sys::jbyteArray;
use jni::JNIEnv;
use rs_sdk_ffi::dash_sdk_decode_platform_address;
use std::ptr;

/// The storage bytes of the platform address `address` spells in bech32m, of
/// any type: the storage type byte then the hash, 21 bytes for P2PKH or P2SH
/// and 33 for P2PQKH or P2PQSH. Either HRP (`dash`, `tdash`) is accepted.
/// Null after throwing: code 1 for a null string, one with an interior NUL or
/// one that cannot be read, and the rs-sdk-ffi code (1, with Rust's reason)
/// for a string that is not a platform address.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_PlatformAddressTextNative_storageBytes(
    mut env: JNIEnv,
    _class: JClass,
    address: JString,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if address.is_null() {
            throw_sdk_exception(env, 1, "address was null");
            return ptr::null_mut();
        }
        let text = match read_jcstring(env, &address) {
            Ok(text) => text,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "address contained an interior NUL");
                return ptr::null_mut();
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("address {e}"));
                return ptr::null_mut();
            }
        };
        // SAFETY: `text` is a NUL-terminated C string that outlives the call.
        let result = unsafe { dash_sdk_decode_platform_address(text.as_ptr()) };
        unsafe { unwrap_binary(env, result) }
            .map(|array| array.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}
