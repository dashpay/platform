use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::common::validate_identity_public_keys_limits::v0::validate_identity_public_keys_limits_v0;
use crate::execution::validation::state_transition::common::validate_identity_public_keys_limits::v1::validate_identity_public_keys_limits_v1;
use dpp::block::block_info::BlockInfo;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

pub mod v0;
pub mod v1;

/// Validates the usage limits of public keys being added against the block they are added in:
/// a key must not already be expired when it is registered, and from protocol version 16
/// (generation 1) a temporary classical key must not expire later than such a key may last.
///
/// Which keys may carry limits at all is a structure rule and lives in
/// `IdentityPublicKeyInCreation::validate_identity_public_keys_structure`; this is the part that
/// needs the block time.
///
/// # Parameters
/// - `identity_public_keys_with_witness`: The public keys being added.
/// - `block_info`: The block the keys are added in.
/// - `platform_version`: The platform version selecting the implementation.
///
/// # Returns
/// - One `IdentityPublicKeyAlreadyExpiredError` per key whose expiry is not after the block time.
/// - Else, from generation 1, one `TemporaryIdentityPublicKeyLimitExceededError` per temporary
///   classical key whose expiry is too far from the block time.
pub(crate) fn validate_identity_public_keys_limits(
    identity_public_keys_with_witness: &[IdentityPublicKeyInCreation],
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .common_validation_methods
        .validate_identity_public_keys_limits
    {
        Some(0) => Ok(validate_identity_public_keys_limits_v0(
            identity_public_keys_with_witness,
            block_info,
        )),
        Some(1) => validate_identity_public_keys_limits_v1(
            identity_public_keys_with_witness,
            block_info,
            platform_version,
        ),
        Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "validate_identity_public_keys_limits".to_string(),
            known_versions: vec![0, 1],
            received: version,
        })),
        None => Err(Error::Execution(ExecutionError::VersionNotActive {
            method: "validate_identity_public_keys_limits".to_string(),
            known_versions: vec![0, 1],
        })),
    }
}

/// The part of [`validate_identity_public_keys_limits`] whose verdict no later block changes:
/// refuses a key already expired at `block_info`'s time. Block time only moves forward, so a key
/// refused here is refused by every later block.
///
/// For check tx, which knows the last block's time and not that of the block that will take the
/// key. The latest expiry of a temporary classical key (generation 1) moves with the block time,
/// so a later block may admit a key it refuses now: that part is left to the block.
///
/// # Parameters
/// - `identity_public_keys_with_witness`: The public keys being added.
/// - `block_info`: The last committed block.
/// - `platform_version`: The platform version selecting the implementation.
///
/// # Returns
/// - One `IdentityPublicKeyAlreadyExpiredError` per key whose expiry is not after the block time.
///   None before protocol version 14, where no key can expire.
pub(crate) fn validate_identity_public_keys_not_expired(
    identity_public_keys_with_witness: &[IdentityPublicKeyInCreation],
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .common_validation_methods
        .validate_identity_public_keys_limits
    {
        None => Ok(SimpleConsensusValidationResult::new()),
        // Generation 1 starts with the whole of generation 0
        Some(0 | 1) => Ok(validate_identity_public_keys_limits_v0(
            identity_public_keys_with_witness,
            block_info,
        )),
        Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "validate_identity_public_keys_not_expired".to_string(),
            known_versions: vec![0, 1],
            received: version,
        })),
    }
}
