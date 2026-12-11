use crate::version::drive_versions::drive_verify_method_versions::v4::DRIVE_VERIFY_METHOD_VERSIONS_V4;
use crate::version::drive_versions::drive_verify_method_versions::{
    DriveVerifyAddressFundsMethodVersions, DriveVerifyIdentityMethodVersions,
    DriveVerifyMethodVersions, DriveVerifyVoteMethodVersions,
};

/// Version 5 of the Drive verify method versions, introduced in protocol version 16 with the
/// emergency switches: `voting.verify_emergency_switch_statuses_proof`,
/// `voting.verify_emergency_switch_flips_proof` and
/// `voting.verify_masternode_emergency_switch_vote` are `Some(0)` (`None`, not active, in every
/// earlier table), and with post-quantum platform addresses:
/// `address_funds.verify_address_public_keys` is `Some(0)` (`None` in every earlier table),
/// and with the keys an identity request selects: `identity.verify_identity_with_keys` is
/// `Some(0)` (`None` in every earlier table).
/// Everything else matches `DRIVE_VERIFY_METHOD_VERSIONS_V4`.
pub const DRIVE_VERIFY_METHOD_VERSIONS_V5: DriveVerifyMethodVersions = DriveVerifyMethodVersions {
    identity: DriveVerifyIdentityMethodVersions {
        verify_identity_with_keys: Some(0),
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.identity
    },
    voting: DriveVerifyVoteMethodVersions {
        verify_emergency_switch_statuses_proof: Some(0),
        verify_emergency_switch_flips_proof: Some(0),
        verify_masternode_emergency_switch_vote: Some(0),
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.voting
    },
    address_funds: DriveVerifyAddressFundsMethodVersions {
        verify_address_public_keys: Some(0),
        ..DRIVE_VERIFY_METHOD_VERSIONS_V4.address_funds
    },
    ..DRIVE_VERIFY_METHOD_VERSIONS_V4
};
