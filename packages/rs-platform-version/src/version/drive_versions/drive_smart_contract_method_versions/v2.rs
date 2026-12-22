use super::DriveSmartContractMethodVersions;

/// Introduced in protocol version 17 with smart contracts.
pub const DRIVE_SMART_CONTRACT_METHOD_VERSIONS_V2: DriveSmartContractMethodVersions =
    DriveSmartContractMethodVersions {
        state: Some(0),
        code: Some(0),
        credits: Some(0),
        receipts: Some(0),
        jobs: Some(0),
        polls: Some(0),
        wipe: Some(0),
    };
