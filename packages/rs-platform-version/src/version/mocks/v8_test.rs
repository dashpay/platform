use crate::version::consensus_versions::{ConsensusBlockParams, ConsensusVersions};
use crate::version::dpp_versions::dpp_state_transition_serialization_versions::DPPStateTransitionSerializationVersions;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_method_versions::{
    DriveAbciEngineMethodVersions, DriveAbciMethodVersions,
    DriveAbciStateTransitionProcessingMethodVersions,
};
use crate::version::drive_abci_versions::drive_abci_validation_versions::DriveAbciValidationVersions;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::mocks::v7_test::TEST_PLATFORM_V7;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::system_data_contract_versions::v6::SYSTEM_DATA_CONTRACT_VERSIONS_V6;
use crate::version::{FeatureVersionBounds, PlatformVersion};

pub const TEST_PROTOCOL_VERSION_8: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 8;

/// Exercises the split codec with authorization separated from execution.
pub const TEST_PLATFORM_V8: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_8,
    // The mock number crosses the token market genesis gate. InitChain needs
    // its contract definition even when exercising only parameter activation.
    system_data_contracts: SYSTEM_DATA_CONTRACT_VERSIONS_V6,
    consensus: ConsensusVersions {
        tenderdash_consensus_version: 3,
        segregated_witness_active: true,
        max_witness_bytes: 1_048_576,
        witness_retention: 100_000,
        block: Some(ConsensusBlockParams {
            max_bytes: 1_048_576,
            max_gas: 57_631_392_000,
        }),
        evidence: TEST_PLATFORM_V7.consensus.evidence,
        ordering: None,
    },
    drive_abci: DriveAbciVersion {
        methods: DriveAbciMethodVersions {
            engine: DriveAbciEngineMethodVersions {
                init_chain: 1,
                check_tx: 1,
                run_block_proposal: 1,
                consensus_params_update: 3,
                ..TEST_PLATFORM_V7.drive_abci.methods.engine
            },
            state_transition_processing: DriveAbciStateTransitionProcessingMethodVersions {
                process_raw_state_transitions: 1,
                ..TEST_PLATFORM_V7
                    .drive_abci
                    .methods
                    .state_transition_processing
            },
            ..TEST_PLATFORM_V7.drive_abci.methods
        },
        validation_and_processing: DriveAbciValidationVersions {
            state_transition_to_execution_event_for_check_tx: 1,
            ..TEST_PLATFORM_V7.drive_abci.validation_and_processing
        },
        ..TEST_PLATFORM_V7.drive_abci
    },
    dpp: DPPVersion {
        state_transition_serialization_versions: DPPStateTransitionSerializationVersions {
            split_form: Some(FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            }),
            ..TEST_PLATFORM_V7.dpp.state_transition_serialization_versions
        },
        ..TEST_PLATFORM_V7.dpp
    },
    ..TEST_PLATFORM_V7
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::v16::PLATFORM_V16;
    use crate::version::PLATFORM_VERSIONS;

    #[test]
    fn should_keep_the_legacy_consensus_policy_through_v15() {
        for version in PLATFORM_VERSIONS
            .iter()
            .filter(|version| version.protocol_version <= 15)
            .chain([&TEST_PLATFORM_V7])
        {
            assert_eq!(
                version
                    .drive_abci
                    .methods
                    .state_transition_processing
                    .process_raw_state_transitions,
                0
            );
            assert!(version
                .dpp
                .state_transition_serialization_versions
                .split_form
                .is_none());
            assert_eq!(
                version
                    .drive_abci
                    .validation_and_processing
                    .state_transition_to_execution_event_for_check_tx,
                0
            );
            assert!(version.consensus.block.is_none());
            assert!(!version.consensus.segregated_witness_active);
            assert!(version.consensus.tenderdash_consensus_version < 3);
            assert_eq!(version.drive_abci.methods.engine.init_chain, 0);
            assert_eq!(version.drive_abci.methods.engine.check_tx, 0);
            assert_eq!(version.drive_abci.methods.engine.run_block_proposal, 0);
            assert!(version.drive_abci.methods.engine.consensus_params_update < 3);
        }
    }

    #[test]
    fn should_activate_segregated_witness_in_v16() {
        let version = PLATFORM_V16;
        assert!(version.consensus.segregated_witness_active);
        assert_eq!(version.consensus.tenderdash_consensus_version, 3);
        assert_eq!(version.consensus.block.unwrap().max_bytes, 1_048_576);
        let engine = version.drive_abci.methods.engine;
        assert_eq!(engine.init_chain, 1);
        assert_eq!(engine.check_tx, 1);
        assert_eq!(engine.run_block_proposal, 1);
        assert_eq!(engine.consensus_params_update, 3);
        assert_eq!(
            version
                .drive_abci
                .methods
                .state_transition_processing
                .process_raw_state_transitions,
            1
        );
        assert_eq!(
            version
                .drive_abci
                .validation_and_processing
                .state_transition_to_execution_event_for_check_tx,
            1
        );
        let bounds = version
            .dpp
            .state_transition_serialization_versions
            .split_form
            .unwrap();
        assert_eq!(
            (
                bounds.min_version,
                bounds.max_version,
                bounds.default_current_version
            ),
            (0, 0, 0)
        );
    }

    #[test]
    fn should_limit_v8_changes_to_split_form_activation_and_genesis() {
        let mut expected = TEST_PLATFORM_V7;
        expected.protocol_version = TEST_PROTOCOL_VERSION_8;
        expected.system_data_contracts.token_market = 1;
        let consensus = TEST_PLATFORM_V8.consensus;
        assert!(consensus.segregated_witness_active);
        let limits = TEST_PLATFORM_V8.system_limits;
        let minimum = limits
            .max_state_transition_size
            .max(limits.max_contract_state_transition_size)
            + 4;
        assert!(consensus.max_witness_bytes >= i64::try_from(minimum).unwrap());
        assert!(consensus.witness_retention > 0);
        expected
            .drive_abci
            .methods
            .state_transition_processing
            .process_raw_state_transitions = 1;
        expected.drive_abci.methods.engine.init_chain = 1;
        expected.drive_abci.methods.engine.check_tx = 1;
        expected.drive_abci.methods.engine.run_block_proposal = 1;
        expected
            .drive_abci
            .validation_and_processing
            .state_transition_to_execution_event_for_check_tx = 1;
        expected.drive_abci.methods.engine.consensus_params_update = 3;
        expected.consensus.tenderdash_consensus_version = 3;
        expected.consensus.block = consensus.block;
        expected.consensus.segregated_witness_active = true;
        expected.consensus.max_witness_bytes = consensus.max_witness_bytes;
        expected.consensus.witness_retention = consensus.witness_retention;
        let split = &mut expected
            .dpp
            .state_transition_serialization_versions
            .split_form;
        assert!(split.is_none());
        *split = TEST_PLATFORM_V8
            .dpp
            .state_transition_serialization_versions
            .split_form;
        assert!(split.is_some());
        assert_eq!(format!("{TEST_PLATFORM_V8:?}"), format!("{expected:?}"));
    }
}
