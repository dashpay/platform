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
    /// Platform's number for the key type as the key type level. It derives from the BIP39 seed
    /// only, so a wallet made from an extended private key cannot derive these keys.
    Hardened(HardenedKeyType),
    /// The Dash P-384 tree (`key_wallet::derivation_p384`), for `ECDSA_P384` keys, at
    /// `m/9'/coin'/5'/0'/10'/identity_index'/key_index'`. It derives from the BIP39 seed only,
    /// like the hardened tree.
    P384,
}

/// How the wallet derives an identity key of `key_type`, or `None` when it derives no key of
/// the type. The one rule the wallet's identity key derivation and the derivation breadcrumbs
/// ([`takes_a_derivation_breadcrumb`]) follow.
///
/// The ECDSA and hashed ECDSA keys take the ECDSA path, and an EdDSA key too, its bytes read
/// as an Ed25519 seed. Every other key type is derived where dpp's rule for the trees that
/// derive from the seed alone (`KeyType::seed_derivation_tree`, which the JavaScript wallets
/// follow too) places it: the hardened tree for `ML_DSA_65`, `ML_KEM_768`, `ML_KEM_1024`,
/// `SLH_DSA_SHA2_128S`, `ML_DSA_65_HASH256`, `ML_DSA_65_ECDSA_P384` and `ML_DSA_44`, each under
/// its own number, and the P-384 tree for `ECDSA_P384`. The wallet derives no BLS identity key (BIP32 on
/// the BLS curve is a different derivation from the secp256k1 one) and no script hash key. The
/// match is exhaustive on purpose: a key type added later does not compile until it is placed.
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
        | KeyType::ML_DSA_65_ECDSA_P384 => key_type.seed_derivation_tree().map(|tree| match tree {
            SeedDerivationTree::Hardened(hardened_type) => {
                IdentityKeyDerivation::Hardened(hardened_type)
            }
            SeedDerivationTree::P384 => IdentityKeyDerivation::P384,
        }),
    }
}

/// Whether a key of `key_type` is stored with the derivation breadcrumb of its wallet slot.
/// A host that finds a breadcrumb re-derives the key on the ECDSA identity path and keeps the
/// result under the key's name, so only a key the wallet derives there takes one. A key the
/// wallet derives in the hardened tree or the P-384 tree takes none until the hosts derive by
/// key type, and a key of a type the wallet does not derive can only have come from outside.
pub(crate) fn takes_a_derivation_breadcrumb(key_type: KeyType) -> bool {
    identity_key_derivation(key_type) == Some(IdentityKeyDerivation::Secp256k1Bip32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wallet places every key type dpp's rule places, in the same tree, and the
    /// secp256k1 family on the BIP32 path; it derives no BLS and no script hash key. So the
    /// wallet and the JavaScript wallets, which ask dpp, never derive a key of one type in two
    /// places.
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
