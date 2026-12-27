use super::v12::DRIVE_ABCI_METHOD_VERSIONS_V12;
use super::{
    DriveAbciEngineMethodVersions, DriveAbciMethodVersions,
    DriveAbciPlatformStateStorageMethodVersions,
};

/// Drive ABCI method versions 13, introduced in protocol version 17 with state sync.
/// Differs from v12 in:
///
/// - `engine.run_block_proposal` 2: after the witness checks of generation 1, the block
///   computes its validator set update and its consensus parameter update before the root
///   hash, and writes the reduced platform state into the Misc tree, so the app hash covers
///   it. The reduced state holds the consensus parameter record in force after the block.
/// - `platform_state_storage.store_reduced_platform_state` and
///   `platform_state_storage.fetch_reduced_platform_state`, `Some(0)` rather than `None`:
///   the write above, and the read a node restored from a snapshot rebuilds its platform
///   state from.
pub const DRIVE_ABCI_METHOD_VERSIONS_V13: DriveAbciMethodVersions = DriveAbciMethodVersions {
    engine: DriveAbciEngineMethodVersions {
        run_block_proposal: 2,
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.engine
    },
    platform_state_storage: DriveAbciPlatformStateStorageMethodVersions {
        fetch_reduced_platform_state: Some(0),
        store_reduced_platform_state: Some(0),
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.platform_state_storage
    },
    ..DRIVE_ABCI_METHOD_VERSIONS_V12
};
