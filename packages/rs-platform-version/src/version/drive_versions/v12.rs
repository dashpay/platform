use crate::version::drive_versions::drive_document_method_versions::{
    DriveDocumentMethodVersions, DriveDocumentTimeRangeTtlMethodVersions,
};
use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::drive_versions::{
    DriveMethodVersions, DrivePlatformSystemMethodVersions, DriveVersion,
};

/// Drive version 12, introduced in protocol v17:
///
/// * **Properties drawn at random** (protocol v17 note 1): `draw_random_document_properties`
///   0 fills the `sys.random` properties of the documents a block created from the block's
///   random seed and prices what a create prepays for them; `None` in every earlier Drive
///   version.
/// * **Pending random requests** (protocol v17 note 2): `platform_system`'s
///   `store_pending_random_requests`, `fetch_pending_random_requests` and
///   `delete_pending_random_requests` 0 keep the documents a block created with values to draw,
///   in one item of `Misc`, until the next block draws them; `None` in every earlier Drive
///   version.
/// * **Indexes that share a window** (protocol v17 note 3): the `time_range_ttl` slot
///   `share_operations_between_updated_indexes` 0 lets the indexes of a changed document over
///   windows that expire see each other's operations; `None` in every earlier Drive version.
///
/// Everything else matches `DRIVE_VERSION_V11`.
pub const DRIVE_VERSION_V12: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        document: DriveDocumentMethodVersions {
            draw_random_document_properties: Some(0), // changed in v12: sys.random properties are drawn
            time_range_ttl: DriveDocumentTimeRangeTtlMethodVersions {
                share_operations_between_updated_indexes: Some(0), // changed in v12: indexes that share a window see each other's operations
                ..DRIVE_VERSION_V11.methods.document.time_range_ttl
            },
            ..DRIVE_VERSION_V11.methods.document
        },
        platform_system: DrivePlatformSystemMethodVersions {
            store_pending_random_requests: Some(0), // changed in v12: the next block draws what a block asks for
            fetch_pending_random_requests: Some(0), // changed in v12: the next block draws what a block asks for
            delete_pending_random_requests: Some(0), // changed in v12: the next block draws what a block asks for
            ..DRIVE_VERSION_V11.methods.platform_system
        },
        ..DRIVE_VERSION_V11.methods
    },
    ..DRIVE_VERSION_V11
};
