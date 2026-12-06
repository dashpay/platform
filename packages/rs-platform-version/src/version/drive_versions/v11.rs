use crate::version::drive_versions::drive_contract_method_versions::{
    DriveContractApplyMethodVersions, DriveContractMethodVersions,
};
use crate::version::drive_versions::drive_verify_method_versions::v5::DRIVE_VERIFY_METHOD_VERSIONS_V5;
use crate::version::drive_versions::drive_vote_method_versions::v5::DRIVE_VOTE_METHOD_VERSIONS_V5;
use crate::version::drive_versions::v10::DRIVE_VERSION_V10;
use crate::version::drive_versions::{
    DriveInitializationMethodVersions, DriveMethodVersions, DriveVersion,
};

/// Drive version 11, introduced in protocol v16:
///
/// * **Emergency switches** (protocol v16 note 2): `create_initial_state_structure` 5 creates
///   the emergency switches branch of the votes tree at genesis, and the vote and verify method
///   tables know a flip and a status.
/// * **Contracts stored as typed definitions**: from protocol v16 a contract held as typed
///   definitions is stored in format version 3, its typed definitions alone, with no compiled
///   document type, and one held as JSON schemas in format version 2, as before.
///   `apply_contract_with_serialization` 2 writes nothing for a contract applied again at its
///   own version that is the stored contract in the form both are held in: two held as
///   definitions when their typed definitions and other fields are the same, where
///   generation 1 compared the two in format version 1, which writes every schema back, and
///   two held as schemas when they are the same in format version 1, as in generation 1. A
///   contract applied in the other form than the stored one is held in counts as changed, and
///   goes through the rules of an update as any changed contract does: it is written in the
///   form it is held in, unless the stored contract is read-only, which an update refuses to
///   change (`UpdatingReadOnlyImmutableContract`), so that one stays stored as it was.
///
/// Everything else matches `DRIVE_VERSION_V10`.
pub const DRIVE_VERSION_V11: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        initialization: DriveInitializationMethodVersions {
            create_initial_state_structure: 5, // changed in v11: the emergency switches branch of the votes tree
        },
        vote: DRIVE_VOTE_METHOD_VERSIONS_V5, // changed in v11: the emergency switches' flips and statuses; register_identity_vote 2 and remove_all_votes_given_by_identities 2 know a flip
        verify: DRIVE_VERIFY_METHOD_VERSIONS_V5, // changed in v11: the emergency switch status and flip proof verifiers
        contract: DriveContractMethodVersions {
            apply: DriveContractApplyMethodVersions {
                apply_contract_with_serialization: 2, // changed in v11: an unchanged contract is told by its typed definitions
                ..DRIVE_VERSION_V10.methods.contract.apply
            },
            ..DRIVE_VERSION_V10.methods.contract
        },
        ..DRIVE_VERSION_V10.methods
    },
    ..DRIVE_VERSION_V10
};
