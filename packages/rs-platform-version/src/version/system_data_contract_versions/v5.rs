use crate::version::system_data_contract_versions::v4::SYSTEM_DATA_CONTRACT_VERSIONS_V4;
use crate::version::system_data_contract_versions::SystemDataContractVersions;

// PROTOCOL_VERSION_16: the DashPay contract v4, whose `profile` publishes a post-quantum
// Platform address. From this protocol version no state transition credits a `P2pkh` or a
// `P2sh` Platform address, the two types the `platformPaymentAddress` of DashPay v3 holds.
// In v4 `platformPaymentAddress` is a new property of 33 bytes, a `P2pqkh` or a `P2pqsh`
// address in storage form, and the property v3 has under that name keeps its position and
// its 21 bytes as `legacyPlatformPaymentAddress`, which a stored profile reads back under
// and no create or replace may carry. `SYSTEM_DATA_CONTRACT_VERSIONS_V4` (dashpay: 3)
// remains for PROTOCOL_VERSION_15 chain replay. Every other contract is as it has it.
pub const SYSTEM_DATA_CONTRACT_VERSIONS_V5: SystemDataContractVersions =
    SystemDataContractVersions {
        dashpay: 4,
        ..SYSTEM_DATA_CONTRACT_VERSIONS_V4
    };
