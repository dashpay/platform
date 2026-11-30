use crate::version::dpp_versions::dpp_contract_versions::v8::CONTRACT_VERSIONS_V8;
use crate::version::dpp_versions::dpp_validation_versions::v7::DPP_VALIDATION_VERSIONS_V7;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_validation_versions::v13::DRIVE_ABCI_VALIDATION_VERSIONS_V13;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_limits::v6::SYSTEM_LIMITS_V6;
use crate::version::v16::PLATFORM_V16;

pub const TEST_PROTOCOL_VERSION_5: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 5;

/// Protocol version 16 with the document permission tables: parser generation 5, the native
/// schema check that admits `permissions`, config V3 with shared roles, the compiled document
/// type form that stores permissions, the permission limits and the update checks that freeze
/// them, and the contract create check of role leaves naming another contract. No network runs
/// it: it exercises the permission model where no protocol version selects it.
pub const TEST_PLATFORM_V5: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_5,
    dpp: DPPVersion {
        contract_versions: CONTRACT_VERSIONS_V8,
        validation: DPP_VALIDATION_VERSIONS_V7,
        ..PLATFORM_V16.dpp
    },
    drive_abci: DriveAbciVersion {
        validation_and_processing: DRIVE_ABCI_VALIDATION_VERSIONS_V13,
        ..PLATFORM_V16.drive_abci
    },
    system_limits: SYSTEM_LIMITS_V6,
    ..PLATFORM_V16
};
