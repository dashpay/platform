//! JNI exports for the stateless KeyWallet helpers of `platform-wallet-ffi`:
//! phrase checks, ids and addresses computed from a phrase without a wallet,
//! address checks, identity key paths and the BIP-39 word lists. Each export
//! marshals ONE C function and decides nothing:
//!
//! * `mnemonicValidate` -> `platform_wallet_mnemonic_validate`
//! * `walletIdFromMnemonic` -> `platform_wallet_wallet_id_from_mnemonic_with_passphrase`
//!   (a null passphrase gives the id `platform_wallet_wallet_id_from_mnemonic` gives)
//! * `firstReceiveAddressFromMnemonic` -> `platform_wallet_first_receive_address_from_mnemonic`
//! * `addressValidate` -> `platform_wallet_address_validate`
//! * `identityAuthenticationPath` -> `platform_wallet_identity_authentication_path`
//! * `identityKeyDerivationPath` -> `platform_wallet_identity_key_derivation_path`
//! * `mnemonicWordList` -> `platform_wallet_mnemonic_word_list`
//! * `mnemonicNormalizePhrase` -> `platform_wallet_mnemonic_normalize_phrase`
//! * `mnemonicCleanupPhrase` -> `platform_wallet_mnemonic_cleanup_phrase`
//!
//! Swift counterparts: `SwiftDashSDK/KeyWallet/{Mnemonic,Address,KeyDerivation}.swift`.
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.KeyWalletNative`.
//!
//! A phrase is read into a zeroizing NUL-terminated buffer
//! ([`read_jcstring_zeroizing`]), and a phrase the FFI hands back is copied
//! into a zeroizing buffer and handed to the JVM from zeroizing UTF-16
//! ([`new_secret_jstring`]), so no copy of it made here outlives the call. A string
//! holding U+0000 is refused here rather than cut short at the NUL, so the C
//! side never answers for a prefix of what Kotlin passed. The exception is
//! `mnemonicNormalizePhrase` and `mnemonicCleanupPhrase`, which hand back a
//! phrase this boundary cannot pass to C (one holding U+0000 or an unpaired
//! UTF-16 surrogate) unchanged, as Swift does for U+0000 ([`transform_phrase`]).
//! The rule sits here, beside the reader that defines what cannot pass, so
//! the two cannot drift apart.

use crate::support::{
    guard, net_from_ord, read_jcstring, read_jcstring_zeroizing, take_pwffi_error,
    throw_sdk_exception, JCStringError, JStringError,
};
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jbyteArray, jint, jsize, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::derivation::{
    platform_wallet_first_receive_address_from_mnemonic,
    platform_wallet_identity_authentication_path, platform_wallet_identity_key_derivation_path,
    platform_wallet_wallet_id_from_mnemonic_with_passphrase,
};
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::mnemonic_words::{
    platform_wallet_mnemonic_cleanup_phrase, platform_wallet_mnemonic_free,
    platform_wallet_mnemonic_normalize_phrase, platform_wallet_mnemonic_validate,
    platform_wallet_mnemonic_word_list,
};
use platform_wallet_ffi::utils::platform_wallet_address_validate;
use platform_wallet_ffi::xpub_render::platform_wallet_free_string;
use rs_sdk_ffi::FFINetwork;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;
use zeroize::Zeroizing;

/// Read the phrase argument `s` into a zeroizing NUL-terminated buffer, or
/// throw (code 1) and return `None` for a null, unreadable or NUL-holding
/// string.
fn read_phrase(env: &mut JNIEnv, s: &JString, field: &str) -> Option<Zeroizing<Vec<u8>>> {
    match read_jcstring_zeroizing(env, s) {
        Ok(c) => Some(c),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} contained an interior NUL"));
            None
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            None
        }
    }
}

/// Run `call`, which writes a C string to its out pointer, and take that
/// string: copied into a zeroizing buffer, then freed with
/// `platform_wallet_free_string`, or with `secret` by
/// `platform_wallet_mnemonic_free`, which zeroes it. The free finds the
/// allocation's size by the first NUL, so the buffer is never written here.
/// `Err` carries the call's failed
/// result, or `ErrorNullPointer` for a success with no string. JNI-free, so
/// the tests run it as the exports do.
///
/// # Safety
/// `call` must write either null or a string `platform_wallet_free_string`
/// frees, and with `secret` one `platform_wallet_mnemonic_free` frees.
unsafe fn take_c_string(
    function: &str,
    secret: bool,
    call: impl FnOnce(*mut *mut c_char) -> PlatformWalletFFIResult,
) -> Result<Zeroizing<String>, PlatformWalletFFIResult> {
    let mut out: *mut c_char = ptr::null_mut();
    let result = call(&mut out);
    if result.code != PlatformWalletFFIResultCode::Success {
        platform_wallet_free_string(out);
        return Err(result);
    }
    if out.is_null() {
        return Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorNullPointer,
            format!("{function} returned a NULL string pointer"),
        ));
    }
    let bytes = CStr::from_ptr(out).to_bytes();
    let text = Zeroizing::new(String::from_utf8_lossy(bytes).into_owned());
    if secret {
        platform_wallet_mnemonic_free(out);
    } else {
        platform_wallet_free_string(out);
    }
    Ok(text)
}

/// [`take_c_string`] handed to the JVM: the string, or null after throwing
/// the platform-wallet error.
///
/// # Safety
/// As for [`take_c_string`].
unsafe fn owned_jstring(
    env: &mut JNIEnv,
    function: &str,
    secret: bool,
    call: impl FnOnce(*mut *mut c_char) -> PlatformWalletFFIResult,
) -> jstring {
    match take_c_string(function, secret, call) {
        Ok(text) if secret => new_secret_jstring(env, &text),
        Ok(text) => env
            .new_string(text.as_str())
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut()),
        Err(result) => {
            take_pwffi_error(env, result);
            ptr::null_mut()
        }
    }
}

/// `text` as a Java string, or null with an exception pending. Built with
/// `NewString` from UTF-16 code units in a buffer sized once and zeroed on
/// drop: jni-rs's `new_string` would leave an unwiped modified-UTF-8 copy of
/// a phrase behind.
fn new_secret_jstring(env: &mut JNIEnv, text: &str) -> jstring {
    let mut units = Zeroizing::new(Vec::with_capacity(text.encode_utf16().count()));
    units.extend(text.encode_utf16());
    let Ok(length) = jsize::try_from(units.len()) else {
        throw_sdk_exception(env, 1, "phrase is too long for a Java string");
        return ptr::null_mut();
    };
    let raw = env.get_raw();
    // SAFETY: `raw` is this thread's live `JNIEnv` and its function table is
    // valid for the thread's lifetime.
    let Some(new_string) = (unsafe { (**raw).NewString }) else {
        throw_sdk_exception(env, 1, "JNI NewString is missing");
        return ptr::null_mut();
    };
    // SAFETY: `units` holds `length` UTF-16 code units; `NewString` copies
    // them into the Java heap and keeps no pointer to them. On failure it
    // returns null with an OutOfMemoryError pending.
    unsafe { new_string(raw, units.as_ptr(), length) }
}

/// The buffer [`read_phrase`] filled, as the C string it holds, or a throw
/// (code 1) and `None` if it is not one.
fn as_c_str<'a>(env: &mut JNIEnv, buffer: &'a [u8], field: &str) -> Option<&'a CStr> {
    match CStr::from_bytes_with_nul(buffer) {
        Ok(c) => Some(c),
        Err(e) => {
            throw_sdk_exception(env, 1, &format!("{field} is not a C string: {e}"));
            None
        }
    }
}

/// The 32-byte wallet id of `mnemonic` and optional `passphrase` on
/// `network`. JNI-free core of `walletIdFromMnemonic`.
fn wallet_id(
    mnemonic: &CStr,
    passphrase: Option<&CStr>,
    network: FFINetwork,
) -> Result<[u8; 32], PlatformWalletFFIResult> {
    let mut wallet_id = [0u8; 32];
    // SAFETY: both strings are NUL-terminated and outlive the call, and the
    // out buffer holds the 32 bytes the function writes.
    let result = unsafe {
        platform_wallet_wallet_id_from_mnemonic_with_passphrase(
            mnemonic.as_ptr(),
            passphrase.map_or(ptr::null(), CStr::as_ptr),
            network,
            wallet_id.as_mut_ptr(),
        )
    };
    if result.code != PlatformWalletFFIResultCode::Success {
        return Err(result);
    }
    Ok(wallet_id)
}

/// Whether `call`, a check returning only a result, succeeded. Frees the
/// result's message either way.
fn passes(call: impl FnOnce() -> PlatformWalletFFIResult) -> bool {
    let mut result = call();
    let ok = result.code == PlatformWalletFFIResultCode::Success;
    unsafe { platform_wallet_ffi_result_free(&mut result) };
    ok
}

/// `true` when `phrase` is a BIP-39 mnemonic in any supported language: the
/// phrases the wallet manager accepts when it creates a wallet. A null,
/// unreadable or NUL-holding string is `false`, as in Swift's
/// `Mnemonic.validate`. Never throws.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_mnemonicValidate(
    mut env: JNIEnv,
    _class: JClass,
    phrase: JString,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Ok(c_phrase) = read_jcstring_zeroizing(env, &phrase) else {
            let _ = env.exception_clear();
            return JNI_FALSE;
        };
        if passes(|| unsafe { platform_wallet_mnemonic_validate(c_phrase.as_ptr().cast()) }) {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// The 32-byte id the wallet manager gives the wallet of `mnemonic` and
/// `passphrase` on `networkOrd` (`Network.ffiValue`), without creating a
/// wallet. A null or empty `passphrase` gives the id of the phrase alone.
/// Throws Rust's error for a phrase in no wordlist or a passphrase no wallet
/// can have, and code 1 for a null, NUL-holding or ill-formed UTF-16 string.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_walletIdFromMnemonic(
    mut env: JNIEnv,
    _class: JClass,
    mnemonic: JString,
    passphrase: JString,
    network_ord: jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(c_mnemonic) = read_phrase(env, &mnemonic, "mnemonic") else {
            return ptr::null_mut();
        };
        let Some(mnemonic) = as_c_str(env, &c_mnemonic, "mnemonic") else {
            return ptr::null_mut();
        };
        let c_passphrase = if passphrase.is_null() {
            None
        } else {
            let Some(c) = read_phrase(env, &passphrase, "passphrase") else {
                return ptr::null_mut();
            };
            Some(c)
        };
        let passphrase = match c_passphrase.as_deref() {
            None => None,
            Some(buffer) => match as_c_str(env, buffer, "passphrase") {
                Some(c) => Some(c),
                None => return ptr::null_mut(),
            },
        };
        let id = wallet_id(mnemonic, passphrase, net_from_ord(network_ord));
        match id {
            Ok(id) => env
                .byte_array_from_slice(&id)
                .map(|a| a.into_raw())
                .unwrap_or(ptr::null_mut()),
            Err(result) => {
                take_pwffi_error(env, result);
                ptr::null_mut()
            }
        }
    })
}

/// The first receive address of `mnemonic` on `networkOrd`: index 0 of the
/// external chain of BIP-44 account 0. Throws Rust's error for a phrase in no
/// wordlist, and code 1 for a null, NUL-holding or ill-formed UTF-16 string.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_firstReceiveAddressFromMnemonic(
    mut env: JNIEnv,
    _class: JClass,
    mnemonic: JString,
    network_ord: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(c_mnemonic) = read_phrase(env, &mnemonic, "mnemonic") else {
            return ptr::null_mut();
        };
        unsafe {
            owned_jstring(
                env,
                "platform_wallet_first_receive_address_from_mnemonic",
                false,
                |out| {
                    platform_wallet_first_receive_address_from_mnemonic(
                        c_mnemonic.as_ptr().cast(),
                        net_from_ord(network_ord),
                        out,
                    )
                },
            )
        }
    })
}

/// `true` when `address` is a valid Core address for `networkOrd`. A null,
/// unreadable or NUL-holding string is `false`, as in Swift's
/// `Address.validate`. Never throws.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_addressValidate(
    mut env: JNIEnv,
    _class: JClass,
    address: JString,
    network_ord: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Ok(c_address) = read_jcstring(env, &address) else {
            let _ = env.exception_clear();
            return JNI_FALSE;
        };
        if passes(|| unsafe {
            platform_wallet_address_validate(c_address.as_ptr(), net_from_ord(network_ord))
        }) {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// The DIP-13 ECDSA identity authentication key path for `identityIndex` and
/// `keyIndex` on `networkOrd`. Each index is the bits of a Kotlin `Int` read
/// as an unsigned 32-bit number, so a negative `Int` is an index of `2^31` or
/// more, which Rust refuses as `ErrorInvalidParameter`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_identityAuthenticationPath(
    mut env: JNIEnv,
    _class: JClass,
    network_ord: jint,
    identity_index: jint,
    key_index: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| unsafe {
        owned_jstring(
            env,
            "platform_wallet_identity_authentication_path",
            false,
            |out| {
                platform_wallet_identity_authentication_path(
                    net_from_ord(network_ord),
                    identity_index as u32,
                    key_index as u32,
                    out,
                )
            },
        )
    })
}

/// The derivation path of the identity key of `keyType` (a DPP key type
/// number) at `(identityIndex, keyIndex)` on `networkOrd`, as the wallet
/// derives that key type. Indexes are read as for
/// `identityAuthenticationPath`. A `keyType` outside `0..=255` is refused as
/// `ErrorInvalidParameter` here, since the C function takes a byte; Rust
/// refuses a byte that is no key type, a type the wallet does not derive and
/// an index of `2^31` or more.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_identityKeyDerivationPath(
    mut env: JNIEnv,
    _class: JClass,
    network_ord: jint,
    key_type: jint,
    identity_index: jint,
    key_index: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(key_type) = u8::try_from(key_type) else {
            take_pwffi_error(
                env,
                PlatformWalletFFIResult::err(
                    PlatformWalletFFIResultCode::ErrorInvalidParameter,
                    format!("keyType {key_type} is not a key type byte"),
                ),
            );
            return ptr::null_mut();
        };
        unsafe {
            owned_jstring(
                env,
                "platform_wallet_identity_key_derivation_path",
                false,
                |out| {
                    platform_wallet_identity_key_derivation_path(
                        net_from_ord(network_ord),
                        key_type,
                        identity_index as u32,
                        key_index as u32,
                        out,
                    )
                },
            )
        }
    })
}

/// The 2048 words of the BIP-39 word list of `language` (an
/// `FFIMnemonicLanguage` ordinal), joined with `\n`. Throws Rust's
/// `ErrorInvalidParameter` for an unknown ordinal (a negative one wraps to an
/// unknown value).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_mnemonicWordList(
    mut env: JNIEnv,
    _class: JClass,
    language: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| unsafe {
        owned_jstring(env, "platform_wallet_mnemonic_word_list", false, |out| {
            platform_wallet_mnemonic_word_list(language as u32, out)
        })
    })
}

/// Run the C phrase transform `call` (normalize or cleanup) over `phrase`.
/// A phrase that cannot be passed to C, because it holds U+0000 (C would read
/// only the part before it) or an unpaired UTF-16 surrogate (it has no UTF-8
/// form), comes back unchanged; nothing about it reaches C. A null phrase, or
/// one the JVM cannot hand over, throws code 1.
fn transform_phrase(
    env: &mut JNIEnv,
    phrase: JString,
    function: &str,
    call: unsafe extern "C" fn(*const c_char, *mut *mut c_char) -> PlatformWalletFFIResult,
) -> jstring {
    match read_jcstring_zeroizing(env, &phrase) {
        Ok(c_phrase) => unsafe {
            owned_jstring(env, function, true, |out| {
                call(c_phrase.as_ptr().cast(), out)
            })
        },
        Err(JCStringError::InteriorNul | JCStringError::Read(JStringError::MalformedUtf16)) => {
            phrase.into_raw()
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("phrase {e}"));
            ptr::null_mut()
        }
    }
}

/// `phrase` NFKD-normalized, lowercased and with its whitespace collapsed, or
/// `phrase` unchanged if it holds U+0000 or an unpaired UTF-16 surrogate.
/// Throws code 1 for a null string.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_mnemonicNormalizePhrase(
    mut env: JNIEnv,
    _class: JClass,
    phrase: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        transform_phrase(
            env,
            phrase,
            "platform_wallet_mnemonic_normalize_phrase",
            platform_wallet_mnemonic_normalize_phrase,
        )
    })
}

/// `phrase` with key-wallet's minimal cleanup and CJK ideographs split into
/// words, or `phrase` unchanged if it holds U+0000 or an unpaired UTF-16
/// surrogate. Throws code 1 for a null string.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_KeyWalletNative_mnemonicCleanupPhrase(
    mut env: JNIEnv,
    _class: JClass,
    phrase: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        transform_phrase(
            env,
            phrase,
            "platform_wallet_mnemonic_cleanup_phrase",
            platform_wallet_mnemonic_cleanup_phrase,
        )
    })
}

#[cfg(test)]
mod tests {
    //! The JNI-free cores the exports run, against the vectors Swift's
    //! `NonEnglishMnemonicTests` and `IdentityKeyBreadcrumbTests` pin. The
    //! Kotlin instrumented `KeyWalletHelpersTest` pins the same values
    //! through JNI.
    use super::*;
    use std::ffi::CString;

    const ENGLISH: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                           abandon abandon abandon about";
    const GIBBERISH: &str = "definitely not a bip39 phrase at all zz";

    fn nul_terminated(s: &str) -> Vec<u8> {
        let mut bytes = s.as_bytes().to_vec();
        bytes.push(0);
        bytes
    }

    fn c_string(s: &str) -> CString {
        CString::new(s).unwrap()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn should_give_the_pinned_wallet_ids_with_and_without_an_empty_passphrase() {
        let phrase = c_string(ENGLISH);
        let empty = c_string("");
        for (network, id) in [
            (
                FFINetwork::Mainnet,
                "0b91f36de2613a410303e8309b4f92a150738ae018695d2030b33e64ccea7b2e",
            ),
            (
                FFINetwork::Testnet,
                "0c9776ef403f2da80ef4cb3884a96d591805934effc0e014eadd2bb98a94ea6c",
            ),
        ] {
            let plain = wallet_id(&phrase, None, network).unwrap();
            assert_eq!(hex(&plain), id);
            let with_empty = wallet_id(&phrase, Some(&empty), network).unwrap();
            assert_eq!(with_empty, plain);
        }
        let trezor = c_string("TREZOR");
        let other = wallet_id(&phrase, Some(&trezor), FFINetwork::Testnet).unwrap();
        assert_ne!(
            hex(&other),
            "0c9776ef403f2da80ef4cb3884a96d591805934effc0e014eadd2bb98a94ea6c"
        );
    }

    #[test]
    fn should_refuse_a_wallet_id_for_a_phrase_in_no_wordlist() {
        let err = wallet_id(&c_string(GIBBERISH), None, FFINetwork::Mainnet).unwrap_err();
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
    }

    #[test]
    fn should_take_the_first_receive_address_and_check_it() {
        let phrase = nul_terminated(ENGLISH);
        let address = unsafe {
            take_c_string("first_receive_address", false, |out| {
                platform_wallet_first_receive_address_from_mnemonic(
                    phrase.as_ptr().cast(),
                    FFINetwork::Mainnet,
                    out,
                )
            })
        }
        .unwrap();
        assert_eq!(address.as_str(), "XoJA8qE3N2Y3jMLEtZ3vcN42qseZ8LvFf5");

        let c_address = nul_terminated(&address);
        let on = |network| {
            passes(|| unsafe {
                platform_wallet_address_validate(c_address.as_ptr().cast(), network)
            })
        };
        assert!(on(FFINetwork::Mainnet));
        assert!(!on(FFINetwork::Testnet));
    }

    #[test]
    fn should_validate_only_phrases_in_a_wordlist() {
        let check = |s: &str| {
            let c = nul_terminated(s);
            passes(|| unsafe { platform_wallet_mnemonic_validate(c.as_ptr().cast()) })
        };
        assert!(check(ENGLISH));
        assert!(!check(GIBBERISH));
    }

    #[test]
    fn should_give_identity_paths_and_refuse_a_negative_int_index() {
        let path = |identity: jint, key: jint| unsafe {
            take_c_string("identity_authentication_path", false, |out| {
                platform_wallet_identity_authentication_path(
                    FFINetwork::Mainnet,
                    identity as u32,
                    key as u32,
                    out,
                )
            })
        };
        assert_eq!(path(0, 0).unwrap().as_str(), "m/9'/5'/5'/0'/0'/0'/0'");
        // `1 shl 31` in Kotlin is Int.MIN_VALUE: index 2^31, not a hardened child.
        let err = path(i32::MIN, 0).unwrap_err();
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);

        // ML_DSA_65 is key type 5.
        let ml_dsa = unsafe {
            take_c_string("identity_key_derivation_path", false, |out| {
                platform_wallet_identity_key_derivation_path(FFINetwork::Testnet, 5, 3, 0, out)
            })
        }
        .unwrap();
        assert_eq!(ml_dsa.as_str(), "m/9'/1'/5'/0'/5'/3'/0'");
    }

    #[test]
    fn should_give_a_full_word_list_and_refuse_an_unknown_language() {
        let english = unsafe {
            take_c_string("word_list", false, |out| {
                platform_wallet_mnemonic_word_list(0, out)
            })
        }
        .unwrap();
        let words: Vec<&str> = english.split('\n').collect();
        assert_eq!(words.len(), 2048);
        assert_eq!(words[0], "abandon");
        let err = unsafe {
            take_c_string("word_list", false, |out| {
                platform_wallet_mnemonic_word_list(-1i32 as u32, out)
            })
        }
        .unwrap_err();
        assert_eq!(err.code, PlatformWalletFFIResultCode::ErrorInvalidParameter);
    }

    #[test]
    fn should_normalize_a_phrase() {
        let phrase = nul_terminated("  Abandon   ABOUT ");
        let normalized = unsafe {
            take_c_string("normalize_phrase", true, |out| {
                platform_wallet_mnemonic_normalize_phrase(phrase.as_ptr().cast(), out)
            })
        }
        .unwrap();
        assert_eq!(normalized.as_str(), "abandon about");
    }
}
