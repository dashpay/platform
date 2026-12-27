use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::drive_versions::{
    DriveMethodVersions, DrivePlatformStateMethodVersions, DriveVersion,
};

/// Drive version 12, introduced in protocol v17. Differs from v11 in:
///
/// * **Reduced platform state** (protocol v17 note 1):
///   `platform_state.store_reduced_platform_state_bytes` and
///   `platform_state.fetch_reduced_platform_state_bytes` are `Some(0)` rather than `None`.
///   They write and read the item `reduced_saved_state` of the Misc tree, which state sync
///   replicates with the rest of the tree.
pub const DRIVE_VERSION_V12: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        platform_state: DrivePlatformStateMethodVersions {
            fetch_reduced_platform_state_bytes: Some(0), // changed in v12: the reduced platform state exists
            store_reduced_platform_state_bytes: Some(0), // changed in v12: the reduced platform state exists
            ..DRIVE_VERSION_V11.methods.platform_state
        },
        ..DRIVE_VERSION_V11.methods
    },
    ..DRIVE_VERSION_V11
};
