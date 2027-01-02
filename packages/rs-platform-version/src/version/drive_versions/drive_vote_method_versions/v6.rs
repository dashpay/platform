use crate::version::drive_versions::drive_vote_method_versions::v5::DRIVE_VOTE_METHOD_VERSIONS_V5;
use crate::version::drive_versions::drive_vote_method_versions::{
    DriveVoteInsertMethodVersions, DriveVoteMethodVersions,
};

/// Drive vote method versions 6. Introduced in protocol version 17 with smart contracts:
/// `insert.register_identity_vote` 3 registers a vote in a poll about a contract, and hands any
/// other vote to version 2, unchanged.
///
/// Everything else matches `DRIVE_VOTE_METHOD_VERSIONS_V5`.
pub const DRIVE_VOTE_METHOD_VERSIONS_V6: DriveVoteMethodVersions = DriveVoteMethodVersions {
    insert: DriveVoteInsertMethodVersions {
        register_identity_vote: 3,
    },
    ..DRIVE_VOTE_METHOD_VERSIONS_V5
};
