use crate::consensus::basic::document::{
    DuplicatePrivateDocumentTargetError, InvalidPrivateDocumentEntryCountError,
    InvalidPrivateDocumentTargetCountError,
};
use crate::state_transition::private_document_create_from_shielded_pool_transition::v0::{
    validate_private_document_create_bundle, validate_private_document_create_entries,
};
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    PrivateDocumentCreateFromShieldedPoolTransitionV1, PrivateDocumentEntriesTarget,
};
use crate::state_transition::StateTransitionStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// The checks the targets of a private document create of version 1 take without state,
/// before the bundle's:
///
/// - from 1 to `max_private_document_targets_per_transition` targets;
/// - no two naming the same store, that is the same contract, type name and bucket: one store
///   takes its entries from one target, in one order;
/// - each target's entries as version 0 holds a transition's
///   (`validate_private_document_create_entries`): at least one, each as long as the target's
///   first and within `max_private_document_entry_size`, no two the same. Entries of
///   different targets may differ in size, as their types do;
/// - at most `max_private_document_entries_per_transition` entries over all targets.
///
/// Whether a target's type exists, is private, takes entries of that size and has that bucket
/// needs its contract, so the transform checks it. Basic structure runs this, and the SDK
/// builder runs it before proving, so a wallet never proves a bundle for targets consensus
/// refuses.
pub fn validate_private_document_create_targets(
    targets: &[PrivateDocumentEntriesTarget],
    platform_version: &PlatformVersion,
) -> SimpleConsensusValidationResult {
    let limits = &platform_version.system_limits;
    // `None` before protocol version 16, where version 1 is refused before its structure is
    // validated; refusing every target there keeps it so.
    let max_targets = limits
        .max_private_document_targets_per_transition
        .unwrap_or(0);
    let max_entries = limits
        .max_private_document_entries_per_transition
        .unwrap_or(0);

    if targets.is_empty() || targets.len() > max_targets as usize {
        return SimpleConsensusValidationResult::new_with_error(
            InvalidPrivateDocumentTargetCountError::new(targets.len() as u64, max_targets).into(),
        );
    }

    let mut first_index_of_store = BTreeMap::new();
    for (target_index, target) in targets.iter().enumerate() {
        let store = (
            target.data_contract_id,
            target.document_type_name.as_str(),
            target.bucket,
        );
        // At most max_targets (a u16) targets reach this loop.
        if let Some(first_index) = first_index_of_store.insert(store, target_index as u16) {
            return SimpleConsensusValidationResult::new_with_error(
                DuplicatePrivateDocumentTargetError::new(first_index, target_index as u16).into(),
            );
        }
    }

    let mut total_entries = 0usize;
    for target in targets {
        let result = validate_private_document_create_entries(&target.entries, platform_version);
        if !result.is_valid() {
            return result;
        }
        total_entries = total_entries.saturating_add(target.entries.len());
    }
    if total_entries > max_entries as usize {
        return SimpleConsensusValidationResult::new_with_error(
            InvalidPrivateDocumentEntryCountError::new(total_entries as u64, max_entries).into(),
        );
    }

    SimpleConsensusValidationResult::new()
}

