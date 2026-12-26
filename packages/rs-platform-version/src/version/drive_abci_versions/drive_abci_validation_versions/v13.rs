use super::v12::DRIVE_ABCI_VALIDATION_VERSIONS_V12;
use super::{DriveAbciValidationConstants, DriveAbciValidationVersions};

/// Drive ABCI validation versions 13, introduced in protocol version 18, whose blocks come twice a
/// second. Differs from v12 in:
///
/// - `event_constants.block_mark_interval_ms` and `block_mark_retention_ms`: Drive marks the first
///   block of each ten minutes, for two days.
/// - `event_constants.shielded_anchor_pruning_interval` 0: a pool is looked at when it changes.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V13: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        event_constants: DriveAbciValidationConstants {
            shielded_anchor_pruning_interval: 0,
            block_mark_interval_ms: 600_000,
            block_mark_retention_ms: 172_800_000,
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V12.event_constants
        },
        ..DRIVE_ABCI_VALIDATION_VERSIONS_V12
    };
