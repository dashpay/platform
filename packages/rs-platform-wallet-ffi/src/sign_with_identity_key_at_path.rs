//! Signs for an identity key with the key the wallet derives at the key's
//! stored derivation breadcrumb, from the wallet's mnemonic read through the
//! host's mnemonic resolver.
//!
//! A host that keeps a key's breadcrumb as a path string (the path
//! `platform_wallet_identity_key_derivation_path` gives) hands this export the
//! key type, that path and the key's data. Rust reads the slot from the path,
//! refuses a path that is not the key type's identity path, derives the key of
//! that type there and signs only when it is the identity key
//! ([`sign_with_identity_key_at_path_from_seed`]). The host decides nothing:
//! not the scheme, not the slot, not whether the derived key is the key.
//!
//! The platform-address signer keeps
//! [`crate::sign_with_mnemonic_resolver::dash_sdk_sign_with_mnemonic_resolver_and_path`].

use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;
use std::str::FromStr;

use dpp::identity::KeyType;
use key_wallet::bip32::DerivationPath;
use platform_wallet::wallet::identity::crypto::signs_with_derived_identity_key;
use platform_wallet::wallet::identity::network::{
    identity_key_slot_from_derivation_path, sign_with_identity_key_at_path_from_seed,
};
use rs_sdk_ffi::MnemonicResolverHandle;

use crate::error::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver_classified;
use crate::types::{FFINetwork, Network};
use crate::unwrap_result_or_return;

/// Whether [`dash_sdk_sign_with_identity_key_at_path_with_resolver`] signs for
/// identity keys of `key_type`: the two secp256k1 ECDSA forms, `ECDSA_P384`
/// and the post-quantum signature types, `0`, `2`, `5`, `8`, `9`, `10`, `11`
/// and `12` (`signs_with_derived_identity_key`, which follows dpp's
/// `KeyType::signs_with_private_key`; `ECDSA_P384`, 10, signs from its 48 byte
/// scalar and `ML_DSA_65_ECDSA_P384`, 11, from its 80 byte private key). A
/// byte that is no key type answers `false`, and so does a type the wallet
/// derives but does not sign with (EdDSA and the ML-KEM types,
/// `ML_KEM_768_ECDH_P384` included).
///
/// For a preflight (a `canSign` check) that has no data to sign. Agrees with
/// the sign export for every byte: it refuses exactly the types this answers
/// `false` for, with `ErrorInvalidParameter`.
///
/// # Safety
/// Takes a plain `u8` and touches no pointer; always safe to call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_resolver_signs_identity_key_type(key_type: u8) -> bool {
    signs_with_key_type(key_type)
}

fn signs_with_key_type(key_type: u8) -> bool {
    KeyType::try_from(key_type).is_ok_and(signs_with_derived_identity_key)
}

