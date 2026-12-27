//! An identity key of any type the wallet derives, at a slot, from the
//! wallet's mnemonic read through the host's mnemonic resolver.
//!
//! The ECDSA-only sibling is
//! [`crate::derive_identity_key_at_slot::dash_sdk_derive_identity_key_at_slot_with_resolver`].
//! This one takes the key type and derives as the wallet derives that type
//! ([`derive_identity_key_from_seed`]): DIP-9's ECDSA identity path for
//! `ECDSA_SECP256K1`, `ECDSA_HASH160` and `EDDSA_25519_HASH160`, the hardened
//! tree for the post-quantum, ML-KEM and composite types, and the P-384 tree
//! for `ECDSA_P384`. Given the identity key's data, it hands back
//! the derived key only when it is that key
//! ([`derive_identity_key_from_seed_for_key`]).

use std::ffi::CString;
use std::os::raw::c_char;
use std::ptr;

use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::KeyType;
use platform_wallet::wallet::identity::network::{
    derive_identity_key_from_seed, derive_identity_key_from_seed_for_key,
    identity_key_derivation_path, DerivedIdentityKey,
};
use rs_sdk_ffi::MnemonicResolverHandle;
use zeroize::Zeroize;

use crate::error::*;
use crate::identity_keys_from_mnemonic::resolve_seed_from_resolver;
use crate::types::{FFINetwork, Network};
use crate::{check_ptr, unwrap_result_or_return};

/// An identity key derived by
/// [`dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`]. Every
/// pointer is Rust-owned; release the whole struct with
/// [`dash_sdk_derived_identity_key_free`], which wipes the private key first.
#[repr(C)]
pub struct DerivedIdentityKeyFFI {
    /// The private key in the form dpp takes it for the key's type
    /// (`KeyType::private_key_size`): a 32-byte secp256k1 scalar or ML-DSA-44,
    /// ML-DSA-65 or SLH-DSA seed, a 64-byte ML-KEM seed (`d || z`), a 48-byte P-384
    /// scalar, the 80 bytes of an ML-DSA-65 + P-384 composite key (the
    /// ML-DSA-65 seed, then the P-384 scalar), or the 112 bytes of an
    /// ML-KEM-768 + ECDH P-384 composite key (the ML-KEM seed, then the P-384
    /// scalar). Its length depends on the key type; read `private_key_len`
    /// bytes.
    pub private_key: *mut u8,
    /// Number of bytes at `private_key`.
    pub private_key_len: usize,
    /// The key's data as an identity holds it (`IdentityPublicKey::data()`):
    /// the secp256k1 key, its HASH160, the HASH160 of an Ed25519 key, an
    /// ML-DSA-44, ML-DSA-65 or SLH-DSA-SHA2-128s public key, the SHA-256 of an
    /// ML-DSA-65 key, an ML-KEM encapsulation key, a compressed P-384 key, a
    /// composite ML-DSA-65 + P-384 key, or a composite ML-KEM-768 + ECDH P-384
    /// encapsulation key.
    ///
    /// A checked derive (`expected_public_key_data` set) hands back the
    /// expected data verbatim, so for an `ECDSA_SECP256K1` key it is in the
    /// encoding the identity holds: the 33-byte compressed key, or the
    /// 65-byte uncompressed one when the identity holds it so. An unchecked
    /// derive (`(null, 0)`) hands back the compressed 33-byte key.
    pub public_key_data: *mut u8,
    /// Number of bytes at `public_key_data`.
    pub public_key_data_len: usize,
    /// NUL-terminated derivation path of the key, as the wallet keeps it for
    /// the key's breadcrumb (`identity_key_derivation_path`).
    pub derivation_path: *mut c_char,
    /// The key's public key hash as dpp defines it
    /// (`IdentityPublicKey::public_key_hash`), the 20 bytes an identity is
    /// found by: the key's data itself, unchanged, for `ECDSA_HASH160` and
    /// `EDDSA_25519_HASH160` (their 20 bytes are already a HASH160), and
    /// RIPEMD160(SHA256) of the data for every other type the wallet derives.
    /// All zero in an empty struct.
    pub public_key_hash: [u8; 20],
}

