//! Nonce assignment and wire selection shared by both document factories.

use crate::consensus::basic::document::{
    MaxDocumentsTransitionsExceededError, NonceOutOfBoundsError,
};
use crate::consensus::ConsensusError;
use crate::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use crate::state_transition::batch_transition::batched_transition::DocumentTransition;
use crate::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use crate::version::PlatformVersion;
use crate::{NonConsensusError, ProtocolError};
use platform_value::Identifier;
use std::collections::BTreeMap;

type Counters = BTreeMap<(Identifier, Identifier), u64>;

/// Stage only the pairs this batch uses. A later document can still fail to build.
pub(super) struct BatchNonces<'a> {
    counters: &'a mut Counters,
    pending: Counters,
}

impl<'a> BatchNonces<'a> {
    pub(super) fn new(counters: &'a mut Counters) -> Self {
        Self {
            counters,
            pending: BTreeMap::new(),
        }
    }

    pub(super) fn take(
        &mut self,
        owner: Identifier,
        contract: Identifier,
    ) -> Result<u64, ProtocolError> {
        let key = (owner, contract);
        let next = self
            .pending
            .entry(key)
            .or_insert_with(|| self.counters.get(&key).copied().unwrap_or(1));
        let nonce = *next;
        if !(1..=IDENTITY_NONCE_VALUE_FILTER).contains(&nonce) {
            return Err(ConsensusError::from(NonceOutOfBoundsError::new(nonce)).into());
        }
        *next += 1;
        Ok(nonce)
    }

    pub(super) fn commit(self) {
        self.counters.extend(self.pending);
    }
}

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
