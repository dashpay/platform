//! The pure-data rules of the fee share items of a batch, shared by every generation of the
//! batch's structure validation.

use crate::consensus::basic::document::NonceOutOfBoundsError;
use crate::consensus::basic::BasicError;
use crate::identity::identity_nonce::MISSING_IDENTITY_REVISIONS_FILTER;
use crate::state_transition::batch_transition::batched_transition::share_transition::{
    ShareTransition, ShareTransitionV0Methods,
};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

/// Holds each fee share item of a batch signed by `owner_id` to its pure-data rules: its nonce
/// is stored on 40 bits, as every contract nonce is, and its own rules
/// (`ShareTransition::validate_structure`), the first of which is that the platform version
/// selects fee shares at all.
///
/// # Parameters
/// * `share_transitions`: The fee share items of the batch, in its order.
/// * `owner_id`: The identity that signs the batch.
/// * `platform_version`: Selects the generation of each item's rules.
///
/// # Returns
/// * `Ok(SimpleConsensusValidationResult)`: valid, or the errors of the first item that breaks
///   a rule.
/// * `Err(ProtocolError)` when a generation is unknown.
pub(super) fn validate_share_transitions_structure(
    share_transitions: &[&ShareTransition],
    owner_id: Identifier,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, ProtocolError> {
    for transition in share_transitions {
        if transition.identity_contract_nonce() & MISSING_IDENTITY_REVISIONS_FILTER > 0 {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                BasicError::NonceOutOfBoundsError(NonceOutOfBoundsError::new(
                    transition.identity_contract_nonce(),
                ))
                .into(),
            ));
        }
        let result = transition.validate_structure(owner_id, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }
    }
    Ok(SimpleConsensusValidationResult::new())
}
