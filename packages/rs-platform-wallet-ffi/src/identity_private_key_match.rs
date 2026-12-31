//! Whether a private key a host stores is the private key of an identity key,
//! answered without signing anything.
//!
//! A thin marshal over the wallet's one rule,
//! [`identity_private_key_match`], which the wallet's checked derive
//! (`derive_identity_key_from_seed_for_key`) follows too. The hosts ask it of
//! a private key they hold for a key (the iOS Keychain, the Android Keystore)
//! to tell a usable stored key from one stored under the wrong public key,
//! and from one whose match cannot be decided.

use std::slice;

use dpp::identity::KeyType;
use platform_wallet::wallet::identity::crypto::{
    identity_private_key_match, IdentityPrivateKeyMatch,
};

use crate::types::{FFINetwork, Network};

/// What [`dash_sdk_identity_private_key_match`] found.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityPrivateKeyMatchFFI {
    /// The private key is the key's.
    Matches = 0,
    /// The private key is not the key's: another key's, or not of the size the
    /// key type takes.
    DoesNotMatch = 1,
    /// Whether it is the key's could not be decided: a key type dpp cannot
    /// compute a key from a private key for (a script hash), a byte that is no
    /// key type, a null pointer, or any other failure. Never a mismatch: a host
    /// that would drop or replace a private key on a mismatch keeps it.
    CannotCheck = 2,
}

impl From<IdentityPrivateKeyMatch> for IdentityPrivateKeyMatchFFI {
    fn from(value: IdentityPrivateKeyMatch) -> Self {
        match value {
            IdentityPrivateKeyMatch::Matches => Self::Matches,
            IdentityPrivateKeyMatch::DoesNotMatch => Self::DoesNotMatch,
            IdentityPrivateKeyMatch::CannotCheck => Self::CannotCheck,
        }
    }
}

