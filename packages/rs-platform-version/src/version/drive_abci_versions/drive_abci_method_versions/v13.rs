use super::v12::DRIVE_ABCI_METHOD_VERSIONS_V12;
use super::{DriveAbciEpochMethodVersions, DriveAbciMethodVersions};

/// Drive ABCI method versions 13, introduced in protocol version 18, whose blocks are ordered
/// before they run. Differs from v12 in:
///
/// - `epoch.gather_epoch_info` 1: the epoch of a block follows from the time of the block three
///   heights below, so that it is known when the block is ordered. The protocol version changes
///   with the first block of an epoch as before, and so three blocks later than by the time.
/// - `epoch.record_block_time` `Some(0)`: every block records its time for that.
pub const DRIVE_ABCI_METHOD_VERSIONS_V13: DriveAbciMethodVersions = DriveAbciMethodVersions {
    epoch: DriveAbciEpochMethodVersions {
        gather_epoch_info: 1,
        record_block_time: Some(0),
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.epoch
    },
    ..DRIVE_ABCI_METHOD_VERSIONS_V12
};
