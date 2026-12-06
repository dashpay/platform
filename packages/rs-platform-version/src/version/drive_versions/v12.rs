use crate::version::drive_versions::drive_document_method_versions::DriveDocumentMethodVersions;
use crate::version::drive_versions::drive_token_method_versions::v4::DRIVE_TOKEN_METHOD_VERSIONS_V4;
use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::drive_versions::{DriveMethodVersions, DriveVersion};

/// Drive version 12, introduced in protocol v17:
///
/// * **Properties drawn at random** (protocol v17 note 1): `draw_random_document_properties`
///   0 fills the `sys.random` properties of the documents a block created from the block's
///   random beacon and prices the index entries a create prepays for them; `None` in every
///   earlier Drive version. Nothing calls it while `random_generated_from` refuses the
///   function.
/// * **Token amounts drawn at random** (protocol v17 note 2): `DRIVE_TOKEN_METHOD_VERSIONS_V4`,
///   whose `settle_random_token_amounts` 0 pays out the random token transfers and mints of a
///   block from the block's random beacon, out of the token marketplace escrow their
///   reservations sit in, and prices the history index entries the settlement may create;
///   `None` in every earlier token method table. Nothing calls it while `random_token_amount`
///   keeps the formats inactive.
///
/// Everything else matches `DRIVE_VERSION_V11`.
pub const DRIVE_VERSION_V12: DriveVersion = DriveVersion {
    methods: DriveMethodVersions {
        document: DriveDocumentMethodVersions {
            draw_random_document_properties: Some(0), // changed in v12: sys.random properties are drawn
            ..DRIVE_VERSION_V11.methods.document
        },
        token: DRIVE_TOKEN_METHOD_VERSIONS_V4, // changed in v12: random token amounts are settled
        ..DRIVE_VERSION_V11.methods
    },
    ..DRIVE_VERSION_V11
};
