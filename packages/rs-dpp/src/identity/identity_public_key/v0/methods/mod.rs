#[cfg(feature = "bls-signatures")]
use crate::bls;
#[cfg(feature = "ed25519-dalek")]
use crate::ed25519_dalek;
use crate::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use crate::identity::identity_public_key::v0::IdentityPublicKeyV0;
use crate::identity::identity_public_key::{
    ecdsa_p384_private_key, ecdsa_secp256k1_point_matches_key_data,
    ml_dsa_65_ecdsa_p384_private_key, ml_kem_768_ecdh_p384_private_key,
};
use crate::identity::KeyType;
use crate::util::ecdsa_p384;
use crate::util::hash::ripemd160_sha256;
use crate::util::ml_dsa_44;
use crate::util::ml_dsa_65;
use crate::util::ml_dsa_65_ecdsa_p384;
use crate::util::ml_kem;
use crate::util::ml_kem_768_ecdh_p384;
use crate::util::slh_dsa_sha2_128s;
use crate::ProtocolError;
use anyhow::anyhow;
use dashcore::crypto::ecdsa::EcdsaSecretKey;
use dashcore::{Network, PublicKey as ECDSAPublicKey};
use platform_value::{BinaryData, Bytes20};
impl IdentityPublicKeyHashMethodsV0 for IdentityPublicKeyV0 {
    /// Get the original public key hash
    fn public_key_hash(&self) -> Result<[u8; 20], ProtocolError> {
        public_key_hash_for_key_data(self.key_type, &self.data)
    }

    fn validate_private_key_bytes(
        &self,
        private_key_bytes: &[u8; 32],
        network: Network,
    ) -> Result<bool, ProtocolError> {
        validate_private_key_bytes_for_key_data(
            self.key_type,
            self.data.as_slice(),
            private_key_bytes,
            network,
        )
    }

    fn validate_private_key_slice(
        &self,
        private_key: &[u8],
        network: Network,
    ) -> Result<bool, ProtocolError> {
        validate_private_key_slice_for_key_data(
            self.key_type,
            self.data.as_slice(),
            private_key,
            network,
        )
    }
}

