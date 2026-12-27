use super::v3::DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V3;
use super::DriveAbciWithdrawalConstants;

/// Withdrawal constants of protocol version 18, whose blocks come several times a second.
/// Differs from [`DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V3`] in:
///
/// * `pooling_interval_ms`: up to 4 withdrawals are pooled in 6 seconds and not in every block.
///   Platform takes in 100 completed ones with each Core block, which comes every 2.5 minutes. More
///   of them would only pile up between the two, where they lower the limit for everybody.
/// * `core_blocks_scanned_per_block_limit` 4: a block asks Dash Core for few blocks at a time.
pub const DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V4: DriveAbciWithdrawalConstants =
    DriveAbciWithdrawalConstants {
        pooling_interval_ms: 6_000,
        core_blocks_scanned_per_block_limit: 4,
        ..DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V3
    };
