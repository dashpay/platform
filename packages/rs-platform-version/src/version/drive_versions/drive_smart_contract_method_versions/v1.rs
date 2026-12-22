use super::DriveSmartContractMethodVersions;

/// No contract has code before protocol version 17.
pub const DRIVE_SMART_CONTRACT_METHOD_VERSIONS_V1: DriveSmartContractMethodVersions =
    DriveSmartContractMethodVersions {
        state: None,
        code: None,
        credits: None,
        receipts: None,
        jobs: None,
        polls: None,
        wipe: None,
    };