/// Signs `data` for the identity key of `key_type` whose data is
/// `public_key_data` (`IdentityPublicKey::data()`), with the key the wallet
/// whose mnemonic `mnemonic_resolver_handle` resolves for `wallet_id_bytes`
/// (empty BIP-39 passphrase) derives at `derivation_path`, the key's stored
/// breadcrumb.
///
/// The signature is in the scheme of the key's type: 65 bytes for an ECDSA
/// key, 2,420 for ML-DSA-44, 3,309 for ML-DSA-65, 5,261 for ML-DSA-65-HASH256
/// (the public key, then the signature) and 7,856 for SLH-DSA-SHA2-128s.
///
/// # Returns
/// - `Success`: `*out_signature` points to `*out_signature_len` Rust-owned
///   bytes; free them with `platform_wallet_bytes_free(*out_signature,
///   *out_signature_len)`.
/// - `NotFound`: the wallet derives no private key of this key at the path:
///   the path is not the key type's identity path at any slot (another key
///   type's, another network's, no identity key path at all; answered before
///   the resolver is asked), or the key derived there is another key. Nothing
///   was signed.
/// - `ErrorInvalidParameter`: `key_type` is no key type, or one the wallet
///   does not sign for with a key it derives
///   ([`dash_sdk_resolver_signs_identity_key_type`] answers `false`); or
///   `derivation_path` is not UTF-8 or no derivation path. Checked before the
///   resolver is asked.
/// - `ErrorNullPointer`: a required pointer is null (`data` may be null only
///   with `data_len == 0`).
/// - `ErrorSigningKeyUnavailable`: the resolver holds no mnemonic for the
///   wallet (`mnemonic_resolver_result::NOT_FOUND`), so no key can be derived.
/// - `ErrorWalletOperation` (`ErrorUtf8Conversion` for a mnemonic that is not
///   UTF-8): any other resolver failure, a mnemonic that is not BIP-39, or a
///   signature that could not be made.
///
/// On every failure `*out_signature` is null and `*out_signature_len` is `0`.
/// The mnemonic, the seed and the derived private key are wiped before this
/// returns.
///
/// # Safety
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and stay valid for the call.
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `derivation_path` must be a NUL-terminated C string.
/// - `public_key_data` must point to `public_key_data_len` readable bytes.
/// - `data`, when `data_len > 0`, must point to `data_len` readable bytes.
/// - `out_signature` and `out_signature_len` must be writable.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn dash_sdk_sign_with_identity_key_at_path_with_resolver(
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    wallet_id_bytes: *const u8,
    network: FFINetwork,
    key_type: u8,
    derivation_path: *const c_char,
    public_key_data: *const u8,
    public_key_data_len: usize,
    data: *const u8,
    data_len: usize,
    out_signature: *mut *mut u8,
    out_signature_len: *mut usize,
) -> PlatformWalletFFIResult {
    if out_signature.is_null() || out_signature_len.is_null() {
        return null_pointer("out_signature and out_signature_len must not be null");
    }
    *out_signature = ptr::null_mut();
    *out_signature_len = 0;

    if mnemonic_resolver_handle.is_null()
        || wallet_id_bytes.is_null()
        || derivation_path.is_null()
        || public_key_data.is_null()
        || (data.is_null() && data_len > 0)
    {
        return null_pointer(
            "mnemonic_resolver_handle, wallet_id_bytes, derivation_path and public_key_data \
             must not be null, nor data with a length",
        );
    }

    // The key type and the path are checked before the resolver is asked, so
    // a request the wallet refuses never reads the mnemonic.
    let key_type = match KeyType::try_from(key_type) {
        Ok(key_type) if signs_with_derived_identity_key(key_type) => key_type,
        _ => {
            return invalid_parameter(format!(
                "key type {key_type} is not signed with a key the wallet derives"
            ));
        }
    };
    let path = unwrap_result_or_return!(CStr::from_ptr(derivation_path)
        .to_str()
        .map_err(|e| invalid_parameter(format!("derivation_path is not UTF-8: {e}"))));
    let path = unwrap_result_or_return!(DerivationPath::from_str(path)
        .map_err(|e| invalid_parameter(format!("derivation_path is no derivation path: {e}"))));
    let network: Network = network.into();
    // A path that is the key type's identity path at no slot gives no key of
    // this key whatever the seed. Answered before the resolver is asked, so a
    // stale or foreign breadcrumb never reads the mnemonic; the library checks
    // the path again when it signs.
    if identity_key_slot_from_derivation_path(network, key_type, &path).is_none() {
        return no_key_at_path(key_type, &path);
    }

    let wallet_id: [u8; 32] = ptr::read(wallet_id_bytes as *const [u8; 32]);
    let seed = match resolve_seed_from_resolver_classified(mnemonic_resolver_handle, &wallet_id) {
        Ok(seed) => seed,
        Err(failure) if failure.mnemonic_not_stored => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorSigningKeyUnavailable,
                "mnemonic resolver: no mnemonic stored for the supplied wallet_id",
            );
        }
        Err(failure) => return failure.result,
    };

    let public_key_data = std::slice::from_raw_parts(public_key_data, public_key_data_len);
    let data: &[u8] = if data_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(data, data_len)
    };
    let signature = match sign_with_identity_key_at_path_from_seed(
        &seed,
        network,
        key_type,
        &path,
        public_key_data,
        data,
    ) {
        Ok(Some(signature)) => signature,
        Ok(None) => return no_key_at_path(key_type, &path),
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                e.to_string(),
            );
        }
    };
    drop(seed);

    // Capacity equals length, as `platform_wallet_bytes_free` rebuilds it.
    let signature = signature.into_boxed_slice();
    *out_signature_len = signature.len();
    *out_signature = Box::into_raw(signature) as *mut u8;
    PlatformWalletFFIResult::ok()
}

