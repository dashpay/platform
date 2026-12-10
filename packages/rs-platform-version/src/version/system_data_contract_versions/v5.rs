use crate::version::system_data_contract_versions::v4::SYSTEM_DATA_CONTRACT_VERSIONS_V4;
use crate::version::system_data_contract_versions::SystemDataContractVersions;

// PROTOCOL_VERSION_16: the DashPay contract v4, whose `profile` publishes a post-quantum
// Platform address. From this protocol version no state transition credits a `P2pkh` or a
// `P2sh` Platform address, the two types the `platformPaymentAddress` of DashPay v3 holds.
// v4 adds `postQuantumPlatformPaymentAddress`, 33 bytes, a `P2pqkh` or a `P2pqsh` address in
// storage form, and lets a profile keep or drop the `platformPaymentAddress` it already
// holds, never set one. It also adds the document type `contactRequestV2`, the hybrid contact
// request: `contactRequest` with two more required properties, `kemCiphertext` (1,137 bytes)
// and `senderRecovery` (60 bytes), encrypted under a key from an ML-KEM-768 and ECDH P-384
// key encapsulation in place of the secp256k1 key exchange. `contactRequest` stays in the
// contract, so stored requests stay readable, and takes no new document
// (`creationRestrictionMode` 2). `SYSTEM_DATA_CONTRACT_VERSIONS_V4` (dashpay: 3) remains for
// PROTOCOL_VERSION_15 chain replay. Every other contract is as it has it.
pub const SYSTEM_DATA_CONTRACT_VERSIONS_V5: SystemDataContractVersions =
    SystemDataContractVersions {
        dashpay: 4,
        ..SYSTEM_DATA_CONTRACT_VERSIONS_V4
    };