impl StateTransitionStructureValidation for PrivateDocumentCreateFromShieldedPoolTransitionV1 {
    /// The targets (`validate_private_document_create_targets`), then the bundle as version 0
    /// checks it (`validate_private_document_create_bundle`).
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        let result = validate_private_document_create_targets(&self.targets, platform_version);
        if !result.is_valid() {
            return result;
        }
        validate_private_document_create_bundle(
            &self.actions,
            self.value_balance,
            &self.proof,
            &self.anchor,
            platform_version,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::shielded::SerializedAction;
    use assert_matches::assert_matches;
    use platform_value::{BinaryData, Identifier};

    fn target(
        contract: u8,
        name: &str,
        bucket: u16,
        entries: &[(u8, usize)],
    ) -> PrivateDocumentEntriesTarget {
        PrivateDocumentEntriesTarget {
            data_contract_id: Identifier::from([contract; 32]),
            document_type_name: name.to_string(),
            bucket,
            entries: entries
                .iter()
                .map(|(byte, size)| BinaryData::new(vec![*byte; *size]))
                .collect(),
        }
    }

    fn transition(
        targets: Vec<PrivateDocumentEntriesTarget>,
    ) -> PrivateDocumentCreateFromShieldedPoolTransitionV1 {
        PrivateDocumentCreateFromShieldedPoolTransitionV1 {
            targets,
            actions: vec![
                SerializedAction {
                    nullifier: [1u8; 32],
                    rk: [2u8; 32],
                    cmx: [3u8; 32],
                    encrypted_note: vec![4u8; 216],
                    cv_net: [5u8; 32],
                    spend_auth_sig: [6u8; 64],
                };
                2
            ],
            value_balance: 1_000,
            anchor: [7u8; 32],
            proof: vec![8u8; 100],
            binding_signature: [9u8; 64],
        }
    }

    fn first_error(targets: Vec<PrivateDocumentEntriesTarget>) -> Option<ConsensusError> {
        transition(targets)
            .validate_structure(PlatformVersion::latest())
            .errors
            .into_iter()
            .next()
    }

    /// One target, and several targets whose entries differ in size from one target to the
    /// next, as a key exchange and the first contact request under it do.
    #[test]
    fn should_take_one_target_and_targets_of_different_entry_sizes() {
        assert_eq!(
            first_error(vec![target(1, "keyExchange", 17, &[(1, 1371)])]),
            None
        );
        assert_eq!(
            first_error(vec![
                target(1, "keyExchange", 17, &[(1, 1371)]),
                target(2, "privateContactRequestV2", 0, &[(2, 784), (3, 784)]),
            ]),
            None
        );
        // The same bytes in two stores are two entries: only a store refuses a second copy
        assert_eq!(
            first_error(vec![
                target(1, "note", 0, &[(1, 100)]),
                target(1, "note", 1, &[(1, 100)]),
            ]),
            None
        );
    }

    #[test]
    fn should_refuse_no_target_and_more_targets_than_the_limit() {
        let max = PlatformVersion::latest()
            .system_limits
            .max_private_document_targets_per_transition
            .expect("a limit at the latest version");
        assert_eq!(max, 4);
        assert_matches!(
            first_error(vec![]),
            Some(ConsensusError::BasicError(
                BasicError::InvalidPrivateDocumentTargetCountError(error)
            )) if error.target_count() == 0 && error.max_target_count() == max
        );
        let at_the_limit: Vec<_> = (0..max)
            .map(|i| target(1, "note", i, &[(1, 100)]))
            .collect();
        assert_eq!(first_error(at_the_limit), None);
        let over: Vec<_> = (0..=max)
            .map(|i| target(1, "note", i, &[(1, 100)]))
            .collect();
        assert_matches!(
            first_error(over),
            Some(ConsensusError::BasicError(
                BasicError::InvalidPrivateDocumentTargetCountError(error)
            )) if error.target_count() == u64::from(max) + 1
        );
    }

    /// Two targets are the same store only when the contract, the type name and the bucket are
    /// all the same.
    #[test]
    fn should_refuse_two_targets_naming_the_same_store() {
        assert_matches!(
            first_error(vec![
                target(1, "note", 3, &[(1, 100)]),
                target(2, "note", 3, &[(2, 100)]),
                target(1, "note", 3, &[(3, 100)]),
            ]),
            Some(ConsensusError::BasicError(
                BasicError::DuplicatePrivateDocumentTargetError(error)
            )) if error.first_index() == 0 && error.target_index() == 2
        );
        for other in [
            target(2, "note", 3, &[(2, 100)]),
            target(1, "other", 3, &[(2, 100)]),
            target(1, "note", 4, &[(2, 100)]),
        ] {
            assert_eq!(
                first_error(vec![target(1, "note", 3, &[(1, 100)]), other]),
                None
            );
        }
    }

    /// Each target's entries are held to what version 0 holds a transition's to, and the
    /// entries of all targets together to the transition's limit.
    #[test]
    fn should_hold_each_target_and_the_transition_to_the_entry_rules() {
        assert_matches!(
            first_error(vec![
                target(1, "note", 0, &[(1, 100)]),
                target(1, "note", 1, &[])
            ]),
            Some(ConsensusError::BasicError(
                BasicError::InvalidPrivateDocumentEntryCountError(_)
            ))
        );
        assert_matches!(
            first_error(vec![
                target(1, "note", 0, &[(1, 100)]),
                target(1, "note", 1, &[(1, 100), (2, 99)]),
            ]),
            Some(ConsensusError::BasicError(
                BasicError::InvalidPrivateDocumentEntrySizeError(_)
            ))
        );
        assert_matches!(
            first_error(vec![
                target(1, "note", 0, &[(1, 100)]),
                target(1, "note", 1, &[(5, 100), (5, 100)]),
            ]),
            Some(ConsensusError::BasicError(
                BasicError::DuplicatePrivateDocumentEntryError(_)
            ))
        );
        let max = PlatformVersion::latest()
            .system_limits
            .max_private_document_entries_per_transition
            .expect("a limit at the latest version");
        let entries: Vec<(u8, usize)> = (0..max as u8).map(|byte| (byte, 100)).collect();
        assert_eq!(first_error(vec![target(1, "note", 0, &entries)]), None);
        assert_matches!(
            first_error(vec![
                target(1, "note", 0, &entries),
                target(1, "note", 1, &[(1, 100)]),
            ]),
            Some(ConsensusError::BasicError(
                BasicError::InvalidPrivateDocumentEntryCountError(error)
            )) if error.count() == u64::from(max) + 1
        );
    }

    /// The bundle is checked after the targets, as version 0 checks it.
    #[test]
    fn should_check_the_bundle_after_the_targets() {
        let mut no_proof = transition(vec![target(1, "note", 0, &[(1, 100)])]);
        no_proof.proof = vec![];
        assert!(!no_proof
            .validate_structure(PlatformVersion::latest())
            .is_valid());
        let mut no_value = transition(vec![target(1, "note", 0, &[(1, 100)])]);
        no_value.value_balance = 0;
        assert!(!no_value
            .validate_structure(PlatformVersion::latest())
            .is_valid());
    }
}
