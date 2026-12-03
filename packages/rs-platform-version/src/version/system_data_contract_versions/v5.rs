use crate::version::system_data_contract_versions::v4::SYSTEM_DATA_CONTRACT_VERSIONS_V4;
use crate::version::system_data_contract_versions::SystemDataContractVersions;

// PROTOCOL_VERSION_16: the token market contract v1 (token_market: 1), whose `ask` and `bid`
// types hold the open orders of the token marketplace. It is registered at genesis from
// protocol version 16 and written to state, without storage flags, by the upgrade to it.
// Withdrawals v3 stores the frozen outputs of registered payout withdrawals.
// All other contract versions are inherited from `SYSTEM_DATA_CONTRACT_VERSIONS_V4`.
pub const SYSTEM_DATA_CONTRACT_VERSIONS_V5: SystemDataContractVersions =
    SystemDataContractVersions {
        token_market: 1,
        withdrawals: 3,
        ..SYSTEM_DATA_CONTRACT_VERSIONS_V4
    };
