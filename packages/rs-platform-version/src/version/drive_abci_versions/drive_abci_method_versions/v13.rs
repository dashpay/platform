use super::v12::DRIVE_ABCI_METHOD_VERSIONS_V12;
use super::{
    DriveAbciMethodVersions, DriveAbciSmartContractMethodVersions,
    DriveAbciStateTransitionProcessingMethodVersions,
};

/// Drive ABCI method versions 13, introduced in protocol version 17 with smart contracts.
/// Differs from v12 in:
///
/// - `state_transition_processing.process_validation_result`, 2 rather than 1: also runs a contract
///   for a state transition that calls it or hands it something. When the contract fails, its
///   writes are undone while its fee is kept.
/// - `state_transition_processing.validate_fees_of_event`, 3 rather than 2: the signer of such a
///   state transition must hold what it agreed to pay and what it hands over. Every other event
///   is validated through generation 2.
/// - `smart_contracts.process_contract_events` and `smart_contracts.run_contract_jobs`, `Some(0)`
///   rather than `None`: what a block does about contracts before its state transitions.
pub const DRIVE_ABCI_METHOD_VERSIONS_V13: DriveAbciMethodVersions = DriveAbciMethodVersions {
    state_transition_processing: DriveAbciStateTransitionProcessingMethodVersions {
        process_validation_result: 2,
        validate_fees_of_event: 3,
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.state_transition_processing
    },
    smart_contracts: DriveAbciSmartContractMethodVersions {
        process_contract_events: Some(0),
        run_contract_jobs: Some(0),
    },
    ..DRIVE_ABCI_METHOD_VERSIONS_V12
};
