use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::drive_versions::{
    DriveMethodVersions, DrivePlatformSystemMethodVersions, DriveVersion,
};

/// Drive version 12, introduced in protocol version 18, whose blocks are ordered before they run.
/// Differs from `DRIVE_VERSION_V11` in:
///
/// * `fetch_block_schedule` and `store_block_schedule` are `Some(0)`: Drive keeps, in `Misc`, what
///   the last blocks settle for the next ones.
/// * `fetch_validator_terms` and `store_validator_terms` are `Some(0)`: beside it are the
///   validators of these blocks, whose list is fixed for the term of their quorum.
pub const DRIVE_VERSION_V12: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        platform_system: DrivePlatformSystemMethodVersions {
            fetch_block_schedule: Some(0),  // changed in v12: the block schedule
            store_block_schedule: Some(0),  // changed in v12: the block schedule
            fetch_validator_terms: Some(0), // changed in v12: the fixed lists of validators
            store_validator_terms: Some(0), // changed in v12: the fixed lists of validators
            ..DRIVE_VERSION_V11.methods.platform_system
        },
        ..DRIVE_VERSION_V11.methods
    },
    ..DRIVE_VERSION_V11
};
