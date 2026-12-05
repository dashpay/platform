use super::v11::DRIVE_ABCI_VALIDATION_VERSIONS_V11;
use super::{
    DriveAbciStateTransitionValidationVersion, DriveAbciStateTransitionValidationVersions,
    DriveAbciValidationVersions,
};

/// Drive ABCI validation versions 12, introduced in protocol version 16 with the emergency
/// switches. Differs from v11 in:
///
/// - `validate_emergency_switches`, `Some(0)` rather than `None`: a state transition that a
///   paused or switched-off emergency switch gates is refused without a fee, in check tx and
///   in a block.
/// - the masternode vote `transform_into_action`, 2 rather than 1: an evonode's flip of an
///   emergency switch is transformed, and held to the rules of a flip (the voter is an evonode
///   that is not banned, the switch exists and is not off, the flip changes, the change limit
///   is not passed, and a flip is not withdrawn during a pause). A vote of either other kind
///   transforms through version 1, unchanged.
/// - the identity update `state`, 2 rather than 1: an added key of a type that is not unique
///   (a hash key, an ML_KEM_768 or an ML_KEM_1024 key) whose data the identity already holds
///   under another key id is refused with a fee (`DuplicatedIdentityPublicKeyStateError`,
///   40206). Drive lists an identity once under such a key's hash and cannot write it twice.
/// - `sha256_block_count`, 1 rather than 0: a hash is charged for the whole SHA-256 blocks of
///   its full length, where version 0 narrowed the length to 16 bits first. The count is the
///   same for every length up to 65,535 bytes. Past it version 0 counted a fraction of the
///   blocks, or none: a transition is held within 16 bits, but a stored document a moderator's
///   deletion or restore hashes is not.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V12: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        state_transitions: DriveAbciStateTransitionValidationVersions {
            identity_update_state_transition: DriveAbciStateTransitionValidationVersion {
                state: 2,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .identity_update_state_transition
            },
            masternode_vote_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 2,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .masternode_vote_state_transition
            },
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V11.state_transitions
        },
        validate_emergency_switches: Some(0),
        sha256_block_count: 1,
        ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
    };
