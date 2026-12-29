use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::common::validate_identity_public_keys_limits::v0::validate_identity_public_keys_limits_v0;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::identity::identity_public_key_limit_not_set_error::KeyLimit;
use dpp::consensus::state::identity::temporary_identity_public_key_limit_exceeded_error::TemporaryIdentityPublicKeyLimitExceededError;
use dpp::consensus::ConsensusError;
use dpp::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV1Getters,
};
use dpp::state_transition::public_key_in_creation::{IdentityPublicKeyInCreation, TemporaryClassicalKeyBounds};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

/// v1 runs the v0 check, then refuses every temporary classical key whose expiry is further
/// from the time of the block that adds it than such a key may last
/// (`max_temporary_classical_key_lifetime_ms`). Which keys are temporary classical keys is
/// dpp's decision (`IdentityPublicKeyInCreation::is_temporary_classical_key`); its structure
/// check already bounded what they can spend.
pub(super) fn validate_identity_public_keys_limits_v1(
    identity_public_keys_with_witness: &[IdentityPublicKeyInCreation],
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let result =
        validate_identity_public_keys_limits_v0(identity_public_keys_with_witness, block_info);
    if !result.is_valid() {
        return Ok(result);
    }

    // The shared bound uses the same saturating addition for every block time.
    let latest_expiry = TemporaryClassicalKeyBounds::at(platform_version)
        .latest_expiry(block_info.time_ms)
        .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "validate_identity_public_keys_limits 1 needs max_temporary_classical_key_lifetime_ms",
        )))?;

    let mut validation_errors: Vec<ConsensusError> = Vec::new();
    for identity_public_key in identity_public_keys_with_witness {
        let Some(expires_at) = identity_public_key.expires_at() else {
            continue;
        };
        if expires_at > latest_expiry
            && IdentityPublicKeyInCreation::is_temporary_classical_key(
                identity_public_key.key_type(),
                identity_public_key.purpose(),
                identity_public_key.security_level(),
                true,
                platform_version,
            )?
        {
            validation_errors.push(
                TemporaryIdentityPublicKeyLimitExceededError::new(
                    identity_public_key.id(),
                    KeyLimit::Expiry,
                    Some(expires_at),
                    latest_expiry,
                )
                .into(),
            );
        }
    }

    Ok(SimpleConsensusValidationResult::new_with_errors(
        validation_errors,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::validation::state_transition::common::validate_identity_public_keys_limits::validate_identity_public_keys_limits;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::state::state_error::StateError;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::state_transition::public_key_in_creation::v1::IdentityPublicKeyInCreationV1;

    const BLOCK_TIME_MS: u64 = 1_800_000_000_000;

    fn max_lifetime_ms() -> u64 {
        PlatformVersion::latest()
            .system_limits
            .max_temporary_classical_key_lifetime_ms
            .expect("expected a longest lifetime at the latest version")
    }

    fn key(
        id: u32,
        key_type: KeyType,
        security_level: SecurityLevel,
        expires_at: u64,
    ) -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreationV1 {
            id,
            key_type,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(vec![2; key_type.default_size()]),
            total_budget: Some(10),
            expires_at: Some(expires_at),
            signature: BinaryData::default(),
        }
        .into()
    }

    fn validate(keys: &[IdentityPublicKeyInCreation]) -> SimpleConsensusValidationResult {
        validate_at(keys, PlatformVersion::latest())
    }

    /// Through the dispatcher, so the generation is the one `platform_version` selects.
    fn validate_at(
        keys: &[IdentityPublicKeyInCreation],
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        validate_identity_public_keys_limits(
            keys,
            &BlockInfo {
                time_ms: BLOCK_TIME_MS,
                ..Default::default()
            },
            platform_version,
        )
        .expect("expected validation to run")
    }

    #[test]
    fn should_accept_a_temporary_classical_key_that_expires_within_the_longest_lifetime() {
        let result = validate(&[
            key(
                1,
                KeyType::ECDSA_P384,
                SecurityLevel::HIGH,
                BLOCK_TIME_MS + 1,
            ),
            key(
                2,
                KeyType::ECDSA_P384,
                SecurityLevel::CRITICAL,
                BLOCK_TIME_MS + max_lifetime_ms(),
            ),
            key(
                3,
                KeyType::ECDSA_P384,
                SecurityLevel::HIGH,
                BLOCK_TIME_MS + max_lifetime_ms(),
            ),
        ]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_refuse_a_temporary_classical_key_that_expires_later() {
        let too_late = BLOCK_TIME_MS + max_lifetime_ms() + 1;
        let result = validate(&[
            key(1, KeyType::ECDSA_P384, SecurityLevel::HIGH, too_late),
            key(
                2,
                KeyType::ECDSA_P384,
                SecurityLevel::HIGH,
                BLOCK_TIME_MS + 1,
            ),
            key(3, KeyType::ECDSA_P384, SecurityLevel::CRITICAL, u64::MAX),
        ]);
        let refused: Vec<(u32, Option<u64>)> = result
            .errors
            .iter()
            .map(|error| match error {
                ConsensusError::StateError(
                    StateError::TemporaryIdentityPublicKeyLimitExceededError(e),
                ) => {
                    assert_eq!(e.limit(), KeyLimit::Expiry);
                    assert_eq!(e.maximum(), BLOCK_TIME_MS + max_lifetime_ms());
                    (e.public_key_id(), e.value())
                }
                other => panic!("unexpected error {other:?}"),
            })
            .collect();
        assert_eq!(refused, vec![(1, Some(too_late)), (3, Some(u64::MAX))]);
        assert_eq!(result.errors[0].code(), 40223);
    }

    /// The bound is for keys that may be added only because they expire: a post-quantum key,
    /// an ECDSA_SECP256K1 key below MASTER and an ECDSA_P384 key at MEDIUM may be added without
    /// an expiry and so take any.
    #[test]
    fn should_leave_the_expiry_of_other_keys_unbounded() {
        let result = validate(&[
            key(1, KeyType::ML_DSA_65, SecurityLevel::HIGH, u64::MAX),
            key(2, KeyType::ECDSA_P384, SecurityLevel::MEDIUM, u64::MAX),
            key(
                3,
                KeyType::ECDSA_SECP256K1,
                SecurityLevel::CRITICAL,
                u64::MAX,
            ),
            key(4, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH, u64::MAX),
            key(5, KeyType::ECDSA_SECP256K1, SecurityLevel::MEDIUM, u64::MAX),
        ]);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_still_refuse_a_key_that_is_already_expired() {
        let result = validate(&[key(
            1,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::HIGH,
            BLOCK_TIME_MS,
        )]);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::IdentityPublicKeyAlreadyExpiredError(_)
                )]
            ),
            "{:?}",
            result.errors
        );
    }

    /// Protocol version 15 runs generation 0, which bounds no expiry: the key refused at the
    /// latest version is accepted there.
    #[test]
    fn should_not_bound_the_expiry_before_protocol_version_16() {
        let keys = [key(
            1,
            KeyType::ECDSA_P384,
            SecurityLevel::HIGH,
            BLOCK_TIME_MS + max_lifetime_ms() + 1,
        )];
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let result = validate_at(&keys, version_15);
        assert!(result.is_valid(), "{:?}", result.errors);
        assert!(!validate(&keys).is_valid());
    }
}
