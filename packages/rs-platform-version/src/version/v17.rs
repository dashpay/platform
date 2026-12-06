use crate::version::drive_versions::v12::DRIVE_VERSION_V12;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_data_contract_versions::v5::SYSTEM_DATA_CONTRACT_VERSIONS_V5;
use crate::version::system_limits::v6::SYSTEM_LIMITS_V6;
use crate::version::v16::PLATFORM_V16;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_17: ProtocolVersion = 17;

/// Introduced as the activation gate for the consensus changes of the 5.3 line.
///
/// Every table this version does not name is protocol version 16's (`..PLATFORM_V16`), so a
/// change made in place to an unreleased protocol version 16 table reaches this version too.
/// Each change that needs this gate lands in its own follow-up, adds a numbered note here and
/// names the table it bumps in `PLATFORM_V17` with a `// changed:` comment.
///
/// v17 hosts these consensus changes:
///
/// 1. **Token marketplace state**: the token marketplace starts with this version
///    (`TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`). This version admits tradeable tokens
///    (`marketplaceRules.tradeMode` `Tradeable`) and creates the escrow trees and the token
///    market contract that listings and offers will use; the transitions that place and fill
///    orders come with note 2. Protocol v16 and earlier hold none of it (v16 note 1, v15 note 17).
///    - A token configuration, or a configuration update, that makes a token tradeable is
///      admitted; before this version it is refused unpaid as not active.
///    - `create_initial_state_structure` 6 (`DRIVE_VERSION_V12`) creates the two escrow trees at
///      genesis, and the upgrade to this version (`transition_to_version_17`) inserts them
///      through the same helper, `Drive::insert_token_order_escrow_trees`.
///    - `calculate_total_tokens_balance` 2 counts the escrowed tokens in the token
///      conservation check, and the escrow methods (`order_escrow`) are active
///      (`DRIVE_TOKEN_METHOD_VERSIONS_V3`).
///    - The escrow keys sit deeper in their layers than the keys beside them, so the cost
///      estimators of the balances, the token balances, the prefunded specialized balances and
///      the contract fee pots keep a deeper description of those layers (`DRIVE_VERSION_V12`).
///    - The token market contract v1 (`token_market: 1`, `SYSTEM_DATA_CONTRACT_VERSIONS_V5`) is
///      registered at genesis and stored without storage flags by the upgrade. Its `ask` and
///      `bid` types hold the open orders.
///
/// 2. **Token listings**: three token transitions of a batch, `TokenPlaceAsk` (lists an amount
///    of a tradeable token at a price in credits per whole token and moves it into escrow),
///    `TokenFillAsk` (buys part or all of a listing, paying the seller the change in the
///    listing's rounded-up running total) and `TokenCancelOrder` (returns what an order holds to
///    its owner). The batch's `is_allowed` gate refuses each, unpaid, before this version, as
///    software that cannot decode them refuses them.
///    - `TokenTradeMode::Tradeable` carries the token's minimum fill (`min_fill`, from 1 to
///      `i64::MAX`, else `InvalidTokenOrderFillRangeError` 10463, unpaid on contract create and
///      update, and charged on a `TokenConfigUpdate`), at a new tag (2). The fieldless form
///      protocol v15 and v16 decode keeps tag 1 (`TradeableWithoutMinFill`) and is never
///      admitted: below this version it is refused as not active (v15 note 5, v16 note 1), and
///      from it as a minimum fill of 0. A 5.1 or 5.2 decoder fails on tag 2 instead of
///      misreading the minimum fill.
///    - The checks that read nothing beyond the contract (a tradeable token, an amount of at
///      least its minimum fill, what the listing is worth at its decimals: at most `i64::MAX`
///      credits, `InvalidTokenOrderValueError` 10465) run with the batch `advanced_structure` 2,
///      so check_tx refuses them too; the others with state validation. A listing's amount and
///      price (1 to `i64::MAX`) are checked with the transition's structure, unpaid.
///    - A listing names no decimals and no minimum fill: it records the token's decimals as the
///      token has them when it is placed (the token market contract's `generatedFrom`
///      `sys.tokens.decimals`, v15 note 15), and its fills are priced at them; the token's
///      minimum fill is read by every fill as the token has it then, and a listing of less is
///      refused (`InvalidTokenOrderFillRangeError` 10463). A listing of a token its contract does
///      not define bumps the nonce with the token base rules' error.
///    - An order of a token with 39 decimals or more (decimals are a `u8`, and a `Conventions`
///      update is not held to the 16 a contract is) has a whole token of more base units than
///      any amount times any price: it is worth one credit rounded up, so a listing's first fill
///      pays 1 and the rest 0, and nothing rounded down.
///    - Their structure and state validations and their high-level operation converters are 0
///      in every table. The shipped generations that reach them (the batch's basic structure,
///      `advanced_structure` 2, state validation 0 and the transformer 0) gain only their arms,
///      which nothing reaches below this version.
///
/// 3. **Token offers**: `TokenPlaceBid` (offers credits per whole token for an amount of a
///    tradeable token, moving what the offer is worth, rounded up, from the buyer's balance into
///    the offer's escrow) and `TokenFillBid` (sells part or all of the amount still wanted, paid
///    the change in the offer's running total rounded down out of the escrow); a
///    `TokenCancelOrder` of the `bid` side returns the escrow. Refused below this version by the
///    same `is_allowed` gate as the listings (note 2).
///    - An offer's terms are checked as a listing's are, and like a listing it names no
///      decimals: it records the token's decimals when it is placed (v15 note 15), its escrow is
///      worked out at them (an offer worth more than an order holds bumps the nonce with
///      `InvalidTokenOrderValueError` 10465), and every sale into it is priced at them.
///    - The buyer signs `max_total_price`, the most the escrow may be: an offer whose escrow at
///      the token's decimals when it executes is more bumps the nonce with
///      `TokenOrderPriceLimitError` 40754, so a conventions update between signing and execution
///      never takes more than the buyer signed for.
///    - A sale reads the token's minimum fill as the token has it then.
///    - Their validations and converters are 0 in every table.
///
/// 4. **Token marketplace history**: `SYSTEM_DATA_CONTRACT_VERSIONS_V5` selects the token
///    history contract v3, v2 plus the `orderPlaced`, `orderFilled` and `orderCancelled` document
///    types. A chain born at this version stores it at genesis, and `transition_to_version_17`
///    applies it keeping the stored contract's storage ownership, as `transition_to_version_14`
///    did for v2, stored as its typed definitions like every system contract from protocol
///    version 16 (v16 note 6). The marketplace transitions of a token that keeps transfer history
///    write the matching history document. Protocol v16 and earlier keep v2 (`token_history: 2`).
///
/// 5. **A frozen identity's listings are destroyed with its balance**: a `TokenDestroyFrozenFunds`
///    also destroys what the frozen identity's open listings of the token hold in escrow, which
///    its balance no longer holds.
///    - The transformer reads up to `max_frozen_listings_destroyed_per_transition` (16,
///      `SYSTEM_LIMITS_V6`, `None` in every earlier table) of them, oldest first, through
///      `order_escrow.fetch_frozen_listings` `Some(0)` (`DRIVE_TOKEN_METHOD_VERSIONS_V3`, `None`
///      before), billed to the transition; another destroy takes the next ones. A group destroy
///      reads them at the signature that proposes it and at the one that completes it.
///    - `token_destroy_frozen_funds_transition` 1 (`DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6`)
///      deletes their `ask` documents, removes their escrow and lowers the supply once by the
///      balance and the escrow together (`TokenDestroyFrozenHolding`); generation 0, which
///      protocol v16 and earlier keep, destroys the balance alone.
///    - The deleted listings share their owner's index trees, so a batch's document adds,
///      updates, deletes and force deletes are built against its earlier operations
///      (`lower_document_operation` 1, `DRIVE_VERSION_V12`): deletes that empty a tree together
///      remove it and refund it, and an insert into a tree an earlier delete of the batch empties
///      keeps the tree. Protocol v16 and earlier keep `lower_document_operation` 0, which builds
///      only a delete of a type that keeps history against the batch.
pub const PLATFORM_V17: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_17,
    drive: DRIVE_VERSION_V12, // changed: create_initial_state_structure 6 creates the token order escrow trees; the token methods of the marketplace and the deeper escrow layer estimates (note 1); fetch_frozen_listings Some(0), token_destroy_frozen_funds_transition 1 and lower_document_operation 1 (note 5)
    system_limits: SYSTEM_LIMITS_V6, // changed: max_frozen_listings_destroyed_per_transition caps a destroy at 16 listings (note 5)
    system_data_contracts: SYSTEM_DATA_CONTRACT_VERSIONS_V5, // changed: the token market contract v1 (note 1); the token history contract v3 records the marketplace's events (note 4)
    ..PLATFORM_V16
};
