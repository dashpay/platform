use crate::consensus::basic::identity::{
    ClassicalIdentityPublicKeyNotAllowedError, TemporaryIdentityPublicKeyBudgetError,
};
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
///   an expiry on AUTHENTICATION keys below MASTER only, and a budget alone bounds no time).
///   A temporary key is held to two bounds, which this answer does not cover
///   ([`is_temporary_classical`]): how long it lasts and how much it can spend;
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
        | KeyType::ML_DSA_65_ECDSA_P384_HASH256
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

/// Whether a key of `key_type`, with this purpose, security level and expiry, is a temporary
/// classical key: a key with an expiry, of a classical type that could not be added without
/// one.
///
/// The expiry is all that bounds how long a quantum computer has to break such a key, and its
/// budget all that bounds what the key can then take, so from protocol version 16 both are
/// bounded:
/// - the key carries a total budget of at most `max_temporary_classical_key_budget`, when it is
///   added (checked here, since it needs no state) and when a key limits update raises it;
/// - its expiry is at most `max_temporary_classical_key_lifetime_ms` after the time of the
///   block that adds the key or moves the expiry later (checked by Drive ABCI, which has the
///   block time).
///
/// An ECDSA_P384 key at MEDIUM with an expiry is not one: it may be added without the expiry.
/// A key stored before protocol version 16 can be one of a type that may no longer be added at
/// all (a BLS12_381 key with an expiry), and a key limits update holds it to the same bounds.
pub(super) fn is_temporary_classical(
    key_type: KeyType,
    purpose: Purpose,
    security_level: SecurityLevel,
    has_expiry: bool,
) -> bool {
    has_expiry && !may_be_added(key_type, purpose, security_level, false)
}

