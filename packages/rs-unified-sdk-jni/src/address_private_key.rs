//! JNI exports revealing the private key of one of a wallet's core (Layer-1)
//! addresses, and the BIP-44 account 0 reads behind the scanned reveal. Each
//! marshals ONE C function of `platform-wallet-ffi`:
//!
//! * `revealCoreAddressPrivateKey` -> `platform_wallet_address_private_key`
//!   (Swift `ManagedPlatformWallet.coreAddressPrivateKey(address:)`).
//! * `revealBip44AddressPrivateKey` -> `platform_wallet_bip44_address_private_key`
//!   (Swift `ManagedPlatformWallet.bip44AddressPrivateKey(address:storage:)`).
//! * `findBip44AddressPath` -> `platform_wallet_find_bip44_address_path`
//!   (Swift `ManagedPlatformWallet.findBIP44AddressPath(address:)`).
//! * `bip44AccountXpub` -> `platform_wallet_bip44_account_xpub`
//!   (Swift `ManagedPlatformWallet.bip44AccountXpub()`).
//!
//! Rust finds the address (in the wallet's account pools, or by the BIP-44
//! account 0 scan), reads the mnemonic through the resolver when the wallet
//! holds no resident keys, and derives the key; this shim only copies the hex
//! and WIF it returns into one JVM `byte[]`. Every Rust copy is zeroed: the
//! FFI strings by `platform_wallet_address_private_key_free`, and the blob
//! built from them on drop. The returned `byte[]` is the Kotlin caller's to
//! zero.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.AddressPrivateKeyNative`.

use crate::decision_proposals::read_cstring;
use crate::support::{guard, take_pwffi_error, throw_sdk_exception};
use jni::objects::{JClass, JString};
use jni::sys::{jbyteArray, jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::address_private_key::{
    platform_wallet_address_private_key, platform_wallet_address_private_key_free,
    platform_wallet_bip44_account_xpub, platform_wallet_bip44_address_private_key,
    platform_wallet_find_bip44_address_path, AddressPrivateKeyFFI,
};
use platform_wallet_ffi::error::PlatformWalletFFIResult;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::xpub_render::platform_wallet_free_string;
use rs_sdk_ffi::MnemonicResolverHandle;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;
use zeroize::Zeroizing;

/// The private key of `address`, one of the wallet's tracked core addresses,
/// as one `byte[]`:
///
/// ```text
/// u8               hex_len
/// u8[hex_len]      lowercase hex of the 32-byte secret (ASCII)
/// u8               wif_len
/// u8[wif_len]      compressed, network-aware WIF (ASCII)
/// ```
///
/// `resolverHandle` is the manager's `MnemonicResolverHandle`; Rust consults
/// it only when the wallet holds no resident private keys. Null after
/// throwing the platform-wallet error: an unknown handle, an address the
/// wallet does not track, an account that holds no key for it (a DashPay
/// contact's external address), or a failed derive.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AddressPrivateKeyNative_revealCoreAddressPrivateKey(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    address: JString,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        reveal_key(
            env,
            wallet_handle,
            resolver_handle,
            &address,
            platform_wallet_address_private_key,
        )
    })
}

/// The private key of `address` at the path the BIP-44 account 0 scan finds
/// (`findBip44AddressPath`), as the `byte[]` `revealCoreAddressPrivateKey`
/// returns, with the same key source. Null after throwing the platform-wallet
/// error: an unknown handle, an address the scan does not reach, a wallet
/// without BIP-44 account 0 (`NotFound`), or a failed derive.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AddressPrivateKeyNative_revealBip44AddressPrivateKey(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    address: JString,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        reveal_key(
            env,
            wallet_handle,
            resolver_handle,
            &address,
            platform_wallet_bip44_address_private_key,
        )
    })
}

/// The signature both reveal functions of `platform-wallet-ffi` share.
type RevealFn = unsafe extern "C" fn(
    Handle,
    *mut MnemonicResolverHandle,
    *const c_char,
    *mut AddressPrivateKeyFFI,
) -> PlatformWalletFFIResult;

/// Run `reveal` for `address` and hand back its key as the documented blob,
/// or null after throwing.
fn reveal_key(
    env: &mut JNIEnv,
    wallet_handle: jlong,
    resolver_handle: jlong,
    address: &JString,
    reveal: RevealFn,
) -> jbyteArray {
    let Some(address) = read_cstring(env, address, "address") else {
        return ptr::null_mut();
    };
    let mut out = AddressPrivateKeyFFI {
        private_key_hex: ptr::null_mut(),
        private_key_wif: ptr::null_mut(),
    };
    let result = unsafe {
        reveal(
            wallet_handle as Handle,
            resolver_handle as *mut MnemonicResolverHandle,
            address.as_ptr(),
            &mut out,
        )
    };
    // Copy the two strings out, then zero and free the Rust-owned ones
    // whether or not the call succeeded (the free no-ops on null fields).
    let blob = unsafe { encode_key(&out) };
    unsafe { platform_wallet_address_private_key_free(&mut out) };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }
    let Some(blob) = blob else {
        throw_sdk_exception(env, 99, "address private key came back malformed");
        return ptr::null_mut();
    };
    match env.byte_array_from_slice(&blob) {
        Ok(array) => array.into_raw(),
        Err(_) => {
            // Keeps a pending `OutOfMemoryError` from `NewByteArray`:
            // `throw_sdk_exception` throws only when none is pending.
            throw_sdk_exception(env, 99, "address private key allocation failed");
            ptr::null_mut()
        }
    }
}

