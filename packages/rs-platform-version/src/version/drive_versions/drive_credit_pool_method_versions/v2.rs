use super::v1::CREDIT_POOL_METHOD_VERSIONS_V1;
use super::{
    DriveCreditPoolArchiveFeeDistributionPoolMethodVersions, DriveCreditPoolEpochsMethodVersions,
    DriveCreditPoolMethodVersions,
};

/// Protocol version 16 counts archive fees and excludes root pool items from epoch reads and
/// from proofs of finalized epochs. `get_epochs_infos` 1 also lists a descending request newest
/// first, where generation 0 lists every request oldest first. `prove_epochs_infos` stays 0:
/// released clients verify `getEpochsInfo` proofs with the query of that generation, at whatever
/// protocol version the network runs, and refuse many proofs made with another one.
pub const CREDIT_POOL_METHOD_VERSIONS_V2: DriveCreditPoolMethodVersions =
    DriveCreditPoolMethodVersions {
        add_update_epoch_storage_fee_pools_sequence_operations: 1,
        archive_fee_distribution_pool: DriveCreditPoolArchiveFeeDistributionPoolMethodVersions {
            get_archive_fees_from_distribution_pool: Some(0),
        },
        epochs: DriveCreditPoolEpochsMethodVersions {
            get_epoch_archive_credits_for_distribution: Some(0),
            fetch_epoch_archive_fee_items: Some(0),
            add_update_epoch_archive_fee_pools_operations: Some(0),
            get_epochs_infos: 1,
            get_first_epoch_start_block_info_between_epochs: 1,
            get_finalized_epoch_infos: 1,
            prove_finalized_epoch_infos: 1,
            get_epochs_protocol_versions: 1,
            get_epoch_total_credits_for_distribution: 1,
            ..CREDIT_POOL_METHOD_VERSIONS_V1.epochs
        },
        ..CREDIT_POOL_METHOD_VERSIONS_V1
    };