impl IdentityPublicKeyInCreation {
    /// v2 runs the v1 checks, then refuses every key of a classical type that may not be added
    /// from protocol version 16 ([`may_be_added`]), with
    /// `ClassicalIdentityPublicKeyNotAllowedError`, and then every temporary classical key
    /// ([`is_temporary_classical`]) that has no total budget or one above
    /// `max_temporary_classical_key_budget`, with `TemporaryIdentityPublicKeyBudgetError`. Keys
    /// already on an identity are not keys in creation and are not looked at: they keep
    /// working.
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
        if !validation_errors.is_empty() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                validation_errors,
            ));
        }

        // What a temporary classical key can spend is bounded. How long it lasts needs the
        // block time, so `validate_identity_public_keys_limits` decides that.
        let max_total_budget = platform_version
            .system_limits
            .max_temporary_classical_key_budget
            .ok_or(ProtocolError::CorruptedCodeExecution(
                "key structure validation 2 needs max_temporary_classical_key_budget".to_string(),
            ))?;
        let validation_errors: Vec<ConsensusError> = identity_public_keys_with_witness
            .iter()
            .filter(|identity_public_key| {
                is_temporary_classical(
                    identity_public_key.key_type(),
                    identity_public_key.purpose(),
                    identity_public_key.security_level(),
                    identity_public_key.expires_at().is_some(),
                ) && !identity_public_key
                    .total_budget()
                    .is_some_and(|total_budget| total_budget <= max_total_budget)
            })
            .map(|identity_public_key| {
                TemporaryIdentityPublicKeyBudgetError::new(
                    identity_public_key.id(),
                    identity_public_key.total_budget(),
                    max_total_budget,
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
    use crate::consensus::codes::ErrorWithCode;
    use crate::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use crate::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;
    use crate::util::{ecdsa_p384, ml_dsa_65, ml_kem_768_ecdh_p384};
    use platform_value::BinaryData;

    /// A budget a temporary classical key may carry.
    const BUDGET: u64 = 1_000;

    /// A key of `key_type` whose data is valid for the type, with an expiry when one is given
    /// and then a budget a temporary classical key may carry.
    fn key(
        id: u32,
        key_type: KeyType,
        purpose: Purpose,
        security_level: SecurityLevel,
        expires_at: Option<u64>,
    ) -> IdentityPublicKeyInCreation {
        key_with_limits(
            id,
            key_type,
            purpose,
            security_level,
            expires_at.map(|_| BUDGET),
            expires_at,
        )
    }

    /// A key of `key_type` whose data is valid for the type, with these limits.
    fn key_with_limits(
        id: u32,
        key_type: KeyType,
        purpose: Purpose,
        security_level: SecurityLevel,
        total_budget: Option<u64>,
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
        if total_budget.is_none() && expires_at.is_none() {
            return IdentityPublicKeyInCreationV0 {
                id,
                key_type,
                purpose,
                security_level,
                contract_bounds: None,
                read_only: false,
                data: BinaryData::new(data),
                signature: BinaryData::default(),
            }
            .into();
        }
        IdentityPublicKeyInCreationV1 {
            id,
            key_type,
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

    fn max_budget() -> u64 {
        PlatformVersion::latest()
            .system_limits
            .max_temporary_classical_key_budget
            .expect("expected a largest budget at the latest version")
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

    /// A temporary key, an ECDSA_SECP256K1 or ECDSA_P384 key with an expiry and a budget, may
    /// still be added, at every security level below MASTER.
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

    /// A temporary classical key carries a total budget of at most 10 Dash, so a broken key
    /// can take no more than that from its identity: the largest budget is accepted, one credit
    /// more and no budget at all are refused, each key of the set by itself.
    #[test]
    fn should_hold_a_temporary_classical_key_to_a_budget() {
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_P384] {
            let temporary = |id, total_budget| {
                key_with_limits(
                    id,
                    key_type,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::HIGH,
                    total_budget,
                    Some(2_000),
                )
            };
            let result = validate(&[temporary(1, Some(1)), temporary(2, Some(max_budget()))]);
            assert!(result.is_valid(), "{key_type}: {:?}", result.errors);

            let result = validate(&[
                temporary(1, Some(max_budget() + 1)),
                temporary(2, Some(max_budget())),
                temporary(3, None),
                temporary(4, Some(u64::MAX)),
            ]);
            let refused: Vec<(u32, Option<u64>)> = result
                .errors
                .iter()
                .map(|error| match error {
                    ConsensusError::BasicError(
                        BasicError::TemporaryIdentityPublicKeyBudgetError(e),
                    ) => {
                        assert_eq!(e.max_total_budget(), max_budget());
                        (e.public_key_id(), e.total_budget())
                    }
                    other => panic!("unexpected error {other:?}"),
                })
                .collect();
            assert_eq!(
                refused,
                vec![(1, Some(max_budget() + 1)), (3, None), (4, Some(u64::MAX))],
                "{key_type}"
            );
            assert_eq!(result.errors[0].code(), 10542);
        }
    }

    /// The budget is the bound of a key that may be added only because it expires. A key that
    /// may be added without an expiry takes any limits the limit rule allows: a post-quantum
    /// key, and an ECDSA_P384 key at MEDIUM.
    #[test]
    fn should_not_hold_other_keys_with_an_expiry_to_the_budget() {
        for (key_type, security_level) in [
            (KeyType::ML_DSA_65, SecurityLevel::HIGH),
            (KeyType::ECDSA_P384, SecurityLevel::MEDIUM),
        ] {
            for total_budget in [None, Some(u64::MAX)] {
                let result = validate(&[key_with_limits(
                    1,
                    key_type,
                    Purpose::AUTHENTICATION,
                    security_level,
                    total_budget,
                    Some(2_000),
                )]);
                assert!(
                    result.is_valid(),
                    "{key_type}/{total_budget:?}: {:?}",
                    result.errors
                );
            }
        }
    }

    /// A budget alone bounds no time, so it makes no temporary key: the key is refused as a
    /// classical key, not for its budget.
    #[test]
    fn should_refuse_a_classical_key_with_a_budget_and_no_expiry() {
        let result = validate(&[key_with_limits(
            1,
            KeyType::ECDSA_SECP256K1,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            Some(BUDGET),
            None,
        )]);
        assert_eq!(refused_key_ids(&result), vec![1]);
    }

    /// Which keys are temporary classical keys is public, for Drive ABCI, which bounds how long
    /// one lasts, and for wallets: none before protocol version 16, where neither bound exists.
    #[test]
    fn should_tell_which_keys_are_temporary_classical_keys() {
        let is_temporary = |key_type, security_level, has_expiry, version| {
            IdentityPublicKeyInCreation::is_temporary_classical_key(
                key_type,
                Purpose::AUTHENTICATION,
                security_level,
                has_expiry,
                version,
            )
            .expect("expected a known generation")
        };
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let latest = PlatformVersion::latest();
        for (key_type, security_level, has_expiry, at_latest) in [
            (KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH, true, true),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::MEDIUM, true, true),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH, false, false),
            (KeyType::ECDSA_P384, SecurityLevel::CRITICAL, true, true),
            (KeyType::ECDSA_P384, SecurityLevel::MEDIUM, true, false),
            // Stored before protocol version 16, since none may be added from it.
            (KeyType::BLS12_381, SecurityLevel::HIGH, true, true),
            (KeyType::ML_DSA_65, SecurityLevel::HIGH, true, false),
        ] {
            assert_eq!(
                is_temporary(key_type, security_level, has_expiry, latest),
                at_latest,
                "{key_type}/{security_level:?}/{has_expiry}"
            );
            assert!(
                !is_temporary(key_type, security_level, has_expiry, version_15),
                "{key_type}/{security_level:?}/{has_expiry}"
            );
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

        // The hash of a composite key may be added wherever that key or an ML_DSA_65_HASH256
        // key may, at MASTER too.
        for (purpose, security_level) in [
            (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        ] {
            let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
            let result = validate(&[key(0, key_type, purpose, security_level, None)]);
            assert!(
                result.is_valid(),
                "{purpose:?}/{security_level:?}: {:?}",
                result.errors
            );
        }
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
