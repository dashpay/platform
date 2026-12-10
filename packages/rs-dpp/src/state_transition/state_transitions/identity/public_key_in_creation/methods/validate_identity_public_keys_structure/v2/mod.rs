use crate::consensus::basic::identity::ClassicalIdentityPublicKeyNotAllowedError;
use crate::consensus::ConsensusError;
use crate::identity::{KeyType, Purpose, SecurityLevel};
use crate::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV1Getters,
};
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// Whether a key of `key_type`, with this purpose, security level and expiry, may be added to
/// an identity from protocol version 16.
///
/// A key of a post-quantum type always may. A key of a classical type, one a quantum computer
/// breaks, may only where the exposure is bounded or the use has no post-quantum replacement
/// yet:
/// - an ECDSA_SECP256K1 or ECDSA_P384 key with an expiry, a temporary key (the limit rule allows
///   an expiry on AUTHENTICATION keys below MASTER only, and a budget alone bounds no time);
/// - an ECDSA_P384 key at the MEDIUM security level (structure validation 1 holds it to
///   AUTHENTICATION);
/// - an ECDSA_SECP256K1 key for ENCRYPTION or DECRYPTION, which DashPay contact requests use for
///   their key exchange (`ecdh-secp256k1-aes256-cbc`).
///
/// The match is exhaustive on purpose: a key type added later does not compile until it says
/// whether it may be added.
pub(super) fn may_be_added(
    key_type: KeyType,
    purpose: Purpose,
    security_level: SecurityLevel,
    has_expiry: bool,
) -> bool {
    match key_type {
        KeyType::ML_DSA_65
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::SLH_DSA_SHA2_128S
        | KeyType::ML_DSA_65_HASH256
        // Post-quantum while its ML-DSA-65 half holds, whatever becomes of its P-384 half.
        | KeyType::ML_DSA_65_ECDSA_P384
        | KeyType::ML_DSA_44
        // Post-quantum while its ML-KEM-768 half holds, whatever becomes of its P-384 half.
        | KeyType::ML_KEM_768_ECDH_P384 => true,
        KeyType::ECDSA_SECP256K1 => {
            has_expiry || matches!(purpose, Purpose::ENCRYPTION | Purpose::DECRYPTION)
        }
        KeyType::ECDSA_P384 => has_expiry || security_level == SecurityLevel::MEDIUM,
        KeyType::BLS12_381
        | KeyType::ECDSA_HASH160
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160 => false,
    }
}

