use crate::version::drive_abci_versions::drive_abci_method_versions::v13::DRIVE_ABCI_METHOD_VERSIONS_V13;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v12::DRIVE_VERSION_V12;
use crate::version::protocol_version::PlatformVersion;
use crate::version::v17::PLATFORM_V17;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_18: ProtocolVersion = 18;

/// Introduced as the activation gate for blocks that are ordered ahead of their execution.
///
/// Every table this version does not name is protocol version 17's (`..PLATFORM_V17`), so a
/// change made in place to an unreleased protocol version 17 table reaches this version too.
///
/// 1. **The epoch follows the block three heights below**. Validators order a block before the
///    two blocks below it have run, so what holds for a block has to follow from what the third
///    one settled. The epoch of a block is the one that the time of the block three heights
///    below falls into, and never an earlier one than that of the block before it. The protocol
///    version changes with the first block of an epoch, as before: an epoch never has two fee
///    versions. Drive records the times of the last blocks (`DRIVE_VERSION_V12`,
///    `DRIVE_ABCI_METHOD_VERSIONS_V13`).
pub const PLATFORM_V18: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_18,
    drive: DRIVE_VERSION_V12, // changed: the block schedule (note 1)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V13, // changed: gather_epoch_info 1 and record_block_time Some(0) (note 1)
        ..PLATFORM_V17.drive_abci
    },
    ..PLATFORM_V17
};
