use crate::version::drive_abci_versions::drive_abci_method_versions::{
    DriveAbciMethodVersions, DriveAbciProtocolUpgradeMethodVersions,
};
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::v18::PLATFORM_V18;
use crate::version::PlatformVersion;

pub const TEST_PROTOCOL_VERSION_12: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 12;

/// Protocol version 18 whose activation always fails: no generation of
/// `perform_events_on_first_block_of_protocol_change` has the number it selects. The block that
/// changes to it shows what ran before its events.
pub const TEST_PLATFORM_V12: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_12,
    drive_abci: DriveAbciVersion {
        methods: DriveAbciMethodVersions {
            protocol_upgrade: DriveAbciProtocolUpgradeMethodVersions {
                perform_events_on_first_block_of_protocol_change: Some(u16::MAX),
                ..PLATFORM_V18.drive_abci.methods.protocol_upgrade
            },
            ..PLATFORM_V18.drive_abci.methods
        },
        ..PLATFORM_V18.drive_abci
    },
    ..PLATFORM_V18
};
