//! Whether a private key is the private key of an identity key.

use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::ProtocolError;
use key_wallet::Network;

/// What [`identity_private_key_match`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityPrivateKeyMatch {
    /// The private key is the key's.
    Matches,
    /// The private key is not the key's: another key's, or not of the size the key type
    /// takes.
    DoesNotMatch,
    /// Whether it is the key's could not be decided: the key type is one dpp cannot compute a
    /// key from a private key for (a script hash), or the check failed for another reason. Never
    /// a mismatch: a caller that would drop or replace a private key on a mismatch keeps it.
    CannotCheck,
}

/// An identity key of `key_type` whose data is `public_key_data`, for dpp's checks of a private
/// key against a key and its signing. Only the key type and the data take part in either; the
/// other fields are placeholders.
pub(crate) fn identity_key_with_data(
    key_type: KeyType,
    public_key_data: &[u8],
) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: 0,
        key_type,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        data: public_key_data.to_vec().into(),
        read_only: false,
        disabled_at: None,
        contract_bounds: None,
    }
    .into()
}

/// Whether `private_key` is the private key of the identity key of `key_type` whose data is
/// `public_key_data` (`IdentityPublicKey::data()`), without signing anything. The one rule the
/// wallet's checked derive and the hosts' checks of a stored private key follow:
///
/// - A key type a private key signs for (`KeyType::signs_with_private_key`: the ECDSA forms and
///   the post-quantum signature types) is checked as the signer checks it
///   (`IdentityPublicKey::check_private_key`), so a key that matches here signs: an
///   `ECDSA_SECP256K1` key is matched by its point, held compressed (33 bytes) or uncompressed
///   (65 bytes).
/// - Every other key type (EdDSA, BLS, ML-KEM, `ECDSA_P384` and `ML_DSA_65_ECDSA_P384`) is
///   checked by computing its key from the private key
///   (`IdentityPublicKey::validate_private_key_slice`).
///
/// A private key of the wrong size for the type does not match. A type dpp cannot compute a key
/// from a private key for (a script hash), and any other failure, is [`CannotCheck`].
///
/// [`CannotCheck`]: IdentityPrivateKeyMatch::CannotCheck
pub fn identity_private_key_match(
    key_type: KeyType,
    public_key_data: &[u8],
    private_key: &[u8],
    network: Network,
) -> IdentityPrivateKeyMatch {
    // No private key gives a script hash, so a script hash key is never decided, whatever the
    // size of the bytes offered for it: dpp would refuse a wrong size before the key type.
    if key_type == KeyType::BIP13_SCRIPT_HASH {
        return IdentityPrivateKeyMatch::CannotCheck;
    }
    let key = identity_key_with_data(key_type, public_key_data);
    let result = if key_type.signs_with_private_key() {
        key.check_private_key(private_key, network).map(|()| true)
    } else {
        key.validate_private_key_slice(private_key, network)
    };
    match result {
        Ok(true) => IdentityPrivateKeyMatch::Matches,
        Ok(false)
        | Err(
            ProtocolError::InvalidSignaturePublicKeyError(_)
            | ProtocolError::PrivateKeySizeError { .. }
            | ProtocolError::PrivateKeyWrongSizeError { .. },
        ) => IdentityPrivateKeyMatch::DoesNotMatch,
        Err(_) => IdentityPrivateKeyMatch::CannotCheck,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::identity::network::derive_identity_key_from_seed;
    use dashcore::crypto::ecdsa::EcdsaSecretKey;
    use key_wallet::mnemonic::Mnemonic;

    const TEST_MNEMONIC: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    const NETWORK: Network = Network::Testnet;

    fn seed() -> zeroize::Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid English test mnemonic")
            .to_seed("")
    }

    /// Every type the wallet derives matches its own private key and not the private key of
    /// another slot's key, and a private key of the wrong size does not match.
    #[test]
    fn should_match_a_private_key_only_against_its_own_key() {
        for key_type in [
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_HASH160,
            KeyType::EDDSA_25519_HASH160,
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_44,
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ECDSA_P384,
            KeyType::ML_DSA_65_ECDSA_P384,
            KeyType::ML_KEM_768_ECDH_P384,
        ] {
            let key = derive_identity_key_from_seed(&seed(), NETWORK, key_type, 0, 1)
                .expect("the wallet derives the key type");
            let other = derive_identity_key_from_seed(&seed(), NETWORK, key_type, 0, 2)
                .expect("the wallet derives the key type");
            assert_eq!(
                identity_private_key_match(
                    key_type,
                    &key.public_key_data,
                    &key.private_key,
                    NETWORK
                ),
                IdentityPrivateKeyMatch::Matches,
                "{key_type}"
            );
            assert_eq!(
                identity_private_key_match(
                    key_type,
                    &key.public_key_data,
                    &other.private_key,
                    NETWORK
                ),
                IdentityPrivateKeyMatch::DoesNotMatch,
                "{key_type}"
            );
            assert_eq!(
                identity_private_key_match(
                    key_type,
                    &key.public_key_data,
                    &key.private_key[..16],
                    NETWORK
                ),
                IdentityPrivateKeyMatch::DoesNotMatch,
                "{key_type} with a short private key"
            );
        }
    }

    /// An `ECDSA_SECP256K1` key matches its private key held uncompressed (65 bytes) as well as
    /// compressed, as the signer accepts it; another point does not.
    #[test]
    fn should_match_an_ecdsa_key_held_in_either_encoding() {
        let secret = [7u8; 32];
        let other = [8u8; 32];
        let public = EcdsaSecretKey::from_bytes(&secret)
            .expect("a valid scalar")
            .public_key();
        let encodings: [Vec<u8>; 2] = [
            public.to_compressed().to_vec(),
            public.to_uncompressed().to_vec(),
        ];
        for data in encodings {
            assert_eq!(
                identity_private_key_match(KeyType::ECDSA_SECP256K1, &data, &secret, NETWORK),
                IdentityPrivateKeyMatch::Matches,
                "{} bytes",
                data.len()
            );
            assert_eq!(
                identity_private_key_match(KeyType::ECDSA_SECP256K1, &data, &other, NETWORK),
                IdentityPrivateKeyMatch::DoesNotMatch,
                "{} bytes",
                data.len()
            );
        }
    }

    /// An ML-KEM key matches its 64 byte seed, whether the wallet derived it or it came from
    /// outside, and a private key of another size does not match it.
    #[test]
    fn should_match_an_ml_kem_key_by_its_seed_and_refuse_another_size() {
        for key_type in [KeyType::ML_KEM_768, KeyType::ML_KEM_1024] {
            let seed = [9u8; 64];
            let data = key_type
                .public_key_data_from_private_key_slice(&seed, NETWORK)
                .expect("the encapsulation key of the seed");
            assert_eq!(
                identity_private_key_match(key_type, &data, &seed, NETWORK),
                IdentityPrivateKeyMatch::Matches,
                "{key_type}"
            );
            assert_eq!(
                identity_private_key_match(key_type, &data, &[8u8; 64], NETWORK),
                IdentityPrivateKeyMatch::DoesNotMatch,
                "{key_type} with another seed"
            );
            assert_eq!(
                identity_private_key_match(key_type, &data, &seed[..32], NETWORK),
                IdentityPrivateKeyMatch::DoesNotMatch,
                "{key_type} with a 32 byte private key"
            );
        }
    }

    /// The ECDSA_P384 and ML_DSA_65_ECDSA_P384 keys, which the wallet does not sign with from a
    /// stored private key yet, are checked against their private keys (a 48 byte scalar, and an
    /// 80 byte ML-DSA-65 seed with a P-384 scalar), whether the wallet derived them or they came
    /// from outside: a key's own private key matches it, another one and one of the wrong size
    /// do not.
    #[test]
    fn should_match_the_p384_and_composite_keys_by_their_private_keys() {
        for key_type in [KeyType::ECDSA_P384, KeyType::ML_DSA_65_ECDSA_P384] {
            let size = key_type.private_key_size();
            let private_key = vec![7u8; size];
            let other = vec![8u8; size];
            let data = key_type
                .public_key_data_from_private_key_slice(&private_key, NETWORK)
                .expect("the key of a valid private key");
            assert_eq!(
                identity_private_key_match(key_type, &data, &private_key, NETWORK),
                IdentityPrivateKeyMatch::Matches,
                "{key_type}"
            );
            assert_eq!(
                identity_private_key_match(key_type, &data, &other, NETWORK),
                IdentityPrivateKeyMatch::DoesNotMatch,
                "{key_type} with another private key"
            );
            assert_eq!(
                identity_private_key_match(key_type, &data, &private_key[..32], NETWORK),
                IdentityPrivateKeyMatch::DoesNotMatch,
                "{key_type} with a 32 byte private key"
            );
        }
    }

    /// A script hash key cannot be checked against a private key: never a mismatch, whatever
    /// the size of the private key offered for it.
    #[test]
    fn should_not_decide_a_key_type_no_private_key_gives() {
        for private_key in [&[2u8; 32][..], &[2u8; 16][..], &[][..]] {
            assert_eq!(
                identity_private_key_match(
                    KeyType::BIP13_SCRIPT_HASH,
                    &[1; 20],
                    private_key,
                    NETWORK
                ),
                IdentityPrivateKeyMatch::CannotCheck,
                "{} byte private key",
                private_key.len()
            );
        }
    }
}
