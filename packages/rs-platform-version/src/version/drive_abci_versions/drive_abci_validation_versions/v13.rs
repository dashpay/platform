use super::v12::DRIVE_ABCI_VALIDATION_VERSIONS_V12;
use super::{DriveAbciStateTransitionValidationVersions, DriveAbciValidationVersions};

/// Drive ABCI validation versions 13. Differs from v12 in `data_contract_reference_validation`
/// 1, which also checks the leaves of the contract's shared roles (`config.roles`), as a
/// `refersTo` leaf is checked, once with each document type naming the role:
///
/// - on contract create, every leaf, one naming another contract against that contract's
///   stored state, with the rules of a role and, for a role no type names yet, the side its
///   `where` entries read;
/// - on contract update, the `where` and `findBy` value kinds again with every type naming the
///   role, a type the update adds included, for a leaf naming another contract without its
///   kind check: that type's properties, their kinds and its indexes are frozen, so foreign
///   changes cannot block an unrelated update.
///
/// No protocol version selects it: only the mock version exercising document permissions
/// (`TEST_PLATFORM_V5`) does.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V13: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        state_transitions: DriveAbciStateTransitionValidationVersions {
            data_contract_reference_validation: 1, // changed: also checks the leaves of shared roles, on contract create and update
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V12.state_transitions
        },
        ..DRIVE_ABCI_VALIDATION_VERSIONS_V12
    };
