use crate::version::dpp_versions::dpp_contract_versions::v9::CONTRACT_VERSIONS_V9;
use crate::version::dpp_versions::dpp_voting_versions::v5::VOTING_VERSION_V5;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_method_versions::v13::DRIVE_ABCI_METHOD_VERSIONS_V13;
use crate::version::drive_abci_versions::drive_abci_validation_versions::v13::DRIVE_ABCI_VALIDATION_VERSIONS_V13;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v12::DRIVE_VERSION_V12;
use crate::version::fee::v6::FEE_VERSION6;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_limits::v7::SYSTEM_LIMITS_V7;
use crate::version::v16::PLATFORM_V16;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_17: ProtocolVersion = 17;

/// Introduced as the activation gate for the consensus changes of the 5.3 line.
///
/// Every table this version does not name is protocol version 16's (`..PLATFORM_V16`), so a
/// change made in place to an unreleased protocol version 16 table reaches this version too.
/// Each change that needs this gate adds a numbered note here and names the table it bumps in
/// `PLATFORM_V17` with a `// changed:` comment.
///
/// v17 hosts these consensus changes:
///
/// 1. **Smart contracts**: a data contract can be given code, WebAssembly modules that run in
///    DashVM (`SMART_CONTRACT_INITIAL_PROTOCOL_VERSION`). A contract without code keeps the
///    storage it has.
///    - What a module may consist of, what a call may use and the shares of the evonodes that
///      decide about contracts are in `SystemLimits::smart_contracts` (`SYSTEM_LIMITS_V7`,
///      `None` before). What code costs to admit and to run is in `FEE_VERSION6`; the group is
///      backfilled in every earlier schedule and read by none of them.
///    - The messages a call publishes are committed to in the `data` of its `ExecTxResult`, which
///      stays empty for every other transition.
///    - `DRIVE_VERSION_V12` selects how the code, the credits, the receipts and the scheduled
///      calls of contracts are stored. Genesis creates their root tree
///      (`create_initial_state_structure` 6) and the upgrade to this version inserts it.
///      A contract that keeps its history can be changed more than once in a block, as its code
///      may do that: the block keeps the last revision (`add_contract_to_storage` 2).
///      `apply_drive_operations` 3 knows the new tree's level in the root tree.
///    - The evonodes vote on whether a version is ready (`contract_polls` `Some(0)`,
///      `VOTING_VERSION_V5`). They can also stop the code of every contract at once, with the
///      emergency switch `SmartContracts` (`EmergencySwitch::existing` 1).
///    - `DRIVE_ABCI_VALIDATION_VERSIONS_V13` validates the smart contract state transition and
///      asks a contract's code about the writes to its documents. A document can be transferred
///      to its contract, once that has code that runs, and a contract is paid for a document of
///      its own that somebody buys.
///      `DRIVE_ABCI_METHOD_VERSIONS_V13` runs contracts, and what a block does about them before
///      its state transitions: counting polls, activating versions and running scheduled calls.
/// 2. `CONTRACT_VERSIONS_V9` checks that each value of a document can be stored
///    (`validate_document` 4). Some that the schema admits could not, such as bytes for a list of
///    numbers, and ended as an internal error.
pub const PLATFORM_V17: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_17,
    fee_version: FEE_VERSION6, // changed: what the code of a contract costs to admit and to run (note 1)
    drive: DRIVE_VERSION_V12,  // changed: the storage of smart contracts (note 1)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V13, // changed: running contracts, and what a block does about them (note 1)
        validation_and_processing: DRIVE_ABCI_VALIDATION_VERSIONS_V13, // changed: the smart contract transition, votes about contracts, and what a contract's code says about its documents (note 1)
        ..PLATFORM_V16.drive_abci
    },
    dpp: DPPVersion {
        contract_versions: CONTRACT_VERSIONS_V9, // changed: a document whose values cannot be stored is refused (note 2)
        voting_versions: VOTING_VERSION_V5,      // changed: polls about contracts (note 1)
        ..PLATFORM_V16.dpp
    },
    system_limits: SYSTEM_LIMITS_V7, // changed: the limits of smart contracts (note 1)
    ..PLATFORM_V16
};
