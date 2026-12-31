//! `dash_sdk_sign_with_mnemonic_resolver_and_path` — sibling of
//! the lower-level `dash_sdk_sign_with_mnemonic_and_path` in
//! `rs-sdk-ffi/src/signer_simple.rs` that uses a Swift-owned
//! [`MnemonicResolverHandle`](crate::MnemonicResolverHandle)
//! callback to fetch the mnemonic instead of taking it as a raw
//! C-string parameter.
//!
//! Same architectural intent as
//! [`crate::dash_sdk_derive_and_persist_identity_keys`]: keep the
//! Swift caller out of the mnemonic-orchestration loop so the
//! `swift-sdk/CLAUDE.md` "no mnemonic round-tripping" rule is
//! satisfied for the platform-address signing path too.
//!
//! The Swift `KeychainSigner.signPlatformAddressOnDemand` path
//! used to:
//!
//! 1. Pull the mnemonic from Keychain into a Swift `String`.
//! 2. Call the lower-level `dash_sdk_sign_with_mnemonic_and_path`
//!    with the raw mnemonic + a derivation path.
//! 3. Get back a signature.
//!
//! With this entry point the same call site can supply a
//! [`MnemonicResolver`](crate::MnemonicResolverHandle) handle
//! whose `resolve` callback is fired by Rust at the moment the
//! mnemonic is needed — Swift's only orchestration is hooking
//! the Keychain read into the resolver impl.
//!
//! # Why this lives in `platform-wallet-ffi` and not `rs-sdk-ffi`
//!
//! The [`MnemonicResolverHandle`](crate::MnemonicResolverHandle)
//! type is defined here. Hoisting it to `rs-sdk-ffi` would force
//! that crate to take on the resolver vtable just so this one
//! sibling FFI could live there too — net zero for the
//! architecture, plus extra cross-crate churn. Symbol names are
//! a flat namespace at the FFI boundary; the C caller doesn't
//! see (or care) which Rust crate produced
//! `dash_sdk_sign_with_mnemonic_resolver_and_path`.

use std::ffi::CStr;
use std::os::raw::c_char;
use std::str::FromStr;

use crate::types::{FFINetwork, Network};
use dpp::identity::KeyType;
use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};
use secp256k1::constants::UNCOMPRESSED_PUBLIC_KEY_SIZE;
use zeroize::Zeroizing;

use platform_wallet::seed_for_mnemonic;
use rs_sdk_ffi::{resolve_mnemonic_and_passphrase, MnemonicResolveError, MnemonicResolverHandle};

// One-byte error tags. Mirror the shape of
// `signer_simple::SIGN_WITH_MNEMONIC_ERR_*` so call sites already
// familiar with that surface can read the new one without a
// translation table. Keep the same numeric values where possible.
pub const SIGN_WITH_RESOLVER_OK: u8 = 0;
pub const SIGN_WITH_RESOLVER_ERR_NULL_POINTER: u8 = 1;
pub const SIGN_WITH_RESOLVER_ERR_INVALID_UTF8: u8 = 2;
pub const SIGN_WITH_RESOLVER_ERR_INVALID_MNEMONIC: u8 = 3;
pub const SIGN_WITH_RESOLVER_ERR_INVALID_PATH: u8 = 4;
pub const SIGN_WITH_RESOLVER_ERR_DERIVATION: u8 = 5;
pub const SIGN_WITH_RESOLVER_ERR_SIGN: u8 = 6;
pub const SIGN_WITH_RESOLVER_ERR_BUFFER_TOO_SMALL: u8 = 7;
pub const SIGN_WITH_RESOLVER_ERR_UNSUPPORTED_KEY_TYPE: u8 = 8;
/// Resolver callback returned `mnemonic_resolver_result::NOT_FOUND`.
pub const SIGN_WITH_RESOLVER_ERR_RESOLVER_NOT_FOUND: u8 = 9;
/// Resolver callback returned `mnemonic_resolver_result::OTHER`, or the
/// wallet's BIP-39 passphrase could not be read.
pub const SIGN_WITH_RESOLVER_ERR_RESOLVER_FAILED: u8 = 10;
/// The key derived at the path did not match the caller-supplied
/// `expected_key_data` (compressed pubkey or its hash). The signature is
/// NOT produced — this guards against signing with a wrong/stale key.
pub const SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH: u8 = 11;

/// The error tag of a failed read of the wallet's mnemonic or passphrase.
fn resolve_error_tag(error: MnemonicResolveError) -> u8 {
    match error {
        MnemonicResolveError::MnemonicNotFound => SIGN_WITH_RESOLVER_ERR_RESOLVER_NOT_FOUND,
        MnemonicResolveError::MnemonicBufferTooSmall
        | MnemonicResolveError::PassphraseBufferTooSmall => SIGN_WITH_RESOLVER_ERR_BUFFER_TOO_SMALL,
        MnemonicResolveError::MnemonicResolverFailed(_)
        | MnemonicResolveError::InvalidMnemonicLength(_)
        | MnemonicResolveError::PassphraseResolverFailed(_)
        | MnemonicResolveError::InvalidPassphraseLength(_)
        | MnemonicResolveError::PassphraseContainsNul => SIGN_WITH_RESOLVER_ERR_RESOLVER_FAILED,
        MnemonicResolveError::InvalidMnemonicUtf8 | MnemonicResolveError::InvalidPassphraseUtf8 => {
            SIGN_WITH_RESOLVER_ERR_INVALID_UTF8
        }
    }
}

