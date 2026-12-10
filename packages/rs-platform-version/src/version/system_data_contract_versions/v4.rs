use crate::version::system_data_contract_versions::SystemDataContractVersions;

// PROTOCOL_VERSION_15: the DPNS contract v3 checks a domain create with schema
// keywords instead of most of its data trigger: generated normalized names, the
// reveal and deletion of the writer's own preorder from an earlier block
// (preorders unsalted, one per owner and name, the first valid one of a name
// chosen), and the new domain's identity record held to its owner. A name's
// owner can delete it (not a contested one) or tombstone it, the new `tombstone`
// type, which keeps the name from being registered again. v3 (dpns: 2) remains
// for PROTOCOL_VERSION_14 chain replay. The token market contract does not exist yet (token_market: 0): the
// token marketplace starts with protocol version 17.
//
// The DashPay contract v3 states the checks of its two data triggers as schema
// keywords: a contact request's `toUserId` refers to an identity other than the
// writer, its two ECDH fields declare their encryption (`encryptedFor`, so each
// is an IV plus whole AES blocks), and a profile's payment addresses start with a
// supported type byte. Every property is stored as DashPay v2 stores it.
// `SYSTEM_DATA_CONTRACT_VERSIONS_V3` (dashpay: 2) remains for PROTOCOL_VERSION_14
// chain replay.
//
// The decision proposals contract (decision_proposals: 1) is registered at
// genesis from protocol version 15 and written to state by the upgrade to it:
// creating a proposal opens a yes/no masternode vote poll on it.
pub const SYSTEM_DATA_CONTRACT_VERSIONS_V4: SystemDataContractVersions =
    SystemDataContractVersions {
        withdrawals: 2,
        dpns: 3,
        dashpay: 3,
        masternode_reward_shares: 1,
        wallet: 1,
        token_history: 2,
        keyword_search: 1,
        document_history: 1,
        app_connect: 1,
        moderation_charters: 1,
        token_market: 0,
        decision_proposals: 1,
        key_exchange: 0,
    };
