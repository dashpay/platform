use crate::version::drive_versions::drive_verify_method_versions::v4::DRIVE_VERIFY_METHOD_VERSIONS_V4;
use crate::version::drive_versions::drive_verify_method_versions::{
    DriveVerifyMethodVersions, DriveVerifyVoteMethodVersions,
};

/// Version 5 of the Drive verify method versions, introduced in protocol version 16 with the
/// emergency switches: `voting.verify_emergency_switch_statuses_proof`,
/// `voting.verify_emergency_switch_flips_proof` and
/// `voting.verify_masternode_emergency_switch_vote` are `Some(0)` (`None`, not active, in every
/// earlier table). Everything else matches `DRIVE_VERIFY_METHOD_VERSIONS_V4`.
pub const DRIVE_VERIFY_METHOD_VERSIONS_V5: DriveVerifyMethodVersions = DriveVerifyMethodVersions {
    masternode_payout_policy: Some(0),
    voting: DriveVerifyVoteMethodVersions {
        verify_emergency_switch_statuses_proof: Some(0),
        verify_emergency_switch_flips_proof: Some(0),
        verify_masternode_emergency_switch_vote: Some(0),
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.voting
    },
    ..DRIVE_VERIFY_METHOD_VERSIONS_V4
};
