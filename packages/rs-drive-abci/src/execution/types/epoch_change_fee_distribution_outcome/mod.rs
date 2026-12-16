use crate::execution::types::storage_fee_distribution_outcome::v0::StorageFeeDistributionOutcome;
use dpp::fee::Credits;
use std::fmt;

/// The two independent distributions at the start of an epoch.
pub struct EpochChangeFeeDistributionOutcome {
    /// Storage fees and refunds.
    pub storage: StorageFeeDistributionOutcome,
    /// Archive fees, including any shares recovered from skipped epochs.
    pub archive: ArchiveFeeDistributionOutcome,
}

impl Default for EpochChangeFeeDistributionOutcome {
    fn default() -> Self {
        Self {
            storage: StorageFeeDistributionOutcome {
                total_distributed_storage_fees: 0,
                leftovers: 0,
                refunded_epochs_count: 0,
            },
            archive: ArchiveFeeDistributionOutcome::default(),
        }
    }
}

impl fmt::Debug for EpochChangeFeeDistributionOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EpochChangeFeeDistributionOutcome")
            .field(
                "total_distributed_storage_fees",
                &self.storage.total_distributed_storage_fees,
            )
            .field("storage_leftovers", &self.storage.leftovers)
            .field("refunded_epochs_count", &self.storage.refunded_epochs_count)
            .field("archive", &self.archive)
            .finish()
    }
}

/// Archive fees spread or retained at an epoch change.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveFeeDistributionOutcome {
    /// The aggregate before the change plus recycled shares.
    pub total_distributed_archive_fees: Credits,
    /// Rounding remainder kept in the aggregate.
    pub leftovers: Credits,
    /// Shares reclaimed from epochs that had no blocks and cannot be paid.
    pub recycled_from_skipped_epochs: Credits,
}
