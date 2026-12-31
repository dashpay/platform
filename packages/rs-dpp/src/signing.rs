#[cfg(feature = "bls-signatures")]
use crate::bls::{self, Signature};
use crate::identity::KeyType;
use crate::serialization::PlatformMessageSignable;
#[cfg(feature = "message-signature-verification")]
use crate::util::ecdsa;
#[cfg(any(
    feature = "message-signature-verification",
    feature = "message-signing"
))]
use crate::util::ecdsa_p384;
#[cfg(feature = "message-signature-verification")]
use crate::util::ml_dsa_44;
#[cfg(feature = "message-signature-verification")]
use crate::util::ml_dsa_65;
#[cfg(any(
    feature = "message-signature-verification",
    feature = "message-signing"
))]
use crate::util::ml_dsa_65_ecdsa_p384;
#[cfg(feature = "message-signature-verification")]
use crate::util::slh_dsa_sha2_128s;
#[cfg(feature = "message-signature-verification")]
use crate::{
    consensus::signature::{
        BasicBLSError, BasicECDSAError, BasicECDSAP384Error, BasicMLDSA44Error,
        BasicMLDSAECDSAP384Error, BasicMLDSAError, BasicSLHDSAError, SignatureError,
        SignatureShouldNotBePresentError,
    },
    validation::SimpleConsensusValidationResult,
};
#[cfg(feature = "message-signing")]
use crate::{BlsModule, ProtocolError};

