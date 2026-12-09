use super::v3::DRIVE_ABCI_QUERY_VERSIONS_V3;
use super::{DriveAbciQueryIdentityVersions, DriveAbciQueryVersions};
use versioned_feature_core::FeatureVersionBounds;

/// Registered masternode payout policy queries from protocol version 16.
pub const DRIVE_ABCI_QUERY_VERSIONS_V4: DriveAbciQueryVersions = DriveAbciQueryVersions {
    identity_based_queries: DriveAbciQueryIdentityVersions {
        masternode_payout_policy: Some(FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        }),
        ..DRIVE_ABCI_QUERY_VERSIONS_V3.identity_based_queries
    },
    ..DRIVE_ABCI_QUERY_VERSIONS_V3
};