/// The set of DPP key types the mnemonic resolver can derive-and-sign for.
///
/// Both are secp256k1 ECDSA keys that sign identically — the type only
/// describes the on-chain pubkey representation (`ECDSA_SECP256K1 = 0` is the
/// compressed pubkey; `ECDSA_HASH160 = 2` is its `ripemd160_sha256`). BLS,
/// EdDSA and script-hash keys are not wallet-derivable via this path.
///
/// Single source of truth for both the sign path's
/// [`SIGN_WITH_RESOLVER_ERR_UNSUPPORTED_KEY_TYPE`] rejection and the
/// [`dash_sdk_resolver_supports_key_type`] preflight predicate.
fn resolver_supports_key_type(key_type: u8) -> bool {
    const ECDSA_SECP256K1: u8 = 0;
    const ECDSA_HASH160: u8 = 2;
    key_type == ECDSA_SECP256K1 || key_type == ECDSA_HASH160
}

/// Whether the mnemonic resolver can derive-and-sign for a DPP `key_type`,
/// without needing any data to sign.
///
/// Lets a Swift caller answer "would `dash_sdk_sign_with_mnemonic_resolver_and_path`
/// accept this key type?" on a preflight path (e.g. a `canSign` check) instead
/// of mirroring the supported set in Swift. Returns `true` exactly for the key
/// types the sign path accepts; every other type would fail there with
/// [`SIGN_WITH_RESOLVER_ERR_UNSUPPORTED_KEY_TYPE`].
///
/// # Safety
/// Takes only a plain `u8` by value and touches no pointers — always safe to
/// call. Declared `unsafe extern "C"` for a uniform FFI surface with its
/// siblings in this module.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_resolver_supports_key_type(key_type: u8) -> bool {
    resolver_supports_key_type(key_type)
}

