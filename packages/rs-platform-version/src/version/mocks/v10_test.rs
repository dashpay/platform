use crate::version::mocks::{SINGLE_ITEM_PLATFORM_V16, TEST_PROTOCOL_VERSION_SHIFT_BYTES};
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_data_contract_versions::v6::SYSTEM_DATA_CONTRACT_VERSIONS_V6;

pub const TEST_PROTOCOL_VERSION_10: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 10;

/// Single-item protocol version 16 with a contract's fee shares (`config.feeShares`), which no
/// protocol version selects yet. No network runs this version: it exercises the declaration
/// where no protocol version admits it. The slots it changes:
/// - `validate_fee_shares` `Some(0)`: a contract create or update declaring fee shares is
///   active, and the declaration is held to its pure-data rules;
/// - `SYSTEM_DATA_CONTRACT_VERSIONS_V6`: the mock's number is above the token marketplace's
///   initial version, so a chain born at it registers the token market contract at genesis,
///   which needs the contract's definition. Nothing of fee shares reads it.
pub const TEST_PLATFORM_V10: PlatformVersion = {
    let mut version = SINGLE_ITEM_PLATFORM_V16;
    version.protocol_version = TEST_PROTOCOL_VERSION_10;
    version.dpp.contract_versions.methods.validate_fee_shares = Some(0);
    version.system_data_contracts = SYSTEM_DATA_CONTRACT_VERSIONS_V6;
    version
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::feature_initial_protocol_versions::CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION;
    use crate::version::protocol_version::PLATFORM_VERSIONS;

    /// No protocol version a network runs selects fee shares, and the version a refusal names
    /// is above each of them; the mock selects them, and its number is above that version.
    #[test]
    fn should_select_fee_shares_only_in_the_mock() {
        for platform_version in PLATFORM_VERSIONS {
            assert!(
                platform_version
                    .dpp
                    .contract_versions
                    .methods
                    .validate_fee_shares
                    .is_none(),
                "protocol version {} selects fee shares",
                platform_version.protocol_version
            );
            assert!(
                platform_version.protocol_version < CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION
            );
        }
        let mock = &TEST_PLATFORM_V10;
        assert_eq!(
            mock.dpp.contract_versions.methods.validate_fee_shares,
            Some(0)
        );
        assert!(mock.protocol_version >= CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION);
    }
}
