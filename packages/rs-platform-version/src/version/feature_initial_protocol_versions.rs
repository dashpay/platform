use crate::version::ProtocolVersion;

pub const ADDRESS_FUNDS_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 11;
pub const SHIELDED_POOL_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 12;
/// `ShieldFromIdentity` (identity balance to shielded pool) activates with protocol version 14.
pub const SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;
/// `IdentityTopUpFromShieldedPool` (shielded pool to an existing identity's balance) activates with
/// protocol version 14.
pub const IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;
/// `IdentityKeyLimitsUpdate` (raising the budget or extending the expiry of an authentication
/// key) activates with protocol version 14.
pub const IDENTITY_KEY_LIMITS_UPDATE_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;
/// `ContractUserModeration` (banning and suspending identities on a moderated data contract)
/// activates with protocol version 14.
pub const CONTRACT_USER_MODERATION_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;

/// The protocol version that introduces document action fees and the `ContractFeeClaim` state
/// transition, which pays out the fee pots they collect in.
pub const CONTRACT_FEE_CLAIM_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;

/// The app-connect system contract is written to state by the upgrade to protocol
/// version 14 and registered at genesis from that version on; below it the contract does
/// not exist and lookups must report it absent.
pub const APP_CONNECT_CONTRACT_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;
/// Token shielded pools (per-token Orchard pools behind `TokenConfigurationV1::has_shielded_pool`,
/// with the batch token transitions that shield, unshield, transfer, mint, burn, claim and
/// purchase into or out of them) activate with protocol version 14.
pub const TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;
/// The first protocol version where a claim into a token pool can state its amount.
pub const TOKEN_CLAIM_TO_POOL_V1_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// The moderation charters system contract is written to state by the upgrade to protocol
/// version 14 and registered at genesis from that version on; below it the contract does not
/// exist and lookups must report it absent.
pub const MODERATION_CHARTERS_CONTRACT_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 14;
/// The token marketplace starts with protocol version 19, the version that brings the
/// transitions placing and filling its orders. From that version on its escrow trees and the
/// token market system contract are created at genesis; below it the contract does not exist and
/// lookups must report it absent. A tradeable token (`marketplaceRules.tradeMode` `Tradeable`,
/// whose holders sell it to each other through escrowed listings and offers) is admitted from
/// the same version: below it a token configuration or a configuration update that makes a token
/// tradeable is refused without a fee. That covers protocol versions 15 to 18, whose software
/// decodes the mode: the stored form of the mode is not final until the order transitions ship,
/// so no contract may store it before then.
/// The notes of protocol versions 15 and 16 name 17, the version that was planned when they were
/// written.
pub const TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 19;
/// The protocol version emergency switches exist from: the first at which an evonode's vote
/// flipping one decodes, and at which a paused or switched-off feature is refused.
pub const EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// Yes/no masternode vote polls activate with protocol version 15: a masternode vote naming one
/// (a `YesNoVote`, or a resource vote on a `YesNoVotePoll`) is not active before it, every
/// yes/no method slot is `None` in the tables before it, and the vote decisions trees are
/// created at genesis from it (and by the upgrade to it).
pub const YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 15;
/// The decision proposals system contract is written to state by the upgrade to protocol
/// version 15 and registered at genesis from that version on; below it the contract does not
/// exist and lookups must report it absent. Creating one of its proposals opens a yes/no vote
/// poll.
pub const DECISION_PROPOSALS_CONTRACT_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 15;
/// The key exchange system contract is written to state by the upgrade to protocol version 16
/// and registered at genesis from that version on; below it the contract does not exist and
/// lookups must report it absent. Its recipient key is of a type that exists from the same
/// version (`ML_KEM_768_ECDH_P384_KEY_INITIAL_PROTOCOL_VERSION`).
pub const KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// A contact request's `encryptedShieldedAddress`, the sender's shielded payment address for
/// the contact, exists from protocol version 15: DashPay v3, which replaces DashPay at that
/// version, adds the property, and below it the network's contact requests have none.
pub const DASHPAY_CONTACT_REQUEST_SHIELDED_ADDRESS_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 15;
/// Private document entries activate with protocol version 15: a
/// `PrivateDocumentCreateFromShieldedPool`, which appends entries to a private document type's
/// store paying from the credit shielded pool, is not active before it, as software that
/// predates it cannot decode one.
pub const PRIVATE_DOCUMENT_CREATE_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 15;
/// ML_DSA_65 identity keys (key type 5, the ML-DSA-65 signature scheme of FIPS 204) exist from
/// protocol version 16: a transition that registers one is not active before it, as software
/// that predates the key type cannot decode one, so no identity holds such a key earlier.
pub const ML_DSA_65_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// ML_KEM_768 and ML_KEM_1024 identity keys (key types 6 and 7, the key encapsulation
/// mechanisms ML-KEM-768 and ML-KEM-1024 of FIPS 203) exist from protocol version 16: a
/// transition that registers one is not active before it, as software that predates the key
/// types cannot decode one, so no identity holds such a key earlier.
pub const ML_KEM_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// SLH_DSA_SHA2_128S identity keys (key type 8, the SLH-DSA-SHA2-128s signature scheme of FIPS
/// 205) exist from protocol version 16: a transition that registers one is not active before
/// it, as software that predates the key type cannot decode one, so no identity holds such a
/// key earlier.
pub const SLH_DSA_SHA2_128S_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// ML_DSA_65_HASH256 identity keys (key type 9, the SHA-256 of an ML-DSA-65 public key) exist
/// from protocol version 16: a transition that registers one is not active before it, as
/// software that predates the key type cannot decode one, so no identity holds such a key
/// earlier.
pub const ML_DSA_65_HASH256_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// ECDSA_P384 identity keys (key type 10, ECDSA on the NIST P-384 curve with SHA-384, FIPS
/// 186-5) exist from protocol version 16: a transition that registers one is not active before
/// it, as software that predates the key type cannot decode one, so no identity holds such a
/// key earlier.
pub const ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// ML_DSA_65_ECDSA_P384 identity keys (key type 11, the ML-DSA-65 and ECDSA P-384 composite of
/// RFC 10073, `id-MLDSA65-ECDSA-P384-SHA512`) exist from protocol version 16: a transition that
/// registers one is not active before it, as software that predates the key type cannot decode
/// one, so no identity holds such a key earlier.
pub const ML_DSA_65_ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// ML_DSA_44 identity keys (key type 12, the ML-DSA-44 signature scheme of FIPS 204, the
/// smaller parameter set beside ML-DSA-65) exist from protocol version 16: a transition that
/// registers one is not active before it, as software that predates the key type cannot decode
/// one, so no identity holds such a key earlier.
pub const ML_DSA_44_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// ML_KEM_768_ECDH_P384 identity keys (key type 13, the ML-KEM-768 and ECDH P-384 composite key
/// encapsulation mechanism `id-MLKEM768-ECDH-P384-SHA3-256` of the IETF Composite ML-KEM
/// specification) exist from protocol version 16: a transition that registers one is not active
/// before it, as software that predates the key type cannot decode one, so no identity holds
/// such a key earlier.
pub const ML_KEM_768_ECDH_P384_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// ML_DSA_65_ECDSA_P384_HASH256 identity keys (key type 14, the SHA-256 of an
/// ML_DSA_65_ECDSA_P384 public key) exist from protocol version 16: a transition that registers
/// one is not active before it, as software that predates the key type cannot decode one, so no
/// identity holds such a key earlier.
pub const ML_DSA_65_ECDSA_P384_HASH256_KEY_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// Contract create and update transitions carry a contract's document types as typed
/// definitions (format version 3 of a contract) from protocol version 16, and their JSON
/// schemas (format versions 0 and 1) only before it: a transition carrying a format outside its
/// range is not active, as software that predates format version 3 cannot decode one.
pub const CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// Post-quantum platform addresses exist from protocol version 16: the `P2pqkh` address type
/// (the hash of a key type and a post-quantum public key) and the witnesses that spend from
/// one. A transition that names such an address or carries such a witness is not active before
/// it, as software that predates them cannot decode one, so no address of the type holds
/// credits earlier.
pub const POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// A private document type may hold its entries in more than one store, a bucket, from protocol
/// version 16 (`private: { entrySize, buckets }`): the keyword is in the typed definitions
/// contracts carry from that version, and the `PrivateDocumentCreateFromShieldedPool` version
/// that names the buckets it appends to, one or several (version 1), is not active before it, as
/// software that predates it cannot decode one.
pub const PRIVATE_DOCUMENT_BUCKETS_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// Fee shares of a contract (`config.feeShares`) exist from protocol version 16: a contract
/// may divide its owner fee pot into shares held by identities, and a batch may carry a `share`
/// item that transfers, offers or buys them. The version tables decide it
/// (`validate_fee_shares` is `Some` from protocol version 16 and `None` before it). A contract
/// create or update declaring fee shares, and a batch carrying a `share` item, are not active
/// before it and are refused, unpaid, as software that predates them cannot decode one. This
/// is the version that refusal names as the one to reach.
pub const CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 16;
/// The `generatedFrom` function `sys.random.uniform` is a name of a contract's typed
/// definitions from protocol version 17: a contract create or update transition whose
/// definitions use it is not active before it, as software that predates the name cannot decode
/// one. Registration admits the function only where `random_generated_from` does.
pub const RANDOM_GENERATED_FROM_INITIAL_PROTOCOL_VERSION: ProtocolVersion = 17;