impl IdentityPublicKeyInCreation {
    /// v2 runs the v1 checks, then refuses every key of a classical type that may not be added
    /// from protocol version 16 ([`may_be_added`]), with
    /// `ClassicalIdentityPublicKeyNotAllowedError`. Keys already on an identity are not keys in
    /// creation and are not looked at: they keep working.
    ///
    /// This is the one place the rule is decided. Every transition that carries keys in
    /// creation runs it (`IdentityCreate`, `IdentityCreateFromAddresses`,
    /// `IdentityCreateFromShieldedPool`, `IdentityUpdate`). Keys the system writes, those of
    /// masternode identities and of a devnet's genesis data, go straight to Drive and never
    /// reach it.
    #[inline(always)]
    pub(super) fn validate_identity_public_keys_structure_v2(
        identity_public_keys_with_witness: &[IdentityPublicKeyInCreation],
        in_create_identity: bool,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result = Self::validate_identity_public_keys_structure_v1(
            identity_public_keys_with_witness,
            in_create_identity,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }

        let validation_errors: Vec<ConsensusError> = identity_public_keys_with_witness
            .iter()
            .filter(|identity_public_key| {
                !may_be_added(
                    identity_public_key.key_type(),
                    identity_public_key.purpose(),
                    identity_public_key.security_level(),
                    identity_public_key.expires_at().is_some(),
                )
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

        Ok(SimpleConsensusValidationResult::new_with_errors(
            validation_errors,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use crate::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
    use crate::util::{ecdsa_p384, ml_dsa_65, ml_kem_768_ecdh_p384};
    use platform_value::BinaryData;

    /// A key of `key_type` whose data is valid for the type, with an expiry when one is given.
    fn key(
        id: u32,
        key_type: KeyType,
        purpose: Purpose,
        security_level: SecurityLevel,
        expires_at: Option<u64>,
    ) -> IdentityPublicKeyInCreation {
        let data = match key_type {
            KeyType::ECDSA_SECP256K1 => {
                let mut data = vec![0x02];
                data.extend_from_slice(&[id as u8 + 1; 32]);
                data
            }
            KeyType::ECDSA_P384 => ecdsa_p384::public_key_from_private_key(&[id as u8 + 1; 48])
                .expect("expected a public key"),
            KeyType::ML_DSA_65 => ml_dsa_65::public_key_from_seed(&[id as u8 + 1; 32]),
            KeyType::ML_KEM_768_ECDH_P384 => {
                ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
                    &[id as u8 + 1; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
                )
                .expect("expected an encapsulation key")
            }
            other => vec![id as u8 + 1; other.default_size()],
        };
        match expires_at {
            None => IdentityPublicKeyInCreationV0 {
                id,
                key_type,
                purpose,
                security_level,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(data),
                signature: BinaryData::default(),
            }
            .into(),
            Some(expires_at) => IdentityPublicKeyInCreationV1 {
                id,
                key_type,
                purpose,
                security_level,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(data),
                total_budget: None,
                expires_at: Some(expires_at),
                signature: BinaryData::default(),
            }
            .into(),
        }
    }

    fn validate(keys: &[IdentityPublicKeyInCreation]) -> SimpleConsensusValidationResult {
        IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
            keys,
            false,
            PlatformVersion::latest(),
        )
        .expect("expected validation to run")
    }

    fn refused_key_ids(result: &SimpleConsensusValidationResult) -> Vec<u32> {
        result
            .errors
            .iter()
            .map(|error| match error {
                ConsensusError::BasicError(
                    BasicError::ClassicalIdentityPublicKeyNotAllowedError(e),
                ) => e.public_key_id(),
                other => panic!("unexpected error {other:?}"),
            })
            .collect()
    }

    /// A key of a classical type without an expiry is refused for every purpose and security
    /// level a user may add it at, but for the exceptions; every such key of the set is
    /// reported.
    #[test]
    fn should_refuse_a_lasting_classical_key() {
        for (key_type, purpose, security_level) in [
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
            ),
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
            ),
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
            ),
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::MEDIUM,
            ),
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
            ),
            (
                KeyType::BLS12_381,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
            ),
            (
                KeyType::ECDSA_HASH160,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
            ),
            (
                KeyType::ECDSA_HASH160,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
            ),
            (
                KeyType::BIP13_SCRIPT_HASH,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
            ),
            (
                KeyType::EDDSA_25519_HASH160,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
            ),
            (
                KeyType::ECDSA_HASH160,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
            ),
        ] {
            let result = validate(&[key(1, key_type, purpose, security_level, None)]);
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::ClassicalIdentityPublicKeyNotAllowedError(e)
                    )] if e.public_key_id() == 1
                        && e.key_type() == key_type
                        && e.purpose() == purpose
                        && e.security_level() == security_level
                ),
                "{key_type}/{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }

        let result = validate(&[
            key(
                0,
                KeyType::ML_DSA_65,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                None,
            ),
            key(
                1,
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                None,
            ),
            key(
                2,
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                Some(2_000),
            ),
            key(
                3,
                KeyType::ECDSA_HASH160,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                None,
            ),
        ]);
        assert_eq!(refused_key_ids(&result), vec![1, 3]);
    }

    /// A temporary key, an ECDSA_SECP256K1 or ECDSA_P384 key with an expiry, may still be
    /// added, at every security level below MASTER.
    #[test]
    fn should_accept_a_temporary_secp256k1_or_p384_key() {
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_P384] {
            for security_level in [
                SecurityLevel::CRITICAL,
                SecurityLevel::HIGH,
                SecurityLevel::MEDIUM,
            ] {
                let result = validate(&[key(
                    1,
                    key_type,
                    Purpose::AUTHENTICATION,
                    security_level,
                    Some(2_000),
                )]);
                assert!(
                    result.is_valid(),
                    "{key_type}/{security_level:?}: {:?}",
                    result.errors
                );
            }
        }
    }

    /// An expiry makes a temporary key of the two ECDSA types only: a BLS12_381 key with one is
    /// still refused.
    #[test]
    fn should_refuse_a_bls_key_with_an_expiry() {
        let result = validate(&[key(
            1,
            KeyType::BLS12_381,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            Some(2_000),
        )]);
        assert_eq!(refused_key_ids(&result), vec![1]);
    }

    #[test]
    fn should_accept_a_lasting_p384_key_at_medium() {
        let result = validate(&[key(
            1,
            KeyType::ECDSA_P384,
            Purpose::AUTHENTICATION,
            SecurityLevel::MEDIUM,
            None,
        )]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// DashPay contact requests exchange keys with ECDSA_SECP256K1 ENCRYPTION and DECRYPTION
    /// keys, so those may still be added.
    #[test]
    fn should_accept_a_secp256k1_encryption_or_decryption_key() {
        for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
            let result = validate(&[key(
                1,
                KeyType::ECDSA_SECP256K1,
                purpose,
                SecurityLevel::MEDIUM,
                None,
            )]);
            assert!(result.is_valid(), "{purpose:?}: {:?}", result.errors);
        }
    }

    /// Every post-quantum key type may be added, at every place its type allows.
    #[test]
    fn should_accept_post_quantum_keys() {
        let result = validate(&[
            key(
                0,
                KeyType::ML_DSA_65,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                None,
            ),
            key(
                1,
                KeyType::SLH_DSA_SHA2_128S,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                None,
            ),
            key(
                2,
                KeyType::ML_DSA_65_HASH256,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                None,
            ),
            key(
                3,
                KeyType::ML_DSA_44,
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
                None,
            ),
            // The composite key to encrypt to, at each of its two purposes.
            key(
                4,
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                None,
            ),
            key(
                5,
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
                None,
            ),
        ]);
        assert!(result.is_valid(), "{:?}", result.errors);

        // An ML_DSA_44 key is post-quantum, so it is a new identity's master key as an
        // ML_DSA_65 key is.
        let result = validate(&[key(
            0,
            KeyType::ML_DSA_44,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            None,
        )]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// A key set that breaks a rule of generation 1 is refused for that rule first.
    #[test]
    fn should_report_a_rule_of_generation_1_first() {
        let result = validate(&[
            key(
                1,
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                Some(2_000),
            ),
            key(
                2,
                KeyType::ECDSA_HASH160,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                None,
            ),
        ]);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyLimitsNotAllowedError(_)
                )]
            ),
            "{:?}",
            result.errors
        );
    }

    /// The decision is public for wallets and tests that choose a key's type before they
    /// register it, and follows the version tables: at protocol version 15 every key type that
    /// exists there (not ML_DSA_65, which starts at 16), the rule of this generation at the
    /// latest.
    #[test]
    fn should_tell_which_key_types_may_be_added_by_the_versions_structure_check() {
        let may_be_added = |key_type, purpose, security_level, has_expiry, version| {
            IdentityPublicKeyInCreation::key_type_may_be_added(
                key_type,
                purpose,
                security_level,
                has_expiry,
                version,
            )
            .expect("expected a known generation")
        };
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let latest = PlatformVersion::latest();
        for (key_type, purpose, security_level, has_expiry, at_15, at_latest) in [
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                false,
                true,
                false,
            ),
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                true,
                true,
                true,
            ),
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                false,
                true,
                true,
            ),
            (
                KeyType::BLS12_381,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                true,
                true,
                false,
            ),
            (
                KeyType::ECDSA_HASH160,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                false,
                true,
                false,
            ),
            (
                KeyType::ML_DSA_65,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                false,
                false,
                true,
            ),
            (
                KeyType::ML_DSA_65_ECDSA_P384,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                false,
                false,
                true,
            ),
            (
                KeyType::ML_DSA_65_ECDSA_P384,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                false,
                false,
                true,
            ),
            (
                KeyType::ML_DSA_44,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                false,
                false,
                true,
            ),
            (
                KeyType::ML_DSA_44,
                Purpose::VOTING,
                SecurityLevel::HIGH,
                false,
                false,
                true,
            ),
            (
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::ENCRYPTION,
                SecurityLevel::MEDIUM,
                false,
                false,
                true,
            ),
            (
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM,
                false,
                false,
                true,
            ),
        ] {
            assert_eq!(
                may_be_added(key_type, purpose, security_level, has_expiry, version_15),
                at_15,
                "{key_type} at protocol version 15"
            );
            assert_eq!(
                may_be_added(key_type, purpose, security_level, has_expiry, latest),
                at_latest,
                "{key_type}/{purpose:?}/{security_level:?}, expiry {has_expiry}"
            );
        }
    }

    /// Protocol version 15 selects generation 1, which adds no such rule: a lasting classical
    /// key is accepted there, and history replays unchanged.
    #[test]
    fn should_accept_a_lasting_classical_key_at_protocol_version_15() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
            &[
                key(
                    0,
                    KeyType::ECDSA_SECP256K1,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::MASTER,
                    None,
                ),
                key(
                    1,
                    KeyType::ECDSA_HASH160,
                    Purpose::TRANSFER,
                    SecurityLevel::CRITICAL,
                    None,
                ),
            ],
            true,
            version_15,
        )
        .expect("expected validation to run");
        assert!(result.is_valid(), "{:?}", result.errors);
    }
}
