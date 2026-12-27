//! How the wallet derives an identity key of each type from its seed.

use dpp::identity::identity_public_key::hardened_derivation::SeedDerivationTree;
use dpp::identity::KeyType;
use key_wallet::dip9::HardenedKeyType;

/// How the wallet derives an identity key of a type from its seed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityKeyDerivation {
    /// secp256k1 BIP32 at DIP-9's ECDSA identity authentication path,
    /// `m/9'/coin'/5'/0'/0'/identity_index'/key_index'`.
    Secp256k1Bip32,
    /// The Dash hardened tree (`key_wallet::derivation_hardened`), at the same path shape with
    /// Platform's number for the key type as the key type level.
    Hardened(HardenedKeyType),
    /// The Dash P-384 tree (`key_wallet::derivation_p384`), for `ECDSA_P384` keys, at
    /// `m/9'/coin'/5'/0'/10'/identity_index'/key_index'`.
    P384,
}

/// How the wallet derives an identity key of `key_type`, or `None` when it derives no key of
/// the type.
pub fn identity_key_derivation(key_type: KeyType) -> Option<IdentityKeyDerivation> {
    match key_type {
        KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 | KeyType::EDDSA_25519_HASH160 => {
            Some(IdentityKeyDerivation::Secp256k1Bip32)
        }
        KeyType::ML_DSA_65
        | KeyType::SLH_DSA_SHA2_128S
        | KeyType::ML_DSA_65_HASH256
        | KeyType::ML_DSA_44
        | KeyType::BLS12_381
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ECDSA_P384
        | KeyType::ML_DSA_65_ECDSA_P384
        | KeyType::ML_DSA_65_ECDSA_P384_HASH256
        | KeyType::ML_KEM_768_ECDH_P384 => key_type.seed_derivation_tree().map(|tree| match tree {
            SeedDerivationTree::Hardened(hardened_type) => {
                IdentityKeyDerivation::Hardened(hardened_type)
            }
            SeedDerivationTree::P384 => IdentityKeyDerivation::P384,
        }),
    }
}

/// Whether a key of `key_type` is stored with the derivation breadcrumb of its wallet slot by
/// its type alone, without the key's bytes being checked against the key the wallet derives
/// there: the identity update, registration and new-identity paths, which stamp the slot on the
/// keys a caller supplied (an identity update leaves out the ones its caller names external).
/// Only a key on DIP-9's ECDSA identity path is stamped this way, as before the wallet derived
/// post-quantum keys. A key of another type takes its slot only once checked against the seed
/// ([`IdentityKeySeedResolver`](crate::IdentityKeySeedResolver)).
pub(crate) fn takes_a_derivation_breadcrumb(key_type: KeyType) -> bool {
    identity_key_derivation(key_type) == Some(IdentityKeyDerivation::Secp256k1Bip32)
}

/// Whether the wallet signs for an identity key of `key_type` with the key it derives for it:
/// a type the wallet derives ([`identity_key_derivation`]) whose private key alone signs
/// ([`KeyType::signs_with_private_key`]).
pub fn signs_with_derived_identity_key(key_type: KeyType) -> bool {
    identity_key_derivation(key_type).is_some() && key_type.signs_with_private_key()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_sign_with_a_derived_key_for_the_ecdsa_and_post_quantum_signature_types() {
        for key_type in KeyType::all_key_types() {
            assert_eq!(
                signs_with_derived_identity_key(key_type),
                matches!(
                    key_type,
                    KeyType::ECDSA_SECP256K1
                        | KeyType::ECDSA_HASH160
                        | KeyType::ML_DSA_65
                        | KeyType::SLH_DSA_SHA2_128S
                        | KeyType::ML_DSA_65_HASH256
                        | KeyType::ML_DSA_44
                        | KeyType::ECDSA_P384
                        | KeyType::ML_DSA_65_ECDSA_P384
                ),
                "{key_type}"
            );
        }
    }

    /// Platform takes a signature by an ML_DSA_65_ECDSA_P384_HASH256 key and its private key
    /// alone signs, and the wallet still derives none: key-wallet has no branch for the type,
    /// so the wallet neither offers to add one nor signs with a key it would have to guess.
    #[test]
    fn should_not_derive_an_ml_dsa_65_ecdsa_p384_hash256_key() {
        let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        assert!(key_type.signs_with_private_key());
        assert_eq!(identity_key_derivation(key_type), None);
        assert!(!signs_with_derived_identity_key(key_type));
        assert!(!takes_a_derivation_breadcrumb(key_type));
    }

    #[test]
    fn should_stamp_a_breadcrumb_by_type_only_on_the_ecdsa_identity_path() {
        for key_type in KeyType::all_key_types() {
            assert_eq!(
                takes_a_derivation_breadcrumb(key_type),
                matches!(
                    key_type,
                    KeyType::ECDSA_SECP256K1
                        | KeyType::ECDSA_HASH160
                        | KeyType::EDDSA_25519_HASH160
                ),
                "{key_type}"
            );
        }
    }

    #[test]
    fn should_place_each_key_type_where_dpps_rule_places_it() {
        for key_type in KeyType::all_key_types() {
            let expected = match key_type.seed_derivation_tree() {
                Some(SeedDerivationTree::Hardened(hardened_type)) => {
                    Some(IdentityKeyDerivation::Hardened(hardened_type))
                }
                Some(SeedDerivationTree::P384) => Some(IdentityKeyDerivation::P384),
                None => match key_type {
                    KeyType::ECDSA_SECP256K1
                    | KeyType::ECDSA_HASH160
                    | KeyType::EDDSA_25519_HASH160 => Some(IdentityKeyDerivation::Secp256k1Bip32),
                    _ => None,
                },
            };
            assert_eq!(identity_key_derivation(key_type), expected, "{key_type}");
            assert_eq!(
                identity_key_derivation(key_type).and_then(|derivation| match derivation {
                    IdentityKeyDerivation::Hardened(hardened_type) => Some(hardened_type),
                    IdentityKeyDerivation::Secp256k1Bip32 | IdentityKeyDerivation::P384 => {
                        None
                    }
                }),
                key_type.hardened_tree_key_type(),
                "{key_type}"
            );
        }
        for key_type in [KeyType::BLS12_381, KeyType::BIP13_SCRIPT_HASH] {
            assert_eq!(identity_key_derivation(key_type), None, "{key_type}");
        }
    }
}
