use super::v12::DRIVE_ABCI_VALIDATION_VERSIONS_V12;
use super::{
    DriveAbciDocumentsStateTransitionValidationVersions, DriveAbciStateTransitionValidationVersion,
    DriveAbciStateTransitionValidationVersions, DriveAbciValidationVersions,
};

/// Drive ABCI validation versions 13, introduced in protocol version 17 with smart contracts.
/// Differs from v12 in:
///
/// - `smart_contract_state_transition`: its basic structure and its nonce are validated, which
///   earlier versions have no generation for. No earlier version decodes the transition.
/// - the masternode vote `transform_into_action`, 3 rather than 2: an evonode's vote in a poll
///   about a contract is transformed, and held to the rules of such a vote (the voter is an
///   evonode that is not banned, the poll is open, the vote changes something, the change limit
///   is not passed). A vote of any other kind transforms through version 2, unchanged.
/// - the batch `contract_code_gate`, `Some(0)` rather than `None`: a write to a document of a
///   wiped contract and any use of a token it issued are refused, and the predicates of a
///   contract's active version are asked about the writes they guard, which are refused while the
///   contract is stopped. A contract without code is charged nothing for finding out that it has
///   none.
/// - the batch `document_transfer_transition_state_validation`, 2 rather than 1: a document may
///   be transferred to the contract it belongs to, once that has code that runs, and not only to
///   an identity.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V13: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        state_transitions: DriveAbciStateTransitionValidationVersions {
            smart_contract_state_transition: DriveAbciStateTransitionValidationVersion {
                basic_structure: Some(0),
                nonce: Some(0),
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V12
                    .state_transitions
                    .smart_contract_state_transition
            },
            masternode_vote_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 3,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V12
                    .state_transitions
                    .masternode_vote_state_transition
            },
            batch_state_transition: DriveAbciDocumentsStateTransitionValidationVersions {
                contract_code_gate: Some(0),
                document_transfer_transition_state_validation: 2, // the recipient may be the contract itself
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V12
                    .state_transitions
                    .batch_state_transition
            },
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V12.state_transitions
        },
        ..DRIVE_ABCI_VALIDATION_VERSIONS_V12
    };
