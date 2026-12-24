use crate::version::drive_versions::drive_document_method_versions::DriveDocumentMethodVersions;
use crate::version::drive_versions::drive_token_method_versions::v4::DRIVE_TOKEN_METHOD_VERSIONS_V4;
use crate::version::drive_versions::{DriveMethodVersions, DriveVersion};
use crate::version::mocks::v6_test::TEST_PLATFORM_V6;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;

pub const TEST_PROTOCOL_VERSION_9: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 9;

/// [`TEST_PLATFORM_V6`], which has the token marketplace, with random values drawn and random
/// token amounts settled. No network runs this version: random token amounts are reserved in the
/// marketplace's escrow, which no protocol version of this release creates, so this mock is
/// what exercises them. The slots:
/// - `draw_random_document_properties` `Some(0)`;
/// - `DRIVE_TOKEN_METHOD_VERSIONS_V4`: `settle_random_token_amounts` `Some(0)`.
pub const TEST_PLATFORM_V9: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_9,
    drive: DriveVersion {
        methods: DriveMethodVersions {
            document: DriveDocumentMethodVersions {
                draw_random_document_properties: Some(0),
                ..TEST_PLATFORM_V6.drive.methods.document
            },
            token: DRIVE_TOKEN_METHOD_VERSIONS_V4,
            ..TEST_PLATFORM_V6.drive.methods
        },
        ..TEST_PLATFORM_V6.drive
    },
    ..TEST_PLATFORM_V6
};
