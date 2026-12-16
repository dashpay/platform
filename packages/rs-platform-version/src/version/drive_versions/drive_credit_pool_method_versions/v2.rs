use super::v1::CREDIT_POOL_METHOD_VERSIONS_V1;
use super::{
    DriveCreditPoolArchiveFeeDistributionPoolMethodVersions, DriveCreditPoolEpochsMethodVersions,
    DriveCreditPoolMethodVersions,
};

/// Protocol version 16 counts archive fees and excludes root pool items from epoch reads.
pub const CREDIT_POOL_METHOD_VERSIONS_V2: DriveCreditPoolMethodVersions =
    DriveCreditPoolMethodVersions {
        archive_fee_distribution_pool: DriveCreditPoolArchiveFeeDistributionPoolMethodVersions {
            get_archive_fees_from_distribution_pool: Some(0),
        },
        epochs: DriveCreditPoolEpochsMethodVersions {
            get_epoch_archive_credits_for_distribution: Some(0),
            fetch_epoch_archive_fee_items: Some(0),
            add_update_epoch_archive_fee_pools_operations: Some(0),
            get_epochs_infos: 1,
            get_epochs_protocol_versions: 1,
            get_epoch_total_credits_for_distribution: 1,
            ..CREDIT_POOL_METHOD_VERSIONS_V1.epochs
        },
        ..CREDIT_POOL_METHOD_VERSIONS_V1
    };