/// The public key hash for a key of the given type and data. Shared by every key version.
pub(in crate::identity::identity_public_key) fn public_key_hash_for_key_data(
    key_type: KeyType,
    data: &BinaryData,
) -> Result<[u8; 20], ProtocolError> {
    if data.is_empty() {
        return Err(ProtocolError::EmptyPublicKeyDataError);
    }

    match key_type {
        KeyType::ECDSA_SECP256K1 => {
            let key = match data.len() {
                // TODO: We need to update schema and tests for 65 len keys
                65 | 33 => ECDSAPublicKey::from_slice(data.as_slice())
                    .map_err(|e| anyhow!("unable to create pub key - {}", e))?,
                _ => {
                    return Err(ProtocolError::ParsingError(format!(
                        "the key length is invalid: {} Allowed sizes: 33 or 65 bytes for ecdsa key",
                        data.len()
                    )));
                }
            };
            Ok(key.pubkey_hash().to_byte_array())
        }
        KeyType::BLS12_381 => {
            if data.len() != 48 {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: 48 bytes for bls key",
                    data.len()
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        KeyType::ECDSA_HASH160 | KeyType::BIP13_SCRIPT_HASH | KeyType::EDDSA_25519_HASH160 => {
            Ok(Bytes20::from_vec(data.to_vec())?.into_buffer())
        }
        KeyType::ML_DSA_65 => {
            if data.len() != ml_dsa_65::PUBLIC_KEY_SIZE {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for ml-dsa-65 key",
                    data.len(),
                    ml_dsa_65::PUBLIC_KEY_SIZE
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 => {
            if data.len() != key_type.default_size() {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for {} key",
                    data.len(),
                    key_type.default_size(),
                    key_type
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        KeyType::SLH_DSA_SHA2_128S => {
            if data.len() != slh_dsa_sha2_128s::PUBLIC_KEY_SIZE {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for slh-dsa-sha2-128s key",
                    data.len(),
                    slh_dsa_sha2_128s::PUBLIC_KEY_SIZE
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        // Found by the hash of the whole compressed point, as an ML_DSA_65 key is by the hash of
        // its encoded key. The size is all that is checked here; that the point is on the curve
        // is checked where the key is registered.
        KeyType::ECDSA_P384 => {
            if data.len() != ecdsa_p384::PUBLIC_KEY_SIZE {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for ecdsa p-384 key",
                    data.len(),
                    ecdsa_p384::PUBLIC_KEY_SIZE
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        // Found by the hash of the whole composite key, both halves. The size is all that is
        // checked here; that the P-384 half is a point of the curve is checked where the key is
        // registered.
        KeyType::ML_DSA_65_ECDSA_P384 => {
            if data.len() != ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for ml-dsa-65 + ecdsa p-384 key",
                    data.len(),
                    ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        // The hash a key is found by is 20 bytes, so a 32 byte hash is hashed once more, by
        // the rule of every key type whose data is not 20 bytes already. This is not the hash
        // the ML_DSA_65 key of the same key pair is found by, which is taken of the public key
        // itself, so the two forms of one key pair never meet in the unique and the non-unique
        // key hash trees.
        KeyType::ML_DSA_65_HASH256 => {
            if data.len() != ml_dsa_65::PUBLIC_KEY_HASH_SIZE {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for ml-dsa-65 key hash",
                    data.len(),
                    ml_dsa_65::PUBLIC_KEY_HASH_SIZE
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        // A 32 byte hash hashed once more, as an ML_DSA_65_HASH256 key is. This is not the hash
        // the ML_DSA_65_ECDSA_P384 key of the same key pair is found by, which is taken of the
        // public key itself, so the two forms of one key pair never meet in the unique and the
        // non-unique key hash trees.
        KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
            if data.len() != ml_dsa_65_ecdsa_p384::PUBLIC_KEY_HASH_SIZE {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for ml-dsa-65 + ecdsa p-384 key hash",
                    data.len(),
                    ml_dsa_65_ecdsa_p384::PUBLIC_KEY_HASH_SIZE
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        // Found by the hash of the whole encoded key, as an ML_DSA_65 key is.
        KeyType::ML_DSA_44 => {
            if data.len() != ml_dsa_44::PUBLIC_KEY_SIZE {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for ml-dsa-44 key",
                    data.len(),
                    ml_dsa_44::PUBLIC_KEY_SIZE
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
        // Found by the hash of the whole composite key, both halves, as an ML-KEM key is by the
        // hash of its encapsulation key. The size is all that is checked here; that the data is
        // an encapsulation key is checked where the key is registered.
        KeyType::ML_KEM_768_ECDH_P384 => {
            if data.len() != ml_kem_768_ecdh_p384::ENCAPSULATION_KEY_SIZE {
                Err(ProtocolError::ParsingError(format!(
                    "the key length is invalid: {} Allowed sizes: {} bytes for ml-kem-768 + ecdh p-384 key",
                    data.len(),
                    ml_kem_768_ecdh_p384::ENCAPSULATION_KEY_SIZE
                )))
            } else {
                Ok(ripemd160_sha256(data.as_slice()))
            }
        }
    }
}

/// Verifies that a private key given as bytes of any length matches a key of the given type
/// and data. Shared by every key version. An ML-KEM key is matched by the encapsulation key its
/// 64 byte seed expands into, an ECDSA_P384 key by the point of its 48 byte scalar, an
/// ML_DSA_65_ECDSA_P384 key by the composite key of its 80 byte seed and scalar, an
/// ML_DSA_65_ECDSA_P384_HASH256 key by the hash of that composite key, an ML_KEM_768_ECDH_P384
/// key by the composite encapsulation key of its 112 byte seed and scalar,
/// every other key by its 32 byte private key.
pub(in crate::identity::identity_public_key) fn validate_private_key_slice_for_key_data(
    key_type: KeyType,
    data: &[u8],
    private_key: &[u8],
    network: Network,
) -> Result<bool, ProtocolError> {
    if key_type == KeyType::ECDSA_P384 {
        let private_key = ecdsa_p384_private_key(private_key)?;
        return Ok(match ecdsa_p384::public_key_from_private_key(private_key) {
            Ok(public_key) => public_key.as_slice() == data,
            // Zero, or a scalar not below the order of the curve, is no key's private key.
            Err(_) => false,
        });
    }
    if key_type == KeyType::ML_DSA_65_ECDSA_P384 {
        let private_key = ml_dsa_65_ecdsa_p384_private_key(private_key)?;
        return Ok(
            match ml_dsa_65_ecdsa_p384::public_key_from_private_key(private_key) {
                Ok(public_key) => public_key.as_slice() == data,
                // A scalar of zero, or not below the order of the curve, is no key's.
                Err(_) => false,
            },
        );
    }
    if key_type == KeyType::ML_DSA_65_ECDSA_P384_HASH256 {
        let private_key = ml_dsa_65_ecdsa_p384_private_key(private_key)?;
        return Ok(
            match ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(private_key) {
                Ok(public_key_hash) => public_key_hash.as_slice() == data,
                // A scalar of zero, or not below the order of the curve, is no key's.
                Err(_) => false,
            },
        );
    }
    if key_type == KeyType::ML_KEM_768_ECDH_P384 {
        let private_key = ml_kem_768_ecdh_p384_private_key(private_key)?;
        return Ok(
            match ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(private_key) {
                Ok(encapsulation_key) => encapsulation_key.as_slice() == data,
                // A scalar of zero, or not below the order of the curve, is no key's.
                Err(_) => false,
            },
        );
    }
    match key_type.ml_kem_parameter_set() {
        Some(parameter_set) => Ok(ml_kem::encapsulation_key_from_seed(
            parameter_set,
            ml_kem::seed_from_private_key(private_key)?,
        )
        .as_slice()
            == data),
        None => {
            let private_key: &[u8; 32] =
                private_key
                    .try_into()
                    .map_err(|_| ProtocolError::PrivateKeySizeError {
                        got: private_key.len() as u32,
                    })?;
            validate_private_key_bytes_for_key_data(key_type, data, private_key, network)
        }
    }
}

/// Whether `private_key` is the private key of the `ECDSA_SECP256K1` key whose data is
/// `key_data`, matched by its point: 33 bytes against the compressed encoding, 65 against the
/// uncompressed one, any other size never. A private key that is no secp256k1 scalar matches
/// nothing. The one match for such a key: the ownership checks (`validate_private_key_bytes`,
/// `validate_private_key_slice`) and the signing check (`IdentityPublicKey::check_private_key`,
/// `StateTransition::sign`) all ask it.
pub(in crate::identity::identity_public_key) fn ecdsa_secp256k1_key_matches(
    key_data: &[u8],
    private_key: &[u8; 32],
) -> bool {
    EcdsaSecretKey::from_bytes(private_key).is_ok_and(|secret_key| {
        ecdsa_secp256k1_point_matches_key_data(&secret_key.public_key().to_compressed(), key_data)
    })
}

/// Whether `private_key` is the private key of the `ECDSA_HASH160` key whose data is
/// `key_data`: the hash160 of its compressed public key. A private key that is no secp256k1
/// scalar matches nothing. The one match for such a key: wallet discovery
/// (`validate_private_key_bytes`) and the signing check (`IdentityPublicKey::check_private_key`,
/// `StateTransition::sign`) both ask it.
pub(in crate::identity::identity_public_key) fn ecdsa_hash160_key_matches(
    key_data: &[u8],
    private_key: &[u8; 32],
) -> bool {
    EcdsaSecretKey::from_bytes(private_key).is_ok_and(|secret_key| {
        ripemd160_sha256(secret_key.public_key().to_compressed().as_slice()).as_slice() == key_data
    })
}

/// Verifies that the private key bytes match a key of the given type and data. Shared by every
/// key version.
pub(in crate::identity::identity_public_key) fn validate_private_key_bytes_for_key_data(
    key_type: KeyType,
    data: &[u8],
    private_key_bytes: &[u8; 32],
    _network: Network,
) -> Result<bool, ProtocolError> {
    match key_type {
        KeyType::ECDSA_SECP256K1 => Ok(ecdsa_secp256k1_key_matches(
            data,
            private_key_bytes,
        )),
        KeyType::BLS12_381 => {
            #[cfg(feature = "bls-signatures")]
            {
                let private_key: Option<bls::SecretKey> =
                    bls::SecretKey::from_be_bytes(private_key_bytes);
                if private_key.is_none() {
                    return Ok(false);
                }
                let private_key = private_key.expect("expected private key");

                Ok(private_key.public_key().to_bytes() == data)
            }
            #[cfg(not(feature = "bls-signatures"))]
            return Err(ProtocolError::NotSupported(
                "Converting a private key to a bls public key is not supported without the bls-signatures feature".to_string(),
            ));
        }
        KeyType::ECDSA_HASH160 => Ok(ecdsa_hash160_key_matches(
            data,
            private_key_bytes,
        )),
        KeyType::EDDSA_25519_HASH160 => {
            #[cfg(feature = "ed25519-dalek")]
            {
                let key_pair = ed25519_dalek::SigningKey::from_bytes(private_key_bytes);
                Ok(
                    ripemd160_sha256(key_pair.verifying_key().to_bytes().as_slice()).as_slice()
                        == data,
                )
            }
            #[cfg(not(feature = "ed25519-dalek"))]
            return Err(ProtocolError::NotSupported(
                "Converting a private key to a eddsa hash 160 is not supported without the ed25519-dalek feature".to_string(),
            ));
        }
        KeyType::BIP13_SCRIPT_HASH => Err(ProtocolError::NotSupported(
            "Converting a private key to a script hash is not supported".to_string(),
        )),
        KeyType::ML_DSA_65 => {
            Ok(ml_dsa_65::public_key_from_seed(private_key_bytes).as_slice() == data)
        }
        KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 => Err(ProtocolError::NotSupported(format!(
            "the private key of an {key_type} key is a {} byte seed, not 32 bytes: use validate_private_key_slice",
            ml_kem::SEED_SIZE
        ))),
        KeyType::SLH_DSA_SHA2_128S => Ok(slh_dsa_sha2_128s::public_key_from_seed(
            private_key_bytes,
        )
        .as_slice()
            == data),
        KeyType::ML_DSA_65_HASH256 => Ok(ml_dsa_65::public_key_hash_from_seed(private_key_bytes)
            .as_slice()
            == data),
        KeyType::ECDSA_P384 => Err(ProtocolError::NotSupported(format!(
            "the private key of an {key_type} key is a {} byte scalar, not 32 bytes: use validate_private_key_slice",
            ecdsa_p384::PRIVATE_KEY_SIZE
        ))),
        KeyType::ML_DSA_65_ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => Err(ProtocolError::NotSupported(format!(
            "the private key of an {key_type} key is a {} byte seed and scalar, not 32 bytes: use validate_private_key_slice",
            ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE
        ))),
        KeyType::ML_DSA_44 => {
            Ok(ml_dsa_44::public_key_from_seed(private_key_bytes).as_slice() == data)
        }
        KeyType::ML_KEM_768_ECDH_P384 => Err(ProtocolError::NotSupported(format!(
            "the private key of an {key_type} key is a {} byte seed and scalar, not 32 bytes: use validate_private_key_slice",
            ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bls::Signature;
    use crate::identity::{Purpose, SecurityLevel};
    use dashcore::Network;
    use dpp::version::PlatformVersion;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[test]
    fn test_bls_serialization_deserialization() {
        let mut rng = StdRng::seed_from_u64(5);
        let (public_key_data, secret_key) = KeyType::BLS12_381
            .random_public_and_private_key_data(&mut rng, PlatformVersion::latest())
            .expect("expected to get keys");
        let decoded_secret_key =
            crate::bls::SecretKey::from_be_bytes(&secret_key).expect("expected to get secret key");
        let public_key = decoded_secret_key.public_key();
        let decoded_public_key_data = public_key.to_bytes();
        assert_eq!(
            public_key_data.as_slice(),
            decoded_public_key_data.as_slice()
        )
    }

    #[test]
    fn test_bls_serialization_deserialization_signature() {
        let mut rng = StdRng::seed_from_u64(5);
        let (_, secret_key) = KeyType::BLS12_381
            .random_public_and_private_key_data(&mut rng, PlatformVersion::latest())
            .expect("expected to get keys");
        let decoded_secret_key =
            crate::bls::SecretKey::from_be_bytes(&secret_key).expect("expected to get secret key");
        let signature = decoded_secret_key.sign(b"hello").expect("expected to sign");
        let compressed = signature.to_bytes();
        let decoded_signature = Signature::from_compressed(&compressed).expect("valid signature");
        assert_eq!(
            compressed.as_slice(),
            decoded_signature.to_bytes().as_slice()
        )
    }

    #[cfg(feature = "random-public-keys")]
    #[test]
    fn test_validate_private_key_bytes_with_random_keys() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::from_entropy();

        // Test for ECDSA_SECP256K1
        let key_type = KeyType::ECDSA_SECP256K1;
        let (public_key_data, private_key_data) = key_type
            .random_public_and_private_key_data(&mut rng, platform_version)
            .expect("expected to generate random keys");

        let identity_public_key = IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            data: public_key_data.into(),
            read_only: false,
            disabled_at: None,
        };

        // Validate that the private key matches the public key
        assert!(identity_public_key
            .validate_private_key_bytes(&private_key_data, Network::Testnet)
            .unwrap(),);

        // Test with an invalid private key
        let invalid_private_key_bytes = [0u8; 32];
        assert!(!identity_public_key
            .validate_private_key_bytes(&invalid_private_key_bytes, Network::Testnet)
            .unwrap());
    }

    #[cfg(all(feature = "random-public-keys", feature = "bls-signatures"))]
    #[test]
    fn test_validate_private_key_bytes_with_random_keys_bls12_381() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::from_entropy();

        // Test for BLS12_381
        let key_type = KeyType::BLS12_381;
        let (public_key_data, private_key_data) = key_type
            .random_public_and_private_key_data(&mut rng, platform_version)
            .expect("expected to generate random keys");

        let identity_public_key = IdentityPublicKeyV0 {
            id: 2,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            data: public_key_data.into(),
            read_only: false,
            disabled_at: None,
        };

        // Validate that the private key matches the public key
        assert!(identity_public_key
            .validate_private_key_bytes(&private_key_data, Network::Testnet)
            .unwrap());

        // Test with an invalid private key
        let invalid_private_key_bytes = [0u8; 32];
        assert!(!identity_public_key
            .validate_private_key_bytes(&invalid_private_key_bytes, Network::Testnet)
            .unwrap());
    }

    // -- public_key_hash error paths --

    #[test]
    fn test_public_key_hash_empty_data_errors() {
        use platform_value::BinaryData;
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            data: BinaryData::new(vec![]),
            read_only: false,
            disabled_at: None,
        };
        let err = key.public_key_hash().unwrap_err();
        assert!(matches!(err, ProtocolError::EmptyPublicKeyDataError));
    }

    #[test]
    fn test_public_key_hash_ecdsa_wrong_length_errors() {
        use platform_value::BinaryData;
        // ECDSA_SECP256K1 accepts only 33 or 65 bytes. 32 should fail with ParsingError.
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            data: BinaryData::new(vec![1u8; 32]),
            read_only: false,
            disabled_at: None,
        };
        let err = key.public_key_hash().unwrap_err();
        match err {
            ProtocolError::ParsingError(msg) => assert!(msg.contains("key length is invalid")),
            other => panic!("expected ParsingError, got {:?}", other),
        }
    }

    #[test]
    fn test_public_key_hash_bls_wrong_length_errors() {
        use platform_value::BinaryData;
        // BLS12_381 expects exactly 48 bytes.
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::BLS12_381,
            data: BinaryData::new(vec![1u8; 40]),
            read_only: false,
            disabled_at: None,
        };
        let err = key.public_key_hash().unwrap_err();
        match err {
            ProtocolError::ParsingError(msg) => assert!(msg.contains("48 bytes for bls key")),
            other => panic!("expected ParsingError, got {:?}", other),
        }
    }

    /// `RIPEMD160(SHA256(public key))` of the ML-DSA-65 key pair of the seed `07…07`, as OpenSSL
    /// 4.1.0 gives it (`openssl genpkey -algorithm ML-DSA-65 -pkeyopt hexseed:0707…07`, the raw
    /// public key through `openssl dgst -sha256 -binary` and `openssl dgst -ripemd160`).
    const ML_DSA_65_KEY_HASH_OF_SEED_7: &str = "c0442bceeb999841ec0c2676717b2eda476c2237";

    fn ml_dsa_65_key(data: Vec<u8>) -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ML_DSA_65,
            data: data.into(),
            read_only: false,
            disabled_at: None,
        }
    }

    /// An ML_DSA_65 key is found by the hash of its whole 1,952 byte public key. The digest is
    /// pinned, not only recomputed, so a change of what is hashed cannot pass unnoticed.
    #[test]
    fn should_hash_the_whole_ml_dsa_65_public_key() {
        let data = ml_dsa_65::public_key_from_seed(&[7u8; 32]);
        assert_eq!(data.len(), ml_dsa_65::PUBLIC_KEY_SIZE);
        let hash = ml_dsa_65_key(data.clone())
            .public_key_hash()
            .expect("expected the hash of a 1,952 byte key");
        assert_eq!(hash, ripemd160_sha256(data.as_slice()));
        assert_eq!(hex::encode(hash), ML_DSA_65_KEY_HASH_OF_SEED_7);
    }

    #[test]
    fn should_not_hash_ml_dsa_65_key_data_that_is_not_1952_bytes() {
        for size in [1, 20, 1951, 1953] {
            match ml_dsa_65_key(vec![7u8; size]).public_key_hash() {
                Err(ProtocolError::ParsingError(message)) => assert!(
                    message.contains("1952 bytes for ml-dsa-65 key"),
                    "{size} bytes: {message}"
                ),
                other => panic!("{size} bytes: expected a parsing error, got {other:?}"),
            }
        }
    }

    /// The private key of an ML_DSA_65 key is the seed its public key is expanded from, so
    /// only that seed matches the key.
    #[test]
    fn should_match_an_ml_dsa_65_key_only_with_the_seed_it_is_expanded_from() {
        let key = ml_dsa_65_key(ml_dsa_65::public_key_from_seed(&[7u8; 32]));
        assert!(key
            .validate_private_key_bytes(&[7u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
        assert!(!key
            .validate_private_key_bytes(&[8u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
    }

    /// `RIPEMD160(SHA256(public key))` of the ML-DSA-44 key pair of the seed `07…07`, as OpenSSL
    /// 4.1.0 gives it (`openssl genpkey -algorithm ML-DSA-44 -pkeyopt hexseed:0707…07`, the raw
    /// public key through `openssl dgst -sha256 -binary` and `openssl dgst -ripemd160`).
    const ML_DSA_44_KEY_HASH_OF_SEED_7: &str = "3dd8b413d09ce1fe164936191fe812a3c59added";

    fn ml_dsa_44_key(data: Vec<u8>) -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ML_DSA_44,
            data: data.into(),
            read_only: false,
            disabled_at: None,
        }
    }

    /// An ML_DSA_44 key is found by the hash of its whole 1,312 byte public key, as an
    /// ML_DSA_65 key is by the hash of its own. The digest is pinned, not only recomputed, so a
    /// change of what is hashed cannot pass unnoticed. It is not the hash the ML_DSA_65 key of
    /// the same seed is found by: the two are different keys.
    #[test]
    fn should_hash_the_whole_ml_dsa_44_public_key() {
        let data = ml_dsa_44::public_key_from_seed(&[7u8; 32]);
        assert_eq!(data.len(), ml_dsa_44::PUBLIC_KEY_SIZE);
        let hash = ml_dsa_44_key(data.clone())
            .public_key_hash()
            .expect("expected the hash of a 1,312 byte key");
        assert_eq!(hash, ripemd160_sha256(data.as_slice()));
        assert_eq!(hex::encode(hash), ML_DSA_44_KEY_HASH_OF_SEED_7);
        assert_ne!(hex::encode(hash), ML_DSA_65_KEY_HASH_OF_SEED_7);
    }

    #[test]
    fn should_not_hash_ml_dsa_44_key_data_that_is_not_1312_bytes() {
        for size in [1, 20, 1311, 1313, 1952] {
            match ml_dsa_44_key(vec![7u8; size]).public_key_hash() {
                Err(ProtocolError::ParsingError(message)) => assert!(
                    message.contains("1312 bytes for ml-dsa-44 key"),
                    "{size} bytes: {message}"
                ),
                other => panic!("{size} bytes: expected a parsing error, got {other:?}"),
            }
        }
    }

    /// The private key of an ML_DSA_44 key is the seed its public key is expanded from, so
    /// only that seed matches the key, given as 32 bytes or as a slice. The seed does not match
    /// the ML_DSA_65 key it also expands into as a key of this type.
    #[test]
    fn should_match_an_ml_dsa_44_key_only_with_the_seed_it_is_expanded_from() {
        let key = ml_dsa_44_key(ml_dsa_44::public_key_from_seed(&[7u8; 32]));
        assert!(key
            .validate_private_key_bytes(&[7u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
        assert!(!key
            .validate_private_key_bytes(&[8u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
        assert!(key
            .validate_private_key_slice(&[7u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
        assert!(matches!(
            key.validate_private_key_slice(&[7u8; 33], Network::Testnet),
            Err(ProtocolError::PrivateKeySizeError { got: 33 })
        ));
        assert!(!ml_dsa_44_key(ml_dsa_65::public_key_from_seed(&[7u8; 32]))
            .validate_private_key_bytes(&[7u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
    }

    /// `RIPEMD160(SHA256(public key))` of the SLH-DSA-SHA2-128s key pair of the seed `07…07`,
    /// as OpenSSL 4.1.0 gives it (the raw public key of the pinned vector in
    /// `util/slh_dsa_sha2_128s.rs` through `openssl dgst -sha256 -binary` and
    /// `openssl dgst -ripemd160`).
    const SLH_DSA_SHA2_128S_KEY_HASH_OF_SEED_7: &str = "255b72d0222c180751af22679f2e80afe2b6dd9c";

    fn slh_dsa_sha2_128s_key(data: Vec<u8>) -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type: KeyType::SLH_DSA_SHA2_128S,
            data: data.into(),
            read_only: false,
            disabled_at: None,
        }
    }

    /// An SLH_DSA_SHA2_128S key is found by the hash of its 32 byte public key. The digest is
    /// pinned, not only recomputed, so a change of what is hashed cannot pass unnoticed.
    #[test]
    fn should_hash_the_whole_slh_dsa_sha2_128s_public_key() {
        let data = slh_dsa_sha2_128s::public_key_from_seed(&[7u8; 32]);
        assert_eq!(data.len(), slh_dsa_sha2_128s::PUBLIC_KEY_SIZE);
        let hash = slh_dsa_sha2_128s_key(data.clone())
            .public_key_hash()
            .expect("expected the hash of a 32 byte key");
        assert_eq!(hash, ripemd160_sha256(data.as_slice()));
        assert_eq!(hex::encode(hash), SLH_DSA_SHA2_128S_KEY_HASH_OF_SEED_7);
    }

    #[test]
    fn should_not_hash_slh_dsa_sha2_128s_key_data_that_is_not_32_bytes() {
        for size in [1, 20, 31, 33, 48, 1952] {
            match slh_dsa_sha2_128s_key(vec![7u8; size]).public_key_hash() {
                Err(ProtocolError::ParsingError(message)) => assert!(
                    message.contains("32 bytes for slh-dsa-sha2-128s key"),
                    "{size} bytes: {message}"
                ),
                other => panic!("{size} bytes: expected a parsing error, got {other:?}"),
            }
        }
    }

    /// The private key of an SLH_DSA_SHA2_128S key is the seed its key pair is generated
    /// from, so only that seed matches the key.
    #[test]
    fn should_match_an_slh_dsa_sha2_128s_key_only_with_the_seed_it_is_generated_from() {
        let key = slh_dsa_sha2_128s_key(slh_dsa_sha2_128s::public_key_from_seed(&[7u8; 32]));
        assert!(key
            .validate_private_key_bytes(&[7u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
        assert!(!key
            .validate_private_key_bytes(&[8u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
    }

    /// `RIPEMD160(SHA256(SHA256(public key)))` of the same key pair, as OpenSSL 4.1.0 gives it
    /// (the raw public key through `openssl dgst -sha256 -binary` twice and then
    /// `openssl dgst -ripemd160`).
    const ML_DSA_65_HASH256_KEY_HASH_OF_SEED_7: &str = "b16163fb73838cbea702b8c6518e315d5b08d79d";

    fn ml_dsa_65_hash256_key(data: Vec<u8>) -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            key_type: KeyType::ML_DSA_65_HASH256,
            ..ml_dsa_65_key(data)
        }
    }

    /// An ML_DSA_65_HASH256 key is found by the 20 byte hash of its 32 bytes of data, which is
    /// not the hash the ML_DSA_65 key of the same key pair is found by: the full key is unique
    /// to an identity and the hash key is not, and one lookup hash for both would let either
    /// form keep the other out. The digest is pinned, not only recomputed.
    #[test]
    fn should_hash_the_data_of_an_ml_dsa_65_hash256_key_and_not_share_the_hash_of_the_full_key() {
        let public_key = ml_dsa_65::public_key_from_seed(&[7u8; 32]);
        let data = ml_dsa_65::public_key_hash(&public_key)
            .expect("expected the hash of a 1,952 byte key")
            .to_vec();
        let hash = ml_dsa_65_hash256_key(data.clone())
            .public_key_hash()
            .expect("expected the hash of a 32 byte key hash");
        assert_eq!(hash, ripemd160_sha256(data.as_slice()));
        assert_eq!(hex::encode(hash), ML_DSA_65_HASH256_KEY_HASH_OF_SEED_7);
        assert_ne!(
            hash,
            ml_dsa_65_key(public_key)
                .public_key_hash()
                .expect("expected the hash of the full key")
        );
    }

    #[test]
    fn should_not_hash_ml_dsa_65_hash256_key_data_that_is_not_32_bytes() {
        for size in [1, 20, 31, 33, 1952] {
            match ml_dsa_65_hash256_key(vec![7u8; size]).public_key_hash() {
                Err(ProtocolError::ParsingError(message)) => assert!(
                    message.contains("32 bytes for ml-dsa-65 key hash"),
                    "{size} bytes: {message}"
                ),
                other => panic!("{size} bytes: expected a parsing error, got {other:?}"),
            }
        }
    }

    /// The private key of an ML_DSA_65_HASH256 key is the seed of the key pair whose public
    /// key the data is the hash of, so only that seed matches the key.
    #[test]
    fn should_match_an_ml_dsa_65_hash256_key_only_with_the_seed_of_the_hashed_key() {
        let key = ml_dsa_65_hash256_key(ml_dsa_65::public_key_hash_from_seed(&[7u8; 32]).to_vec());
        assert!(key
            .validate_private_key_bytes(&[7u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
        assert!(!key
            .validate_private_key_bytes(&[8u8; 32], Network::Testnet)
            .expect("expected the seed to be checked"));
    }

    /// `RIPEMD160(SHA256(SHA256(public key)))` of the composite key pair of 80 bytes of 7, as
    /// OpenSSL 4.1.0 gives it (the raw public key through `openssl dgst -sha256 -binary` twice
    /// and then `openssl dgst -ripemd160`).
    const ML_DSA_65_ECDSA_P384_HASH256_KEY_HASH_OF_80_SEVENS: &str =
        "3d497a1e61b1e83ec5f79a68f297d753a23c3c33";

    /// An ML_DSA_65_ECDSA_P384_HASH256 key is found by the 20 byte hash of its 32 bytes of data,
    /// which is not the hash the full composite key is found by, nor that of the
    /// ML_DSA_65_HASH256 key of the same seed. The digest is pinned, not only recomputed.
    #[test]
    fn should_hash_the_data_of_an_ml_dsa_65_ecdsa_p384_hash256_key_and_not_share_the_hash_of_the_full_key(
    ) {
        let key = |key_type: KeyType, data: Vec<u8>| IdentityPublicKeyV0 {
            key_type,
            ..ml_dsa_65_key(data)
        };
        let hash_of = |key: IdentityPublicKeyV0| key.public_key_hash().expect("expected a hash");
        let hashed = KeyType::ML_DSA_65_ECDSA_P384_HASH256;

        let private_key = [7u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let public_key = ml_dsa_65_ecdsa_p384::public_key_from_private_key(&private_key)
            .expect("expected a public key");
        let data = ml_dsa_65_ecdsa_p384::public_key_hash(&public_key)
            .expect("expected the hash of a composite key")
            .to_vec();
        let hash = hash_of(key(hashed, data.clone()));
        assert_eq!(hash, ripemd160_sha256(data.as_slice()));
        assert_eq!(
            hex::encode(hash),
            ML_DSA_65_ECDSA_P384_HASH256_KEY_HASH_OF_80_SEVENS
        );
        assert_ne!(
            hash,
            hash_of(key(KeyType::ML_DSA_65_ECDSA_P384, public_key))
        );
        assert_ne!(
            hash,
            hash_of(ml_dsa_65_hash256_key(
                ml_dsa_65::public_key_hash_from_seed(&[7u8; 32]).to_vec()
            ))
        );

        for size in [1, 20, 31, 33, 2001] {
            assert!(
                matches!(
                    key(hashed, vec![7u8; size]).public_key_hash(),
                    Err(ProtocolError::ParsingError(message))
                        if message.contains("32 bytes for ml-dsa-65 + ecdsa p-384 key hash")
                ),
                "{size} bytes"
            );
        }

        // Matched only by the 80 byte private key of the hashed key pair.
        let hashed_key = key(hashed, data);
        assert!(hashed_key
            .validate_private_key_slice(&private_key, Network::Testnet)
            .expect("expected the private key to be checked"));
        for other in [[8u8; 80], [0u8; 80]] {
            assert!(!hashed_key
                .validate_private_key_slice(&other, Network::Testnet)
                .expect("expected the private key to be checked"));
        }
        assert!(matches!(
            hashed_key.validate_private_key_slice(&[7u8; 32], Network::Testnet),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 80,
                got: 32
            })
        ));
        assert!(matches!(
            hashed_key.validate_private_key_bytes(&[7u8; 32], Network::Testnet),
            Err(ProtocolError::NotSupported(_))
        ));
    }

    /// An ML-KEM key is matched by the 64 byte seed its encapsulation key expands from. A
    /// private key of another size is an error, not a mismatch, and the method typed for 32
    /// byte private keys cannot take the seed at all.
    #[test]
    fn should_match_an_ml_kem_key_only_with_the_seed_it_is_expanded_from() {
        use crate::util::ml_kem::{self, MlKemParameterSet};

        for (key_type, parameter_set) in [
            (KeyType::ML_KEM_768, MlKemParameterSet::MlKem768),
            (KeyType::ML_KEM_1024, MlKemParameterSet::MlKem1024),
        ] {
            let seed = [7u8; ml_kem::SEED_SIZE];
            let key = IdentityPublicKeyV0 {
                id: 0,
                purpose: Purpose::ENCRYPTION,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: None,
                key_type,
                data: ml_kem::encapsulation_key_from_seed(parameter_set, &seed).into(),
                read_only: false,
                disabled_at: None,
            };
            assert!(key
                .validate_private_key_slice(&seed, Network::Testnet)
                .expect("expected the seed to be checked"));
            assert!(!key
                .validate_private_key_slice(&[8u8; ml_kem::SEED_SIZE], Network::Testnet)
                .expect("expected the seed to be checked"));
            assert!(matches!(
                key.validate_private_key_slice(&[7u8; 32], Network::Testnet),
                Err(ProtocolError::PrivateKeyWrongSizeError {
                    expected: 64,
                    got: 32
                })
            ));
            assert!(matches!(
                key.validate_private_key_bytes(&[7u8; 32], Network::Testnet),
                Err(ProtocolError::NotSupported(_))
            ));
        }
    }

    /// A key of any other type is matched through the slice method as through the fixed-size
    /// one, and a private key that is not 32 bytes is an error.
    #[test]
    fn should_match_a_32_byte_private_key_given_as_a_slice_as_before() {
        let key = ml_dsa_65_key(ml_dsa_65::public_key_from_seed(&[7u8; 32]));
        assert!(key
            .validate_private_key_slice(&[7u8; 32], Network::Testnet)
            .expect("expected the key to be checked"));
        assert!(!key
            .validate_private_key_slice(&[8u8; 32], Network::Testnet)
            .expect("expected the key to be checked"));
        assert!(matches!(
            key.validate_private_key_slice(&[7u8; 64], Network::Testnet),
            Err(ProtocolError::PrivateKeySizeError { got: 64 })
        ));
    }

    #[test]
    fn test_public_key_hash_bls_returns_ripemd160_sha256_of_data() {
        use crate::util::hash::ripemd160_sha256;
        use platform_value::BinaryData;
        let data = vec![7u8; 48];
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::BLS12_381,
            data: BinaryData::new(data.clone()),
            read_only: false,
            disabled_at: None,
        };
        let hash = key
            .public_key_hash()
            .expect("expected hash for 48-byte bls");
        assert_eq!(hash, ripemd160_sha256(data.as_slice()));
    }

    #[test]
    fn test_public_key_hash_ecdsa_hash160_returns_data_itself() {
        use platform_value::BinaryData;
        let data = vec![9u8; 20];
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            data: BinaryData::new(data.clone()),
            read_only: false,
            disabled_at: None,
        };
        let hash = key.public_key_hash().expect("expected hash");
        assert_eq!(hash.as_slice(), data.as_slice());
    }

    #[test]
    fn test_public_key_hash_bip13_script_hash_returns_data_itself() {
        use platform_value::BinaryData;
        let data = vec![3u8; 20];
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::BIP13_SCRIPT_HASH,
            data: BinaryData::new(data.clone()),
            read_only: false,
            disabled_at: None,
        };
        let hash = key.public_key_hash().expect("expected hash");
        assert_eq!(hash.as_slice(), data.as_slice());
    }

    #[test]
    fn test_public_key_hash_hash160_wrong_length_errors() {
        use platform_value::BinaryData;
        // Non-ECDSA hash variants route through Bytes20::from_vec, which should reject != 20.
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            data: BinaryData::new(vec![0u8; 19]),
            read_only: false,
            disabled_at: None,
        };
        assert!(key.public_key_hash().is_err());
    }

    // -- validate_private_key_bytes: BIP13 is unsupported and always errors --
    #[test]
    fn test_validate_private_key_bytes_bip13_script_hash_is_unsupported() {
        use platform_value::BinaryData;
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::BIP13_SCRIPT_HASH,
            data: BinaryData::new(vec![0u8; 20]),
            read_only: false,
            disabled_at: None,
        };
        let err = key
            .validate_private_key_bytes(&[0u8; 32], Network::Testnet)
            .unwrap_err();
        match err {
            ProtocolError::NotSupported(msg) => {
                assert!(msg.contains("script hash"));
            }
            other => panic!("expected NotSupported, got {:?}", other),
        }
    }

    // -- validate_private_key_bytes for ECDSA: bad secret key bytes are handled (Ok(false)) --
    #[test]
    fn test_validate_private_key_bytes_ecdsa_secret_key_parse_error_returns_false() {
        use platform_value::BinaryData;
        // All-zeroes is not a valid secp256k1 secret key; the code maps that
        // to Ok(false) rather than Err.
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            // The actual stored public key is irrelevant here because we never get past
            // the secret-key parse step.
            data: BinaryData::new(vec![0u8; 33]),
            read_only: false,
            disabled_at: None,
        };
        let ok = key
            .validate_private_key_bytes(&[0u8; 32], Network::Testnet)
            .unwrap();
        assert!(!ok);
    }

    #[test]
    fn test_validate_private_key_bytes_ecdsa_hash160_secret_key_parse_error_returns_false() {
        use platform_value::BinaryData;
        let key = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            data: BinaryData::new(vec![0u8; 20]),
            read_only: false,
            disabled_at: None,
        };
        let ok = key
            .validate_private_key_bytes(&[0u8; 32], Network::Testnet)
            .unwrap();
        assert!(!ok);
    }

    #[cfg(all(feature = "random-public-keys", feature = "ed25519-dalek"))]
    #[test]
    fn test_validate_private_key_bytes_with_random_keys_eddsa_25519_hash160() {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::from_entropy();

        // Test for EDDSA_25519_HASH160
        let key_type = KeyType::EDDSA_25519_HASH160;
        let (public_key_data, private_key_data) = key_type
            .random_public_and_private_key_data(&mut rng, platform_version)
            .expect("expected to generate random keys");

        let identity_public_key = IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            data: public_key_data.into(),
            read_only: false,
            disabled_at: None,
        };

        // Validate that the private key matches the public key
        assert!(identity_public_key
            .validate_private_key_bytes(&private_key_data, Network::Testnet)
            .unwrap());

        // Test with an invalid private key
        let invalid_private_key_bytes = [0u8; 32];
        assert!(!identity_public_key
            .validate_private_key_bytes(&invalid_private_key_bytes, Network::Testnet)
            .unwrap());
    }
}