/// Whether `private_key` is the private key of the identity key of the DPP
/// `key_type` whose data is `public_key_data` (`IdentityPublicKey::data()`, as
/// the identity holds it), for every key type a private key can belong to,
/// without signing anything. The wallet's rule
/// ([`identity_private_key_match`]) decides:
///
/// - A key type a stored private key signs for
///   (`KeyType::signs_with_private_key`: the secp256k1 ECDSA forms,
///   `ECDSA_P384` and the post-quantum signature types) is checked as the
///   signer checks it
///   (`IdentityPublicKey::check_private_key`), so a key that matches here
///   signs: an `ECDSA_SECP256K1` key matches by its point, held compressed
///   (33 bytes) or uncompressed (65 bytes).
/// - Every other key type (`EDDSA_25519_HASH160`, `BLS12_381` and the ML-KEM
///   types, whose private key is a 64 byte seed or, for
///   `ML_KEM_768_ECDH_P384`, that seed then the 48 byte P-384 scalar) is
///   checked by computing its key from the private key
///   (`IdentityPublicKey::validate_private_key_slice`).
///
/// A private key of another key, or of the wrong size for the type, is
/// [`IdentityPrivateKeyMatchFFI::DoesNotMatch`]. A type dpp cannot compute a
/// key from a private key for (`BIP13_SCRIPT_HASH`), a byte that is no key
/// type, a null pointer, and any other failure are
/// [`IdentityPrivateKeyMatchFFI::CannotCheck`], never a mismatch.
///
/// Allocates nothing and keeps no copy: the private key is read in place, and
/// the caller zeroes its buffer. `network` is passed to the check and does
/// not change its answer.
///
/// # Safety
/// - `public_key_data`, when non-null, must point to `public_key_data_len`
///   readable bytes.
/// - `private_key`, when non-null, must point to `private_key_len` readable
///   bytes.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_private_key_match(
    key_type: u8,
    public_key_data: *const u8,
    public_key_data_len: usize,
    private_key: *const u8,
    private_key_len: usize,
    network: FFINetwork,
) -> IdentityPrivateKeyMatchFFI {
    if public_key_data.is_null() || private_key.is_null() {
        return IdentityPrivateKeyMatchFFI::CannotCheck;
    }
    let Ok(key_type) = KeyType::try_from(key_type) else {
        return IdentityPrivateKeyMatchFFI::CannotCheck;
    };
    let network: Network = network.into();
    // Borrowed: the caller owns both buffers and zeroes the private key.
    let public_key_data = slice::from_raw_parts(public_key_data, public_key_data_len);
    let private_key = slice::from_raw_parts(private_key, private_key_len);
    identity_private_key_match(key_type, public_key_data, private_key, network).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::ecdsa::EcdsaSecretKey;
    use IdentityPrivateKeyMatchFFI::{CannotCheck, DoesNotMatch, Matches};

    const NETWORK: Network = Network::Testnet;
    /// A private key valid for every 32 byte key type, the BLS scalar
    /// included (it is below the BLS12-381 group order).
    const PRIVATE_KEY: [u8; 32] = [0x21; 32];
    const OTHER_PRIVATE_KEY: [u8; 32] = [0x22; 32];
    /// An ML-KEM private key: the 64 byte seed its key pair is expanded from.
    const ML_KEM_SEED: [u8; 64] = [0x21; 64];
    const OTHER_ML_KEM_SEED: [u8; 64] = [0x22; 64];
    /// An `ECDSA_P384` private key: a 48 byte scalar (below the curve's
    /// order).
    const P384_PRIVATE_KEY: [u8; 48] = [0x21; 48];
    const OTHER_P384_PRIVATE_KEY: [u8; 48] = [0x22; 48];
    /// An `ML_DSA_65_ECDSA_P384` private key: the 32 byte ML-DSA-65 seed,
    /// then a 48 byte P-384 scalar (below the curve's order).
    const COMPOSITE_PRIVATE_KEY: [u8; 80] = [0x21; 80];
    const OTHER_COMPOSITE_PRIVATE_KEY: [u8; 80] = [0x22; 80];
    /// An `ML_KEM_768_ECDH_P384` private key: the 64 byte ML-KEM seed, then a
    /// 48 byte P-384 scalar (below the curve's order).
    const KEM_COMPOSITE_PRIVATE_KEY: [u8; 112] = [0x21; 112];
    const OTHER_KEM_COMPOSITE_PRIVATE_KEY: [u8; 112] = [0x22; 112];

    /// Runs the export over borrowed slices.
    fn check(
        key_type: u8,
        public_key_data: &[u8],
        private_key: &[u8],
    ) -> IdentityPrivateKeyMatchFFI {
        unsafe {
            dash_sdk_identity_private_key_match(
                key_type,
                public_key_data.as_ptr(),
                public_key_data.len(),
                private_key.as_ptr(),
                private_key.len(),
                FFINetwork::Testnet,
            )
        }
    }

    /// The key data of `private_key` for `key_type`, as dpp computes it.
    fn key_data(key_type: KeyType, private_key: &[u8]) -> Vec<u8> {
        key_type
            .public_key_data_from_private_key_slice(private_key, NETWORK)
            .expect("dpp computes the key data of the private key")
    }

    /// For every key type a private key can belong to, the key's own private
    /// key matches, another private key does not, and a private key of the
    /// wrong size does not: the signing types (ECDSA, HASH160, the
    /// post-quantum signature types) and the others (EdDSA, BLS, ML-KEM, whose
    /// private key is a 64 byte seed, ECDSA P-384, whose private key is a 48
    /// byte scalar, the ML-DSA-65 + ECDSA P-384 composite, whose private key
    /// is 80 bytes, and the ML-KEM-768 + ECDH P-384 composite, whose private
    /// key is 112 bytes, so a 32 byte one is of the wrong size for each)
    /// alike.
    #[test]
    fn should_match_a_private_key_only_against_its_own_key_for_every_key_type() {
        for key_type in [
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_HASH160,
            KeyType::EDDSA_25519_HASH160,
            KeyType::BLS12_381,
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_44,
        ] {
            let data = key_data(key_type, &PRIVATE_KEY);
            assert_eq!(
                check(key_type as u8, &data, &PRIVATE_KEY),
                Matches,
                "{key_type}"
            );
            assert_eq!(
                check(key_type as u8, &data, &OTHER_PRIVATE_KEY),
                DoesNotMatch,
                "{key_type} with another private key"
            );
            assert_eq!(
                check(key_type as u8, &data, &PRIVATE_KEY[..31]),
                DoesNotMatch,
                "{key_type} with a private key of 31 bytes"
            );
        }

        for key_type in [KeyType::ML_KEM_768, KeyType::ML_KEM_1024] {
            let data = key_data(key_type, &ML_KEM_SEED);
            assert_eq!(
                check(key_type as u8, &data, &ML_KEM_SEED),
                Matches,
                "{key_type}"
            );
            assert_eq!(
                check(key_type as u8, &data, &OTHER_ML_KEM_SEED),
                DoesNotMatch,
                "{key_type} with another seed"
            );
            assert_eq!(
                check(key_type as u8, &data, &PRIVATE_KEY),
                DoesNotMatch,
                "{key_type} with a private key of 32 bytes"
            );
        }

        let p384_data = key_data(KeyType::ECDSA_P384, &P384_PRIVATE_KEY);
        let p384 = KeyType::ECDSA_P384 as u8;
        assert_eq!(check(p384, &p384_data, &P384_PRIVATE_KEY), Matches);
        assert_eq!(
            check(p384, &p384_data, &OTHER_P384_PRIVATE_KEY),
            DoesNotMatch,
            "ECDSA_P384 with another scalar"
        );
        assert_eq!(
            check(p384, &p384_data, &PRIVATE_KEY),
            DoesNotMatch,
            "ECDSA_P384 with a private key of 32 bytes"
        );

        let composite_data = key_data(KeyType::ML_DSA_65_ECDSA_P384, &COMPOSITE_PRIVATE_KEY);
        let composite = KeyType::ML_DSA_65_ECDSA_P384 as u8;
        assert_eq!(
            check(composite, &composite_data, &COMPOSITE_PRIVATE_KEY),
            Matches
        );
        assert_eq!(
            check(composite, &composite_data, &OTHER_COMPOSITE_PRIVATE_KEY),
            DoesNotMatch,
            "ML_DSA_65_ECDSA_P384 with another private key"
        );
        assert_eq!(
            check(composite, &composite_data, &PRIVATE_KEY),
            DoesNotMatch,
            "ML_DSA_65_ECDSA_P384 with a private key of 32 bytes"
        );

        let hashed_data = key_data(
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            &COMPOSITE_PRIVATE_KEY,
        );
        let hashed = KeyType::ML_DSA_65_ECDSA_P384_HASH256 as u8;
        assert_eq!(check(hashed, &hashed_data, &COMPOSITE_PRIVATE_KEY), Matches);
        assert_eq!(
            check(hashed, &hashed_data, &OTHER_COMPOSITE_PRIVATE_KEY),
            DoesNotMatch,
            "ML_DSA_65_ECDSA_P384_HASH256 with another private key"
        );
        assert_eq!(
            check(hashed, &hashed_data, &PRIVATE_KEY),
            DoesNotMatch,
            "ML_DSA_65_ECDSA_P384_HASH256 with a private key of 32 bytes"
        );

        let kem_composite_data =
            key_data(KeyType::ML_KEM_768_ECDH_P384, &KEM_COMPOSITE_PRIVATE_KEY);
        let kem_composite = KeyType::ML_KEM_768_ECDH_P384 as u8;
        assert_eq!(
            check(
                kem_composite,
                &kem_composite_data,
                &KEM_COMPOSITE_PRIVATE_KEY
            ),
            Matches
        );
        assert_eq!(
            check(
                kem_composite,
                &kem_composite_data,
                &OTHER_KEM_COMPOSITE_PRIVATE_KEY
            ),
            DoesNotMatch,
            "ML_KEM_768_ECDH_P384 with another private key"
        );
        for other_size in [
            &PRIVATE_KEY[..],
            &ML_KEM_SEED[..],
            &COMPOSITE_PRIVATE_KEY[..],
        ] {
            assert_eq!(
                check(kem_composite, &kem_composite_data, other_size),
                DoesNotMatch,
                "ML_KEM_768_ECDH_P384 with a private key of {} bytes",
                other_size.len()
            );
        }
    }

    /// An `ECDSA_SECP256K1` key matches its private key whether the identity
    /// holds it compressed (33 bytes) or uncompressed (65 bytes), as the
    /// signer accepts it; another private key matches neither.
    #[test]
    fn should_match_an_ecdsa_key_held_compressed_or_uncompressed() {
        let public_key = EcdsaSecretKey::from_bytes(&PRIVATE_KEY)
            .expect("a valid scalar")
            .public_key();
        let encodings: [Vec<u8>; 2] = [
            public_key.to_compressed().to_vec(),
            public_key.to_uncompressed().to_vec(),
        ];
        for data in encodings {
            assert_eq!(
                check(KeyType::ECDSA_SECP256K1 as u8, &data, &PRIVATE_KEY),
                Matches,
                "{} bytes",
                data.len()
            );
            assert_eq!(
                check(KeyType::ECDSA_SECP256K1 as u8, &data, &OTHER_PRIVATE_KEY),
                DoesNotMatch,
                "{} bytes",
                data.len()
            );
        }
    }

    /// A script hash key cannot be checked against a private key, and neither
    /// can a byte that is no key type: neither is a mismatch.
    #[test]
    fn should_not_decide_a_key_type_no_private_key_gives_or_a_byte_that_is_no_key_type() {
        assert_eq!(
            check(KeyType::BIP13_SCRIPT_HASH as u8, &[1; 20], &PRIVATE_KEY),
            CannotCheck
        );
        let ecdsa_data = key_data(KeyType::ECDSA_SECP256K1, &PRIVATE_KEY);
        for not_a_key_type in [200u8, 0xFF] {
            assert_eq!(
                check(not_a_key_type, &ecdsa_data, &PRIVATE_KEY),
                CannotCheck,
                "{not_a_key_type}"
            );
        }
    }

    /// A script hash key is not decided whatever the size of the private key
    /// offered for it: a 31 or 16 byte one, which dpp refuses by its size
    /// before it looks at the key type, is not a mismatch either.
    #[test]
    fn should_not_decide_a_script_hash_key_for_a_private_key_of_any_size() {
        let script_hash = [0x5C; 20];
        for private_key in [&PRIVATE_KEY[..31], &PRIVATE_KEY[..16]] {
            assert_eq!(
                check(KeyType::BIP13_SCRIPT_HASH as u8, &script_hash, private_key),
                CannotCheck,
                "a private key of {} bytes",
                private_key.len()
            );
        }
    }

    /// A null public key data or private key pointer is not a mismatch.
    #[test]
    fn should_not_decide_with_a_null_pointer() {
        let ecdsa_data = key_data(KeyType::ECDSA_SECP256K1, &PRIVATE_KEY);
        let null_data = unsafe {
            dash_sdk_identity_private_key_match(
                KeyType::ECDSA_SECP256K1 as u8,
                std::ptr::null(),
                0,
                PRIVATE_KEY.as_ptr(),
                PRIVATE_KEY.len(),
                FFINetwork::Testnet,
            )
        };
        assert_eq!(null_data, CannotCheck);
        let null_private_key = unsafe {
            dash_sdk_identity_private_key_match(
                KeyType::ECDSA_SECP256K1 as u8,
                ecdsa_data.as_ptr(),
                ecdsa_data.len(),
                std::ptr::null(),
                0,
                FFINetwork::Testnet,
            )
        };
        assert_eq!(null_private_key, CannotCheck);
    }

    /// The discriminants are the codes the JNI bridge hands Kotlin and the C
    /// header gives Swift.
    #[test]
    fn should_keep_the_discriminants_the_hosts_read() {
        assert_eq!(Matches as i32, 0);
        assert_eq!(DoesNotMatch as i32, 1);
        assert_eq!(CannotCheck as i32, 2);
    }
}
