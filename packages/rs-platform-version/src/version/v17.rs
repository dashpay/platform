use crate::version::drive_abci_versions::drive_abci_method_versions::v13::DRIVE_ABCI_METHOD_VERSIONS_V13;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v12::DRIVE_VERSION_V12;
use crate::version::protocol_version::PlatformVersion;
use crate::version::v16::PLATFORM_V16;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_17: ProtocolVersion = 17;

/// Introduced as the activation gate for the consensus changes of the 5.3 line.
///
/// Every table this version does not name is protocol version 16's (`..PLATFORM_V16`), so a
/// change made in place to an unreleased protocol version 16 table reaches this version too.
/// Each change that needs this gate lands in its own follow-up, adds a numbered note here and
/// names the table it bumps in `PLATFORM_V17` with a `// changed:` comment.
///
/// v17 hosts these consensus changes:
///
/// 1. **State sync: the reduced platform state**. A node restored from an ABCI snapshot gets
///    GroveDB's replicated trees and nothing else. The platform state and the consensus
///    parameter record live in GroveDB aux storage, which a snapshot does not carry.
///    `run_block_proposal` 2 (`DRIVE_ABCI_METHOD_VERSIONS_V13`) writes, in every block and
///    before the root hash, the item `reduced_saved_state` of the Misc tree
///    (`DRIVE_VERSION_V12`): the part of the platform state that cannot be derived from Dash
///    Core (header-fixed block info, protocol versions, validator set quorum hashes and their
///    order, previous fee versions, superseded lock quorums) and the consensus parameter
///    record in force after the block, as the protobuf bytes the aux record holds. To have
///    both before the root hash, generation 2 computes the validator set update and the
///    consensus parameter update before it, where generations 0 and 1 leave the first to
///    after the root hash and the second to the handlers. The update Tenderdash receives is
///    the one this computation returns. The round, the app hash, the block id hash and the
///    signature stay out of the item, so every round of a height gives the same app hash.
///    The first block of this version already writes the item, and a chain born at this
///    version writes it from its first block. Protocol version 16 and earlier select
///    `run_block_proposal` 1 or 0 and leave both reduced state methods `None`, so they
///    write nothing and their app hashes are unchanged.
pub const PLATFORM_V17: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_17,
    drive: DRIVE_VERSION_V12, // changed: the reduced platform state's store and fetch are Some(0) (note 1)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V13, // changed: run_block_proposal 2 writes the reduced platform state, with the consensus parameter record, before the root hash (note 1)
        ..PLATFORM_V16.drive_abci
    },
    ..PLATFORM_V16
};

#[cfg(test)]
mod tests {
    use crate::version::{PlatformVersion, PLATFORM_VERSIONS};

    /// A block of an earlier version must neither write the reduced platform state nor be
    /// able to: its tables hold no method for it.
    #[test]
    fn should_select_the_reduced_platform_state_from_protocol_version_17() {
        for version in PLATFORM_VERSIONS.iter().filter(|v| v.protocol_version < 17) {
            let storage = &version.drive_abci.methods.platform_state_storage;
            assert_eq!(storage.store_reduced_platform_state, None);
            assert_eq!(storage.fetch_reduced_platform_state, None);
            let drive = &version.drive.methods.platform_state;
            assert_eq!(drive.store_reduced_platform_state_bytes, None);
            assert_eq!(drive.fetch_reduced_platform_state_bytes, None);
            assert!(version.drive_abci.methods.engine.run_block_proposal < 2);
        }
        let version = PlatformVersion::latest();
        let storage = &version.drive_abci.methods.platform_state_storage;
        assert_eq!(storage.store_reduced_platform_state, Some(0));
        assert_eq!(storage.fetch_reduced_platform_state, Some(0));
        let drive = &version.drive.methods.platform_state;
        assert_eq!(drive.store_reduced_platform_state_bytes, Some(0));
        assert_eq!(drive.fetch_reduced_platform_state_bytes, Some(0));
        assert_eq!(version.drive_abci.methods.engine.run_block_proposal, 2);
    }
}