impl DerivedIdentityKeyFFI {
    /// A struct that holds nothing; what every call writes before it can fail.
    pub const fn empty() -> Self {
        Self {
            private_key: ptr::null_mut(),
            private_key_len: 0,
            public_key_data: ptr::null_mut(),
            public_key_data_len: 0,
            derivation_path: ptr::null_mut(),
            public_key_hash: [0; 20],
        }
    }
}

/// Derives the identity key of `key_type` at `(identity_index, key_index)` of
/// the wallet whose mnemonic `mnemonic_resolver_handle` resolves for
/// `wallet_id_bytes` (empty BIP-39 passphrase), as the wallet derives that
/// key type.
///
/// With `expected_public_key_data` set to the identity key's data
/// (`IdentityPublicKey::data()`, `expected_public_key_data_len` bytes), the
/// key is handed back only when its public key data is that data; when the
/// wallet derives another key at the slot the call fails with `NotFound` and
/// `*out_key` holds nothing. `(null, 0)` skips the check. A pointer without a
/// length, or a length without a pointer, fails with `ErrorInvalidParameter`.
///
/// # Returns
/// - `Success`: `*out_key` holds the key; free it with
///   [`dash_sdk_derived_identity_key_free`].
/// - `ErrorInvalidParameter`: `key_type` is no key type, or one the wallet
///   does not derive (BLS, a script hash); an index at `2^31` or
///   above; a mismatched expected-data pointer and length. Checked before the
///   resolver is asked.
/// - `NotFound`: the key derived at the slot is not the expected key.
/// - `ErrorNullPointer`: `out_key`, `wallet_id_bytes` or
///   `mnemonic_resolver_handle` is null.
/// - `ErrorWalletOperation` (`ErrorUtf8Conversion` for a mnemonic that is not
///   UTF-8): the resolver failed or held no mnemonic, the mnemonic is not
///   BIP-39, or the derivation failed. The messages are those of
///   `dash_sdk_derive_identity_key_at_slot_with_resolver`.
///
/// On every failure `*out_key` is left empty (null pointers, zero lengths).
///
/// # Safety
/// - `out_key` must point to a writable [`DerivedIdentityKeyFFI`]; whatever it
///   held is overwritten without being freed.
/// - `wallet_id_bytes` must point to 32 readable bytes.
/// - `mnemonic_resolver_handle` must come from
///   `dash_sdk_mnemonic_resolver_create` and stay valid for the call.
/// - `expected_public_key_data`, when non-null, must point to
///   `expected_public_key_data_len` readable bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
    network: FFINetwork,
    wallet_id_bytes: *const u8,
    mnemonic_resolver_handle: *mut MnemonicResolverHandle,
    key_type: u8,
    identity_index: u32,
    key_index: u32,
    expected_public_key_data: *const u8,
    expected_public_key_data_len: usize,
    out_key: *mut DerivedIdentityKeyFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_key);
    *out_key = DerivedIdentityKeyFFI::empty();

    check_ptr!(wallet_id_bytes);
    check_ptr!(mnemonic_resolver_handle);

    // `(null, 0)` opts out of the check and `(non-null, > 0)` asks for it. A
    // mixed pair is a marshalling fault that would otherwise hand back a key
    // nothing was checked against, so it fails closed.
    if expected_public_key_data.is_null() != (expected_public_key_data_len == 0) {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "expected_public_key_data and expected_public_key_data_len must be both set or \
             both empty",
        );
    }

    let network: Network = network.into();
    // The key type and the slot are checked before the resolver is asked, so
    // a request the wallet refuses never reads the mnemonic.
    let key_type = unwrap_result_or_return!(KeyType::try_from(key_type).map_err(|e| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            e.to_string(),
        )
    }));
    let path = unwrap_result_or_return!(identity_key_derivation_path(
        network,
        key_type,
        identity_index,
        key_index
    )
    .map_err(|e| PlatformWalletFFIResult::err(
        PlatformWalletFFIResultCode::ErrorInvalidParameter,
        e.to_string()
    )));

    let wallet_id: [u8; 32] = ptr::read(wallet_id_bytes as *const [u8; 32]);
    let seed = unwrap_result_or_return!(resolve_seed_from_resolver(
        mnemonic_resolver_handle,
        &wallet_id
    ));

    let derived = if expected_public_key_data.is_null() {
        derive_identity_key_from_seed(&seed, network, key_type, identity_index, key_index).map(Some)
    } else {
        let expected =
            std::slice::from_raw_parts(expected_public_key_data, expected_public_key_data_len);
        derive_identity_key_from_seed_for_key(
            &seed,
            network,
            key_type,
            identity_index,
            key_index,
            expected,
        )
    };
    drop(seed);
    let derived = match derived {
        Ok(Some(derived)) => derived,
        Ok(None) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::NotFound,
                format!(
                    "the {key_type} key the wallet derives at (identity={identity_index}, \
                     key={key_index}) is not the expected key"
                ),
            );
        }
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorWalletOperation,
                e.to_string(),
            );
        }
    };

    // The fallible steps come first, while `derived` still wipes its private
    // key on drop.
    let public_key_hash =
        unwrap_result_or_return!(public_key_hash_of(key_type, &derived.public_key_data));
    let path = unwrap_result_or_return!(CString::new(path.to_string()));
    *out_key = into_ffi(derived, path, public_key_hash);
    PlatformWalletFFIResult::ok()
}