/// The derivation path of `address` within the BIP-44 account 0 scan, such
/// as `m/44'/5'/0'/0/7`, or null (with nothing thrown) when the scan does not
/// reach it. Throws the platform-wallet error for an unknown handle, an
/// address not valid on the wallet's network, or a wallet without BIP-44
/// account 0 (`NotFound`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AddressPrivateKeyNative_findBip44AddressPath(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    address: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(address) = read_cstring(env, &address, "address") else {
            return ptr::null_mut();
        };
        let mut out: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_find_bip44_address_path(
                wallet_handle as Handle,
                address.as_ptr(),
                &mut out,
            )
        };
        let path = unsafe { take_owned_string(out) };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        match path {
            Some(path) => env
                .new_string(path)
                .map(|s| s.into_raw())
                .unwrap_or(ptr::null_mut()),
            None => ptr::null_mut(),
        }
    })
}

/// The extended public key of BIP-44 account 0, as an `xpub…` or `tpub…`
/// string. Throws the platform-wallet error for an unknown handle or a
/// wallet without BIP-44 account 0 (`NotFound`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_AddressPrivateKeyNative_bip44AccountXpub(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut out: *mut c_char = ptr::null_mut();
        let result =
            unsafe { platform_wallet_bip44_account_xpub(wallet_handle as Handle, &mut out) };
        let xpub = unsafe { take_owned_string(out) };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let Some(xpub) = xpub else {
            throw_sdk_exception(
                env,
                99,
                "platform_wallet_bip44_account_xpub returned no string",
            );
            return ptr::null_mut();
        };
        env.new_string(xpub)
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Copy the C string `out` (null for none) and free it with
/// `platform_wallet_free_string`.
///
/// # Safety
/// `out` must be null or a string `platform_wallet_free_string` frees.
unsafe fn take_owned_string(out: *mut c_char) -> Option<String> {
    if out.is_null() {
        return None;
    }
    let text = CStr::from_ptr(out).to_string_lossy().into_owned();
    platform_wallet_free_string(out);
    Some(text)
}

/// The blob documented on the export, in a buffer zeroed on drop. `None` when
/// a field is null or longer than a `u8` length can carry, which a successful
/// call never produces.
///
/// # Safety
/// Each non-null field of `out` must be a NUL-terminated string from
/// `platform_wallet_address_private_key`.
unsafe fn encode_key(out: &AddressPrivateKeyFFI) -> Option<Zeroizing<Vec<u8>>> {
    if out.private_key_hex.is_null() || out.private_key_wif.is_null() {
        return None;
    }
    let hex = CStr::from_ptr(out.private_key_hex).to_bytes();
    let wif = CStr::from_ptr(out.private_key_wif).to_bytes();
    let hex_len = u8::try_from(hex.len()).ok()?;
    let wif_len = u8::try_from(wif.len()).ok()?;
    let mut blob = Zeroizing::new(Vec::with_capacity(2 + hex.len() + wif.len()));
    blob.push(hex_len);
    blob.extend_from_slice(hex);
    blob.push(wif_len);
    blob.extend_from_slice(wif);
    Some(blob)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn should_encode_hex_and_wif_with_length_prefixes() {
        let hex = CString::new("ab".repeat(32)).unwrap().into_raw();
        let wif = CString::new("cWIF").unwrap().into_raw();
        let mut out = AddressPrivateKeyFFI {
            private_key_hex: hex,
            private_key_wif: wif,
        };
        let blob = unsafe { encode_key(&out) }.unwrap();
        assert_eq!(blob[0], 64);
        assert_eq!(&blob[1..65], "ab".repeat(32).as_bytes());
        assert_eq!(blob[65], 4);
        assert_eq!(&blob[66..], b"cWIF");
        unsafe { platform_wallet_address_private_key_free(&mut out) };
        assert!(out.private_key_hex.is_null() && out.private_key_wif.is_null());
    }

    #[test]
    fn should_refuse_to_encode_an_empty_result() {
        let out = AddressPrivateKeyFFI {
            private_key_hex: ptr::null_mut(),
            private_key_wif: ptr::null_mut(),
        };
        assert!(unsafe { encode_key(&out) }.is_none());
    }
}
