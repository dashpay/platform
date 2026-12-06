use crate::version::drive_versions::drive_token_method_versions::v3::DRIVE_TOKEN_METHOD_VERSIONS_V3;
use crate::version::drive_versions::drive_token_method_versions::DriveTokenMethodVersions;

/// Identical to [`super::v3::DRIVE_TOKEN_METHOD_VERSIONS_V3`] except
/// `settle_random_token_amounts`, `None` before, pays out the random token transfers and mints
/// of a block (protocol version 17), out of the token marketplace escrow V3 brought.
pub const DRIVE_TOKEN_METHOD_VERSIONS_V4: DriveTokenMethodVersions = DriveTokenMethodVersions {
    settle_random_token_amounts: Some(0), // changed: random token amounts are settled
    ..DRIVE_TOKEN_METHOD_VERSIONS_V3
};
