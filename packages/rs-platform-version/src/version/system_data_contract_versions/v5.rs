use crate::version::system_data_contract_versions::v4::SYSTEM_DATA_CONTRACT_VERSIONS_V4;
use crate::version::system_data_contract_versions::SystemDataContractVersions;

// The token market contract v1 (token_market: 1), whose `ask` and `bid` types hold the open
// orders of the token marketplace. The marketplace starts with protocol version 17
// (`TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`), and no protocol version selects this table
// yet: the mock version `TEST_PLATFORM_V6` does. Every other contract is as
// `SYSTEM_DATA_CONTRACT_VERSIONS_V4` has it.
pub const SYSTEM_DATA_CONTRACT_VERSIONS_V5: SystemDataContractVersions =
    SystemDataContractVersions {
        token_market: 1,
        ..SYSTEM_DATA_CONTRACT_VERSIONS_V4
    };