fn no_key_at_path(key_type: KeyType, path: &DerivationPath) -> PlatformWalletFFIResult {
    PlatformWalletFFIResult::err(
        PlatformWalletFFIResultCode::NotFound,
        format!("the wallet derives no private key of this {key_type} key at {path}"),
    )
}

fn null_pointer(message: &str) -> PlatformWalletFFIResult {
    PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorNullPointer, message)
}

fn invalid_parameter(message: String) -> PlatformWalletFFIResult {
    PlatformWalletFFIResult::err(PlatformWalletFFIResultCode::ErrorInvalidParameter, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::{missing_mnemonic_resolver, test_mnemonic_resolver};
    use crate::utils::platform_wallet_bytes_free;
    use dpp::serialization::PlatformMessageSignable;
    use platform_wallet::seed_for_mnemonic;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use platform_wallet::wallet::identity::network::{
        derive_identity_key_from_seed, identity_key_derivation_path, DerivedIdentityKey,
    };
    use rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy;
    use std::ffi::CString;
    use PlatformWalletFFIResultCode::{
        ErrorInvalidParameter, ErrorNullPointer, ErrorSigningKeyUnavailable, NotFound, Success,
    };

    const NETWORK: Network = Network::Testnet;
    const WALLET_ID: [u8; 32] = [7; 32];
    const DATA: &[u8] = b"identity state transition bytes";

    fn derived(key_type: KeyType, identity_index: u32, key_index: u32) -> DerivedIdentityKey {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("a valid mnemonic");
        derive_identity_key_from_seed(&seed, NETWORK, key_type, identity_index, key_index)
            .expect("the wallet derives the key type")
    }

    fn path_of(key_type: KeyType, identity_index: u32, key_index: u32) -> CString {
        let path = identity_key_derivation_path(NETWORK, key_type, identity_index, key_index)
            .expect("a path");
        CString::new(path.to_string()).unwrap()
    }

    /// Runs the export and returns its code and the signature it wrote
    /// (freed through `platform_wallet_bytes_free`).
    fn sign(
        resolver: *mut MnemonicResolverHandle,
        key_type: u8,
        path: &CStr,
        public_key_data: &[u8],
    ) -> (PlatformWalletFFIResultCode, Option<Vec<u8>>) {
        let mut signature: *mut u8 = ptr::NonNull::dangling().as_ptr();
        let mut signature_len: usize = 3;
        let result = unsafe {
            dash_sdk_sign_with_identity_key_at_path_with_resolver(
                resolver,
                WALLET_ID.as_ptr(),
                FFINetwork::Testnet,
                key_type,
                path.as_ptr(),
                public_key_data.as_ptr(),
                public_key_data.len(),
                DATA.as_ptr(),
                DATA.len(),
                &mut signature,
                &mut signature_len,
            )
        };
        if result.code != Success {
            assert!(signature.is_null(), "{:?}", result.code);
            assert_eq!(signature_len, 0, "{:?}", result.code);
            return (result.code, None);
        }
        let bytes = unsafe { std::slice::from_raw_parts(signature, signature_len) }.to_vec();
        unsafe { platform_wallet_bytes_free(signature, signature_len) };
        (result.code, Some(bytes))
    }

    /// Checks `signature` as Platform checks a signature by the key, as the
    /// library's own test does: dpp checks no message signature by a hash key,
    /// so a HASH160 key's is checked against the compressed key it hashes, and
    /// an ML_DSA_65_HASH256 key's (the public key, then the signature) as a
    /// state transition's is.
    fn assert_verifies(key_type: KeyType, key: &DerivedIdentityKey, signature: &[u8]) {
        match key_type {
            KeyType::ML_DSA_65_HASH256 => {
                dpp::util::ml_dsa_65::verify_data_signature_with_public_key(
                    DATA,
                    signature,
                    &key.public_key_data,
                )
                .expect("the signature verifies against the hashed key");
            }
            KeyType::ECDSA_HASH160 => {
                let ecdsa = derived(KeyType::ECDSA_SECP256K1, 1, 2);
                let verified = DATA.verify_signature(
                    KeyType::ECDSA_SECP256K1,
                    &ecdsa.public_key_data,
                    signature,
                );
                assert!(verified.is_valid(), "{key_type}: {:?}", verified.errors);
            }
            _ => {
                let verified = DATA.verify_signature(key_type, &key.public_key_data, signature);
                assert!(verified.is_valid(), "{key_type}: {:?}", verified.errors);
            }
        }
    }

    /// For every type the wallet signs for with a derived key, signing at the
    /// key's path with its data gives a signature Platform accepts for the key,
    /// of the size the key type's scheme makes. The path of another slot or
    /// another key type, and the data of another key, give `NotFound`.
    #[test]
    fn should_sign_at_an_identity_key_path_only_for_the_key_derived_there() {
        let resolver = test_mnemonic_resolver();
        for (key_type, signature_len) in [
            (KeyType::ECDSA_SECP256K1, 65),
            (KeyType::ECDSA_HASH160, 65),
            (KeyType::ML_DSA_65, 3_309),
            (KeyType::SLH_DSA_SHA2_128S, 7_856),
            (KeyType::ML_DSA_65_HASH256, 5_261),
            (KeyType::ML_DSA_44, 2_420),
            (KeyType::ECDSA_P384, 96),
            (KeyType::ML_DSA_65_ECDSA_P384, 3_405),
        ] {
            let key = derived(key_type, 1, 2);
            let path = path_of(key_type, 1, 2);
            let (code, signature) = sign(resolver, key_type as u8, &path, &key.public_key_data);
            assert_eq!(code, Success, "{key_type}");
            let signature = signature.expect("a signature");
            assert_eq!(signature.len(), signature_len, "{key_type}");
            assert_verifies(key_type, &key, &signature);

            let other_slot = path_of(key_type, 1, 3);
            assert_eq!(
                sign(resolver, key_type as u8, &other_slot, &key.public_key_data).0,
                NotFound,
                "{key_type} at another slot's path"
            );
            let other_type = if key_type == KeyType::ML_DSA_65 {
                KeyType::SLH_DSA_SHA2_128S
            } else {
                KeyType::ML_DSA_65
            };
            let other_type_path = path_of(other_type, 1, 2);
            assert_eq!(
                sign(
                    resolver,
                    key_type as u8,
                    &other_type_path,
                    &key.public_key_data
                )
                .0,
                NotFound,
                "{key_type} at the {other_type} path"
            );
            let other_key = derived(key_type, 1, 3);
            assert_eq!(
                sign(resolver, key_type as u8, &path, &other_key.public_key_data).0,
                NotFound,
                "{key_type} with another key's data"
            );
        }
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// A key type the wallet does not sign for with a derived key, a path that
    /// does not parse and a null pointer are refused before the resolver is
    /// asked; a resolver holding no mnemonic gives `ErrorSigningKeyUnavailable`.
    /// A key type the wallet derives but does not sign with is refused at its
    /// own path with its own data too.
    #[test]
    fn should_refuse_unsigned_key_types_bad_input_and_a_missing_mnemonic() {
        // Reaching this resolver gives `ErrorSigningKeyUnavailable`, so an
        // `ErrorInvalidParameter` proves the refusal came first.
        let resolver = missing_mnemonic_resolver();
        let ecdsa_path = path_of(KeyType::ECDSA_SECP256K1, 0, 0);
        let ecdsa = derived(KeyType::ECDSA_SECP256K1, 0, 0);
        for key_type in [
            KeyType::BLS12_381 as u8,
            KeyType::EDDSA_25519_HASH160 as u8,
            KeyType::ML_KEM_768 as u8,
            KeyType::ML_KEM_768_ECDH_P384 as u8,
            // Signs, and the wallet derives no key of the type.
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 as u8,
            15,
            0xFF,
        ] {
            assert_eq!(
                sign(resolver, key_type, &ecdsa_path, &ecdsa.public_key_data).0,
                ErrorInvalidParameter,
                "{key_type}"
            );
        }
        for key_type in [
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ML_KEM_768_ECDH_P384,
        ] {
            let key = derived(key_type, 0, 1);
            let own_path = path_of(key_type, 0, 1);
            assert_eq!(
                sign(resolver, key_type as u8, &own_path, &key.public_key_data).0,
                ErrorInvalidParameter,
                "{key_type} at its own path"
            );
        }
        for path in ["not a path", "m/9'/1'/x'"] {
            let path = CString::new(path).unwrap();
            assert_eq!(
                sign(resolver, 0, &path, &ecdsa.public_key_data).0,
                ErrorInvalidParameter,
                "{path:?}"
            );
        }
        let not_utf8 = CString::new(vec![b'm', 0xFF]).unwrap();
        assert_eq!(
            sign(resolver, 0, &not_utf8, &ecdsa.public_key_data).0,
            ErrorInvalidParameter
        );

        assert_eq!(
            sign(resolver, 0, &ecdsa_path, &ecdsa.public_key_data).0,
            ErrorSigningKeyUnavailable,
            "resolver NOT_FOUND"
        );
        // A path that is not the key type's identity path is answered before
        // the resolver is asked: `NotFound`, not the resolver's failure.
        assert_eq!(
            sign(
                resolver,
                KeyType::ML_DSA_65 as u8,
                &ecdsa_path,
                &ecdsa.public_key_data
            )
            .0,
            NotFound,
            "an ECDSA path for an ML_DSA_65 key"
        );

        let mut signature: *mut u8 = ptr::null_mut();
        let mut signature_len: usize = 0;
        let null_data = unsafe {
            dash_sdk_sign_with_identity_key_at_path_with_resolver(
                resolver,
                WALLET_ID.as_ptr(),
                FFINetwork::Testnet,
                0,
                ecdsa_path.as_ptr(),
                ecdsa.public_key_data.as_ptr(),
                ecdsa.public_key_data.len(),
                ptr::null(),
                1,
                &mut signature,
                &mut signature_len,
            )
        };
        assert_eq!(null_data.code, ErrorNullPointer);
        let null_out = unsafe {
            dash_sdk_sign_with_identity_key_at_path_with_resolver(
                resolver,
                WALLET_ID.as_ptr(),
                FFINetwork::Testnet,
                0,
                ecdsa_path.as_ptr(),
                ecdsa.public_key_data.as_ptr(),
                ecdsa.public_key_data.len(),
                DATA.as_ptr(),
                DATA.len(),
                ptr::null_mut(),
                &mut signature_len,
            )
        };
        assert_eq!(null_out.code, ErrorNullPointer);
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The preflight predicate and the sign export agree for every byte: the
    /// export refuses with `ErrorInvalidParameter` exactly the types the
    /// predicate answers `false` for, and the predicate answers `true` for
    /// exactly the ECDSA forms and the post-quantum signature types. The
    /// ECDSA path keeps it cheap: no post-quantum key is derived, since the
    /// path is not their identity path.
    #[test]
    fn should_agree_with_the_sign_export_for_every_key_type_byte() {
        let resolver = test_mnemonic_resolver();
        let path = path_of(KeyType::ECDSA_SECP256K1, 0, 0);
        let ecdsa = derived(KeyType::ECDSA_SECP256K1, 0, 0);
        for key_type in 0u8..=u8::MAX {
            let signs = unsafe { dash_sdk_resolver_signs_identity_key_type(key_type) };
            let (code, _) = sign(resolver, key_type, &path, &ecdsa.public_key_data);
            assert_eq!(
                signs,
                code != ErrorInvalidParameter,
                "predicate and sign export disagree for key type {key_type} ({code:?})"
            );
            // ECDSA_SECP256K1, ECDSA_HASH160, ML_DSA_65, SLH_DSA_SHA2_128S,
            // ML_DSA_65_HASH256, ECDSA_P384, ML_DSA_65_ECDSA_P384 and ML_DSA_44. Not
            // ML_DSA_65_ECDSA_P384_HASH256 (14), which signs but is not derived.
            assert_eq!(
                signs,
                [0, 2, 5, 8, 9, 10, 11, 12].contains(&key_type),
                "key type {key_type}"
            );
        }
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }
}