impl PlatformMessageSignable for &[u8] {
    #[cfg(feature = "message-signature-verification")]
    fn verify_signature(
        &self,
        public_key_type: KeyType,
        public_key_data: &[u8],
        signature: &[u8],
    ) -> SimpleConsensusValidationResult {
        let signable_data = self;
        match public_key_type {
            KeyType::ECDSA_SECP256K1 => {
                if let Err(e) =
                    ecdsa::verify_data_signature(signable_data, signature, public_key_data)
                {
                    // dbg!(format!(
                    //     "error with signature {} data {} public key {}",
                    //     hex::encode(signature),
                    //     hex::encode(signable_data),
                    //     hex::encode(public_key_data)
                    // ));
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::BasicECDSAError(BasicECDSAError::new(e.to_string())).into(),
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::BLS12_381 => {
                let public_key = match bls::PublicKey::try_from(public_key_data) {
                    Ok(public_key) => public_key,
                    Err(e) => {
                        // dbg!(format!("bls public_key could not be recovered"));
                        return SimpleConsensusValidationResult::new_with_error(
                            SignatureError::BasicBLSError(BasicBLSError::new(e.to_string())).into(),
                        );
                    }
                };
                let signature_bytes: [u8; 96] = match signature.try_into() {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return SimpleConsensusValidationResult::new_with_error(
                            SignatureError::BasicBLSError(BasicBLSError::new(format!(
                                "Signature was {} bytes, expected 96 bytes",
                                signature.len()
                            )))
                            .into(),
                        )
                    }
                };
                let signature = match Signature::from_compressed(&signature_bytes) {
                    Some(g2) => g2,
                    None => {
                        return SimpleConsensusValidationResult::new_with_error(
                            SignatureError::BasicBLSError(BasicBLSError::new("bls signature does not conform to proper bls signature serialization".to_string())).into(),
                        );
                    }
                };

                if signature.verify(&public_key, signable_data).is_err() {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::BasicBLSError(BasicBLSError::new(
                            "bls signature was incorrect".to_string(),
                        ))
                        .into(),
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::ECDSA_HASH160 => {
                if !signature.is_empty() {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::SignatureShouldNotBePresentError(
                            SignatureShouldNotBePresentError::new("ecdsa_hash160 keys should not have a signature as that would reveal the public key".to_string()),
                        ).into()
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::BIP13_SCRIPT_HASH => {
                if !signature.is_empty() {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::SignatureShouldNotBePresentError(
                            SignatureShouldNotBePresentError::new("script hash keys should not have a signature as that would reveal the script".to_string())
                        ).into())
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::EDDSA_25519_HASH160 => {
                if !signature.is_empty() {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::SignatureShouldNotBePresentError(
                            SignatureShouldNotBePresentError::new("eddsa hash 160 keys should not have a signature as that would reveal the script".to_string())
                        ).into()
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::ML_DSA_65 => {
                if let Err(e) =
                    ml_dsa_65::verify_data_signature(signable_data, signature, public_key_data)
                {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::BasicMLDSAError(BasicMLDSAError::new(e.to_string())).into(),
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            // An ML-KEM key encapsulates and cannot sign, by itself or in the composite with a
            // P-384 key exchange, so it has no proof of possession to give: any signature
            // beside it is refused, as beside a hash key.
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384 => {
                if !signature.is_empty() {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::SignatureShouldNotBePresentError(
                            SignatureShouldNotBePresentError::new(
                                "ml-kem keys should not have a signature as they cannot sign"
                                    .to_string(),
                            ),
                        )
                        .into(),
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::SLH_DSA_SHA2_128S => {
                if let Err(e) = slh_dsa_sha2_128s::verify_data_signature(
                    signable_data,
                    signature,
                    public_key_data,
                ) {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::BasicSLHDSAError(BasicSLHDSAError::new(e.to_string()))
                            .into(),
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            // A hash key proves no possession, as the other hash key types: the signature
            // would carry the public key the hash is there to keep off the identity.
            KeyType::ML_DSA_65_HASH256 => {
                if !signature.is_empty() {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::SignatureShouldNotBePresentError(
                            SignatureShouldNotBePresentError::new("ml_dsa_65_hash256 keys should not have a signature as that would reveal the public key".to_string()),
                        ).into()
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::ECDSA_P384 => {
                if let Err(e) =
                    ecdsa_p384::verify_data_signature(signable_data, signature, public_key_data)
                {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::BasicECDSAP384Error(BasicECDSAP384Error::new(
                            e.to_string(),
                        ))
                        .into(),
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            // The hash of a composite key proves no possession, for the same reason.
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                if !signature.is_empty() {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::SignatureShouldNotBePresentError(
                            SignatureShouldNotBePresentError::new("ml_dsa_65_ecdsa_p384_hash256 keys should not have a signature as that would reveal the public key".to_string()),
                        ).into()
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::ML_DSA_65_ECDSA_P384 => {
                if let Err(e) = ml_dsa_65_ecdsa_p384::verify_data_signature(
                    signable_data,
                    signature,
                    public_key_data,
                ) {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::BasicMLDSAECDSAP384Error(BasicMLDSAECDSAP384Error::new(
                            e.to_string(),
                        ))
                        .into(),
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
            KeyType::ML_DSA_44 => {
                if let Err(e) =
                    ml_dsa_44::verify_data_signature(signable_data, signature, public_key_data)
                {
                    SimpleConsensusValidationResult::new_with_error(
                        SignatureError::BasicMLDSA44Error(BasicMLDSA44Error::new(e.to_string()))
                            .into(),
                    )
                } else {
                    SimpleConsensusValidationResult::default()
                }
            }
        }
    }
    #[cfg(feature = "message-signing")]
    fn sign_by_private_key(
        &self,
        private_key: &[u8],
        key_type: KeyType,
        bls: &impl BlsModule,
    ) -> Result<Vec<u8>, ProtocolError> {
        match key_type {
            KeyType::BLS12_381 => Ok(bls.sign(self, private_key)?),

            // https://github.com/dashevo/platform/blob/9c8e6a3b6afbc330a6ab551a689de8ccd63f9120/packages/js-dpp/lib/stateTransition/AbstractStateTransition.js#L169
            // ECDSA and the post-quantum types: one dispatch for every caller that signs bytes
            // with a private key.
            KeyType::ECDSA_SECP256K1
            | KeyType::ECDSA_HASH160
            | KeyType::ML_DSA_65
            | KeyType::SLH_DSA_SHA2_128S
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_44
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                key_type.sign_with_private_key(private_key, self)
            }

            // the default behavior from
            // https://github.com/dashevo/platform/blob/6b02b26e5cd3a7c877c5fdfe40c4a4385a8dda15/packages/js-dpp/lib/stateTransition/AbstractStateTransition.js#L187
            // is to return the error for the BIP13_SCRIPT_HASH
            KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384 => Err(ProtocolError::InvalidSigningKeyTypeError(
                format!("key type {} can not sign", key_type),
            )),
        }
    }
}

#[cfg(all(
    test,
    feature = "message-signing",
    feature = "message-signature-verification"
))]
mod tests {
    use super::*;
    use crate::bls::native_bls::NativeBlsModule;
    use crate::consensus::codes::ErrorWithCode;
    use crate::consensus::ConsensusError;

    /// A proof of possession by an ML_DSA_65 key is its signature over the message itself.
    #[test]
    fn should_verify_a_message_signed_by_an_ml_dsa_65_key_and_refuse_any_other_signature() {
        let private_key = [5u8; 32];
        let public_key = ml_dsa_65::public_key_from_seed(&private_key);
        let message: &[u8] = b"the signable bytes of a transition";

        let signature = message
            .sign_by_private_key(&private_key, KeyType::ML_DSA_65, &NativeBlsModule)
            .expect("expected to sign");
        assert!(message
            .verify_signature(KeyType::ML_DSA_65, &public_key, &signature)
            .is_valid());

        let other_message: &[u8] = b"the signable bytes of another transition";
        let mut altered = signature.clone();
        altered[100] ^= 0x01;
        for (message, public_key, signature, label) in [
            (
                other_message,
                &public_key[..],
                &signature[..],
                "another message",
            ),
            (
                message,
                &public_key[..],
                &altered[..],
                "an altered signature",
            ),
            (message, &public_key[..], &[][..], "no signature"),
            (message, &public_key[..1951], &signature[..], "a short key"),
        ] {
            let result = message.verify_signature(KeyType::ML_DSA_65, public_key, signature);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::BasicMLDSAError(_)
                    )]
                ),
                "{label}: {:?}",
                result.errors
            );
        }
    }

    /// A proof of possession by an ML_DSA_44 key is its signature over the message itself, and
    /// anything else is `BasicMLDSA44Error`: not the error of an ML_DSA_65 key, whose signature
    /// over the same message by the same seed is refused here as any other bytes are.
    #[test]
    fn should_verify_a_message_signed_by_an_ml_dsa_44_key_and_refuse_any_other_signature() {
        let private_key = [5u8; 32];
        let public_key = ml_dsa_44::public_key_from_seed(&private_key);
        let message: &[u8] = b"the signable bytes of a transition";

        let signature = message
            .sign_by_private_key(&private_key, KeyType::ML_DSA_44, &NativeBlsModule)
            .expect("expected to sign");
        assert_eq!(signature.len(), ml_dsa_44::SIGNATURE_SIZE);
        assert!(message
            .verify_signature(KeyType::ML_DSA_44, &public_key, &signature)
            .is_valid());

        let other_message: &[u8] = b"the signable bytes of another transition";
        let mut altered = signature.clone();
        altered[100] ^= 0x01;
        let by_the_ml_dsa_65_key_of_the_seed = message
            .sign_by_private_key(&private_key, KeyType::ML_DSA_65, &NativeBlsModule)
            .expect("expected to sign");
        for (message, public_key, signature, label) in [
            (
                other_message,
                &public_key[..],
                &signature[..],
                "another message",
            ),
            (
                message,
                &public_key[..],
                &altered[..],
                "an altered signature",
            ),
            (message, &public_key[..], &[][..], "no signature"),
            (message, &public_key[..1311], &signature[..], "a short key"),
            (
                message,
                &public_key[..],
                &by_the_ml_dsa_65_key_of_the_seed[..],
                "the signature of the ML_DSA_65 key of the same seed",
            ),
        ] {
            let result = message.verify_signature(KeyType::ML_DSA_44, public_key, signature);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::BasicMLDSA44Error(_)
                    )]
                ),
                "{label}: {:?}",
                result.errors
            );
            assert_eq!(result.errors[0].code(), 20023, "{label}");
        }

        // The signature is not one the ML_DSA_65 key of the same seed made, and that key does
        // not accept it.
        assert!(!message
            .verify_signature(
                KeyType::ML_DSA_65,
                &ml_dsa_65::public_key_from_seed(&private_key),
                &signature
            )
            .is_valid());

        // The private key is the 32 byte seed.
        assert!(matches!(
            message.sign_by_private_key(&[5u8; 48], KeyType::ML_DSA_44, &NativeBlsModule),
            Err(ProtocolError::PrivateKeySizeError { got: 48 })
        ));
    }

    /// A proof of possession by an ECDSA_P384 key is its signature over the message: the SHA-384
    /// of the message, signed with the lower `s`.
    #[test]
    fn should_verify_a_message_signed_by_an_ecdsa_p384_key_and_refuse_any_other_signature() {
        let private_key = [5u8; ecdsa_p384::PRIVATE_KEY_SIZE];
        let public_key =
            ecdsa_p384::public_key_from_private_key(&private_key).expect("expected a public key");
        let message: &[u8] = b"the signable bytes of a transition";

        let signature = message
            .sign_by_private_key(&private_key, KeyType::ECDSA_P384, &NativeBlsModule)
            .expect("expected to sign");
        assert_eq!(signature.len(), ecdsa_p384::SIGNATURE_SIZE);
        assert!(message
            .verify_signature(KeyType::ECDSA_P384, &public_key, &signature)
            .is_valid());

        let other_message: &[u8] = b"the signable bytes of another transition";
        let mut altered = signature.clone();
        altered[60] ^= 0x01;
        for (message, public_key, signature, label) in [
            (
                other_message,
                &public_key[..],
                &signature[..],
                "another message",
            ),
            (
                message,
                &public_key[..],
                &altered[..],
                "an altered signature",
            ),
            (message, &public_key[..], &[][..], "no signature"),
            (message, &public_key[..48], &signature[..], "a short key"),
        ] {
            let result = message.verify_signature(KeyType::ECDSA_P384, public_key, signature);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::BasicECDSAP384Error(_)
                    )]
                ),
                "{label}: {:?}",
                result.errors
            );
        }

        // The private key is 48 bytes.
        assert!(matches!(
            message.sign_by_private_key(&[5u8; 32], KeyType::ECDSA_P384, &NativeBlsModule),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 48,
                got: 32
            })
        ));
    }

    /// A proof of possession by an ML_DSA_65_ECDSA_P384 key is its composite signature over the
    /// message, both halves. Anything else is `BasicMLDSAECDSAP384Error`, naming the half that
    /// failed.
    #[test]
    fn should_verify_a_message_signed_by_an_ml_dsa_65_ecdsa_p384_key_and_refuse_any_other_signature(
    ) {
        let private_key = [5u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let public_key = ml_dsa_65_ecdsa_p384::public_key_from_private_key(&private_key)
            .expect("expected a public key");
        let message: &[u8] = b"the signable bytes of a transition";

        let signature = message
            .sign_by_private_key(
                &private_key,
                KeyType::ML_DSA_65_ECDSA_P384,
                &NativeBlsModule,
            )
            .expect("expected to sign");
        assert_eq!(signature.len(), ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE);
        assert!(message
            .verify_signature(KeyType::ML_DSA_65_ECDSA_P384, &public_key, &signature)
            .is_valid());

        let other_message: &[u8] = b"the signable bytes of another transition";
        let mut ml_dsa_65_half_altered = signature.clone();
        ml_dsa_65_half_altered[60] ^= 0x01;
        let mut p384_half_altered = signature.clone();
        p384_half_altered[ml_dsa_65::SIGNATURE_SIZE + 60] ^= 0x01;
        for (message, public_key, signature, label) in [
            (
                other_message,
                &public_key[..],
                &signature[..],
                "another message",
            ),
            (
                message,
                &public_key[..],
                &ml_dsa_65_half_altered[..],
                "the ML-DSA-65 half altered",
            ),
            (
                message,
                &public_key[..],
                &p384_half_altered[..],
                "the P-384 half altered",
            ),
            (message, &public_key[..], &[][..], "no signature"),
            (
                message,
                &public_key[..ml_dsa_65::PUBLIC_KEY_SIZE],
                &signature[..],
                "the ML-DSA-65 key alone",
            ),
        ] {
            let result =
                message.verify_signature(KeyType::ML_DSA_65_ECDSA_P384, public_key, signature);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::BasicMLDSAECDSAP384Error(_)
                    )]
                ),
                "{label}: {:?}",
                result.errors
            );
        }

        // The private key is 80 bytes.
        assert!(matches!(
            message.sign_by_private_key(
                &[5u8; 48],
                KeyType::ML_DSA_65_ECDSA_P384,
                &NativeBlsModule
            ),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 80,
                got: 48
            })
        ));
    }

    /// A message signed for an ML_DSA_65_HASH256 key is the public key followed by the
    /// signature. As a proof of possession of a key being added it is refused: a hash key
    /// carries none, as the other hash key types.
    #[test]
    fn should_sign_a_message_for_an_ml_dsa_65_hash256_key_and_refuse_it_as_a_proof_of_possession() {
        let private_key = [5u8; 32];
        let key_data = ml_dsa_65::public_key_hash_from_seed(&private_key);
        let message: &[u8] = b"the signable bytes of a transition";

        let signature = message
            .sign_by_private_key(&private_key, KeyType::ML_DSA_65_HASH256, &NativeBlsModule)
            .expect("expected to sign");
        assert_eq!(signature.len(), ml_dsa_65::SIGNATURE_WITH_PUBLIC_KEY_SIZE);
        assert_eq!(
            ml_dsa_65::verify_data_signature_with_public_key(message, &signature, &key_data),
            Ok(())
        );

        assert!(message
            .verify_signature(KeyType::ML_DSA_65_HASH256, &key_data, &[])
            .is_valid());
        let result = message.verify_signature(KeyType::ML_DSA_65_HASH256, &key_data, &signature);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::SignatureShouldNotBePresentError(_)
                )]
            ),
            "{:?}",
            result.errors
        );
    }

    /// A message signed for an ML_DSA_65_ECDSA_P384_HASH256 key is the composite public key
    /// followed by the signature. As a proof of possession of a key being added it is refused,
    /// as it is for an ML_DSA_65_HASH256 key.
    #[test]
    fn should_sign_a_message_for_an_ml_dsa_65_ecdsa_p384_hash256_key_and_refuse_it_as_a_proof_of_possession(
    ) {
        let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        let private_key = [5u8; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let key_data = ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&private_key)
            .expect("expected the hash of the public key");
        let message: &[u8] = b"the signable bytes of a transition";

        let signature = message
            .sign_by_private_key(&private_key, key_type, &NativeBlsModule)
            .expect("expected to sign");
        assert_eq!(
            signature.len(),
            ml_dsa_65_ecdsa_p384::SIGNATURE_WITH_PUBLIC_KEY_SIZE
        );
        assert_eq!(
            ml_dsa_65_ecdsa_p384::verify_data_signature_with_public_key(
                message, &signature, &key_data
            ),
            Ok(())
        );

        assert!(message
            .verify_signature(key_type, &key_data, &[])
            .is_valid());
        let result = message.verify_signature(key_type, &key_data, &signature);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::SignatureShouldNotBePresentError(_)
                )]
            ),
            "{:?}",
            result.errors
        );

        // The private key is 80 bytes, as for the full key.
        assert!(matches!(
            message.sign_by_private_key(&[5u8; 32], key_type, &NativeBlsModule),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 80,
                got: 32
            })
        ));
    }

    #[test]
    fn should_refuse_to_sign_with_an_ml_dsa_65_private_key_that_is_not_32_bytes() {
        let message: &[u8] = b"message";
        assert!(matches!(
            message.sign_by_private_key(&[5u8; 31], KeyType::ML_DSA_65, &NativeBlsModule),
            Err(ProtocolError::PrivateKeySizeError { got: 31 })
        ));
        assert!(matches!(
            message.sign_by_private_key(&[5u8; 31], KeyType::ML_DSA_65_HASH256, &NativeBlsModule),
            Err(ProtocolError::PrivateKeySizeError { got: 31 })
        ));
    }

    /// A proof of possession by an SLH_DSA_SHA2_128S key is its signature over the message
    /// itself.
    #[test]
    fn should_verify_a_message_signed_by_an_slh_dsa_sha2_128s_key_and_refuse_any_other_signature() {
        let private_key = [5u8; 32];
        let public_key = slh_dsa_sha2_128s::public_key_from_seed(&private_key);
        let message: &[u8] = b"the signable bytes of a transition";

        let signature = message
            .sign_by_private_key(&private_key, KeyType::SLH_DSA_SHA2_128S, &NativeBlsModule)
            .expect("expected to sign");
        assert_eq!(signature.len(), slh_dsa_sha2_128s::SIGNATURE_SIZE);
        assert!(message
            .verify_signature(KeyType::SLH_DSA_SHA2_128S, &public_key, &signature)
            .is_valid());

        let other_message: &[u8] = b"the signable bytes of another transition";
        let mut altered = signature.clone();
        altered[100] ^= 0x01;
        let ml_dsa_65_signature = message
            .sign_by_private_key(&private_key, KeyType::ML_DSA_65, &NativeBlsModule)
            .expect("expected to sign");
        for (message, public_key, signature, label) in [
            (
                other_message,
                &public_key[..],
                &signature[..],
                "another message",
            ),
            (
                message,
                &public_key[..],
                &altered[..],
                "an altered signature",
            ),
            (message, &public_key[..], &[][..], "no signature"),
            (
                message,
                &public_key[..],
                &ml_dsa_65_signature[..],
                "an ML_DSA_65 signature made with the same private key",
            ),
            (message, &public_key[..31], &signature[..], "a short key"),
        ] {
            let result =
                message.verify_signature(KeyType::SLH_DSA_SHA2_128S, public_key, signature);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::BasicSLHDSAError(_)
                    )]
                ),
                "{label}: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_refuse_to_sign_with_an_slh_dsa_sha2_128s_private_key_that_is_not_32_bytes() {
        let message: &[u8] = b"message";
        assert!(matches!(
            message.sign_by_private_key(&[5u8; 31], KeyType::SLH_DSA_SHA2_128S, &NativeBlsModule),
            Err(ProtocolError::PrivateKeySizeError { got: 31 })
        ));
    }
}
