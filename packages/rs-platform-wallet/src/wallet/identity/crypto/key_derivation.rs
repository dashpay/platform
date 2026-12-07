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
        | KeyType::ML_DSA_44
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

/// Whether a key of `key_type` is stored with the derivation breadcrumb of its wallet slot.
/// A host that finds a breadcrumb re-derives the key on the ECDSA identity path and keeps the
/// result under the key's name, so only a key the wallet derives there takes one. A key the
/// wallet derives in the hardened tree takes none until the hosts derive by key type, and a
/// key of a type the wallet does not derive can only have come from outside.
pub(crate) fn takes_a_derivation_breadcrumb(key_type: KeyType) -> bool {
    identity_key_derivation(key_type) == Some(IdentityKeyDerivation::Secp256k1Bip32)
}
