use crate::version::system_data_contract_versions::v4::SYSTEM_DATA_CONTRACT_VERSIONS_V4;
use crate::version::system_data_contract_versions::SystemDataContractVersions;

// PROTOCOL_VERSION_16: the DashPay contract v4, whose `profile` publishes a post-quantum
// Platform address and which adds the private `privateContactRequestV2` type: 784-byte entries
// in 256 buckets, keyed by a key exchange between the two identities. From this protocol version no state transition credits a `P2pkh` or a
// `P2sh` Platform address, the two types the `platformPaymentAddress` of DashPay v3 holds.
// v4 adds `postQuantumPlatformPaymentAddress`, 33 bytes, a `P2pqkh` or a `P2pqsh` address in
// storage form, and lets a profile keep or drop the `platformPaymentAddress` it already
// holds, never set one. `SYSTEM_DATA_CONTRACT_VERSIONS_V4` (dashpay: 3) remains for
// PROTOCOL_VERSION_15 chain replay. Every other contract is as it has it.
//
// The key exchange contract (key_exchange: 1) is registered at genesis from protocol version
// 16 and written to state by the upgrade to it: its one document type, `keyExchange`, holds a
// key encapsulation one identity writes to a decryption key of another, the one secret the
// two then share.
//
// The keyword search contract v2 (keyword_search: 2): its documents, the search entries of a
// contract, may leave state, which an update that no longer lists one makes happen, so a
// reference to one is a `deletableDocument` reference. v1 (keyword_search: 1) remains for
// PROTOCOL_VERSION_9 through PROTOCOL_VERSION_15.
pub const SYSTEM_DATA_CONTRACT_VERSIONS_V5: SystemDataContractVersions =
    SystemDataContractVersions {
        dashpay: 4,
        key_exchange: 1,
        keyword_search: 2,
        ..SYSTEM_DATA_CONTRACT_VERSIONS_V4
    };
