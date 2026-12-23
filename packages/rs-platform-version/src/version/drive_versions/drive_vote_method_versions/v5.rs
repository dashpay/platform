use crate::version::drive_versions::drive_vote_method_versions::v4::DRIVE_VOTE_METHOD_VERSIONS_V4;
use crate::version::drive_versions::drive_vote_method_versions::{
    DriveVoteCleanupMethodVersions, DriveVoteEmergencySwitchMethodVersions,
    DriveVoteInsertMethodVersions, DriveVoteMethodVersions,
};

/// Drive vote method versions 5. Introduced in protocol version 16 with the emergency
/// switches:
///
/// * `insert.register_identity_vote` 2 registers an evonode's flip of an emergency switch, and
///   hands a vote of either other kind to version 1, unchanged.
/// * `cleanup.remove_all_votes_given_by_identities` 2 also removes the flips of a masternode
///   that left the list.
/// * every `emergency_switch` method is `Some(0)`: flips and statuses are stored and read from
///   this version (`None`, not active, in every earlier table).
///
/// Everything else matches `DRIVE_VOTE_METHOD_VERSIONS_V4`.
pub const DRIVE_VOTE_METHOD_VERSIONS_V5: DriveVoteMethodVersions = DriveVoteMethodVersions {
    insert: DriveVoteInsertMethodVersions {
        register_identity_vote: 2,
    },
    cleanup: DriveVoteCleanupMethodVersions {
        remove_all_votes_given_by_identities: 2,
        ..DRIVE_VOTE_METHOD_VERSIONS_V4.cleanup
    },
    emergency_switch: DriveVoteEmergencySwitchMethodVersions {
        register_emergency_switch_flip: Some(0),
        fetch_emergency_switch_flip: Some(0),
        fetch_emergency_switch_flips: Some(0),
        prove_emergency_switch_flips: Some(0),
        fetch_emergency_switch_statuses: Some(0),
        prove_emergency_switch_statuses: Some(0),
        store_emergency_switch_status: Some(0),
        remove_emergency_switch_flips_given_by_identities: Some(0),
    },
    ..DRIVE_VOTE_METHOD_VERSIONS_V4
};
