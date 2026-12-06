//! How the wallet derives an identity key of each type from its seed.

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
}

/// How the wallet derives an identity key of `key_type`, or `None` when it derives no key of
/// the type. The one rule the wallet's identity key derivation and the derivation breadcrumbs
/// ([`takes_a_derivation_breadcrumb`]) follow.
///
/// The ECDSA and hashed ECDSA keys take the ECDSA path, and an EdDSA key too, its bytes read
/// as an Ed25519 seed. Every other key type is derived in the hardened tree when dpp's rule
/// for that tree (`KeyType::hardened_tree_key_type`, which the JavaScript wallet follows too)
/// places it there: today `ML_DSA_65`, `SLH_DSA_SHA2_128S` and `ML_DSA_65_HASH256`, each under
/// its own number. The wallet derives no BLS identity key (BIP32 on the BLS curve is a
/// different derivation from the secp256k1 one), no ML-KEM key yet (key-wallet has no ML-KEM
/// leaf at this pin), no ECDSA_P384 or ML_DSA_65_ECDSA_P384 key and no script hash key. The
/// match is exhaustive on purpose: a key type added later does not compile until it is placed.
pub fn identity_key_derivation(key_type: KeyType) -> Option<IdentityKeyDerivation> {
    match key_type {
        KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 | KeyType::EDDSA_25519_HASH160 => {
            Some(IdentityKeyDerivation::Secp256k1Bip32)
        }
        KeyType::ML_DSA_65
        | KeyType::SLH_DSA_SHA2_128S
        | KeyType::ML_DSA_65_HASH256
        | KeyType::BLS12_381
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ECDSA_P384
        | KeyType::ML_DSA_65_ECDSA_P384 => key_type
            .hardened_tree_key_type()
            .map(IdentityKeyDerivation::Hardened),
    }
}

/// Whether a key of `key_type` is stored with the derivation breadcrumb of its wallet slot by
/// its type alone, without the key's bytes being checked against the key the wallet derives
/// there: the identity update, registration and new-identity paths, which stamp the slot on the
/// keys a caller supplied. Only a key on DIP-9's ECDSA identity path is stamped this way, as
/// before the wallet derived post-quantum keys.
///
/// A post-quantum key takes its slot's breadcrumb only where Rust derived the key of its type
/// at the slot and compared it with the key (`IdentityPublicKey::validate_private_key_slice`):
/// discovery and loading. A breadcrumb stamped on an unchecked post-quantum key would let a host
/// report a key it cannot sign with as signable, and select it over one that can. A key of a
/// type the wallet does not derive (BLS, ML-KEM, ECDSA_P384, ML_DSA_65_ECDSA_P384, a script
/// hash) takes none on any path.
pub(crate) fn takes_a_derivation_breadcrumb(key_type: KeyType) -> bool {
    identity_key_derivation(key_type) == Some(IdentityKeyDerivation::Secp256k1Bip32)
}

/// Whether the wallet signs for an identity key of `key_type` with the key it derives for it:
/// a type the wallet derives ([`identity_key_derivation`]) whose private key alone signs
/// ([`KeyType::signs_with_private_key`]). The two ECDSA forms and the three post-quantum
/// signature types; not an EdDSA key, which the wallet derives but Platform checks no
/// signature by.
pub fn signs_with_derived_identity_key(key_type: KeyType) -> bool {
    identity_key_derivation(key_type).is_some() && key_type.signs_with_private_key()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The types the wallet signs for with a derived key are exactly the ECDSA forms and the
    /// post-quantum signature types.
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
                ),
                "{key_type}"
            );
        }
    }

    /// Only the ECDSA-path types are stamped with a breadcrumb by type alone; the post-quantum
    /// types, which the wallet derives too, take one only once derived and compared, and BLS,
    /// ML-KEM and script hash keys take none.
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
}