/// dpp's public key hash (`IdentityPublicKey::public_key_hash`) of the key of
/// `key_type` whose data is `public_key_data`. Only the key type and the data
/// take part in it; the other fields are placeholders.
fn public_key_hash_of(
    key_type: KeyType,
    public_key_data: &[u8],
) -> Result<[u8; 20], PlatformWalletFFIResult> {
    IdentityPublicKeyV0 {
        key_type,
        data: public_key_data.to_vec().into(),
        ..Default::default()
    }
    .public_key_hash()
    .map_err(|e| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorWalletOperation,
            format!("Failed to hash the derived {key_type} key: {e}"),
        )
    })
}

/// Moves `derived` and `path` into Rust-owned allocations for the host.
///
/// The private key is copied into an allocation of exactly its length and the
/// zeroizing original is wiped when it drops here. Converting the original
/// `Vec` itself could reallocate it (a capacity above its length), leaving an
/// unwiped copy in freed memory.
fn into_ffi(
    derived: DerivedIdentityKey,
    path: CString,
    public_key_hash: [u8; 20],
) -> DerivedIdentityKeyFFI {
    let DerivedIdentityKey {
        private_key,
        public_key_data,
    } = derived;
    let mut private_key_box: Box<[u8]> = vec![0u8; private_key.len()].into_boxed_slice();
    private_key_box.copy_from_slice(&private_key);
    drop(private_key);
    let private_key_len = private_key_box.len();
    let private_key = Box::into_raw(private_key_box) as *mut u8;

    let public_key_data = public_key_data.into_boxed_slice();
    let public_key_data_len = public_key_data.len();
    let public_key_data = Box::into_raw(public_key_data) as *mut u8;

    DerivedIdentityKeyFFI {
        private_key,
        private_key_len,
        public_key_data,
        public_key_data_len,
        derivation_path: path.into_raw(),
        public_key_hash,
    }
}

