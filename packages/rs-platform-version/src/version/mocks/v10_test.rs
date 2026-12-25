use crate::version::drive_abci_versions::drive_abci_method_versions::{
    DriveAbciMethodVersions, DriveAbciProtocolUpgradeMethodVersions,
};
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::v17::PLATFORM_V17;
use crate::version::PlatformVersion;

pub const TEST_PROTOCOL_VERSION_10: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 10;

/// Protocol version 17 whose activation always fails: no generation of
/// `perform_events_on_first_block_of_protocol_change` has the number it selects. The block that
/// changes to it shows what ran before its events.
pub const TEST_PLATFORM_V10: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_10,
    drive_abci: DriveAbciVersion {
        methods: DriveAbciMethodVersions {
            protocol_upgrade: DriveAbciProtocolUpgradeMethodVersions {
                perform_events_on_first_block_of_protocol_change: Some(u16::MAX),
                ..PLATFORM_V17.drive_abci.methods.protocol_upgrade
            },
            ..PLATFORM_V17.drive_abci.methods
        },
        ..PLATFORM_V17.drive_abci
    },
    ..PLATFORM_V17
};
