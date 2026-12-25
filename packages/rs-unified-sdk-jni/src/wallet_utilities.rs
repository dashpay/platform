//! JNI bridge for the wallet utilities the Swift SDK has and the Kotlin SDK
//! lacked (dashpay/platform#7236): mnemonic and Core address validation, an
//! account's extended public key as text, a provider key at an index, an
//! identity key derived at its wallet slot, and which identity key a typed
//! private key belongs to.
//!
//! Each export is a thin marshaler over the `extern "C"` function the Swift SDK
//! calls for the same operation, so both SDKs share one rule in Rust:
//!
//! * `mnemonicValidate` -> `platform_wallet_mnemonic_validate` (Swift `Mnemonic.validate`)
//! * `addressValidate` -> `platform_wallet_address_validate` (Swift `Address.validate`)
//! * `accountXpubToString` -> `platform_wallet_account_xpub_to_string`
//!   (Swift `PlatformWalletManager.accountExtendedPubKeyString(bytes:)`)
//! * `providerKeyAtIndex` -> `platform_wallet_provider_key_at_index`
//!   (Swift `ManagedPlatformWallet.providerKeyAtIndex(kind:index:includePrivate:storage:)`)
//! * `deriveIdentityKeyAtSlot` -> `dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`
//!   (Swift `ManagedPlatformWallet.deriveIdentityAuthKeyAtSlot(...)`)
//! * `identityPublicKeyIdForPrivateKey` -> `dash_sdk_identity_public_key_id_for_private_key`
//!   (Swift `KeyValidation.matchPrivateKeyToPublicKeys(privateKeyData:publicKeys:network:)`)
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.WalletUtilitiesNative`.

use crate::results::take_error;
use crate::support::{
    guard, net_from_ord, read_jcstring, read_jcstring_zeroizing, take_pwffi_error,
    throw_sdk_exception,
};
use jni::objects::{
    JByteArray, JClass, JIntArray, JLongArray, JObject, JObjectArray, JString, JValue,
};
use jni::sys::{jboolean, jint, jlong, jobject, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::derive_identity_key_of_type::DerivedIdentityKeyFFI;
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::provider_key_at_index::ProviderKeyAtIndexFFI;
use rs_sdk_ffi::{
    dash_sdk_identity_public_key_id_for_private_key, DashSDKIdentityPublicKeyCandidate,
    MnemonicResolverHandle,
};
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;
use zeroize::Zeroizing;

/// Constructor of `ProviderDerivedKeyNativeData`: index, public key hex, legacy
/// public key hex, node id hex, private key hex, address and private key WIF
/// (each optional string `null` when Rust wrote none).
const PROVIDER_KEY_CONSTRUCTOR: &str = "(ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V";

/// Constructor of `DerivedIdentityKeyNativeData`: private key, public key data,
/// 20-byte public key hash and derivation path.
const DERIVED_IDENTITY_KEY_CONSTRUCTOR: &str = "([B[B[BLjava/lang/String;)V";

/// Whether a `PlatformWalletFFIResult` is a success, freeing its message.
fn pwffi_succeeded(mut result: PlatformWalletFFIResult) -> bool {
    let ok = result.code == PlatformWalletFFIResultCode::Success;
    // SAFETY: `result` is a fresh result owned here; its message is freed once.
    unsafe { platform_wallet_ffi_result_free(&mut result) };
    ok
}

/// Whether `phrase` is a valid BIP-39 mnemonic in any supported language, as
/// `platform_wallet_mnemonic_validate` decides. Text holding a NUL character is
/// not valid (a C string would end at it). The phrase is read into a buffer
/// zeroed on drop. Never throws for an invalid phrase; a null reference throws.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletUtilitiesNative_mnemonicValidate(
    mut env: JNIEnv,
    _class: JClass,
    phrase: JString,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Ok(text) = read_jcstring_zeroizing(env, &phrase) else {
            return JNI_FALSE;
        };
        let result = unsafe {
            platform_wallet_ffi::mnemonic_words::platform_wallet_mnemonic_validate(
                text.as_ptr().cast::<c_char>(),
            )
        };
        if pwffi_succeeded(result) {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// Whether `address` is a Core address of the network `networkOrd`
/// (0 mainnet, 1 testnet, 2 devnet, 3 regtest), as
/// `platform_wallet_address_validate` decides. Text holding a NUL character is
/// not valid. Never throws for an invalid address; a null reference throws.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletUtilitiesNative_addressValidate(
    mut env: JNIEnv,
    _class: JClass,
    address: JString,
    network_ord: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Ok(text) = read_jcstring(env, &address) else {
            return JNI_FALSE;
        };
        let result = unsafe {
            platform_wallet_ffi::utils::platform_wallet_address_validate(
                text.as_ptr(),
                net_from_ord(network_ord),
            )
        };
        if pwffi_succeeded(result) {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// The text form (`xpub...` / `tpub...`) of an account's extended public key
/// bytes, as `platform_wallet_account_xpub_to_string` renders it. Null after
/// throwing: empty or malformed bytes carry Rust's reason.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletUtilitiesNative_accountXpubToString(
    mut env: JNIEnv,
    _class: JClass,
    bytes: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(data) = env.convert_byte_array(&bytes) else {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "extended public key byte[] was null/invalid");
            return ptr::null_mut();
        };
        let mut out: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::xpub_render::platform_wallet_account_xpub_to_string(
                data.as_ptr(),
                data.len(),
                &mut out,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe { platform_wallet_ffi::xpub_render::platform_wallet_free_string(out) };
            return ptr::null_mut();
        }
        if out.is_null() {
            throw_sdk_exception(env, 99, "the extended public key text was not returned");
            return ptr::null_mut();
        }
        let text = unsafe { CStr::from_ptr(out) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::xpub_render::platform_wallet_free_string(out) };
        env.new_string(text)
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// The cleared `ProviderKeyAtIndexFFI` the provider key call fills; its free
/// function does nothing to it.
fn empty_provider_key() -> ProviderKeyAtIndexFFI {
    ProviderKeyAtIndexFFI {
        index: 0,
        public_key_hex: ptr::null_mut(),
        legacy_public_key_hex: ptr::null_mut(),
        node_id_hex: ptr::null_mut(),
        private_key_hex: ptr::null_mut(),
        address: ptr::null_mut(),
        private_key_wif: ptr::null_mut(),
    }
}

/// A Java string of `ptr`, or a null reference when `ptr` is null.
fn optional_jstring<'local>(
    env: &mut JNIEnv<'local>,
    ptr: *const c_char,
) -> Result<JObject<'local>, jni::errors::Error> {
    if ptr.is_null() {
        return Ok(JObject::null());
    }
    let text = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    Ok(env.new_string(text)?.into())
}

/// The provider key of `kind` (the account type tag: 8 voting, 9 owner,
/// 10 operator BLS, 11 platform node Ed25519) at `index` of the wallet
/// `walletHandle`, as `platform_wallet_provider_key_at_index` derives it with
/// the mnemonic the resolver gives. With `includePrivate` the private forms are
/// returned too. A `kind` outside a byte or a negative `index` is refused here
/// before Rust runs. Returns a `ProviderDerivedKeyNativeData`; null after
/// throwing. The Rust struct is freed on every path (its private strings are
/// zeroized by the free).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletUtilitiesNative_providerKeyAtIndex(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    kind: jint,
    index: jint,
    include_private: jboolean,
) -> jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(kind) = u8::try_from(kind) else {
            throw_sdk_exception(env, 1, &format!("{kind} is no provider key kind"));
            return ptr::null_mut();
        };
        let Ok(index) = u32::try_from(index) else {
            throw_sdk_exception(env, 1, "index must be non-negative");
            return ptr::null_mut();
        };
        let mut out = empty_provider_key();
        let result = unsafe {
            platform_wallet_ffi::provider_key_at_index::platform_wallet_provider_key_at_index(
                wallet_handle as Handle,
                resolver_handle as *mut MnemonicResolverHandle,
                kind,
                index,
                include_private != 0,
                &mut out,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe {
                platform_wallet_ffi::provider_key_at_index::platform_wallet_provider_key_at_index_free(
                    &mut out,
                )
            };
            return ptr::null_mut();
        }
        let built = env.with_local_frame_returning_local(16, |env| {
            let public_key = optional_jstring(env, out.public_key_hex)?;
            let legacy = optional_jstring(env, out.legacy_public_key_hex)?;
            let node_id = optional_jstring(env, out.node_id_hex)?;
            let private_key = optional_jstring(env, out.private_key_hex)?;
            let address = optional_jstring(env, out.address)?;
            let wif = optional_jstring(env, out.private_key_wif)?;
            env.new_object(
                "org/dashfoundation/dashsdk/ffi/ProviderDerivedKeyNativeData",
                PROVIDER_KEY_CONSTRUCTOR,
                &[
                    JValue::Int(out.index as jint),
                    JValue::Object(&public_key),
                    JValue::Object(&legacy),
                    JValue::Object(&node_id),
                    JValue::Object(&private_key),
                    JValue::Object(&address),
                    JValue::Object(&wif),
                ],
            )
        });
        unsafe {
            platform_wallet_ffi::provider_key_at_index::platform_wallet_provider_key_at_index_free(
                &mut out,
            )
        };
        match built {
            Ok(object) => object.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "provider key marshalling failed");
                ptr::null_mut()
            }
        }
    })
}

/// The identity key of `keyType` the wallet `walletId` derives at
/// `(identityIndex, keyId)` on the network `networkOrd`, with the mnemonic the
/// resolver gives: `dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`,
/// the call the Swift SDK's `deriveIdentityAuthKeyAtSlot` makes. With
/// `expectedPublicKeyData` (non-null; an empty array is refused by Rust) the key
/// is returned only when it is that key, and otherwise Rust's `NotFound` is
/// thrown. Negative slot numbers and a key type outside a byte are refused here.
///
/// Returns a `DerivedIdentityKeyNativeData` (private key, public key data,
/// public key hash, derivation path); null after throwing. The Rust struct is
/// freed through the zeroizing `dash_sdk_derived_identity_key_free` on every
/// path; the private key is copied through a `Zeroizing` buffer, so the only
/// copy left is the JVM array, which the caller zeroes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletUtilitiesNative_deriveIdentityKeyAtSlot(
    mut env: JNIEnv,
    _class: JClass,
    network_ord: jint,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    key_type: jint,
    identity_index: jint,
    key_id: jint,
    expected_public_key_data: JByteArray,
) -> jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(identity_index) = u32::try_from(identity_index) else {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        };
        let Ok(key_id) = u32::try_from(key_id) else {
            throw_sdk_exception(env, 1, "keyId must be non-negative");
            return ptr::null_mut();
        };
        let Ok(key_type) = u8::try_from(key_type) else {
            throw_sdk_exception(env, 1, &format!("{key_type} is no identity key type"));
            return ptr::null_mut();
        };
        let wallet = match env.convert_byte_array(&wallet_id) {
            Ok(bytes) if bytes.len() == 32 => bytes,
            Ok(bytes) => {
                throw_sdk_exception(
                    env,
                    1,
                    &format!("walletId must be 32 bytes, got {}", bytes.len()),
                );
                return ptr::null_mut();
            }
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "walletId byte[] was null/invalid");
                return ptr::null_mut();
            }
        };
        let expected: Option<Vec<u8>> = if expected_public_key_data.is_null() {
            None
        } else {
            match env.convert_byte_array(&expected_public_key_data) {
                Ok(bytes) => Some(bytes),
                Err(_) => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 1, "expectedPublicKeyData byte[] was invalid");
                    return ptr::null_mut();
                }
            }
        };
        // An empty array keeps its non-null pointer, so Rust refuses
        // `(non-null, 0)` instead of skipping the check.
        let (expected_ptr, expected_len) = match &expected {
            Some(bytes) => (bytes.as_ptr(), bytes.len()),
            None => (ptr::null(), 0),
        };

        let mut key = DerivedIdentityKeyFFI::empty();
        let result = unsafe {
            platform_wallet_ffi::dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                net_from_ord(network_ord),
                wallet.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                key_type,
                identity_index,
                key_id,
                expected_ptr,
                expected_len,
                &mut key,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe { platform_wallet_ffi::dash_sdk_derived_identity_key_free(&mut key) };
            return ptr::null_mut();
        }
        if key.private_key.is_null()
            || key.private_key_len == 0
            || key.public_key_data.is_null()
            || key.public_key_data_len == 0
            || key.derivation_path.is_null()
        {
            unsafe { platform_wallet_ffi::dash_sdk_derived_identity_key_free(&mut key) };
            throw_sdk_exception(env, 99, "the identity key derive returned an empty key");
            return ptr::null_mut();
        }
        let private_key: Zeroizing<Vec<u8>> = Zeroizing::new(unsafe {
            std::slice::from_raw_parts(key.private_key, key.private_key_len).to_vec()
        });
        let public_key_data: Vec<u8> = unsafe {
            std::slice::from_raw_parts(key.public_key_data, key.public_key_data_len).to_vec()
        };
        let public_key_hash = key.public_key_hash;
        let derivation_path = unsafe { CStr::from_ptr(key.derivation_path) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::dash_sdk_derived_identity_key_free(&mut key) };

        let built = env.with_local_frame_returning_local(8, |env| {
            let private_array = env.byte_array_from_slice(&private_key)?;
            let public_array = env.byte_array_from_slice(&public_key_data)?;
            let hash_array = env.byte_array_from_slice(&public_key_hash)?;
            let path = env.new_string(&derivation_path)?;
            env.new_object(
                "org/dashfoundation/dashsdk/ffi/DerivedIdentityKeyNativeData",
                DERIVED_IDENTITY_KEY_CONSTRUCTOR,
                &[
                    JValue::Object(&private_array),
                    JValue::Object(&public_array),
                    JValue::Object(&hash_array),
                    JValue::Object(&path),
                ],
            )
        });
        match built {
            Ok(object) => object.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "derived identity key marshalling failed");
                ptr::null_mut()
            }
        }
    })
}

/// Lowercase hex of `bytes` in a buffer zeroed on drop, NUL-terminated for C.
fn private_key_hex_zeroizing(bytes: &[u8]) -> Zeroizing<Vec<u8>> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex: Zeroizing<Vec<u8>> = Zeroizing::new(Vec::with_capacity(bytes.len() * 2 + 1));
    for byte in bytes {
        hex.push(DIGITS[(byte >> 4) as usize]);
        hex.push(DIGITS[(byte & 0x0f) as usize]);
    }
    hex.push(0);
    hex
}

/// The parallel key arrays of `identityPublicKeyIdForPrivateKey`, copied out
/// of the JVM.
struct KeyArrays {
    ids: Vec<jint>,
    types: Vec<jint>,
    data: Vec<Vec<u8>>,
    disabled: Vec<jlong>,
}

/// Copy the four parallel key arrays, refusing arrays of different lengths.
/// The error is the message to throw; a JNI exception may be pending.
fn read_key_arrays(
    env: &mut JNIEnv,
    key_ids: &JIntArray,
    key_types: &JIntArray,
    key_data: &JObjectArray,
    disabled_at: &JLongArray,
) -> Result<KeyArrays, String> {
    let count = env
        .get_array_length(key_ids)
        .map_err(|_| "keyIds int[] was null/invalid".to_string())?
        .max(0) as usize;
    let types_len = env
        .get_array_length(key_types)
        .map_err(|_| "keyTypes int[] was null/invalid".to_string())?
        .max(0) as usize;
    let data_len = env
        .get_array_length(key_data)
        .map_err(|_| "keyData byte[][] was null/invalid".to_string())?
        .max(0) as usize;
    let disabled_len = env
        .get_array_length(disabled_at)
        .map_err(|_| "disabledAt long[] was null/invalid".to_string())?
        .max(0) as usize;
    if types_len != count || data_len != count || disabled_len != count {
        return Err(format!(
            "keyIds, keyTypes, keyData and disabledAt must have one entry per key, got {count}, {types_len}, {data_len} and {disabled_len}"
        ));
    }
    let mut ids = vec![0 as jint; count];
    env.get_int_array_region(key_ids, 0, &mut ids)
        .map_err(|_| "keyIds int[] was null/invalid".to_string())?;
    let mut types = vec![0 as jint; count];
    env.get_int_array_region(key_types, 0, &mut types)
        .map_err(|_| "keyTypes int[] was null/invalid".to_string())?;
    let mut disabled = vec![0 as jlong; count];
    env.get_long_array_region(disabled_at, 0, &mut disabled)
        .map_err(|_| "disabledAt long[] was null/invalid".to_string())?;
    let mut data = Vec::with_capacity(count);
    for index in 0..count {
        let element = env
            .get_object_array_element(key_data, index as i32)
            .map_err(|_| format!("keyData[{index}] was invalid"))?;
        let bytes = env
            .convert_byte_array(JByteArray::from(element))
            .map_err(|_| format!("keyData[{index}] was null/invalid"))?;
        data.push(bytes);
    }
    Ok(KeyArrays {
        ids,
        types,
        data,
        disabled,
    })
}

/// The id of the key among the identity keys described by `keyIds`,
/// `keyTypes`, `keyData` and `disabledAt` (parallel arrays, one entry per key;
/// `disabledAt` 0 for an enabled key) that `privateKey` belongs to on the
/// network `networkOrd`, or -1 when none does:
/// `dash_sdk_identity_public_key_id_for_private_key`, which picks an enabled key
/// first, then the lowest key id. A negative key id or `disabledAt`, a key type
/// outside a byte, or arrays of different lengths are refused here before Rust
/// runs. The private key crosses to C as hex in a buffer zeroed on drop; the
/// caller zeroes its own array. Throws (and returns -1) on a refusal.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_WalletUtilitiesNative_identityPublicKeyIdForPrivateKey(
    mut env: JNIEnv,
    _class: JClass,
    private_key: JByteArray,
    key_ids: JIntArray,
    key_types: JIntArray,
    key_data: JObjectArray,
    disabled_at: JLongArray,
    network_ord: jint,
) -> jlong {
    guard(&mut env, -1, |env| {
        let secret: Zeroizing<Vec<u8>> = match env.convert_byte_array(&private_key) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "privateKey byte[] was null/invalid");
                return -1;
            }
        };
        let read = read_key_arrays(env, &key_ids, &key_types, &key_data, &disabled_at);
        let KeyArrays {
            ids,
            types,
            data,
            disabled,
        } = match read {
            Ok(values) => values,
            Err(message) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &message);
                return -1;
            }
        };
        let mut candidates = Vec::with_capacity(ids.len());
        for index in 0..ids.len() {
            let Ok(id) = u32::try_from(ids[index]) else {
                throw_sdk_exception(env, 1, &format!("keyIds[{index}] must be non-negative"));
                return -1;
            };
            let Ok(key_type) = u8::try_from(types[index]) else {
                throw_sdk_exception(
                    env,
                    1,
                    &format!(
                        "keyTypes[{index}] = {} is no identity key type",
                        types[index]
                    ),
                );
                return -1;
            };
            let Ok(disabled_at) = u64::try_from(disabled[index]) else {
                throw_sdk_exception(env, 1, &format!("disabledAt[{index}] must be non-negative"));
                return -1;
            };
            candidates.push(DashSDKIdentityPublicKeyCandidate {
                id,
                key_type,
                data: if data[index].is_empty() {
                    ptr::null()
                } else {
                    data[index].as_ptr()
                },
                data_len: data[index].len(),
                disabled_at,
            });
        }
        let hex = private_key_hex_zeroizing(&secret);
        drop(secret);
        let mut found = false;
        let mut key_id: u32 = 0;
        let result = unsafe {
            dash_sdk_identity_public_key_id_for_private_key(
                hex.as_ptr().cast::<c_char>(),
                if candidates.is_empty() {
                    ptr::null()
                } else {
                    candidates.as_ptr()
                },
                candidates.len(),
                net_from_ord(network_ord),
                &mut found,
                &mut key_id,
            )
        };
        drop(hex);
        if unsafe { take_error(env, &result) } {
            return -1;
        }
        if found {
            jlong::from(key_id)
        } else {
            -1
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision_proposals::tests::kotlin_signature_in;

    const WALLET_UTILITIES_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/WalletUtilitiesNative.kt"
    ));

    fn signature(parameters: &[&str], returns: &str) -> (Vec<String>, String) {
        (
            parameters.iter().map(|kind| kind.to_string()).collect(),
            returns.to_string(),
        )
    }
    use std::ffi::CString;

    #[test]
    fn should_write_private_key_hex_lowercase_and_nul_terminated() {
        let hex = private_key_hex_zeroizing(&[0x00, 0xab, 0x7f, 0xff]);
        assert_eq!(hex.as_slice(), b"00ab7fff\0");
        let text = CString::from_vec_with_nul(hex.to_vec()).expect("one terminating NUL");
        assert_eq!(text.to_str().expect("ascii"), "00ab7fff");
    }

    #[test]
    fn should_write_only_the_terminator_for_an_empty_private_key() {
        assert_eq!(private_key_hex_zeroizing(&[]).as_slice(), b"\0");
    }

    #[test]
    fn should_give_the_provider_key_constructor_an_int_and_six_strings() {
        assert_eq!(
            PROVIDER_KEY_CONSTRUCTOR
                .matches("Ljava/lang/String;")
                .count(),
            6
        );
        assert!(PROVIDER_KEY_CONSTRUCTOR.starts_with("(I"));
        assert!(PROVIDER_KEY_CONSTRUCTOR.ends_with(")V"));
    }

    /// JNI binds an export by name alone: a Kotlin declaration whose
    /// parameters drifted from the export's would pass the wrong JVM values,
    /// which only an instrumented test would otherwise catch.
    #[test]
    fn should_declare_the_exports_as_they_take_their_arguments() {
        let kotlin = |name| kotlin_signature_in(WALLET_UTILITIES_NATIVE_KT, name);
        assert_eq!(
            kotlin("mnemonicValidate"),
            signature(&["String"], "Boolean")
        );
        assert_eq!(
            kotlin("addressValidate"),
            signature(&["String", "Int"], "Boolean")
        );
        assert_eq!(
            kotlin("accountXpubToString"),
            signature(&["ByteArray"], "String")
        );
        assert_eq!(
            kotlin("providerKeyAtIndex"),
            signature(
                &["Long", "Long", "Int", "Int", "Boolean"],
                "ProviderDerivedKeyNativeData"
            )
        );
        assert_eq!(
            kotlin("deriveIdentityKeyAtSlot"),
            signature(
                &[
                    "Int",
                    "ByteArray",
                    "Long",
                    "Int",
                    "Int",
                    "Int",
                    "ByteArray?"
                ],
                "DerivedIdentityKeyNativeData"
            )
        );
        assert_eq!(
            kotlin("identityPublicKeyIdForPrivateKey"),
            signature(
                &[
                    "ByteArray",
                    "IntArray",
                    "IntArray",
                    "Array<ByteArray>",
                    "LongArray",
                    "Int"
                ],
                "Long"
            )
        );
    }
}
