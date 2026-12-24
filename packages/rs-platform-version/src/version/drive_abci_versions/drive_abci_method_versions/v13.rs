use super::v12::DRIVE_ABCI_METHOD_VERSIONS_V12;
use super::{DriveAbciBlockEndMethodVersions, DriveAbciMethodVersions};

/// Introduced in protocol version 17. Differs from v12 in:
/// - `block_end.apply_random_beacon` is `Some(0)`: a block collects the documents it creates
///   and its random token transfers and mints, and `Platform::apply_random_beacon` draws
///   their values from the block's random beacon. Nothing hands a block its beacon yet, so
///   nothing calls the step, and no protocol version admits a random request (v17 note 3).
pub const DRIVE_ABCI_METHOD_VERSIONS_V13: DriveAbciMethodVersions = DriveAbciMethodVersions {
    block_end: DriveAbciBlockEndMethodVersions {
        apply_random_beacon: Some(0), // changed: the block's random beacon is applied
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.block_end
    },
    ..DRIVE_ABCI_METHOD_VERSIONS_V12
};