/// Sign `data` with the ECDSA secp256k1 private key derived from
/// `(mnemonic-via-resolver, derivation_path)`. Mnemonic, seed and
/// derived secret bytes all stay in `Zeroizing` buffers and are
/// scrubbed before this function returns.
///
/// The resolver callback fires exactly once per call — at the
/// start, when the mnemonic is needed.
///
/// Same shape as `dash_sdk_sign_with_mnemonic_and_path`
/// (rs-sdk-ffi/src/signer_simple.rs) with the mnemonic argument
/// replaced by `(wallet_id_bytes, mnemonic_resolver_handle)`. The
/// derived key is always a secp256k1 ECDSA key; `key_type` accepts
/// `0` (`ECDSA_SECP256K1`) or `2` (`ECDSA_HASH160`) — both sign
/// identically, the type only describes the on-chain representation.
/// Other key types fail with
/// [`SIGN_WITH_RESOLVER_ERR_UNSUPPORTED_KEY_TYPE`].
///
/// When `expected_key_data` is non-null it binds the derived key to a
/// known on-chain key of `key_type` BEFORE signing: the derived private key
/// must be that key's, as dpp decides it
/// (`KeyType::private_key_matches_public_key_data`): for `ECDSA_SECP256K1`
/// the supplied bytes are the derived point, compressed (33 bytes) or
/// uncompressed (65 bytes), for `ECDSA_HASH160` the `ripemd160_sha256` hash
/// of the compressed point (20 bytes), else
/// [`SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH`] and no signature is
/// produced. Pass null / `0` to skip the check (e.g. the address path,
/// whose key is already bound by its own derivation).
///
/// Returns `0` on success, `-1` on error. On error, `*out_error`
/// is set to one of the `SIGN_WITH_RESOLVER_ERR_*` tags,
/// `*out_signature_len = 0`, and the first
/// `out_signature_capacity` bytes of `out_signature` are zeroed.
///
/// # Safety
/// - `wallet_id_bytes` must be valid for 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from
///   [`crate::dash_sdk_mnemonic_resolver_create`].
/// - `derivation_path_cstr` must be a valid NUL-terminated UTF-8
///   C-string for the duration of the call.
/// - `data` must point at `data_len` readable bytes (may be zero
///   only if `data_len == 0`).
/// - `expected_key_data`, when non-null, must point at
///   `expected_key_data_len` readable bytes (33 or 65 for an
///   `ECDSA_SECP256K1` key, 20 for an `ECDSA_HASH160` key). A length above
///   65 is a mismatch and is not read.
/// - `out_signature` must point at `out_signature_capacity`
///   writable bytes; `out_signature_len` and `out_error` must be
///   writable.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn dash_sdk_sign_with_mnemonic_resolver_and_path(
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    wallet_id_bytes: *const u8,
    derivation_path_cstr: *const c_char,
    data: *const u8,
    data_len: usize,
    key_type: u8,
    network: FFINetwork,
    expected_key_data: *const u8,
    expected_key_data_len: usize,
    out_signature: *mut u8,
    out_signature_capacity: usize,
    out_signature_len: *mut usize,
    out_error: *mut u8,
) -> i32 {
    // Internal helper that scrubs `out_signature` + `*out_signature_len`
    // and returns the failure tag. Single exit point for every error path.
    let fail = |tag: u8| -> i32 {
        if !out_error.is_null() {
            *out_error = tag;
        }
        if !out_signature_len.is_null() {
            *out_signature_len = 0;
        }
        if !out_signature.is_null() && out_signature_capacity > 0 {
            std::ptr::write_bytes(out_signature, 0, out_signature_capacity);
        }
        -1
    };

    // ---- Argument validation -------------------------------------------------
    if mnemonic_resolver_handle.is_null()
        || wallet_id_bytes.is_null()
        || derivation_path_cstr.is_null()
        || out_signature.is_null()
        || out_signature_len.is_null()
        || (data.is_null() && data_len > 0)
    {
        return fail(SIGN_WITH_RESOLVER_ERR_NULL_POINTER);
    }

    // `expected_key_data` and its length must agree: `(null, 0)` is the
    // intentional opt-out of the derived-key binding; `(non-null, > 0)`
    // requests it. A mismatched pair — a null pointer with a non-zero length,
    // or a real pointer with length 0 — is a cross-language marshaling
    // contract violation that would silently skip the impersonation-resistance
    // check below and sign unbound, so fail closed instead.
    if expected_key_data.is_null() != (expected_key_data_len == 0) {
        return fail(SIGN_WITH_RESOLVER_ERR_NULL_POINTER);
    }

    // secp256k1-only entry point: both ECDSA key types sign identically
    // (the type only describes the on-chain pubkey representation). Anything
    // else (BLS, EdDSA, script-hash) is a contract violation. The supported
    // set lives in `resolver_supports_key_type` so the preflight predicate
    // `dash_sdk_resolver_supports_key_type` and this sign path can never
    // disagree about which key types the resolver derives.
    if !resolver_supports_key_type(key_type) {
        return fail(SIGN_WITH_RESOLVER_ERR_UNSUPPORTED_KEY_TYPE);
    }

    // ---- Resolve mnemonic + passphrase, derive seed --------------------------
    // The seed is of the wallet's mnemonic and its BIP-39 passphrase. A
    // passphrase that cannot be read fails the call: without it the seed
    // would be another wallet's.
    let wallet_id = &*(wallet_id_bytes as *const [u8; 32]);
    let seed: Zeroizing<[u8; 64]> = match resolve_mnemonic_and_passphrase(
        mnemonic_resolver_handle,
        wallet_id,
        seed_for_mnemonic,
    ) {
        Ok(Ok(seed)) => seed,
        Ok(Err(_)) => return fail(SIGN_WITH_RESOLVER_ERR_INVALID_MNEMONIC),
        Err(error) => return fail(resolve_error_tag(error)),
    };

    let path_str = match CStr::from_ptr(derivation_path_cstr).to_str() {
        Ok(s) => s,
        Err(_) => return fail(SIGN_WITH_RESOLVER_ERR_INVALID_UTF8),
    };
    let path = match DerivationPath::from_str(path_str) {
        Ok(p) => p,
        Err(_) => return fail(SIGN_WITH_RESOLVER_ERR_INVALID_PATH),
    };

    let kw_network: Network = network.into();
    // The master and derived `ExtendedPrivKey`s self-wipe their secret scalar
    // on `Drop` (upstream key-wallet), covering the early `return` below and any
    // panic between here and signing.
    let master = match ExtendedPrivKey::new_master(kw_network, seed.as_ref()) {
        Ok(m) => m,
        Err(_) => return fail(SIGN_WITH_RESOLVER_ERR_DERIVATION),
    };
    let derived = match master.derive_priv(&path) {
        Ok(d) => d,
        Err(_) => return fail(SIGN_WITH_RESOLVER_ERR_DERIVATION),
    };
    let secret_bytes: Zeroizing<[u8; 32]> = derived.private_key.to_bytes();

    // ---- Bind the derived key to the expected on-chain key -------------------
    // Reject before signing if the key derived here is not the private key of
    // the caller's known key of `key_type`, so a stale/wrong path or a
    // mis-mapped mnemonic can never yield a valid signature under the wrong
    // key. Whether it is is dpp's decision for the declared type
    // (`KeyType::private_key_matches_public_key_data`), the check wallet
    // discovery makes: an `ECDSA_SECP256K1` key by its point, compressed or
    // uncompressed, an `ECDSA_HASH160` key by the hash of the compressed point.
    if !expected_key_data.is_null() && expected_key_data_len > 0 {
        // The resolver signs only for ECDSA keys, and no ECDSA key's data is
        // longer than an uncompressed point: a longer length is a mismatch
        // and is never read, so a malformed huge length cannot widen the
        // `from_raw_parts` read into UB.
        let matches = expected_key_data_len <= UNCOMPRESSED_PUBLIC_KEY_SIZE && {
            let expected = std::slice::from_raw_parts(expected_key_data, expected_key_data_len);
            KeyType::try_from(key_type).is_ok_and(|key_type| {
                key_type
                    .private_key_matches_public_key_data(
                        expected,
                        secret_bytes.as_ref(),
                        kw_network,
                    )
                    .unwrap_or(false)
            })
        };
        if !matches {
            return fail(SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH);
        }
    }

    // ---- Sign ---------------------------------------------------------------
    let data_slice: &[u8] = if data_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(data, data_len)
    };
    let sig_array = match dash_sdk::dpp::dashcore::signer::sign(data_slice, secret_bytes.as_ref()) {
        Ok(s) => s,
        Err(_) => return fail(SIGN_WITH_RESOLVER_ERR_SIGN),
    };

    if sig_array.len() > out_signature_capacity {
        return fail(SIGN_WITH_RESOLVER_ERR_BUFFER_TOO_SMALL);
    }

    std::ptr::copy_nonoverlapping(sig_array.as_ptr(), out_signature, sig_array.len());
    *out_signature_len = sig_array.len();
    if !out_error.is_null() {
        *out_error = SIGN_WITH_RESOLVER_OK;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use key_wallet::bip32::ExtendedPubKey;
    use platform_wallet::{master_key_for_mnemonic, parse_mnemonic_any_language};
    use rs_sdk_ffi::{
        dash_sdk_mnemonic_resolver_create, dash_sdk_mnemonic_resolver_create_with_passphrase,
        dash_sdk_mnemonic_resolver_destroy, mnemonic_resolver_result,
    };
    use std::ffi::{c_void, CString};

    /// English BIP-39 test vector (all-zero entropy).
    const ENGLISH_PHRASE: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    unsafe extern "C" fn english_resolve(
        _ctx: *const c_void,
        _wallet_id_bytes: *const u8,
        out_buf: *mut c_char,
        out_capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        let phrase = ENGLISH_PHRASE.as_bytes();
        if phrase.len() + 1 > out_capacity {
            return mnemonic_resolver_result::BUFFER_TOO_SMALL;
        }
        std::ptr::copy_nonoverlapping(phrase.as_ptr() as *const c_char, out_buf, phrase.len());
        *out_buf.add(phrase.len()) = 0;
        *out_len = phrase.len();
        mnemonic_resolver_result::SUCCESS
    }

    unsafe extern "C" fn missing_resolve(
        _ctx: *const c_void,
        _wallet_id_bytes: *const u8,
        _out_buf: *mut c_char,
        _out_capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::NOT_FOUND
    }

    unsafe extern "C" fn noop_destroy(_ctx: *mut c_void) {}

    fn make_resolver(cb: rs_sdk_ffi::MnemonicResolveCallback) -> *mut MnemonicResolverHandle {
        unsafe { dash_sdk_mnemonic_resolver_create(std::ptr::null_mut(), cb, noop_destroy) }
    }

    unsafe extern "C" fn trezor_passphrase(
        _ctx: *const c_void,
        _wallet_id_bytes: *const u8,
        out_buf: *mut c_char,
        out_capacity: usize,
        out_len: *mut usize,
    ) -> i32 {
        let passphrase = b"TREZOR";
        if passphrase.len() + 1 > out_capacity {
            return mnemonic_resolver_result::BUFFER_TOO_SMALL;
        }
        std::ptr::copy_nonoverlapping(passphrase.as_ptr(), out_buf.cast::<u8>(), passphrase.len());
        *out_buf.add(passphrase.len()) = 0;
        *out_len = passphrase.len();
        mnemonic_resolver_result::SUCCESS
    }

    unsafe extern "C" fn unreadable_passphrase(
        _ctx: *const c_void,
        _wallet_id_bytes: *const u8,
        _out_buf: *mut c_char,
        _out_capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::OTHER
    }

    unsafe extern "C" fn missing_passphrase(
        _ctx: *const c_void,
        _wallet_id_bytes: *const u8,
        _out_buf: *mut c_char,
        _out_capacity: usize,
        _out_len: *mut usize,
    ) -> i32 {
        mnemonic_resolver_result::NOT_FOUND
    }

    fn make_passphrase_resolver(
        passphrase_cb: rs_sdk_ffi::MnemonicPassphraseResolveCallback,
    ) -> *mut MnemonicResolverHandle {
        unsafe {
            dash_sdk_mnemonic_resolver_create_with_passphrase(
                std::ptr::null_mut(),
                english_resolve,
                passphrase_cb,
                noop_destroy,
            )
        }
    }

    const PASSPHRASE_TEST_PATH: &str = "m/9'/1'/5'/0'/0'/0'/0'";

    /// The compressed public key at [`PASSPHRASE_TEST_PATH`] of the wallet of
    /// [`ENGLISH_PHRASE`] and `passphrase`.
    fn public_key_with_passphrase(passphrase: &str) -> [u8; 33] {
        let master = master_key_for_mnemonic(ENGLISH_PHRASE, passphrase, Network::Testnet)
            .expect("master key");
        let path = DerivationPath::from_str(PASSPHRASE_TEST_PATH).expect("path");
        let derived = master.derive_priv(&path).expect("derived key");
        ExtendedPubKey::from_priv(&derived)
            .public_key
            .to_compressed()
    }

    /// Signs at [`PASSPHRASE_TEST_PATH`] through `resolver` for the key
    /// `expected` (empty opts out of the binding), into a buffer that starts
    /// non-zero. Returns the return code, the error tag, the signature length
    /// and the buffer. Destroys `resolver`.
    fn sign_through(
        resolver: *mut MnemonicResolverHandle,
        expected: &[u8],
    ) -> (i32, u8, usize, [u8; 128]) {
        let path = CString::new(PASSPHRASE_TEST_PATH).unwrap();
        let wallet_id = [0u8; 32];
        let data = b"hello";
        let mut sig_buf = [0xAAu8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                0, // ECDSA_SECP256K1
                FFINetwork::Testnet,
                if expected.is_empty() {
                    std::ptr::null()
                } else {
                    expected.as_ptr()
                },
                expected.len(),
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
        (rc, err, sig_len, sig_buf)
    }

    #[test]
    fn should_sign_with_the_key_of_the_wallet_and_its_passphrase() {
        let with_passphrase = public_key_with_passphrase("TREZOR");
        assert_ne!(with_passphrase, public_key_with_passphrase(""));

        let (rc, err, sig_len, _) = sign_through(
            make_passphrase_resolver(trezor_passphrase),
            &with_passphrase,
        );
        assert_eq!((rc, err), (0, SIGN_WITH_RESOLVER_OK));
        assert_eq!(sig_len, 65);
    }

    #[test]
    fn should_refuse_to_sign_for_a_key_of_another_passphrase() {
        // A resolver that returns no passphrase cannot sign for the key of
        // the passphrase wallet.
        let (rc, err, sig_len, sig_buf) = sign_through(
            make_resolver(english_resolve),
            &public_key_with_passphrase("TREZOR"),
        );
        assert_eq!((rc, err), (-1, SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH));
        assert_eq!(sig_len, 0);
        assert_eq!(sig_buf, [0u8; 128]);

        // Nor can one that returns a passphrase sign for the key of the
        // wallet without it.
        let (rc, err, sig_len, sig_buf) = sign_through(
            make_passphrase_resolver(trezor_passphrase),
            &public_key_with_passphrase(""),
        );
        assert_eq!((rc, err), (-1, SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH));
        assert_eq!(sig_len, 0);
        assert_eq!(sig_buf, [0u8; 128]);
    }

    /// A passphrase that cannot be read never becomes an empty one: nothing is
    /// signed, even when the caller opted out of the key binding that would
    /// have caught the wrong key.
    #[test]
    fn should_not_sign_when_the_passphrase_cannot_be_read() {
        for passphrase_cb in [
            unreadable_passphrase as rs_sdk_ffi::MnemonicPassphraseResolveCallback,
            missing_passphrase,
        ] {
            let (rc, err, sig_len, sig_buf) =
                sign_through(make_passphrase_resolver(passphrase_cb), &[]);
            assert_eq!((rc, err), (-1, SIGN_WITH_RESOLVER_ERR_RESOLVER_FAILED));
            assert_eq!(sig_len, 0);
            assert_eq!(sig_buf, [0u8; 128]);
        }
    }

    #[test]
    fn happy_path_signs_and_returns_signature() {
        let resolver = make_resolver(english_resolve);
        let path = CString::new("m/9'/1'/5'/0'/0'/0'/0'").unwrap();
        let wallet_id = [0u8; 32];
        let data = b"hello";
        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                0, // ECDSA_SECP256K1
                FFINetwork::Testnet,
                std::ptr::null(),
                0,
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(err, SIGN_WITH_RESOLVER_OK);
        // dashcore compact-recoverable secp256k1 signature is 65 bytes.
        assert_eq!(sig_len, 65);
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    #[test]
    fn missing_resolver_surfaces_not_found_tag() {
        let resolver = make_resolver(missing_resolve);
        let path = CString::new("m/9'/1'/5'/0'/0'/0'/0'").unwrap();
        let wallet_id = [0u8; 32];
        let data = b"x";
        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                0,
                FFINetwork::Testnet,
                std::ptr::null(),
                0,
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(err, SIGN_WITH_RESOLVER_ERR_RESOLVER_NOT_FOUND);
        assert_eq!(sig_len, 0);
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    #[test]
    fn rejects_unsupported_key_type() {
        let resolver = make_resolver(english_resolve);
        let path = CString::new("m/9'/1'/5'/0'/0'/0'/0'").unwrap();
        let wallet_id = [0u8; 32];
        let data = b"x";
        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                1, // BLS12_381 — not supported
                FFINetwork::Testnet,
                std::ptr::null(),
                0,
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(err, SIGN_WITH_RESOLVER_ERR_UNSUPPORTED_KEY_TYPE);
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The resolver path signs with the EXACT key the DIP-9 identity-auth path
    /// derives: the produced signature verifies against the compressed pubkey
    /// derived independently at the same path from the same mnemonic. This is
    /// the evidence that identity-key signing needs no dedicated FFI — the
    /// generic path primitive produces a correct, key-bound signature for a
    /// `m/9'/coin'/5'/0'/0'/identity'/key'` path just as it does for addresses.
    #[test]
    fn signs_dip9_identity_path_with_the_derived_key() {
        use key_wallet::bip32::ExtendedPubKey;

        // identity_index = 3, key_index = 2.
        let path_str = "m/9'/1'/5'/0'/0'/3'/2'";
        let resolver = make_resolver(english_resolve);
        let path = CString::new(path_str).unwrap();
        let wallet_id = [0u8; 32];
        let data = b"identity state transition bytes";

        // Independently derive the compressed pubkey at the same path from the
        // same mnemonic the resolver returns.
        let mnemonic = parse_mnemonic_any_language(ENGLISH_PHRASE).expect("mnemonic");
        let seed = mnemonic.to_seed("");
        let master = ExtendedPrivKey::new_master(Network::Testnet, &*seed).expect("master");
        let derived = master
            .derive_priv(&DerivationPath::from_str(path_str).unwrap())
            .expect("derive");
        let expected_pubkey = ExtendedPubKey::from_priv(&derived)
            .public_key
            .to_compressed();

        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        // Pass the expected pubkey so the binding check also runs on the happy
        // path (it must accept the key derived at this path).
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                0, // ECDSA_SECP256K1
                FFINetwork::Testnet,
                expected_pubkey.as_ptr(),
                expected_pubkey.len(),
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(err, SIGN_WITH_RESOLVER_OK);
        dash_sdk::dpp::dashcore::signer::verify_data_signature(
            data,
            &sig_buf[..sig_len],
            &expected_pubkey,
        )
        .expect("signature must verify against the key derived at the DIP-9 path");
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The binding rejects BEFORE signing when the key derived at the path does
    /// not reproduce the caller's expected key — a wrong/stale path or a
    /// mis-mapped mnemonic can never yield a signature under the wrong key.
    #[test]
    fn binding_rejects_wrong_expected_pubkey() {
        let resolver = make_resolver(english_resolve);
        let path = CString::new("m/9'/1'/5'/0'/0'/3'/2'").unwrap();
        let wallet_id = [0u8; 32];
        let data = b"x";
        // A pubkey that is NOT the one derived at the path (all 0x02 — a
        // syntactically valid compressed-pubkey prefix, wrong key).
        let wrong_pubkey = [0x02u8; 33];
        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                0,
                FFINetwork::Testnet,
                wrong_pubkey.as_ptr(),
                wrong_pubkey.len(),
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(err, SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH);
        assert_eq!(sig_len, 0, "no signature on a binding mismatch");
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// An `ECDSA_SECP256K1` identity key Platform holds uncompressed (65 bytes)
    /// binds by its point: the key derived at the path signs for it, as it does
    /// for the compressed form, and the uncompressed key of another point is
    /// refused before signing. dpp's ownership check
    /// (`IdentityPublicKey::validate_private_key_bytes`) and the signer match
    /// such a key the same way. The binding is decided for the declared key
    /// type: the same point declared `ECDSA_HASH160`, or the hash declared
    /// `ECDSA_SECP256K1`, is refused, and so is data longer than any ECDSA
    /// key's.
    #[test]
    fn binding_accepts_an_uncompressed_key_of_the_derived_point() {
        use dash_sdk::dpp::dashcore::crypto::ecdsa::EcdsaPublicKey;
        use key_wallet::bip32::ExtendedPubKey;

        let path_str = "m/9'/1'/5'/0'/0'/3'/2'";
        let mnemonic = parse_mnemonic_any_language(ENGLISH_PHRASE).expect("mnemonic");
        let seed = mnemonic.to_seed("");
        let master = ExtendedPrivKey::new_master(Network::Testnet, &*seed).expect("master");
        let derived = master
            .derive_priv(&DerivationPath::from_str(path_str).unwrap())
            .expect("derive");
        let compressed = ExtendedPubKey::from_priv(&derived)
            .public_key
            .to_compressed();
        let uncompressed = EcdsaPublicKey::from_bytes(&compressed)
            .expect("a compressed secp256k1 key")
            .to_uncompressed();
        // The uncompressed key of another point.
        let other = master
            .derive_priv(&DerivationPath::from_str("m/9'/1'/5'/0'/0'/3'/3'").unwrap())
            .expect("derive");
        let other_uncompressed = EcdsaPublicKey::from_bytes(
            &ExtendedPubKey::from_priv(&other).public_key.to_compressed(),
        )
        .expect("a compressed secp256k1 key")
        .to_uncompressed();

        let sign = |key_type: u8, expected: &[u8]| {
            let resolver = make_resolver(english_resolve);
            let path = CString::new(path_str).unwrap();
            let wallet_id = [0u8; 32];
            let data = b"uncompressed identity key";
            let mut sig_buf = [0u8; 128];
            let mut sig_len: usize = 0;
            let mut err: u8 = 0;
            let rc = unsafe {
                dash_sdk_sign_with_mnemonic_resolver_and_path(
                    resolver,
                    wallet_id.as_ptr(),
                    path.as_ptr(),
                    data.as_ptr(),
                    data.len(),
                    key_type,
                    FFINetwork::Testnet,
                    expected.as_ptr(),
                    expected.len(),
                    sig_buf.as_mut_ptr(),
                    sig_buf.len(),
                    &mut sig_len,
                    &mut err,
                )
            };
            unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
            (rc, err, sig_buf[..sig_len].to_vec())
        };

        let (rc, err, signature) = sign(0, &uncompressed);
        assert_eq!((rc, err), (0, SIGN_WITH_RESOLVER_OK));
        dash_sdk::dpp::dashcore::signer::verify_data_signature(
            b"uncompressed identity key",
            &signature,
            &uncompressed,
        )
        .expect("the signature verifies against the uncompressed key");

        let (rc, err, signature) = sign(0, &other_uncompressed);
        assert_eq!((rc, err), (-1, SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH));
        assert!(signature.is_empty(), "no signature for another point");

        // Typed by the declared key type: the point is no ECDSA_HASH160 key's
        // data, nor its hash an ECDSA_SECP256K1 key's.
        let hash = dash_sdk::dpp::util::hash::ripemd160_sha256(&compressed);
        for (key_type, expected) in [
            (2u8, &uncompressed[..]),
            (2, &compressed[..]),
            (0, &hash[..]),
        ] {
            let (rc, err, signature) = sign(key_type, expected);
            assert_eq!(
                (rc, err),
                (-1, SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH),
                "key type {key_type}, {} bytes",
                expected.len()
            );
            assert!(signature.is_empty());
        }
        let (rc, err, _) = sign(2, &hash);
        assert_eq!(
            (rc, err),
            (0, SIGN_WITH_RESOLVER_OK),
            "the hash binds as ECDSA_HASH160"
        );

        // Longer than any ECDSA key's data: refused, never read past 65 bytes.
        let mut too_long = uncompressed.to_vec();
        too_long.push(0);
        let (rc, err, _) = sign(0, &too_long);
        assert_eq!((rc, err), (-1, SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH));
    }

    /// A `HASH160` identity key (key_type 2) binds by the 20-byte
    /// `ripemd160_sha256` of the derived pubkey and signs via the same
    /// secp256k1 path — proving the resolver covers every wallet-derivable
    /// identity key type (so the carried scalar can be dropped for all of them).
    #[test]
    fn binding_accepts_hash160_key_and_signs() {
        use key_wallet::bip32::ExtendedPubKey;

        let path_str = "m/9'/1'/5'/0'/0'/0'/0'";
        let resolver = make_resolver(english_resolve);
        let path = CString::new(path_str).unwrap();
        let wallet_id = [0u8; 32];
        let data = b"hash160 identity sign";

        let mnemonic = parse_mnemonic_any_language(ENGLISH_PHRASE).expect("mnemonic");
        let seed = mnemonic.to_seed("");
        let master = ExtendedPrivKey::new_master(Network::Testnet, &*seed).expect("master");
        let derived = master
            .derive_priv(&DerivationPath::from_str(path_str).unwrap())
            .expect("derive");
        let pubkey = ExtendedPubKey::from_priv(&derived)
            .public_key
            .to_compressed();
        let expected_hash = dash_sdk::dpp::util::hash::ripemd160_sha256(&pubkey);

        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                2, // ECDSA_HASH160
                FFINetwork::Testnet,
                expected_hash.as_ptr(),
                expected_hash.len(),
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(err, SIGN_WITH_RESOLVER_OK);
        dash_sdk::dpp::dashcore::signer::verify_data_signature(data, &sig_buf[..sig_len], &pubkey)
            .expect("HASH160 key signature must verify against its derived pubkey");
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// An `expected_key_data` that is no key data of the declared type fails
    /// closed — it must NOT silently skip the binding or sign. Guards against
    /// a caller passing, e.g., a 32-byte scalar by mistake.
    #[test]
    fn binding_rejects_malformed_expected_length() {
        let resolver = make_resolver(english_resolve);
        let path = CString::new("m/9'/1'/5'/0'/0'/3'/2'").unwrap();
        let wallet_id = [0u8; 32];
        let data = b"x";
        let malformed = [0x02u8; 32]; // 32 bytes: no ECDSA_SECP256K1 key's data
        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                0,
                FFINetwork::Testnet,
                malformed.as_ptr(),
                malformed.len(),
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(err, SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH);
        assert_eq!(sig_len, 0, "malformed binding length must fail closed");
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// A mismatched `expected_key_data` pointer/length pair must fail closed.
    /// `(null, 0)` opts out of the derived-key binding and `(non-null, > 0)`
    /// requests it; a null pointer with a non-zero length, or a real pointer
    /// with length 0, is a marshaling contract violation that would otherwise
    /// silently skip the impersonation-resistance check and sign unbound.
    #[test]
    fn inconsistent_expected_key_data_pointer_length_fails_closed() {
        let resolver = make_resolver(english_resolve);
        let path = CString::new("m/9'/1'/5'/0'/0'/3'/2'").unwrap();
        let wallet_id = [0u8; 32];
        let data = b"x";
        let key = [0x02u8; 33];
        let mut sig_buf = [0u8; 128];

        // (a) null pointer with a non-zero length.
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                0,
                FFINetwork::Testnet,
                std::ptr::null(),
                33,
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(err, SIGN_WITH_RESOLVER_ERR_NULL_POINTER);
        assert_eq!(sig_len, 0, "null ptr + non-zero len must not sign");

        // (b) real pointer with length zero.
        let mut sig_len2: usize = 0;
        let mut err2: u8 = 0;
        let rc2 = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                0,
                FFINetwork::Testnet,
                key.as_ptr(),
                0,
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len2,
                &mut err2,
            )
        };
        assert_eq!(rc2, -1);
        assert_eq!(err2, SIGN_WITH_RESOLVER_ERR_NULL_POINTER);
        assert_eq!(sig_len2, 0, "non-null ptr + zero len must not sign");

        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The 20-byte (HASH160) binding arm must REJECT a wrong hash, not just
    /// accept the right one — a wrong-HASH160 signature is the R9 silent
    /// consensus-reject lockout, so its false branch must be pinned.
    #[test]
    fn binding_rejects_wrong_hash160() {
        let resolver = make_resolver(english_resolve);
        let path = CString::new("m/9'/1'/5'/0'/0'/0'/0'").unwrap();
        let wallet_id = [0u8; 32];
        let data = b"x";
        // ripemd160_sha256 of an unrelated pubkey is a valid-shaped but WRONG
        // 20-byte hash for the key derived at the path above.
        let wrong_hash = dash_sdk::dpp::util::hash::ripemd160_sha256(&[0x03u8; 33]);
        let mut sig_buf = [0u8; 128];
        let mut sig_len: usize = 0;
        let mut err: u8 = 0;
        let rc = unsafe {
            dash_sdk_sign_with_mnemonic_resolver_and_path(
                resolver,
                wallet_id.as_ptr(),
                path.as_ptr(),
                data.as_ptr(),
                data.len(),
                2, // ECDSA_HASH160
                FFINetwork::Testnet,
                wrong_hash.as_ptr(),
                wrong_hash.len(),
                sig_buf.as_mut_ptr(),
                sig_buf.len(),
                &mut sig_len,
                &mut err,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(err, SIGN_WITH_RESOLVER_ERR_PUBKEY_MISMATCH);
        assert_eq!(sig_len, 0, "wrong HASH160 must fail closed");
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The preflight predicate accepts exactly the two wallet-derivable ECDSA
    /// key types (0, 2) and rejects everything else (BLS = 1, script-hash = 3,
    /// the reserved 0xFF, etc.).
    #[test]
    fn predicate_reports_supported_key_types() {
        assert!(unsafe { dash_sdk_resolver_supports_key_type(0) }); // ECDSA_SECP256K1
        assert!(unsafe { dash_sdk_resolver_supports_key_type(2) }); // ECDSA_HASH160
        assert!(!unsafe { dash_sdk_resolver_supports_key_type(1) }); // BLS12_381
        assert!(!unsafe { dash_sdk_resolver_supports_key_type(3) }); // BIP13_SCRIPT_HASH
        assert!(!unsafe { dash_sdk_resolver_supports_key_type(4) }); // EDDSA_25519_HASH160
        assert!(!unsafe { dash_sdk_resolver_supports_key_type(0xFF) });
    }

    /// The preflight predicate and the sign path's UNSUPPORTED_KEY_TYPE
    /// rejection must agree for every `u8`: the predicate returns `true`
    /// iff the sign path does NOT reject that key type as unsupported. This
    /// pins the single-source-of-truth contract so a future change to the
    /// supported set can't drift the two apart.
    #[test]
    fn predicate_agrees_with_sign_path_for_all_key_types() {
        let resolver = make_resolver(english_resolve);
        let path = CString::new("m/9'/1'/5'/0'/0'/0'/0'").unwrap();
        let wallet_id = [0u8; 32];
        let data = b"x";

        for key_type in 0u8..=u8::MAX {
            let supported = unsafe { dash_sdk_resolver_supports_key_type(key_type) };

            let mut sig_buf = [0u8; 128];
            let mut sig_len: usize = 0;
            let mut err: u8 = 0;
            unsafe {
                dash_sdk_sign_with_mnemonic_resolver_and_path(
                    resolver,
                    wallet_id.as_ptr(),
                    path.as_ptr(),
                    data.as_ptr(),
                    data.len(),
                    key_type,
                    FFINetwork::Testnet,
                    std::ptr::null(),
                    0,
                    sig_buf.as_mut_ptr(),
                    sig_buf.len(),
                    &mut sig_len,
                    &mut err,
                );
            }
            let rejected_unsupported = err == SIGN_WITH_RESOLVER_ERR_UNSUPPORTED_KEY_TYPE;
            assert_eq!(
                supported, !rejected_unsupported,
                "predicate and sign path disagree for key_type {key_type}"
            );
        }

        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }
}
