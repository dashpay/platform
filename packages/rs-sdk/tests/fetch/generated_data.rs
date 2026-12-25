use dash_sdk::platform::Identifier;
use dpp::address_funds::PlatformAddress;
use dpp::data_contracts::dpns_contract;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::tokens::calculate_token_id;
use std::sync::LazyLock;

/// Existing document ID
///
// TODO: this is copy-paste from drive-abci `packages/rs-sdk/tests/fetch/main.rs` where it's private,
// consider defining it in `data-contracts` crate
pub const DPNS_DASH_TLD_DOCUMENT_ID: [u8; 32] = dpns_contract::DPNS_DASH_TLD_DOCUMENT_ID;

/// Data contract with groups and tokens created by init chain for testing
/// See `/packages/rs-drive-abci/src/execution/platform_events/initialization/create_genesis_state/mod.rs#L49`
pub const DATA_CONTRACT_ID: Identifier = Identifier::new([3; 32]);
/// Identity used in the data contract above created by init chain for testing
/// See `/packages/rs-drive-abci/src/execution/platform_events/initialization/create_genesis_state/mod.rs#L49`
pub const IDENTITY_ID_1: Identifier = Identifier::new([1; 32]);
/// Second identity used in the data contract above created by init chain for testing
/// See `/packages/rs-drive-abci/src/execution/platform_events/initialization/create_genesis_state/mod.rs#L49`
pub const IDENTITY_ID_2: Identifier = Identifier::new([2; 32]);
/// Third identity used in the data contract above created by init chain for testing
/// See `/packages/rs-drive-abci/src/execution/platform_events/initialization/create_genesis_state/mod.rs#L49`
pub const IDENTITY_ID_3: Identifier = Identifier::new([3; 32]);
/// Token ID that doesn't exist
pub const UNKNOWN_TOKEN_ID: Identifier = Identifier::new([1; 32]);
/// Identity ID that doesn't exist
pub const UNKNOWN_IDENTITY_ID: Identifier = Identifier::new([255; 32]);
/// Group action ID that burns some tokens of the data contract above by the first identity
/// This group action is created by init chain for testing
/// See `/packages/rs-drive-abci/src/execution/platform_events/initialization/create_genesis_state/mod.rs#L49`
pub const GROUP_ACTION_ID: Identifier = Identifier::new([32; 32]);
/// The first token ID from the data contract above created by init chain for testing
/// See `/packages/rs-drive-abci/src/execution/platform_events/initialization/create_genesis_state/mod.rs#L49`
pub static TOKEN_ID_0: LazyLock<Identifier> =
    LazyLock::new(|| Identifier::new(calculate_token_id(&DATA_CONTRACT_ID.to_buffer(), 0)));
/// The second token ID from the data contract above created by init chain for testing
/// See `/packages/rs-drive-abci/src/execution/platform_events/initialization/create_genesis_state/mod.rs#L49`
pub static TOKEN_ID_1: LazyLock<Identifier> =
    LazyLock::new(|| Identifier::new(calculate_token_id(&DATA_CONTRACT_ID.to_buffer(), 1)));
/// The third token ID from the data contract above created by init chain for testing.
/// Has a pricing schedule and pre-programmed distributions (3 timestamps).
/// See `/packages/rs-drive-abci/src/execution/platform_events/initialization/create_genesis_state/mod.rs#L49`
pub static TOKEN_ID_2: LazyLock<Identifier> =
    LazyLock::new(|| Identifier::new(calculate_token_id(&DATA_CONTRACT_ID.to_buffer(), 2)));

/// Platform address with known balance/nonce created for SDK tests.
pub const PLATFORM_ADDRESS_1: PlatformAddress = PlatformAddress::P2pkh([10; 20]);
/// Second platform address with known balance/nonce created for SDK tests.
pub const PLATFORM_ADDRESS_2: PlatformAddress = PlatformAddress::P2sh([11; 20]);
/// Platform address that does not exist in state.
pub const UNKNOWN_PLATFORM_ADDRESS: PlatformAddress = PlatformAddress::P2pkh([200; 20]);
/// Nonce configured for [`PLATFORM_ADDRESS_1`]
pub const PLATFORM_ADDRESS_1_NONCE: AddressNonce = 5;
/// Balance configured for [`PLATFORM_ADDRESS_1`]
pub const PLATFORM_ADDRESS_1_BALANCE: Credits = 1_000_000;
/// Nonce configured for [`PLATFORM_ADDRESS_2`]
pub const PLATFORM_ADDRESS_2_NONCE: AddressNonce = 7;
/// Balance configured for [`PLATFORM_ADDRESS_2`]
pub const PLATFORM_ADDRESS_2_BALANCE: Credits = 2_000_000;

/// Synthetic outpoint proved fully consumed by the asset-lock proof corpus.
/// Unlike the genesis data above, this is offline-only state signed by TestQuorum,
/// not a record or trust anchor from a live network.
pub const ASSET_LOCK_OUTPOINT: [u8; 36] = [1; 36];
/// Protobuf response signed with the proof-verifier's deterministic test quorum.
/// Uses its `asset-lock-outpoint/proof.hex` and `root.hex`, metadata height 100,
/// Core height 42, round 1, time 1_000_000, protocol 16, chain `asset-lock-test`.
pub const ASSET_LOCK_RESPONSE_HEX: &str =
    include_str!("../vectors/asset_lock_outpoint_info/response.hex");
