//! Wire selection for unsigned batches built by either document factory.

use crate::consensus::basic::document::MaxDocumentsTransitionsExceededError;
use crate::consensus::ConsensusError;
use crate::state_transition::batch_transition::batched_transition::DocumentTransition;
use crate::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use crate::version::PlatformVersion;
use crate::{NonConsensusError, ProtocolError};
use platform_value::Identifier;

pub(super) fn check_size(
    count: usize,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let limit = platform_version
        .system_limits
        .max_transitions_in_documents_batch;
    if count > usize::from(limit) {
        return Err(ConsensusError::from(MaxDocumentsTransitionsExceededError::new(limit)).into());
    }
    let versions = &platform_version
        .dpp
        .state_transition_serialization_versions
        .batch_state_transition;
    if count > 1
        && (!(versions.min_version..=versions.max_version).contains(&1)
            || platform_version
                .drive_abci
                .methods
                .state_transition_processing
                .process_batch
                .is_none())
    {
        return Err(NonConsensusError::StateTransitionCreationError(
            "multi-item V1 batches are unavailable at this protocol version".into(),
        )
        .into());
    }
    Ok(())
}

pub(super) fn from_documents(
    owner_id: Identifier,
    transitions: Vec<DocumentTransition>,
) -> BatchTransition {
    if transitions.len() == 1 {
        BatchTransitionV0 {
            owner_id,
            transitions,
            ..Default::default()
        }
        .into()
    } else {
        BatchTransitionV1 {
            owner_id,
            transitions: transitions.into_iter().map(Into::into).collect(),
            ..Default::default()
        }
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reject_multiple_documents_when_batch_processing_is_disabled() {
        let mut version = PlatformVersion::latest().clone();
        version.system_limits.max_transitions_in_documents_batch = 2;
        version
            .drive_abci
            .methods
            .state_transition_processing
            .process_batch = None;

        assert!(check_size(1, &version).is_ok());
        assert!(matches!(
            check_size(2, &version),
            Err(ProtocolError::NonConsensusError(
                NonConsensusError::StateTransitionCreationError(_)
            ))
        ));
    }
}