/// Wipes the private key bytes `key` points at, in place, with a volatile
/// write the optimizer cannot drop. Frees nothing.
///
/// # Safety
/// `key.private_key`, when non-null, must point to `key.private_key_len`
/// writable bytes.
unsafe fn zeroize_private_key(key: &mut DerivedIdentityKeyFFI) {
    if !key.private_key.is_null() {
        std::slice::from_raw_parts_mut(key.private_key, key.private_key_len).zeroize();
    }
}

/// Frees a key written by
/// [`dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`]: wipes the
/// private key bytes first, frees every allocation, and resets the struct to
/// null pointers and zero lengths, so a second call (or a call on a struct a
/// failed derive left empty) does nothing. A null `key` does nothing.
///
/// # Safety
/// `key`, when non-null, must point to a [`DerivedIdentityKeyFFI`] written by
/// [`dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`] (or left
/// empty by it), and its allocations must not be freed any other way.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_derived_identity_key_free(key: *mut DerivedIdentityKeyFFI) {
    if key.is_null() {
        return;
    }
    let key = &mut *key;
    zeroize_private_key(key);
    if !key.private_key.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
            key.private_key,
            key.private_key_len,
        )));
    }
    if !key.public_key_data.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
            key.public_key_data,
            key.public_key_data_len,
        )));
    }
    if !key.derivation_path.is_null() {
        drop(CString::from_raw(key.derivation_path));
    }
    *key = DerivedIdentityKeyFFI::empty();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixtures::{missing_mnemonic_resolver, test_mnemonic_resolver};
    use dashcore::hashes::hash160;
    use platform_wallet::seed_for_mnemonic;
    use platform_wallet::test_support::TEST_PLATFORM_WALLET_MNEMONIC;
    use rs_sdk_ffi::dash_sdk_mnemonic_resolver_destroy;
    use std::ffi::CStr;
    use PlatformWalletFFIResultCode::{
        ErrorInvalidParameter, ErrorNullPointer, ErrorWalletOperation, NotFound, Success,
    };

    const NETWORK: Network = Network::Testnet;
    const WALLET_ID: [u8; 32] = [7; 32];

    /// The key types the wallet derives, of every private key size: 32 bytes
    /// (the ECDSA forms and the post-quantum signature types), 64 (ML-KEM), 48
    /// (ECDSA_P384), 80 (ML_DSA_65_ECDSA_P384) and 112 (ML_KEM_768_ECDH_P384).
    const DERIVED_TYPES: [KeyType; 11] = [
        KeyType::ECDSA_SECP256K1,
        KeyType::ECDSA_HASH160,
        KeyType::ML_DSA_65,
        KeyType::SLH_DSA_SHA2_128S,
        KeyType::ML_DSA_65_HASH256,
        KeyType::ML_DSA_44,
        KeyType::ML_KEM_768,
        KeyType::ML_KEM_1024,
        KeyType::ECDSA_P384,
        KeyType::ML_DSA_65_ECDSA_P384,
        KeyType::ML_KEM_768_ECDH_P384,
    ];

    fn expected(key_type: KeyType, identity_index: u32, key_index: u32) -> DerivedIdentityKey {
        let seed = seed_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "").expect("a valid mnemonic");
        derive_identity_key_from_seed(&seed, NETWORK, key_type, identity_index, key_index)
            .expect("the wallet derives the key type")
    }

    /// Runs the export with the test mnemonic's resolver (or `resolver`) and
    /// returns its code and what it wrote.
    fn derive(
        resolver: *mut MnemonicResolverHandle,
        key_type: u8,
        identity_index: u32,
        key_index: u32,
        expected_data: Option<&[u8]>,
    ) -> (PlatformWalletFFIResultCode, DerivedIdentityKeyFFI) {
        let (data, len) = match expected_data {
            Some(data) => (data.as_ptr(), data.len()),
            None => (ptr::null(), 0),
        };
        // Garbage in the out struct: a failure must still leave it empty.
        let mut out = DerivedIdentityKeyFFI {
            private_key: ptr::NonNull::dangling().as_ptr(),
            private_key_len: 3,
            public_key_data: ptr::NonNull::dangling().as_ptr(),
            public_key_data_len: 3,
            derivation_path: ptr::NonNull::dangling().as_ptr(),
            public_key_hash: [0xEE; 20],
        };
        let result = unsafe {
            dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                FFINetwork::Testnet,
                WALLET_ID.as_ptr(),
                resolver,
                key_type,
                identity_index,
                key_index,
                data,
                len,
                &mut out,
            )
        };
        (result.code, out)
    }

    fn assert_empty(key: &DerivedIdentityKeyFFI, context: &str) {
        assert!(key.private_key.is_null(), "{context}");
        assert_eq!(key.private_key_len, 0, "{context}");
        assert!(key.public_key_data.is_null(), "{context}");
        assert_eq!(key.public_key_data_len, 0, "{context}");
        assert!(key.derivation_path.is_null(), "{context}");
        assert_eq!(key.public_key_hash, [0; 20], "{context}");
    }

    fn private_key_of(key: &DerivedIdentityKeyFFI) -> &[u8] {
        unsafe { std::slice::from_raw_parts(key.private_key, key.private_key_len) }
    }

    fn public_key_data_of(key: &DerivedIdentityKeyFFI) -> &[u8] {
        unsafe { std::slice::from_raw_parts(key.public_key_data, key.public_key_data_len) }
    }

    /// For every type the wallet derives, the export hands back the private key
    /// and public key data `derive_identity_key_from_seed` gives at the slot,
    /// with the key type's identity path, both without the check and with the
    /// key's own data as expected data. Freeing wipes and resets it, and a
    /// second free does nothing.
    #[test]
    fn should_derive_each_key_type_the_wallet_derives_as_the_library_does() {
        let resolver = test_mnemonic_resolver();
        for key_type in DERIVED_TYPES {
            let expected_key = expected(key_type, 1, 2);
            let expected_path = identity_key_derivation_path(NETWORK, key_type, 1, 2)
                .expect("a path")
                .to_string();
            for expected_data in [None, Some(expected_key.public_key_data.as_slice())] {
                let (code, mut key) = derive(resolver, key_type as u8, 1, 2, expected_data);
                let context = format!("{key_type}, checked: {}", expected_data.is_some());
                assert_eq!(code, Success, "{context}");
                assert_eq!(
                    private_key_of(&key),
                    &expected_key.private_key[..],
                    "{context}"
                );
                assert_eq!(
                    key.private_key_len,
                    key_type.private_key_size(),
                    "{context}"
                );
                assert_eq!(
                    public_key_data_of(&key),
                    expected_key.public_key_data.as_slice(),
                    "{context}"
                );
                let path = unsafe { CStr::from_ptr(key.derivation_path) };
                assert_eq!(path.to_str().unwrap(), expected_path, "{context}");
                assert_eq!(
                    key.public_key_hash,
                    canonical_hash(key_type, &expected_key.public_key_data),
                    "{context}"
                );

                unsafe { dash_sdk_derived_identity_key_free(&mut key) };
                assert_empty(&key, &context);
                unsafe { dash_sdk_derived_identity_key_free(&mut key) };
                assert_empty(&key, &context);
            }
        }
        unsafe { dash_sdk_derived_identity_key_free(ptr::null_mut()) };
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The hash an identity is found by, by dpp's rule written out here: the
    /// 20 bytes of an `ECDSA_HASH160` or `EDDSA_25519_HASH160` key are its
    /// hash, returned unchanged; every other type's data is hashed with
    /// RIPEMD160(SHA256).
    fn canonical_hash(key_type: KeyType, public_key_data: &[u8]) -> [u8; 20] {
        if matches!(
            key_type,
            KeyType::ECDSA_HASH160 | KeyType::EDDSA_25519_HASH160
        ) {
            public_key_data.try_into().expect("a 20-byte HASH160 key")
        } else {
            hash160::Hash::hash(public_key_data).to_byte_array()
        }
    }

    /// The hash handed back is dpp's (`IdentityPublicKey::public_key_hash`),
    /// not a hash of the data whatever the type: for an `ECDSA_HASH160` key it
    /// is the key's data, which is already the hash of the compressed key, and
    /// for an `ECDSA_SECP256K1` key at the same slot it is that same hash.
    #[test]
    fn should_hand_back_the_hash_an_identity_is_found_by() {
        let resolver = test_mnemonic_resolver();
        let (code, mut hash160_key) = derive(resolver, KeyType::ECDSA_HASH160 as u8, 0, 3, None);
        assert_eq!(code, Success);
        let (code, mut ecdsa_key) = derive(resolver, KeyType::ECDSA_SECP256K1 as u8, 0, 3, None);
        assert_eq!(code, Success);

        assert_eq!(
            &hash160_key.public_key_hash[..],
            public_key_data_of(&hash160_key)
        );
        assert_eq!(hash160_key.public_key_hash, ecdsa_key.public_key_hash);
        assert_ne!(
            hash160_key.public_key_hash,
            hash160::Hash::hash(public_key_data_of(&hash160_key)).to_byte_array(),
            "the HASH160 key's data is not hashed again"
        );

        unsafe { dash_sdk_derived_identity_key_free(&mut hash160_key) };
        unsafe { dash_sdk_derived_identity_key_free(&mut ecdsa_key) };
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The wallet derives an `EDDSA_25519_HASH160` key (on the ECDSA identity
    /// path, its 32 bytes read as an Ed25519 seed), and the hash handed back
    /// for it is its 20 bytes of data unchanged, as dpp's
    /// `IdentityPublicKey::public_key_hash` gives it, not a hash of the hash.
    /// The same holds with the key's data as expected data.
    #[test]
    fn should_hand_back_an_eddsa_hash160_keys_data_as_its_hash() {
        let resolver = test_mnemonic_resolver();
        let expected_key = expected(KeyType::EDDSA_25519_HASH160, 0, 3);
        assert_eq!(expected_key.public_key_data.len(), 20);
        for expected_data in [None, Some(expected_key.public_key_data.as_slice())] {
            let context = format!("checked: {}", expected_data.is_some());
            let (code, mut eddsa_key) = derive(
                resolver,
                KeyType::EDDSA_25519_HASH160 as u8,
                0,
                3,
                expected_data,
            );
            assert_eq!(code, Success, "{context}");
            assert_eq!(
                public_key_data_of(&eddsa_key),
                expected_key.public_key_data.as_slice(),
                "{context}"
            );
            assert_eq!(
                &eddsa_key.public_key_hash[..],
                public_key_data_of(&eddsa_key),
                "{context}"
            );
            assert_eq!(
                eddsa_key.public_key_hash,
                canonical_hash(KeyType::EDDSA_25519_HASH160, &expected_key.public_key_data),
                "{context}"
            );
            assert_ne!(
                eddsa_key.public_key_hash,
                hash160::Hash::hash(public_key_data_of(&eddsa_key)).to_byte_array(),
                "the EdDSA key's data is not hashed again ({context})"
            );
            unsafe { dash_sdk_derived_identity_key_free(&mut eddsa_key) };
        }
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// With another key's data as expected data, the wallet's key at the slot
    /// is not handed back: `NotFound`, and nothing in the out struct.
    #[test]
    fn should_refuse_a_derived_key_that_is_not_the_expected_key() {
        let resolver = test_mnemonic_resolver();
        for key_type in DERIVED_TYPES {
            let other_slot = expected(key_type, 1, 3);
            let (code, key) = derive(
                resolver,
                key_type as u8,
                1,
                2,
                Some(&other_slot.public_key_data),
            );
            assert_eq!(code, NotFound, "{key_type}");
            assert_empty(&key, &key_type.to_string());
        }
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// A key type the wallet does not derive is refused before the resolver is
    /// asked, even when the expected data is the ECDSA key a legacy breadcrumb
    /// would find at the slot, and so is a byte that is no key type, an index
    /// out of the hardened range, and a mismatched expected-data pair.
    #[test]
    fn should_refuse_key_types_the_wallet_does_not_derive_and_bad_input() {
        // The resolver reports no mnemonic: reaching it would give
        // `ErrorWalletOperation`, not `ErrorInvalidParameter`.
        let resolver = missing_mnemonic_resolver();
        let ecdsa = expected(KeyType::ECDSA_SECP256K1, 0, 0);
        for key_type in [
            KeyType::BLS12_381 as u8,
            KeyType::BIP13_SCRIPT_HASH as u8,
            0xFF,
        ] {
            for expected_data in [None, Some(ecdsa.public_key_data.as_slice())] {
                let (code, key) = derive(resolver, key_type, 0, 0, expected_data);
                assert_eq!(code, ErrorInvalidParameter, "{key_type}");
                assert_empty(&key, &key_type.to_string());
            }
        }

        let (code, key) = derive(resolver, 0, 1 << 31, 0, None);
        assert_eq!(code, ErrorInvalidParameter);
        assert_empty(&key, "identity index out of range");

        let mut key = DerivedIdentityKeyFFI::empty();
        for (data, len) in [(ptr::null(), 33), (ecdsa.public_key_data.as_ptr(), 0)] {
            let result = unsafe {
                dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                    FFINetwork::Testnet,
                    WALLET_ID.as_ptr(),
                    resolver,
                    0,
                    0,
                    0,
                    data,
                    len,
                    &mut key,
                )
            };
            assert_eq!(result.code, ErrorInvalidParameter, "{len}");
            assert_empty(&key, "mismatched expected-data pair");
        }
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// A resolver that holds no mnemonic fails the derive as the ECDSA-only
    /// export does; a null required pointer fails with `ErrorNullPointer`.
    #[test]
    fn should_report_resolver_and_pointer_failures() {
        let resolver = missing_mnemonic_resolver();
        let (code, key) = derive(resolver, KeyType::ML_DSA_65 as u8, 0, 0, None);
        assert_eq!(code, ErrorWalletOperation);
        assert_empty(&key, "resolver NOT_FOUND");

        let mut key = DerivedIdentityKeyFFI::empty();
        let result = unsafe {
            dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                FFINetwork::Testnet,
                WALLET_ID.as_ptr(),
                ptr::null_mut(),
                0,
                0,
                0,
                ptr::null(),
                0,
                &mut key,
            )
        };
        assert_eq!(result.code, ErrorNullPointer);
        let result = unsafe {
            dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                FFINetwork::Testnet,
                WALLET_ID.as_ptr(),
                resolver,
                0,
                0,
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
            )
        };
        assert_eq!(result.code, ErrorNullPointer);
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }

    /// The free wipes the private key bytes before it frees them: the wipe step
    /// is observed on a live allocation, since freed memory cannot be read.
    #[test]
    fn should_wipe_the_private_key_before_freeing_it() {
        let resolver = test_mnemonic_resolver();
        let (code, mut key) = derive(resolver, KeyType::ML_DSA_65 as u8, 0, 1, None);
        assert_eq!(code, Success);
        assert!(private_key_of(&key).iter().any(|byte| *byte != 0));

        unsafe { zeroize_private_key(&mut key) };
        assert!(private_key_of(&key).iter().all(|byte| *byte == 0));

        unsafe { dash_sdk_derived_identity_key_free(&mut key) };
        assert_empty(&key, "freed");
        unsafe { dash_sdk_mnemonic_resolver_destroy(resolver) };
    }
}
