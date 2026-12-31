use crate::consensus::basic::identity::{
    ClassicalIdentityPublicKeyNotAllowedError, DuplicatedIdentityPublicKeyBasicError,
    IdentityPublicKeyLimitsNotAllowedError, IdentityPublicKeyTypeNotAllowedForPurposeError,
    InvalidIdentityPublicKeyBudgetError, InvalidIdentityPublicKeyDataError,
};
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::identity::{KeyType, Purpose, SecurityLevel};
use crate::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV1Getters,
};
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::util::ecdsa_p384;
use crate::util::ml_dsa_44;
use crate::util::ml_dsa_65;
use crate::util::ml_dsa_65_ecdsa_p384;
use crate::util::ml_kem;
use crate::util::ml_kem_768_ecdh_p384;
use crate::util::slh_dsa_sha2_128s;
use crate::validation::SimpleConsensusValidationResult;
use crate::{ProtocolError, PublicKeyValidationError};
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;

/// The size of the data of a hash key whose hash is 160 bits: the hash itself.
const HASH_KEY_DATA_SIZE: usize = 20;

impl IdentityPublicKeyInCreation {
    /// v1 runs the v0 checks, then decides which keys may carry a budget or an expiry, then
    /// refuses an ML_DSA_65, SLH_DSA_SHA2_128S, ML_DSA_65_HASH256, ML_KEM_768, ML_KEM_1024,
    /// ML_KEM_768_ECDH_P384, ML_DSA_65_ECDSA_P384, ML_DSA_65_ECDSA_P384_HASH256, ML_DSA_44 or
    /// ECDSA_P384 key for a purpose it cannot serve, then refuses an ECDSA_P384 key above MEDIUM
    /// without an expiry, then checks the size of each hash key's, each ML_DSA_65 key's, each
    /// SLH_DSA_SHA2_128S key's, each ECDSA_P384 key's, each ML-KEM key's and each
    /// ML_KEM_768_ECDH_P384 key's data, that the data of an ML-KEM key is an encapsulation key,
    /// that the data of an ECDSA_P384 key is a compressed point of the curve, and that the data
    /// of an ML_KEM_768_ECDH_P384 key is both, one after the other.
    ///
    /// Limits exist to hand an application a key that can only do so much, so they are only
    /// allowed on AUTHENTICATION keys below the MASTER security level: the master key is what
    /// replaces a spent or expired key, and must not run out itself. A budget of zero could
    /// never sign anything, so it is refused instead of registering a dead key. Whether the
    /// expiry is still ahead needs the block time and is checked in state validation.
    ///
    /// The data of an ECDSA_HASH160, BIP13_SCRIPT_HASH or EDDSA_25519_HASH160 key is the hash
    /// itself, so it must be 20 bytes; data of any other size has no hash to register. The data
    /// of an ECDSA_SECP256K1 or BLS12_381 key is left to its proof of possession, which refuses
    /// data that is not a public key (an uncompressed 65-byte ECDSA_SECP256K1 key is valid).
    ///
    /// The data of an ML_DSA_65 key must be the 1,952 bytes of an encoded public key: every
    /// string of that size is a public key and no other is. An ML_DSA_65 key signs and can
    /// neither encrypt nor decrypt, so it is refused for the ENCRYPTION and DECRYPTION
    /// purposes, where it would be a key nobody can use. The key type exists from protocol
    /// version 16; a transition carrying one is not active before it, so the versions before it
    /// that select this generation never see one here.
    ///
    /// An ML_KEM_768 or ML_KEM_1024 key is the reverse: it is a key to encrypt to and signs
    /// nothing, so it is registered for ENCRYPTION or DECRYPTION and refused for every other
    /// purpose, where it could never authorize what the purpose is for. Its data must pass the
    /// encapsulation key check of FIPS 203 section 7.2: the 1,184 bytes (ML_KEM_768) or 1,568
    /// bytes (ML_KEM_1024) of an encoded key, each coefficient below the modulus, so that
    /// decoding the key and encoding it again gives the same bytes. Nobody may encapsulate to
    /// a key that fails the check, so such a key is not stored. The check cannot show that
    /// anyone holds the private key, and an ML-KEM key gives no proof of possession: it
    /// carries no signature. Both key types exist from protocol version 16, like ML_DSA_65.
    ///
    /// An ML_KEM_768_ECDH_P384 key is the composite of an ML-KEM-768 key and a P-384 key
    /// exchange, and is held to the rules of an ML-KEM key: registered for ENCRYPTION or
    /// DECRYPTION only, with no proof of possession. Its data must be 1,233 bytes, the first
    /// 1,184 passing the encapsulation key check of FIPS 203 section 7.2 and the last 49 a
    /// compressed point of the P-384 curve, checked in that order. It exists from protocol
    /// version 16 only.
    ///
    /// An SLH_DSA_SHA2_128S key is held to the same two rules, for the same reasons: its data
    /// must be the 32 bytes of an encoded public key, every string of that size being one, and
    /// it signs, so it is refused for ENCRYPTION and DECRYPTION. It exists from protocol
    /// version 16 as well and is as unreachable here before it.
    ///
    /// An ML_DSA_65_HASH256 key is the hash of an ML_DSA_65 key and is held to the same two
    /// rules: its data must be the 32 bytes of a SHA-256, and it is refused for ENCRYPTION and
    /// DECRYPTION. It also exists from protocol version 16 only.
    ///
    /// An ML_DSA_65_ECDSA_P384_HASH256 key is the hash of an ML_DSA_65_ECDSA_P384 key and is held
    /// to the rules of an ML_DSA_65_HASH256 key: 32 bytes of data, and refused for ENCRYPTION
    /// and DECRYPTION. It also exists from protocol version 16 only.
    ///
    /// An ML_DSA_44 key is the smaller parameter set of ML-DSA and is held to the two rules of
    /// an ML_DSA_65 key: its data must be the 1,312 bytes of an encoded public key, every string
    /// of that size being one, and it signs, so it is refused for ENCRYPTION and DECRYPTION. It
    /// also exists from protocol version 16 only.
    ///
    /// An ECDSA_P384 key is a classical key, which a quantum computer breaks, and is allowed in
    /// two places only. It is registered for AUTHENTICATION and refused for every other purpose.
    /// There it is allowed at the MEDIUM security level, or as a temporary key: one with an
    /// expiry, which the limit rule above allows below MASTER only. A key at another security
    /// level without an expiry is refused (`ClassicalIdentityPublicKeyNotAllowedError`); a
    /// budget alone does not make a key temporary, as it does not bound how long the key can
    /// be attacked. Its data must be the 49 bytes of a compressed point of the curve. It exists
    /// from protocol version 16 only.
    ///
    /// Last, no two keys of types that are not unique may have the same hash. v0 refuses the
    /// same key data twice; this refuses a hash key whose data is the hash of an ML-KEM key, of
    /// an ML_DSA_65_HASH256 key or of an ML_DSA_65_ECDSA_P384_HASH256 key of the same set, which
    /// is the same entry of the key hash index under other data.
    #[inline(always)]
    pub(super) fn validate_identity_public_keys_structure_v1(
        identity_public_keys_with_witness: &[IdentityPublicKeyInCreation],
        in_create_identity: bool,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result = Self::validate_identity_public_keys_structure_v0(
            identity_public_keys_with_witness,
            in_create_identity,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }

        let validation_errors: Vec<ConsensusError> = identity_public_keys_with_witness
            .iter()
            .filter(|identity_public_key| identity_public_key.has_limits())
            .filter_map(|identity_public_key| {
                if identity_public_key.purpose() != Purpose::AUTHENTICATION
                    || identity_public_key.security_level() == SecurityLevel::MASTER
                {
                    Some(
                        IdentityPublicKeyLimitsNotAllowedError::new(
                            identity_public_key.id(),
                            identity_public_key.purpose(),
                            identity_public_key.security_level(),
                        )
                        .into(),
                    )
                } else if identity_public_key.total_budget() == Some(0) {
                    Some(InvalidIdentityPublicKeyBudgetError::new(identity_public_key.id()).into())
                } else {
                    None
                }
            })
            .collect();
        if !validation_errors.is_empty() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                validation_errors,
            ));
        }

        // Unreachable before protocol version 16, where no transition carrying one of these key
        // types is active.
        let validation_errors: Vec<ConsensusError> = identity_public_keys_with_witness
            .iter()
            .filter(|identity_public_key| {
                let for_encryption_or_decryption = matches!(
                    identity_public_key.purpose(),
                    Purpose::ENCRYPTION | Purpose::DECRYPTION
                );
                match identity_public_key.key_type() {
                    // A key that signs cannot encrypt or decrypt, and neither can its hash. In
                    // place for ML_DSA_65_ECDSA_P384, its hash and ML_DSA_44, which no
                    // transition before protocol version 16 can carry: they sign, as an
                    // ML_DSA_65 key does.
                    KeyType::ML_DSA_65
                    | KeyType::SLH_DSA_SHA2_128S
                    | KeyType::ML_DSA_65_HASH256
                    | KeyType::ML_DSA_65_ECDSA_P384
                    | KeyType::ML_DSA_65_ECDSA_P384_HASH256
                    | KeyType::ML_DSA_44 => for_encryption_or_decryption,
                    // A classical key alone authenticates and does nothing else.
                    KeyType::ECDSA_P384 => identity_public_key.purpose() != Purpose::AUTHENTICATION,
                    // A key to encrypt to cannot sign. In place for ML_KEM_768_ECDH_P384, which
                    // no transition before protocol version 16 can carry: it encrypts and
                    // signs nothing, as an ML_KEM_768 key does.
                    KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384 => {
                        !for_encryption_or_decryption
                    }
                    KeyType::ECDSA_SECP256K1
                    | KeyType::BLS12_381
                    | KeyType::ECDSA_HASH160
                    | KeyType::BIP13_SCRIPT_HASH
                    | KeyType::EDDSA_25519_HASH160 => false,
                }
            })
            .map(|identity_public_key| {
                IdentityPublicKeyTypeNotAllowedForPurposeError::new(
                    identity_public_key.id(),
                    identity_public_key.key_type(),
                    identity_public_key.purpose(),
                )
                .into()
            })
            .collect();
        if !validation_errors.is_empty() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                validation_errors,
            ));
        }

        // A classical ECDSA_P384 key authenticates at the MEDIUM security level, or with an
        // expiry. Unreachable before protocol version 16, where no transition carrying one is
        // active.
        let validation_errors: Vec<ConsensusError> = identity_public_keys_with_witness
            .iter()
            .filter(|identity_public_key| {
                identity_public_key.key_type() == KeyType::ECDSA_P384
                    && identity_public_key.security_level() != SecurityLevel::MEDIUM
                    && identity_public_key.expires_at().is_none()
            })
            .map(|identity_public_key| {
                ClassicalIdentityPublicKeyNotAllowedError::new(
                    identity_public_key.id(),
                    identity_public_key.key_type(),
                    identity_public_key.purpose(),
                    identity_public_key.security_level(),
                )
                .into()
            })
            .collect();
        if !validation_errors.is_empty() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                validation_errors,
            ));
        }

        // Last of the rules, so a key set that also breaks another one is still refused for that
        // rule. Without this rule a hash key of the wrong size fails when its hash is taken, as
        // an internal error that keeps its transition out of every block: a transition this rule
        // refuses never succeeded, and one refused for an earlier rule keeps its error.
        let validation_errors: Vec<ConsensusError> = identity_public_keys_with_witness
            .iter()
            .filter_map(|identity_public_key| {
                let key_type = identity_public_key.key_type();
                let data = identity_public_key.data();
                let required_size = match key_type {
                    KeyType::ECDSA_HASH160
                    | KeyType::BIP13_SCRIPT_HASH
                    | KeyType::EDDSA_25519_HASH160 => HASH_KEY_DATA_SIZE,
                    // Unreachable before protocol version 16, where no transition carrying one
                    // of these key types is active.
                    KeyType::ML_DSA_65 => ml_dsa_65::PUBLIC_KEY_SIZE,
                    KeyType::ML_KEM_768 => ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE,
                    KeyType::ML_KEM_1024 => ml_kem::ML_KEM_1024_ENCAPSULATION_KEY_SIZE,
                    // Unreachable before protocol version 16, in the same way.
                    KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::PUBLIC_KEY_SIZE,
                    // Unreachable before protocol version 16 in the same way.
                    KeyType::ML_DSA_65_HASH256 => ml_dsa_65::PUBLIC_KEY_HASH_SIZE,
                    // Unreachable before protocol version 16 in the same way.
                    KeyType::ECDSA_P384 => ecdsa_p384::PUBLIC_KEY_SIZE,
                    // Unreachable before protocol version 16 in the same way.
                    KeyType::ML_DSA_65_ECDSA_P384 => ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE,
                    // Unreachable before protocol version 16 in the same way.
                    KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                        ml_dsa_65_ecdsa_p384::PUBLIC_KEY_HASH_SIZE
                    }
                    // Unreachable before protocol version 16 in the same way.
                    KeyType::ML_DSA_44 => ml_dsa_44::PUBLIC_KEY_SIZE,
                    // Unreachable before protocol version 16 in the same way.
                    KeyType::ML_KEM_768_ECDH_P384 => ml_kem_768_ecdh_p384::ENCAPSULATION_KEY_SIZE,
                    KeyType::ECDSA_SECP256K1 | KeyType::BLS12_381 => return None,
                };
                let problem = if data.len() != required_size {
                    Some(format!(
                        "{key_type} key data must be {required_size} bytes, got {}",
                        data.len()
                    ))
                } else if key_type == KeyType::ECDSA_P384 {
                    // A compressed point of the curve, not the compact form SEC 1 also writes in
                    // 49 bytes, and not an x coordinate no point has.
                    ecdsa_p384::validate_public_key(data.as_slice())
                        .err()
                        .map(|error| format!("{key_type} key data is not a public key: {error}"))
                } else if key_type == KeyType::ML_DSA_65_ECDSA_P384 {
                    // Its P-384 half a compressed point of the curve, as an ECDSA_P384 key is.
                    // Every 1,952 bytes are an ML-DSA-65 key, so that half is not read here.
                    ml_dsa_65_ecdsa_p384::validate_public_key(data.as_slice())
                        .err()
                        .map(|error| format!("{key_type} key data is not a public key: {error}"))
                } else if key_type == KeyType::ML_KEM_768_ECDH_P384 {
                    // The modulus check of FIPS 203 section 7.2 on its ML-KEM-768 half, then its
                    // P-384 half a compressed point of the curve.
                    ml_kem_768_ecdh_p384::validate_encapsulation_key(data.as_slice())
                        .err()
                        .map(|error| {
                            format!("{key_type} key data is not an encapsulation key: {error}")
                        })
                } else {
                    // The modulus check of FIPS 203 section 7.2, for data of the right size.
                    key_type
                        .ml_kem_parameter_set()
                        .and_then(|parameter_set| {
                            ml_kem::validate_encapsulation_key(parameter_set, data.as_slice()).err()
                        })
                        .map(|error| {
                            format!("{key_type} key data is not an encapsulation key: {error}")
                        })
                };
                problem.map(|message| {
                    InvalidIdentityPublicKeyDataError::new(
                        identity_public_key.id(),
                        PublicKeyValidationError::new(message),
                    )
                    .into()
                })
            })
            .collect();
        if !validation_errors.is_empty() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                validation_errors,
            ));
        }

        // No two keys of types that are not unique may have the same hash: an identity is
        // listed once under such a hash. The data of an ML-KEM key, of an ML_KEM_768_ECDH_P384
        // key, of an ML_DSA_65_HASH256 key or of an ML_DSA_65_ECDSA_P384_HASH256 key is not its
        // hash, so a hash key whose data is the hash of such a key of the same set differs from
        // it in data and is the same key to the key hash index. In place: before protocol
        // version 16 the only types that are not unique are the hash key types, whose hash is
        // their data, so two keys with one hash have the same data and v0 has refused them
        // above. The sizes were checked above, so taking the hash of these keys cannot fail.
        let mut seen_key_hashes = BTreeSet::new();
        let mut duplicated_key_ids = vec![];
        for identity_public_key in identity_public_keys_with_witness
            .iter()
            .filter(|identity_public_key| !identity_public_key.key_type().is_unique_key_type())
        {
            if !seen_key_hashes.insert(identity_public_key.hash()?) {
                duplicated_key_ids.push(identity_public_key.id());
            }
        }
        if !duplicated_key_ids.is_empty() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                BasicError::DuplicatedIdentityPublicKeyBasicError(
                    DuplicatedIdentityPublicKeyBasicError::new(duplicated_key_ids),
                )
                .into(),
            ));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::codes::ErrorWithCode;
    use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use crate::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
    use platform_value::BinaryData;

    fn key(
        id: u32,
        purpose: Purpose,
        security_level: SecurityLevel,
        budget: Option<u64>,
        expires_at: Option<u64>,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV1 {
            id,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose,
            security_level,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; 33]),
            total_budget: budget,
            expires_at,
            signature: BinaryData::default(),
        }
        .into()
    }

    /// Runs the check at protocol version 15, the last that selects this generation. The
    /// ECDSA_P384 and ML_DSA_65_ECDSA_P384 cases run there too: those key types are refused
    /// while a transition is decoded before 16, but the check itself reads nothing that differs
    /// between 15 and 16.
    fn validate(keys: &[IdentityPublicKeyInCreation]) -> SimpleConsensusValidationResult {
        IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
            keys,
            false,
            PlatformVersion::get(15).expect("expected protocol version 15"),
        )
        .expect("expected validation to run")
    }

    #[test]
    fn should_accept_a_budget_and_an_expiry_on_an_authentication_key_below_master() {
        for security_level in [
            SecurityLevel::CRITICAL,
            SecurityLevel::HIGH,
            SecurityLevel::MEDIUM,
        ] {
            let result = validate(&[key(
                1,
                Purpose::AUTHENTICATION,
                security_level,
                Some(1_000),
                Some(2_000),
            )]);
            assert!(result.is_valid(), "{:?}", result.errors);
        }
    }

    #[test]
    fn should_accept_a_version_1_key_without_limits_on_any_purpose() {
        let result = validate(&[key(
            1,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            None,
            None,
        )]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_reject_limits_on_a_master_key() {
        let result = validate(&[key(
            1,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            None,
            Some(2_000),
        )]);
        assert!(matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::IdentityPublicKeyLimitsNotAllowedError(e)
            )] if e.public_key_id() == 1
        ));
    }

    #[test]
    fn should_reject_limits_on_a_key_that_is_not_for_authentication() {
        for (purpose, security_level) in [
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
            (Purpose::ENCRYPTION, SecurityLevel::MEDIUM),
            (Purpose::DECRYPTION, SecurityLevel::MEDIUM),
        ] {
            let result = validate(&[key(1, purpose, security_level, Some(1_000), None)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyLimitsNotAllowedError(_)
                    )]
                ),
                "{purpose:?}: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_reject_a_budget_of_zero() {
        let result = validate(&[key(
            1,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            Some(0),
            None,
        )]);
        assert!(matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::InvalidIdentityPublicKeyBudgetError(e)
            )] if e.public_key_id() == 1
        ));
    }

    fn key_with_data(id: u32, key_type: KeyType, data_len: usize) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id,
            key_type,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; data_len]),
            signature: BinaryData::default(),
        }
        .into()
    }

    const HASH_KEY_TYPES: [KeyType; 3] = [
        KeyType::ECDSA_HASH160,
        KeyType::BIP13_SCRIPT_HASH,
        KeyType::EDDSA_25519_HASH160,
    ];

    /// The data of a hash key is the hash itself. Data of any other size has no hash to take,
    /// which would otherwise only surface when the key is registered, as an internal error.
    #[test]
    fn should_reject_hash_key_data_that_is_not_20_bytes() {
        for key_type in HASH_KEY_TYPES {
            for data_len in [0, 1, 19, 21, 33, 65] {
                let result = validate(&[key_with_data(1, key_type, data_len)]);
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::InvalidIdentityPublicKeyDataError(e)
                        )] if e.public_key_id() == 1
                    ),
                    "{key_type} with {data_len} bytes: {:?}",
                    result.errors
                );
            }
            let result = validate(&[key_with_data(1, key_type, 20)]);
            assert!(result.is_valid(), "{key_type}: {:?}", result.errors);
        }
    }

    /// The proof of possession of an ECDSA_SECP256K1 or BLS12_381 key already refuses data that
    /// is not a public key, and an uncompressed 65-byte ECDSA_SECP256K1 key is valid, so the
    /// structure check leaves their data alone.
    #[test]
    fn should_leave_the_data_of_a_key_with_a_proof_of_possession_to_that_proof() {
        for (key_type, data_len) in [
            (KeyType::ECDSA_SECP256K1, 0),
            (KeyType::ECDSA_SECP256K1, 20),
            (KeyType::ECDSA_SECP256K1, 33),
            (KeyType::ECDSA_SECP256K1, 65),
            (KeyType::BLS12_381, 0),
            (KeyType::BLS12_381, 47),
            (KeyType::BLS12_381, 48),
        ] {
            let result = validate(&[key_with_data(1, key_type, data_len)]);
            assert!(
                result.is_valid(),
                "{key_type} with {data_len} bytes: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_report_every_hash_key_with_data_of_the_wrong_size() {
        let result = validate(&[
            key_with_data(0, KeyType::ECDSA_HASH160, 19),
            key_with_data(1, KeyType::ECDSA_HASH160, 20),
            key_with_data(2, KeyType::BIP13_SCRIPT_HASH, 0),
        ]);
        let reported_key_ids: Vec<_> = result
            .errors
            .iter()
            .map(|error| match error {
                ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(e)) => {
                    e.public_key_id()
                }
                other => panic!("unexpected error {other:?}"),
            })
            .collect();
        assert_eq!(reported_key_ids, vec![0, 2]);
    }

    /// A key set that breaks another structure rule is refused for that rule even when a hash
    /// key's data has the wrong size too: the key data rule runs last.
    #[test]
    fn should_report_a_failed_limit_rule_rather_than_the_key_data() {
        let result = validate(&[
            key(
                1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                Some(0),
                None,
            ),
            key_with_data(2, KeyType::ECDSA_HASH160, 19),
        ]);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidIdentityPublicKeyBudgetError(e)
                )] if e.public_key_id() == 1
            ),
            "{:?}",
            result.errors
        );
    }

    /// Protocol version 13 selects v0, which does not check the size of a hash key's data: its
    /// history replays unchanged.
    #[test]
    fn should_not_check_the_size_of_hash_key_data_at_protocol_version_13() {
        let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
        for key_type in HASH_KEY_TYPES {
            let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                &[key_with_data(1, key_type, 19)],
                false,
                platform_version,
            )
            .expect("expected validation to run");
            assert!(result.is_valid(), "{key_type}: {:?}", result.errors);
        }
    }

    /// Every string of 1,952 bytes is an encoded ML-DSA-65 public key and no other is, so data
    /// of another size is refused here, before any proof of possession is looked at.
    #[test]
    fn should_reject_ml_dsa_65_key_data_that_is_not_1952_bytes() {
        for data_len in [0, 20, 33, 1951, 1953, 2592] {
            let result = validate(&[key_with_data(1, KeyType::ML_DSA_65, data_len)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(e)
                    )] if e.public_key_id() == 1
                ),
                "{data_len} bytes: {:?}",
                result.errors
            );
        }
        let result = validate(&[key_with_data(1, KeyType::ML_DSA_65, 1952)]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    fn ml_dsa_65_key(
        id: u32,
        purpose: Purpose,
        security_level: SecurityLevel,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id,
            key_type: KeyType::ML_DSA_65,
            purpose,
            security_level,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; 1952]),
            signature: BinaryData::default(),
        }
        .into()
    }

    /// An ML_DSA_65 key signs and cannot encrypt or decrypt, so one registered for either
    /// purpose would be a key nobody can use. Every such key of the set is reported.
    #[test]
    fn should_reject_an_ml_dsa_65_key_for_encryption_or_decryption() {
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            let result = validate(&[ml_dsa_65_key(1, purpose, SecurityLevel::MEDIUM)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == KeyType::ML_DSA_65
                        && e.purpose() == purpose
                ),
                "{purpose:?}: {:?}",
                result.errors
            );
        }

        let result = validate(&[
            ml_dsa_65_key(0, Purpose::ENCRYPTION, SecurityLevel::MEDIUM),
            ml_dsa_65_key(1, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            ml_dsa_65_key(2, Purpose::DECRYPTION, SecurityLevel::MEDIUM),
        ]);
        let reported_key_ids: Vec<_> = result
            .errors
            .iter()
            .map(|error| match error {
                ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e),
                ) => e.public_key_id(),
                other => panic!("unexpected error {other:?}"),
            })
            .collect();
        assert_eq!(reported_key_ids, vec![0, 2]);
    }

    /// Every string of 32 bytes is an encoded SLH-DSA-SHA2-128s public key and no other is, so
    /// data of another size is refused here, before any proof of possession is looked at.
    #[test]
    fn should_reject_slh_dsa_sha2_128s_key_data_that_is_not_32_bytes() {
        for data_len in [0, 16, 20, 31, 33, 48, 64, 1952] {
            let result = validate(&[key_with_data(1, KeyType::SLH_DSA_SHA2_128S, data_len)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(e)
                    )] if e.public_key_id() == 1
                ),
                "{data_len} bytes: {:?}",
                result.errors
            );
        }
        let result = validate(&[key_with_data(1, KeyType::SLH_DSA_SHA2_128S, 32)]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    fn slh_dsa_sha2_128s_key(
        id: u32,
        purpose: Purpose,
        security_level: SecurityLevel,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id,
            key_type: KeyType::SLH_DSA_SHA2_128S,
            purpose,
            security_level,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; 32]),
            signature: BinaryData::default(),
        }
        .into()
    }

    /// An SLH_DSA_SHA2_128S key signs and cannot encrypt or decrypt, so one registered for
    /// either purpose would be a key nobody can use. Every such key of the set is reported,
    /// together with the ML_DSA_65 keys the same rule refuses.
    #[test]
    fn should_reject_an_slh_dsa_sha2_128s_key_for_encryption_or_decryption() {
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            let result = validate(&[slh_dsa_sha2_128s_key(1, purpose, SecurityLevel::MEDIUM)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == KeyType::SLH_DSA_SHA2_128S
                        && e.purpose() == purpose
                ),
                "{purpose:?}: {:?}",
                result.errors
            );
        }

        let result = validate(&[
            slh_dsa_sha2_128s_key(0, Purpose::ENCRYPTION, SecurityLevel::MEDIUM),
            slh_dsa_sha2_128s_key(1, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            ml_dsa_65_key(2, Purpose::DECRYPTION, SecurityLevel::MEDIUM),
            slh_dsa_sha2_128s_key(3, Purpose::DECRYPTION, SecurityLevel::MEDIUM),
        ]);
        let reported: Vec<_> = result
            .errors
            .iter()
            .map(|error| match error {
                ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e),
                ) => (e.public_key_id(), e.key_type()),
                other => panic!("unexpected error {other:?}"),
            })
            .collect();
        assert_eq!(
            reported,
            vec![
                (0, KeyType::SLH_DSA_SHA2_128S),
                (2, KeyType::ML_DSA_65),
                (3, KeyType::SLH_DSA_SHA2_128S)
            ]
        );
    }

    /// An SLH_DSA_SHA2_128S key is good for every purpose a key signs for, at every security
    /// level open to it, the master key first: it is the key the scheme is meant for.
    #[test]
    fn should_accept_an_slh_dsa_sha2_128s_key_at_every_signing_purpose_and_security_level() {
        for (purpose, security_level) in [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ] {
            let result = validate(&[slh_dsa_sha2_128s_key(1, purpose, security_level)]);
            assert!(
                result.is_valid(),
                "{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }
    }

    /// The data of an ML_DSA_65_HASH256 key is a SHA-256, so it is 32 bytes: not the 20 of the
    /// other hash key types, and not the 1,952 of the key it is the hash of.
    #[test]
    fn should_reject_ml_dsa_65_hash256_key_data_that_is_not_32_bytes() {
        for data_len in [0, 20, 31, 33, 1952] {
            let result = validate(&[key_with_data(1, KeyType::ML_DSA_65_HASH256, data_len)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(e)
                    )] if e.public_key_id() == 1
                ),
                "{data_len} bytes: {:?}",
                result.errors
            );
        }
        let result = validate(&[key_with_data(1, KeyType::ML_DSA_65_HASH256, 32)]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    fn ml_dsa_65_hash256_key(
        id: u32,
        purpose: Purpose,
        security_level: SecurityLevel,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id,
            key_type: KeyType::ML_DSA_65_HASH256,
            purpose,
            security_level,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; 32]),
            signature: BinaryData::default(),
        }
        .into()
    }

    /// The hash of a signing key serves the purposes the key serves: it is refused for
    /// ENCRYPTION and DECRYPTION exactly as the ML_DSA_65 key is.
    #[test]
    fn should_reject_an_ml_dsa_65_hash256_key_for_encryption_or_decryption() {
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            let result = validate(&[ml_dsa_65_hash256_key(1, purpose, SecurityLevel::MEDIUM)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == KeyType::ML_DSA_65_HASH256
                        && e.purpose() == purpose
                ),
                "{purpose:?}: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_accept_an_ml_dsa_65_hash256_key_at_every_signing_purpose_and_security_level() {
        for (purpose, security_level) in [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ] {
            let result = validate(&[ml_dsa_65_hash256_key(1, purpose, security_level)]);
            assert!(
                result.is_valid(),
                "{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }
    }

    /// The hash of a composite key is held to the rules of the hash of an ML_DSA_65 key: 32
    /// bytes of data, every signing purpose and level, and neither ENCRYPTION nor DECRYPTION.
    #[test]
    fn should_hold_an_ml_dsa_65_ecdsa_p384_hash256_key_to_the_rules_of_a_hashed_signing_key() {
        let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        for data_len in [0, 20, 31, 33, 49, 2001] {
            let result = validate(&[key_with_data(1, key_type, data_len)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(e)
                    )] if e.public_key_id() == 1
                ),
                "{data_len} bytes: {:?}",
                result.errors
            );
        }

        let key = |purpose, security_level| -> IdentityPublicKeyInCreation {
            IdentityPublicKeyInCreationV0 {
                id: 1,
                key_type,
                purpose,
                security_level,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(vec![3; 32]),
                signature: BinaryData::default(),
            }
            .into()
        };
        for (purpose, security_level) in [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ] {
            let result = validate(&[key(purpose, security_level)]);
            assert!(
                result.is_valid(),
                "{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            let result = validate(&[key(purpose, SecurityLevel::MEDIUM)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                    )] if e.key_type() == key_type && e.purpose() == purpose
                ),
                "{purpose:?}: {:?}",
                result.errors
            );
        }
    }

    /// The rule is about the ML_DSA_65, SLH_DSA_SHA2_128S and ML_DSA_65_HASH256 key types
    /// alone: a key of a type that could be registered for ENCRYPTION or DECRYPTION before
    /// still can.
    #[test]
    fn should_leave_encryption_and_decryption_keys_of_other_types_alone() {
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::BLS12_381] {
            for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
                let key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
                    id: 1,
                    key_type,
                    purpose,
                    security_level: SecurityLevel::MEDIUM,
                    contract_bounds: None,
                    read_only: false,
                    data: BinaryData::new(vec![3; key_type.default_size()]),
                    signature: BinaryData::default(),
                }
                .into();
                let result = validate(&[key]);
                assert!(
                    result.is_valid(),
                    "{key_type}/{purpose:?}: {:?}",
                    result.errors
                );
            }
        }
    }

    /// An ML_DSA_65 key is good for every purpose a key signs for, at every security level
    /// open to it.
    #[test]
    fn should_accept_an_ml_dsa_65_key_at_every_signing_purpose_and_security_level() {
        for (purpose, security_level) in [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ] {
            let result = validate(&[ml_dsa_65_key(1, purpose, security_level)]);
            assert!(
                result.is_valid(),
                "{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }
    }

    fn ml_dsa_44_key(
        id: u32,
        purpose: Purpose,
        security_level: SecurityLevel,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id,
            key_type: KeyType::ML_DSA_44,
            purpose,
            security_level,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![id as u8 + 2; 1312]),
            signature: BinaryData::default(),
        }
        .into()
    }

    /// Every string of 1,312 bytes is an encoded ML-DSA-44 public key and no other is, so data
    /// of another size is refused here, before any proof of possession is looked at: the 1,952
    /// bytes of an ML-DSA-65 key included.
    #[test]
    fn should_reject_ml_dsa_44_key_data_that_is_not_1312_bytes() {
        for data_len in [0, 20, 33, 1311, 1313, 1952] {
            let result = validate(&[key_with_data(1, KeyType::ML_DSA_44, data_len)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(e)
                    )] if e.public_key_id() == 1
                ),
                "{data_len} bytes: {:?}",
                result.errors
            );
        }
        let result = validate(&[key_with_data(1, KeyType::ML_DSA_44, 1312)]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// An ML_DSA_44 key is placed where an ML_DSA_65 key is: every purpose a key signs for, at
    /// every security level open to it. The same key set of ML_DSA_65 keys is answered the
    /// same way at every purpose and security level there is, the ones no key may have
    /// included.
    #[test]
    fn should_accept_an_ml_dsa_44_key_wherever_an_ml_dsa_65_key_is_accepted() {
        for (purpose, security_level) in [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ] {
            let result = validate(&[ml_dsa_44_key(1, purpose, security_level)]);
            assert!(
                result.is_valid(),
                "{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }
        for purpose in [
            Purpose::AUTHENTICATION,
            Purpose::ENCRYPTION,
            Purpose::DECRYPTION,
            Purpose::TRANSFER,
            Purpose::SYSTEM,
            Purpose::VOTING,
            Purpose::OWNER,
        ] {
            for security_level in [
                SecurityLevel::MASTER,
                SecurityLevel::CRITICAL,
                SecurityLevel::HIGH,
                SecurityLevel::MEDIUM,
            ] {
                let ml_dsa_44 = validate(&[ml_dsa_44_key(1, purpose, security_level)]);
                let ml_dsa_65 = validate(&[ml_dsa_65_key(1, purpose, security_level)]);
                assert_eq!(
                    ml_dsa_44.is_valid(),
                    ml_dsa_65.is_valid(),
                    "{purpose:?}/{security_level:?}: {:?} against {:?}",
                    ml_dsa_44.errors,
                    ml_dsa_65.errors
                );
                assert_eq!(
                    ml_dsa_44
                        .errors
                        .iter()
                        .map(|error| error.code())
                        .collect::<Vec<_>>(),
                    ml_dsa_65
                        .errors
                        .iter()
                        .map(|error| error.code())
                        .collect::<Vec<_>>(),
                    "{purpose:?}/{security_level:?}"
                );
            }
        }
    }

    /// It signs and cannot encrypt or decrypt.
    #[test]
    fn should_reject_an_ml_dsa_44_key_for_encryption_or_decryption() {
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            let result = validate(&[ml_dsa_44_key(1, purpose, SecurityLevel::MEDIUM)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == KeyType::ML_DSA_44
                        && e.purpose() == purpose
                ),
                "{purpose:?}: {:?}",
                result.errors
            );
        }
    }

    const ML_KEM_KEY_TYPES: [KeyType; 2] = [KeyType::ML_KEM_768, KeyType::ML_KEM_1024];

    /// The encapsulation key of the seed filled with `seed_byte`, for `key_type`.
    fn encapsulation_key(key_type: KeyType, seed_byte: u8) -> Vec<u8> {
        ml_kem::encapsulation_key_from_seed(
            key_type
                .ml_kem_parameter_set()
                .expect("expected an ML-KEM key type"),
            &[seed_byte; ml_kem::SEED_SIZE],
        )
    }

    fn ml_kem_key(
        id: u32,
        key_type: KeyType,
        purpose: Purpose,
        security_level: SecurityLevel,
        data: Vec<u8>,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id,
            key_type,
            purpose,
            security_level,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(data),
            signature: BinaryData::default(),
        }
        .into()
    }

    /// An ML-KEM key is a key to encrypt to: it is good for ENCRYPTION and for DECRYPTION.
    #[test]
    fn should_accept_an_ml_kem_key_for_encryption_and_for_decryption() {
        for key_type in ML_KEM_KEY_TYPES {
            let result = validate(&[
                ml_kem_key(
                    1,
                    key_type,
                    Purpose::ENCRYPTION,
                    SecurityLevel::MEDIUM,
                    encapsulation_key(key_type, 1),
                ),
                ml_kem_key(
                    2,
                    key_type,
                    Purpose::DECRYPTION,
                    SecurityLevel::MEDIUM,
                    encapsulation_key(key_type, 2),
                ),
            ]);
            assert!(result.is_valid(), "{key_type}: {:?}", result.errors);
        }
    }

    /// An ML-KEM key signs nothing, so one registered for a purpose that signs could never
    /// do what the purpose is for. Every such key of the set is reported.
    #[test]
    fn should_reject_an_ml_kem_key_for_a_purpose_that_signs() {
        for key_type in ML_KEM_KEY_TYPES {
            for (purpose, security_level) in [
                (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
                (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
                (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
                (Purpose::TRANSFER, SecurityLevel::CRITICAL),
            ] {
                let result = validate(&[ml_kem_key(
                    1,
                    key_type,
                    purpose,
                    security_level,
                    encapsulation_key(key_type, 1),
                )]);
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                        )] if e.public_key_id() == 1
                            && e.key_type() == key_type
                            && e.purpose() == purpose
                    ),
                    "{key_type}/{purpose:?}/{security_level:?}: {:?}",
                    result.errors
                );
            }

            let result = validate(&[
                ml_kem_key(
                    0,
                    key_type,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::HIGH,
                    encapsulation_key(key_type, 1),
                ),
                ml_kem_key(
                    1,
                    key_type,
                    Purpose::ENCRYPTION,
                    SecurityLevel::MEDIUM,
                    encapsulation_key(key_type, 2),
                ),
                ml_kem_key(
                    2,
                    key_type,
                    Purpose::TRANSFER,
                    SecurityLevel::CRITICAL,
                    encapsulation_key(key_type, 3),
                ),
            ]);
            let reported_key_ids: Vec<_> = result
                .errors
                .iter()
                .map(|error| match error {
                    ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e),
                    ) => e.public_key_id(),
                    other => panic!("unexpected error {other:?}"),
                })
                .collect();
            assert_eq!(reported_key_ids, vec![0, 2], "{key_type}");
        }
    }

    /// The data of an ML-KEM key must pass the encapsulation key check of FIPS 203 section
    /// 7.2: the size of its parameter set, and each 12 bit coefficient below the modulus,
    /// 3329. The last 32 bytes are the seed of the matrix and may be any bytes.
    #[test]
    fn should_reject_ml_kem_key_data_that_is_not_an_encapsulation_key() {
        for key_type in ML_KEM_KEY_TYPES {
            let valid = encapsulation_key(key_type, 1);
            let other_key_type = if key_type == KeyType::ML_KEM_768 {
                KeyType::ML_KEM_1024
            } else {
                KeyType::ML_KEM_768
            };
            // The first coefficient is the low 12 bits of the first two bytes.
            let with_first_coefficient = |coefficient: u16| {
                let mut data = valid.clone();
                data[0] = (coefficient & 0xff) as u8;
                data[1] = (data[1] & 0xf0) | (coefficient >> 8) as u8;
                data
            };
            let mut any_matrix_seed = valid.clone();
            let matrix_seed_start = valid.len() - 32;
            any_matrix_seed[matrix_seed_start..].fill(0xff);

            for (data, label) in [
                (with_first_coefficient(3328), "the largest coefficient"),
                (any_matrix_seed, "any seed of the matrix"),
            ] {
                let result = validate(&[ml_kem_key(
                    1,
                    key_type,
                    Purpose::ENCRYPTION,
                    SecurityLevel::MEDIUM,
                    data,
                )]);
                assert!(
                    result.is_valid(),
                    "{key_type}: {label}: {:?}",
                    result.errors
                );
            }

            for (data, label) in [
                (vec![], "no data"),
                (vec![1; 20], "the size of a hash"),
                (vec![1; 33], "the size of an ECDSA key"),
                (valid[1..].to_vec(), "a byte short"),
                ([valid.clone(), vec![0]].concat(), "a byte long"),
                (
                    encapsulation_key(other_key_type, 1),
                    "a key of the other parameter set",
                ),
                (with_first_coefficient(3329), "a coefficient at the modulus"),
                (
                    with_first_coefficient(0xfff),
                    "a coefficient above the modulus",
                ),
                (
                    vec![0xff; valid.len()],
                    "every coefficient above the modulus",
                ),
            ] {
                let result = validate(&[ml_kem_key(
                    1,
                    key_type,
                    Purpose::ENCRYPTION,
                    SecurityLevel::MEDIUM,
                    data,
                )]);
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::InvalidIdentityPublicKeyDataError(e)
                        )] if e.public_key_id() == 1
                    ),
                    "{key_type}: {label}: {:?}",
                    result.errors
                );
            }
        }
    }

    /// An ML-KEM key is found by the hash of its data, and the data of a hash key is its hash.
    /// A hash key carrying the hash of an ML-KEM key of the same set is therefore the same
    /// entry of the key hash index under other data, which the check of repeated key data
    /// does not see. The later of the two is reported.
    #[test]
    fn should_reject_a_hash_key_whose_data_is_the_hash_of_an_ml_kem_key_of_the_same_set() {
        for key_type in ML_KEM_KEY_TYPES {
            let ml_kem = ml_kem_key(
                1,
                key_type,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                encapsulation_key(key_type, 1),
            );
            let hash = ml_kem.hash().expect("expected the key's hash");
            for hash_key_type in [
                KeyType::ECDSA_HASH160,
                KeyType::BIP13_SCRIPT_HASH,
                KeyType::EDDSA_25519_HASH160,
            ] {
                let hash_key = |data: Vec<u8>| {
                    ml_kem_key(
                        2,
                        hash_key_type,
                        Purpose::DECRYPTION,
                        SecurityLevel::MEDIUM,
                        data,
                    )
                };

                for keys in [
                    [ml_kem.clone(), hash_key(hash.to_vec())],
                    [hash_key(hash.to_vec()), ml_kem.clone()],
                ] {
                    let later_key_id = keys[1].id();
                    let result = validate(&keys);
                    assert!(
                        matches!(
                            result.errors.as_slice(),
                            [ConsensusError::BasicError(
                                BasicError::DuplicatedIdentityPublicKeyBasicError(e)
                            )] if e.duplicated_public_keys_ids() == &vec![later_key_id]
                        ),
                        "{key_type}/{hash_key_type}: {:?}",
                        result.errors
                    );
                }

                // A hash key with any other hash stands beside the ML-KEM key.
                let mut another_hash = hash;
                another_hash[0] ^= 0x01;
                let result = validate(&[ml_kem.clone(), hash_key(another_hash.to_vec())]);
                assert!(
                    result.is_valid(),
                    "{key_type}/{hash_key_type}: {:?}",
                    result.errors
                );
            }
        }
    }

    /// The encapsulation key of the ML_KEM_768_ECDH_P384 private key filled with `byte`.
    fn ml_kem_768_ecdh_p384_key_data(byte: u8) -> Vec<u8> {
        ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
            &[byte; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
        )
        .expect("expected an encapsulation key")
    }

    /// An ML_KEM_768_ECDH_P384 key is a key to encrypt to, as an ML-KEM key is: it is good for
    /// ENCRYPTION and for DECRYPTION, at any security level.
    #[test]
    fn should_accept_an_ml_kem_768_ecdh_p384_key_for_encryption_and_for_decryption() {
        let key_type = KeyType::ML_KEM_768_ECDH_P384;
        let result = validate(&[
            ml_kem_key(
                1,
                key_type,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                ml_kem_768_ecdh_p384_key_data(1),
            ),
            ml_kem_key(
                2,
                key_type,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
                ml_kem_768_ecdh_p384_key_data(2),
            ),
        ]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// An ML_KEM_768_ECDH_P384 key signs nothing, so one registered for a purpose that signs
    /// could never do what the purpose is for. Every such key of the set is reported.
    #[test]
    fn should_reject_an_ml_kem_768_ecdh_p384_key_for_a_purpose_that_signs() {
        let key_type = KeyType::ML_KEM_768_ECDH_P384;
        for (purpose, security_level) in [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ] {
            let result = validate(&[ml_kem_key(
                1,
                key_type,
                purpose,
                security_level,
                ml_kem_768_ecdh_p384_key_data(1),
            )]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == key_type
                        && e.purpose() == purpose
                ),
                "{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }

        let result = validate(&[
            ml_kem_key(
                0,
                key_type,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                ml_kem_768_ecdh_p384_key_data(1),
            ),
            ml_kem_key(
                1,
                key_type,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                ml_kem_768_ecdh_p384_key_data(2),
            ),
            ml_kem_key(
                2,
                key_type,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                ml_kem_768_ecdh_p384_key_data(3),
            ),
        ]);
        let reported_key_ids: Vec<_> = result
            .errors
            .iter()
            .map(|error| match error {
                ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e),
                ) => e.public_key_id(),
                other => panic!("unexpected error {other:?}"),
            })
            .collect();
        assert_eq!(reported_key_ids, vec![0, 2]);
    }

    /// The data of an ML_KEM_768_ECDH_P384 key must be 1,233 bytes: 1,184 that pass the
    /// encapsulation key check of FIPS 203 section 7.2, then the 49 of a compressed point of
    /// the P-384 curve. Either half alone, and either half malformed, is refused, and the
    /// error says which half.
    #[test]
    fn should_reject_ml_kem_768_ecdh_p384_key_data_that_is_not_a_composite_encapsulation_key() {
        let key_type = KeyType::ML_KEM_768_ECDH_P384;
        let valid = ml_kem_768_ecdh_p384_key_data(1);
        let point_at = ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE;
        // The first coefficient is the low 12 bits of the first two bytes.
        let with_first_coefficient = |coefficient: u16| {
            let mut data = valid.clone();
            data[0] = (coefficient & 0xff) as u8;
            data[1] = (data[1] & 0xf0) | (coefficient >> 8) as u8;
            data
        };
        let with_point_byte = |byte: u8| {
            let mut data = valid.clone();
            data[point_at] = byte;
            data
        };
        let mut any_matrix_seed = valid.clone();
        any_matrix_seed[point_at - 32..point_at].fill(0xff);
        // The other point with the same x coordinate is a point of the curve too.
        let other_sign = with_point_byte(valid[point_at] ^ 0x01);

        for (data, label) in [
            (with_first_coefficient(3328), "the largest coefficient"),
            (any_matrix_seed, "any seed of the matrix"),
            (other_sign, "the point of the other sign"),
        ] {
            let result = validate(&[ml_kem_key(
                1,
                key_type,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                data,
            )]);
            assert!(result.is_valid(), "{label}: {:?}", result.errors);
        }

        let mut x_not_in_the_field = valid.clone();
        x_not_in_the_field[point_at + 1..].fill(0xff);
        for (data, label, text) in [
            (vec![], "no data", "must be 1233 bytes, got 0"),
            (vec![1; 20], "the size of a hash", "must be 1233 bytes"),
            (
                valid[..point_at].to_vec(),
                "an ML-KEM-768 key alone",
                "must be 1233 bytes, got 1184",
            ),
            (
                valid[point_at..].to_vec(),
                "a P-384 point alone",
                "must be 1233 bytes, got 49",
            ),
            (valid[1..].to_vec(), "a byte short", "got 1232"),
            ([valid.clone(), vec![0]].concat(), "a byte long", "got 1234"),
            (
                // The uncompressed point the specification writes: 48 bytes longer.
                [valid.clone(), vec![0; 48]].concat(),
                "the size with an uncompressed point",
                "got 1281",
            ),
            (
                with_first_coefficient(3329),
                "a coefficient at the modulus",
                "ML-KEM-768 half",
            ),
            (
                with_first_coefficient(0xfff),
                "a coefficient above the modulus",
                "ML-KEM-768 half",
            ),
            (
                with_point_byte(0x04),
                "the first byte of an uncompressed point",
                "P-384 half",
            ),
            (
                with_point_byte(0x00),
                "the first byte of the point at infinity",
                "P-384 half",
            ),
            (
                x_not_in_the_field,
                "an x coordinate that is not below the modulus of the field",
                "P-384 half",
            ),
        ] {
            let result = validate(&[ml_kem_key(
                1,
                key_type,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                data,
            )]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(e)
                    )] if e.public_key_id() == 1 && e.validation_error().contains(text)
                ),
                "{label}: {:?}",
                result.errors
            );
        }
    }

    /// An ML_KEM_768_ECDH_P384 key is found by the hash of its data, as an ML-KEM key is, so a
    /// hash key carrying that hash is the same entry of the key hash index under other data.
    /// The later of the two is reported.
    #[test]
    fn should_reject_a_hash_key_whose_data_is_the_hash_of_an_ml_kem_768_ecdh_p384_key_of_the_same_set(
    ) {
        let composite = ml_kem_key(
            1,
            KeyType::ML_KEM_768_ECDH_P384,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            ml_kem_768_ecdh_p384_key_data(1),
        );
        let hash = composite.hash().expect("expected the key's hash");
        let hash_key = |data: Vec<u8>| {
            ml_kem_key(
                2,
                KeyType::ECDSA_HASH160,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
                data,
            )
        };
        for keys in [
            [composite.clone(), hash_key(hash.to_vec())],
            [hash_key(hash.to_vec()), composite.clone()],
        ] {
            let later_key_id = keys[1].id();
            let result = validate(&keys);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::DuplicatedIdentityPublicKeyBasicError(e)
                    )] if e.duplicated_public_keys_ids() == &vec![later_key_id]
                ),
                "{:?}",
                result.errors
            );
        }

        // The ML_KEM_768 key that is the first half of the composite key is another key, found
        // by another hash, and stands beside it.
        let half = ml_kem_key(
            2,
            KeyType::ML_KEM_768,
            Purpose::ENCRYPTION,
            SecurityLevel::MEDIUM,
            ml_kem_768_ecdh_p384_key_data(1)[..ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE].to_vec(),
        );
        let result = validate(&[composite, half]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// An ML_DSA_65_HASH256 key is found by the hash of its 32 bytes of data, so it meets the
    /// same rule: a 20 byte hash key carrying that hash is the same entry of the key hash
    /// index, and the later of the two is refused. The ML_DSA_65 key of the same key pair is
    /// found by another hash and is unique, so it stands beside its own hash in one set.
    #[test]
    fn should_reject_a_hash_key_whose_data_is_the_hash_of_an_ml_dsa_65_hash256_key_of_the_same_set()
    {
        let public_key = ml_dsa_65::public_key_from_seed(&[7; 32]);
        let hash256_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 1,
            key_type: KeyType::ML_DSA_65_HASH256,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(ml_dsa_65::public_key_hash_from_seed(&[7; 32]).to_vec()),
            signature: BinaryData::default(),
        }
        .into();
        let hash = hash256_key.hash().expect("expected the key's hash");
        let other_key = |key_type: KeyType, data: Vec<u8>| -> IdentityPublicKeyInCreation {
            IdentityPublicKeyInCreationV0 {
                id: 2,
                key_type,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(data),
                signature: BinaryData::default(),
            }
            .into()
        };

        for hash_key_type in HASH_KEY_TYPES {
            for keys in [
                [hash256_key.clone(), other_key(hash_key_type, hash.to_vec())],
                [other_key(hash_key_type, hash.to_vec()), hash256_key.clone()],
            ] {
                let later_key_id = keys[1].id();
                let result = validate(&keys);
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::DuplicatedIdentityPublicKeyBasicError(e)
                        )] if e.duplicated_public_keys_ids() == &vec![later_key_id]
                    ),
                    "{hash_key_type}: {:?}",
                    result.errors
                );
            }

            // A hash key with any other hash stands beside the ML_DSA_65_HASH256 key.
            let mut another_hash = hash;
            another_hash[0] ^= 0x01;
            let result = validate(&[
                hash256_key.clone(),
                other_key(hash_key_type, another_hash.to_vec()),
            ]);
            assert!(result.is_valid(), "{hash_key_type}: {:?}", result.errors);
        }

        // The full key and its hash in one set: two entries of two tables.
        let result = validate(&[hash256_key, other_key(KeyType::ML_DSA_65, public_key)]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    fn ecdsa_p384_key(
        id: u32,
        purpose: Purpose,
        security_level: SecurityLevel,
        expires_at: Option<u64>,
        total_budget: Option<u64>,
    ) -> IdentityPublicKeyInCreation {
        let data = ecdsa_p384::public_key_from_private_key(&[id as u8 + 2; 48])
            .expect("expected a public key");
        if expires_at.is_none() && total_budget.is_none() {
            IdentityPublicKeyInCreationV0 {
                id,
                key_type: KeyType::ECDSA_P384,
                purpose,
                security_level,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(data),
                signature: BinaryData::default(),
            }
            .into()
        } else {
            IdentityPublicKeyInCreationV1 {
                id,
                key_type: KeyType::ECDSA_P384,
                purpose,
                security_level,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(data),
                total_budget,
                expires_at,
                signature: BinaryData::default(),
            }
            .into()
        }
    }

    /// An ECDSA_P384 key alone is allowed in two places: at the MEDIUM security level, and as a
    /// temporary key, one with an expiry, at CRITICAL or HIGH.
    #[test]
    fn should_accept_an_ecdsa_p384_key_at_medium_or_with_an_expiry() {
        for (security_level, expires_at, total_budget) in [
            (SecurityLevel::MEDIUM, None, None),
            (SecurityLevel::MEDIUM, Some(2_000), None),
            (SecurityLevel::MEDIUM, None, Some(1_000)),
            (SecurityLevel::HIGH, Some(2_000), None),
            (SecurityLevel::CRITICAL, Some(2_000), None),
            (SecurityLevel::CRITICAL, Some(2_000), Some(1_000)),
        ] {
            let result = validate(&[ecdsa_p384_key(
                1,
                Purpose::AUTHENTICATION,
                security_level,
                expires_at,
                total_budget,
            )]);
            assert!(
                result.is_valid(),
                "{security_level:?} expiring {expires_at:?} with budget {total_budget:?}: {:?}",
                result.errors
            );
        }
    }

    /// Without an expiry an ECDSA_P384 key above MEDIUM is a lasting classical key, which is
    /// refused. A budget alone does not make it temporary. Every such key of the set is
    /// reported.
    #[test]
    fn should_reject_an_ecdsa_p384_key_above_medium_without_an_expiry() {
        for (security_level, total_budget) in [
            (SecurityLevel::MASTER, None),
            (SecurityLevel::CRITICAL, None),
            (SecurityLevel::HIGH, None),
            (SecurityLevel::HIGH, Some(1_000)),
        ] {
            let result = validate(&[ecdsa_p384_key(
                1,
                Purpose::AUTHENTICATION,
                security_level,
                None,
                total_budget,
            )]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::ClassicalIdentityPublicKeyNotAllowedError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == KeyType::ECDSA_P384
                        && e.purpose() == Purpose::AUTHENTICATION
                        && e.security_level() == security_level
                ),
                "{security_level:?} with budget {total_budget:?}: {:?}",
                result.errors
            );
        }

        let result = validate(&[
            ecdsa_p384_key(0, Purpose::AUTHENTICATION, SecurityLevel::HIGH, None, None),
            ecdsa_p384_key(
                1,
                Purpose::AUTHENTICATION,
                SecurityLevel::MEDIUM,
                None,
                None,
            ),
            ecdsa_p384_key(
                2,
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
                None,
                None,
            ),
        ]);
        let reported: Vec<_> = result
            .errors
            .iter()
            .map(|error| match error {
                ConsensusError::BasicError(
                    BasicError::ClassicalIdentityPublicKeyNotAllowedError(e),
                ) => e.public_key_id(),
                other => panic!("unexpected error {other:?}"),
            })
            .collect();
        assert_eq!(reported, vec![0, 2]);
    }

    /// A MASTER key must not run out, so it can carry no expiry: an ECDSA_P384 master key is
    /// refused with an expiry by the limit rule, and without one by the rule for classical
    /// keys.
    #[test]
    fn should_reject_an_ecdsa_p384_master_key_with_an_expiry_as_a_master_key_with_limits() {
        let result = validate(&[ecdsa_p384_key(
            1,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            Some(2_000),
            None,
        )]);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyLimitsNotAllowedError(e)
                )] if e.public_key_id() == 1
            ),
            "{:?}",
            result.errors
        );
    }

    /// An ECDSA_P384 key alone authenticates: it is refused for TRANSFER, ENCRYPTION and
    /// DECRYPTION, at the one security level each allows.
    #[test]
    fn should_reject_an_ecdsa_p384_key_for_a_purpose_other_than_authentication() {
        for (purpose, security_level) in [
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
            (Purpose::ENCRYPTION, SecurityLevel::MEDIUM),
            (Purpose::DECRYPTION, SecurityLevel::MEDIUM),
        ] {
            let result = validate(&[ecdsa_p384_key(1, purpose, security_level, None, None)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == KeyType::ECDSA_P384
                        && e.purpose() == purpose
                ),
                "{purpose:?}: {:?}",
                result.errors
            );
        }
    }

    /// The data of an ECDSA_P384 key is the 49 bytes of a compressed point of the curve: data
    /// of another size, the uncompressed point and 49 bytes that are no compressed point are
    /// refused before any proof of possession is looked at.
    #[test]
    fn should_reject_ecdsa_p384_key_data_that_is_not_a_compressed_point() {
        let valid = ecdsa_p384::public_key_from_private_key(&[3; 48]).expect("expected a key");
        let key = |data: Vec<u8>| -> IdentityPublicKeyInCreation {
            IdentityPublicKeyInCreationV0 {
                id: 1,
                key_type: KeyType::ECDSA_P384,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(data),
                signature: BinaryData::default(),
            }
            .into()
        };
        let mut compact_form = valid.clone();
        compact_form[0] = 0x05;
        let mut not_a_field_element = vec![0xff; 49];
        not_a_field_element[0] = 0x02;

        for (data, label) in [
            (vec![], "no data"),
            (vec![2; 33], "the size of a secp256k1 key"),
            (valid[1..].to_vec(), "a byte short"),
            ([valid.clone(), vec![0]].concat(), "a byte long"),
            (vec![4; 97], "the size of an uncompressed point"),
            (compact_form, "the compact form"),
            (not_a_field_element, "no point of the curve"),
        ] {
            let result = validate(&[key(data)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(e)
                    )] if e.public_key_id() == 1
                ),
                "{label}: {:?}",
                result.errors
            );
        }
        let result = validate(&[key(valid)]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// A valid ML_DSA_65_ECDSA_P384 key: an ML-DSA-65 key, then a compressed P-384 point.
    fn ml_dsa_65_ecdsa_p384_key_data() -> Vec<u8> {
        ml_dsa_65_ecdsa_p384::public_key_from_private_key(&[3; 80]).expect("expected a key")
    }

    fn ml_dsa_65_ecdsa_p384_key(
        id: u32,
        purpose: Purpose,
        security_level: SecurityLevel,
        data: Vec<u8>,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV0 {
            id,
            key_type: KeyType::ML_DSA_65_ECDSA_P384,
            purpose,
            security_level,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(data),
            signature: BinaryData::default(),
        }
        .into()
    }

    /// The composite key is placed where an ML_DSA_65 key is: every purpose and security level
    /// a key that signs may have.
    #[test]
    fn should_accept_an_ml_dsa_65_ecdsa_p384_key_at_every_signing_purpose_and_security_level() {
        for (purpose, security_level) in [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ] {
            let result = validate(&[ml_dsa_65_ecdsa_p384_key(
                1,
                purpose,
                security_level,
                ml_dsa_65_ecdsa_p384_key_data(),
            )]);
            assert!(
                result.is_valid(),
                "{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }
    }

    /// It signs and cannot encrypt or decrypt.
    #[test]
    fn should_reject_an_ml_dsa_65_ecdsa_p384_key_for_encryption_or_decryption() {
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            let result = validate(&[ml_dsa_65_ecdsa_p384_key(
                1,
                purpose,
                SecurityLevel::MEDIUM,
                ml_dsa_65_ecdsa_p384_key_data(),
            )]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForPurposeError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == KeyType::ML_DSA_65_ECDSA_P384
                        && e.purpose() == purpose
                ),
                "{purpose:?}: {:?}",
                result.errors
            );
        }
    }

    /// Its data is 2,001 bytes whose last 49 are a compressed point of the curve. Data of any
    /// other size, or with a P-384 half that is no compressed point, is refused here, before
    /// any proof of possession is looked at.
    #[test]
    fn should_reject_ml_dsa_65_ecdsa_p384_key_data_that_is_not_a_composite_key() {
        let valid = ml_dsa_65_ecdsa_p384_key_data();
        let mut compact_form = valid.clone();
        compact_form[1952] = 0x05;
        let mut not_a_field_element = valid[..1952].to_vec();
        not_a_field_element.push(0x02);
        not_a_field_element.extend_from_slice(&[0xff; 48]);

        for (data, label) in [
            (vec![], "no data"),
            (valid[..1952].to_vec(), "the ML-DSA-65 key alone"),
            (valid[1952..].to_vec(), "the P-384 key alone"),
            (valid[1..].to_vec(), "a byte short"),
            ([valid.clone(), vec![0]].concat(), "a byte long"),
            (compact_form, "a P-384 half in the compact form"),
            (
                not_a_field_element,
                "a P-384 half that is no point of the curve",
            ),
        ] {
            let result = validate(&[ml_dsa_65_ecdsa_p384_key(
                1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                data,
            )]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityPublicKeyDataError(e)
                    )] if e.public_key_id() == 1
                ),
                "{label}: {:?}",
                result.errors
            );
        }
    }

    /// The hash of a composite key meets the same rule: a 20 byte hash key carrying the hash it
    /// is found by is the same entry of the key hash index. The full key of the same pair is
    /// found by another hash, so both forms stand in one set, beside an ML_DSA_65_HASH256 key.
    #[test]
    fn should_reject_a_hash_key_whose_data_is_the_hash_of_an_ml_dsa_65_ecdsa_p384_hash256_key() {
        let private_key = [7; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
        let key = |id, key_type: KeyType, data: Vec<u8>| -> IdentityPublicKeyInCreation {
            IdentityPublicKeyInCreationV0 {
                id,
                key_type,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(data),
                signature: BinaryData::default(),
            }
            .into()
        };
        let hashed = key(
            1,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&private_key)
                .expect("expected the hash of the public key")
                .to_vec(),
        );
        let hash = hashed.hash().expect("expected the key's hash");
        for hash_key_type in HASH_KEY_TYPES {
            let result = validate(&[hashed.clone(), key(2, hash_key_type, hash.to_vec())]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::DuplicatedIdentityPublicKeyBasicError(e)
                    )] if e.duplicated_public_keys_ids() == &vec![2]
                ),
                "{hash_key_type}: {:?}",
                result.errors
            );
        }

        let full = key(
            2,
            KeyType::ML_DSA_65_ECDSA_P384,
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(&private_key)
                .expect("expected a public key"),
        );
        let ml_dsa_65_hash = key(
            3,
            KeyType::ML_DSA_65_HASH256,
            ml_dsa_65::public_key_hash_from_seed(&[7; 32]).to_vec(),
        );
        let result = validate(&[hashed, full, ml_dsa_65_hash]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_report_every_offending_key() {
        let unlimited: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
            id: 0,
            key_type: KeyType::ECDSA_SECP256K1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![1; 33]),
            signature: BinaryData::default(),
        }
        .into();
        let result = validate(&[
            unlimited,
            key(1, Purpose::TRANSFER, SecurityLevel::CRITICAL, Some(5), None),
            key(
                2,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                Some(0),
                None,
            ),
        ]);
        assert_eq!(result.errors.len(), 2, "{:?}", result.errors);
    }
}
