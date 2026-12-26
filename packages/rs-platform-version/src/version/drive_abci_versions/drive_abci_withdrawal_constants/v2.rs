use crate::version::drive_abci_versions::drive_abci_withdrawal_constants::DriveAbciWithdrawalConstants;

pub const DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V2: DriveAbciWithdrawalConstants =
    DriveAbciWithdrawalConstants {
        core_expiration_blocks: 48,
        total_credits_history_prune_limit: 0,
        core_blocks_scanned_per_block_limit: 0,
        pooling_interval_ms: 0,
        cleanup_expired_locks_of_withdrawal_amounts_limit: 64,
    };
