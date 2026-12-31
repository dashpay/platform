use crate::consensus::basic::identity::{
    ClassicalIdentityPublicKeyNotAllowedError, IdentityPublicKeyTypeNotAllowedForMasterError,
    TemporaryIdentityPublicKeyBudgetError,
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
/// an identity from protocol version 16: its exposure to a quantum computer is accepted there
/// ([`is_quantum_exposure_accepted`]), and at the MASTER security level its type may be a master
/// key ([`may_be_a_master_key`]).
pub(super) fn may_be_added(
    key_type: KeyType,
    purpose: Purpose,
    security_level: SecurityLevel,
    has_expiry: bool,
) -> bool {
    is_quantum_exposure_accepted(key_type, purpose, security_level, has_expiry)
        && (security_level != SecurityLevel::MASTER || may_be_a_master_key(key_type))
}

/// Whether a key of `key_type` may be added at the MASTER security level from protocol version
/// 16.
///
/// A master key replaces every other key of its identity, itself included, so a post-quantum
/// master key is held to more than the other keys: it must hold even if the lattice problem
/// under ML-DSA is broken.
/// - ML_DSA_65_ECDSA_P384 needs both of its halves broken, and so does
///   ML_DSA_65_ECDSA_P384_HASH256, the hash of such a key;
/// - SLH_DSA_SHA2_128S rests on its hash function alone.
///
/// ECDSA_SECP256K1 is taken too, for another reason: it is the master key type of every
/// identity registered before protocol version 16, and of the identities applications built
/// for those versions still create. The move to post-quantum master keys is a transition, not
/// a cut, so such an application keeps working. A later protocol version ends this.
///
/// A key that rests on ML-DSA alone is new with protocol version 16, so nothing built before
/// depends on it as a master key, and it is not taken as one. It may be added at every level
/// below MASTER, and one already on an identity as a master key keeps working.
///
/// The match is exhaustive on purpose: a key type added later does not compile until it says
/// whether it may be a master key.
fn may_be_a_master_key(key_type: KeyType) -> bool {
    match key_type {
        KeyType::ML_DSA_65_ECDSA_P384
        | KeyType::ML_DSA_65_ECDSA_P384_HASH256
        | KeyType::SLH_DSA_SHA2_128S => true,
        // ML-DSA alone.
        KeyType::ML_DSA_65 | KeyType::ML_DSA_65_HASH256 | KeyType::ML_DSA_44 => false,
        // A key to encrypt to signs nothing.
        KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384 => false,
        // Classical, and still taken while identities move to post-quantum keys.
        KeyType::ECDSA_SECP256K1 => true,
        // Classical.
        KeyType::BLS12_381
        | KeyType::ECDSA_HASH160
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ECDSA_P384 => false,
    }
}

/// Whether the exposure of a key of `key_type`, with this purpose, security level and expiry, to
/// a quantum computer is one a key added from protocol version 16 may have.
///
/// That of a post-quantum type always is. A key of a classical type, one a quantum computer
/// breaks, may only where the exposure is bounded, the use has no post-quantum replacement yet,
/// or the type is the one identities are moving away from:
/// - an ECDSA_SECP256K1 key, at every security level, for every purpose and with or without an
///   expiry. It is the key type of every identity registered before protocol version 16, and it
///   stays addable while wallets and applications move to post-quantum keys: the move is a
///   transition, not a cut. A later protocol version ends this;
/// - an ECDSA_P384 key with an expiry, a temporary key (the limit rule allows an expiry on
///   AUTHENTICATION keys below MASTER only, and a budget alone bounds no time). A temporary key
///   is held to two bounds, which this answer does not cover ([`is_temporary_classical`]): how
///   long it lasts and how much it can spend;
/// - an ECDSA_P384 key at the MEDIUM security level (structure validation 1 holds it to
///   AUTHENTICATION).
///
/// No other classical key is accepted at MASTER: [`may_be_a_master_key`] decides that level.
///
/// No answer depends on the purpose while an ECDSA_SECP256K1 key is accepted for all of them
/// (structure validation 1 still decides which purposes a key type serves).
///
/// The match is exhaustive on purpose: a key type added later does not compile until it says
/// whether it may be added.
fn is_quantum_exposure_accepted(
    key_type: KeyType,
    _purpose: Purpose,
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
        KeyType::ECDSA_SECP256K1 => true,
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
/// An ECDSA_SECP256K1 key with an expiry is not one, and neither is an ECDSA_P384
/// key at MEDIUM with an expiry: each may be added without the expiry. That leaves an
/// ECDSA_P384 key above MEDIUM. A key stored before protocol version 16 can be one of a type
/// that may no longer be added at all (a BLS12_381 key with an expiry), and a key limits update
/// holds it to the same bounds.
pub(super) fn is_temporary_classical(
    key_type: KeyType,
    purpose: Purpose,
    security_level: SecurityLevel,
    has_expiry: bool,
) -> bool {
    has_expiry && !is_quantum_exposure_accepted(key_type, purpose, security_level, false)
}

impl IdentityPublicKeyInCreation {
    /// v2 runs the v1 checks, then refuses every key of a classical type that may not be added
    /// from protocol version 16 ([`is_quantum_exposure_accepted`]), a master key included, with
    /// `ClassicalIdentityPublicKeyNotAllowedError`, then every master key of another type that
    /// may not be one ([`may_be_a_master_key`]), with
    /// `IdentityPublicKeyTypeNotAllowedForMasterError`, and then every temporary classical key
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
                !is_quantum_exposure_accepted(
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

        let validation_errors: Vec<ConsensusError> = identity_public_keys_with_witness
            .iter()
            .filter(|identity_public_key| {
                identity_public_key.security_level() == SecurityLevel::MASTER
                    && !may_be_a_master_key(identity_public_key.key_type())
            })
            .map(|identity_public_key| {
                IdentityPublicKeyTypeNotAllowedForMasterError::new(
                    identity_public_key.id(),
                    identity_public_key.key_type(),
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
    use crate::util::{ecdsa_p384, ml_dsa_65, ml_dsa_65_ecdsa_p384, ml_kem_768_ecdh_p384};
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
            KeyType::ML_DSA_65_ECDSA_P384 => ml_dsa_65_ecdsa_p384::public_key_from_private_key(
                &[id as u8 + 1; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE],
            )
            .expect("expected a public key"),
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
    /// level a user may add it at, but for the exceptions (an ECDSA_SECP256K1 key is one);
    /// every such key of the set is reported.
    #[test]
    fn should_refuse_a_lasting_classical_key() {
        for (key_type, purpose, security_level) in [
            (
                KeyType::ECDSA_P384,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
            ),
            (
                KeyType::ECDSA_HASH160,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
            ),
            (
                KeyType::ECDSA_P384,
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
            ),
            (
                KeyType::ECDSA_P384,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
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
                KeyType::ML_DSA_65_ECDSA_P384,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                None,
            ),
            key(
                1,
                KeyType::BLS12_381,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                None,
            ),
            key(
                2,
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                None,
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

    /// An ECDSA_SECP256K1 key, the type of every identity from before protocol version 16, may
    /// still be added while identities move to post-quantum keys. Below MASTER: for every purpose
    /// and security level protocol version 15 took one at, with no expiry and no budget, and
    /// next to a post-quantum master key in the largest set one transition may carry.
    #[test]
    fn should_accept_a_lasting_secp256k1_key_below_master() {
        let places = [
            (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
            (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
            (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
            (Purpose::TRANSFER, SecurityLevel::CRITICAL),
            // DashPay contact requests exchange keys with this pair.
            (Purpose::ENCRYPTION, SecurityLevel::MEDIUM),
            (Purpose::DECRYPTION, SecurityLevel::MEDIUM),
        ];
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        for (purpose, security_level) in places {
            let keys = [key(
                1,
                KeyType::ECDSA_SECP256K1,
                purpose,
                security_level,
                None,
            )];
            for version in [version_15, PlatformVersion::latest()] {
                let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                    &keys, false, version,
                )
                .expect("expected validation to run");
                assert!(
                    result.is_valid(),
                    "{purpose:?}/{security_level:?} at {}: {:?}",
                    version.protocol_version,
                    result.errors
                );
            }
        }

        let mut keys = vec![key(
            0,
            KeyType::ML_DSA_65_ECDSA_P384,
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            None,
        )];
        let most = PlatformVersion::latest()
            .dpp
            .state_transitions
            .identities
            .max_public_keys_in_creation as usize;
        keys.extend(
            (1..)
                .zip(places)
                .take(most - 1)
                .map(|(id, (purpose, security_level))| {
                    key(id, KeyType::ECDSA_SECP256K1, purpose, security_level, None)
                }),
        );
        assert_eq!(keys.len(), most);
        let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
            &keys,
            true,
            PlatformVersion::latest(),
        )
        .expect("expected validation to run");
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    /// An ECDSA_SECP256K1 key may still be a MASTER key, in an identity create and in an
    /// identity update: the key set an application built for protocol version 15 registers, a
    /// secp256k1 master key with secp256k1 keys below it, is taken as it was there.
    #[test]
    fn should_accept_a_secp256k1_master_key() {
        let keys = [
            key(
                0,
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                None,
            ),
            key(
                1,
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
                None,
            ),
            key(
                2,
                KeyType::ECDSA_SECP256K1,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                None,
            ),
            key(
                3,
                KeyType::ECDSA_SECP256K1,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                None,
            ),
        ];
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        for in_create_identity in [false, true] {
            for version in [version_15, PlatformVersion::latest()] {
                let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                    &keys,
                    in_create_identity,
                    version,
                )
                .expect("expected validation to run");
                assert!(
                    result.is_valid(),
                    "create {in_create_identity} at {}: {:?}",
                    version.protocol_version,
                    result.errors
                );
            }
        }
    }

    /// No other classical type may be a MASTER key: each is refused as a classical key.
    #[test]
    fn should_refuse_every_other_classical_master_key() {
        for key_type in [
            KeyType::BLS12_381,
            KeyType::ECDSA_HASH160,
            KeyType::BIP13_SCRIPT_HASH,
            KeyType::EDDSA_25519_HASH160,
            KeyType::ECDSA_P384,
        ] {
            let result = validate(&[key(
                0,
                key_type,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                None,
            )]);
            assert_eq!(refused_key_ids(&result), vec![0], "{key_type}");
            assert_eq!(result.errors[0].code(), 10541);
        }
    }

    /// A temporary key, an ECDSA_P384 key with an expiry and a budget, may still be added, at
    /// every security level below MASTER.
    #[test]
    fn should_accept_a_temporary_p384_key() {
        for security_level in [
            SecurityLevel::CRITICAL,
            SecurityLevel::HIGH,
            SecurityLevel::MEDIUM,
        ] {
            let result = validate(&[key(
                1,
                KeyType::ECDSA_P384,
                Purpose::AUTHENTICATION,
                security_level,
                Some(2_000),
            )]);
            assert!(result.is_valid(), "{security_level:?}: {:?}", result.errors);
        }
    }

    /// A temporary classical key carries a total budget of at most 10 Dash, so a broken key
    /// can take no more than that from its identity: the largest budget is accepted, one credit
    /// more and no budget at all are refused, each key of the set by itself.
    #[test]
    fn should_hold_a_temporary_classical_key_to_a_budget() {
        for security_level in [SecurityLevel::CRITICAL, SecurityLevel::HIGH] {
            let key_type = KeyType::ECDSA_P384;
            let temporary = |id, total_budget| {
                key_with_limits(
                    id,
                    key_type,
                    Purpose::AUTHENTICATION,
                    security_level,
                    total_budget,
                    Some(2_000),
                )
            };
            let result = validate(&[temporary(1, Some(1)), temporary(2, Some(max_budget()))]);
            assert!(result.is_valid(), "{security_level:?}: {:?}", result.errors);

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
                "{security_level:?}"
            );
            assert_eq!(result.errors[0].code(), 10542);
        }
    }

    /// The budget is the bound of a key that may be added only because it expires. A key that
    /// may be added without an expiry takes any limits the limit rule allows: a post-quantum
    /// key, an ECDSA_SECP256K1 key, and an ECDSA_P384 key at MEDIUM.
    #[test]
    fn should_not_hold_other_keys_with_an_expiry_to_the_budget() {
        for (key_type, security_level) in [
            (KeyType::ML_DSA_65, SecurityLevel::HIGH),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::CRITICAL),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::MEDIUM),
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
            KeyType::ECDSA_P384,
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
            // May be added without the expiry, so the expiry is not what admits it.
            (
                KeyType::ECDSA_SECP256K1,
                SecurityLevel::CRITICAL,
                true,
                false,
            ),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH, true, false),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::MEDIUM, true, false),
            (KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH, false, false),
            (KeyType::ECDSA_P384, SecurityLevel::CRITICAL, true, true),
            (KeyType::ECDSA_P384, SecurityLevel::HIGH, true, true),
            (KeyType::ECDSA_P384, SecurityLevel::HIGH, false, false),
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

    /// An expiry makes a temporary key of an ECDSA_P384 key only: a BLS12_381 key with one is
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

    /// Every post-quantum key type may be added, at every place its type allows.
    #[test]
    fn should_accept_post_quantum_keys() {
        let result = validate(&[
            key(
                0,
                KeyType::ML_DSA_65_ECDSA_P384,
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
    }

    /// The exact set of key types a master key may have from protocol version 16, over every key
    /// type there is, and the error each other type gets: a classical type other than
    /// ECDSA_SECP256K1 the one it gets at every level, a type that encrypts the one for its
    /// purpose, and only the post-quantum types left out of the set the one for MASTER. The
    /// public decision agrees with the check, and an expiry admits no further type: whether a
    /// MASTER key may have one is not its question.
    #[test]
    fn should_accept_only_composite_slh_dsa_and_secp256k1_master_keys() {
        let mut accepted = vec![];
        for key_type in KeyType::all_key_types() {
            let result = validate(&[key(
                1,
                key_type,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                None,
            )]);
            let codes: Vec<u32> = result.errors.iter().map(ErrorWithCode::code).collect();
            let expected: &[u32] = match key_type {
                KeyType::ML_DSA_65_ECDSA_P384
                | KeyType::ML_DSA_65_ECDSA_P384_HASH256
                | KeyType::SLH_DSA_SHA2_128S
                | KeyType::ECDSA_SECP256K1 => &[],
                KeyType::ML_DSA_65 | KeyType::ML_DSA_65_HASH256 | KeyType::ML_DSA_44 => &[10543],
                KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384 => {
                    &[10540]
                }
                KeyType::BLS12_381
                | KeyType::ECDSA_HASH160
                | KeyType::BIP13_SCRIPT_HASH
                | KeyType::EDDSA_25519_HASH160
                | KeyType::ECDSA_P384 => &[10541],
            };
            assert_eq!(codes, expected, "{key_type}: {:?}", result.errors);
            if result.is_valid() {
                accepted.push(key_type);
            }

            for has_expiry in [false, true] {
                // `result` is of a key with no expiry. Generation 1 refuses one on any MASTER key.
                assert_eq!(
                    IdentityPublicKeyInCreation::key_type_may_be_added(
                        key_type,
                        Purpose::AUTHENTICATION,
                        SecurityLevel::MASTER,
                        has_expiry,
                        PlatformVersion::latest(),
                    )
                    .expect("expected a known generation"),
                    result.is_valid(),
                    "{key_type}, expiry {has_expiry}"
                );
            }
        }
        assert_eq!(
            accepted,
            [
                KeyType::ECDSA_SECP256K1,
                KeyType::SLH_DSA_SHA2_128S,
                KeyType::ML_DSA_65_ECDSA_P384,
                KeyType::ML_DSA_65_ECDSA_P384_HASH256
            ]
        );
    }

    /// The rule is about MASTER alone: every post-quantum key type that signs may still be added
    /// at every other security level and purpose a signing key may have.
    #[test]
    fn should_accept_every_post_quantum_signing_key_below_master() {
        for key_type in [
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_65_ECDSA_P384,
            KeyType::ML_DSA_44,
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
        ] {
            for (purpose, security_level) in [
                (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
                (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
                (Purpose::AUTHENTICATION, SecurityLevel::MEDIUM),
                (Purpose::TRANSFER, SecurityLevel::CRITICAL),
            ] {
                let result = validate(&[key(1, key_type, purpose, security_level, None)]);
                assert!(
                    result.is_valid(),
                    "{key_type}/{purpose:?}/{security_level:?}: {:?}",
                    result.errors
                );
            }
        }
    }

    /// The checks run in a fixed order: a classical key first, the type of the master keys next,
    /// each master key of the set by itself, and the budget of a temporary key last.
    #[test]
    fn should_report_the_type_of_a_master_key_after_classical_keys_and_before_budgets() {
        let master = |id, key_type| {
            key(
                id,
                key_type,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                None,
            )
        };
        let temporary_without_budget = key_with_limits(
            4,
            KeyType::ECDSA_P384,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            None,
            Some(2_000),
        );

        let result = validate(&[
            master(1, KeyType::ML_DSA_65),
            master(2, KeyType::ML_DSA_65_ECDSA_P384),
            master(3, KeyType::ML_DSA_44),
            temporary_without_budget.clone(),
        ]);
        let refused: Vec<(u32, KeyType)> = result
            .errors
            .iter()
            .map(|error| match error {
                ConsensusError::BasicError(
                    BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(e),
                ) => (e.public_key_id(), e.key_type()),
                other => panic!("unexpected error {other:?}"),
            })
            .collect();
        assert_eq!(refused, [(1, KeyType::ML_DSA_65), (3, KeyType::ML_DSA_44)]);

        let result = validate(&[
            master(1, KeyType::ML_DSA_65),
            master(2, KeyType::ECDSA_HASH160),
            temporary_without_budget,
        ]);
        assert_eq!(refused_key_ids(&result), vec![2]);
    }

    /// The structure check of protocol version 15 has no rule on the type of a master key. The
    /// key types that start at 16 are refused there while a transition is decoded, so only a
    /// direct call reaches it with one.
    #[test]
    fn should_not_judge_the_type_of_a_master_key_at_protocol_version_15() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        for key_type in [
            KeyType::ECDSA_SECP256K1,
            KeyType::ECDSA_HASH160,
            KeyType::ML_DSA_65,
            KeyType::ML_DSA_65_HASH256,
            KeyType::ML_DSA_44,
        ] {
            let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                &[key(
                    0,
                    key_type,
                    Purpose::AUTHENTICATION,
                    SecurityLevel::MASTER,
                    None,
                )],
                true,
                version_15,
            )
            .expect("expected validation to run");
            assert!(result.is_valid(), "{key_type}: {:?}", result.errors);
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
                true,
            ),
            (
                KeyType::ECDSA_HASH160,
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
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
                false,
                true,
                true,
            ),
            (
                KeyType::ECDSA_SECP256K1,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                false,
                true,
                true,
            ),
            (
                KeyType::ECDSA_P384,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                false,
                false,
                false,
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
                false,
            ),
            (
                KeyType::ML_DSA_65,
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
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
                false,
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
