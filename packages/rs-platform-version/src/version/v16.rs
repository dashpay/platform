use crate::version::dpp_versions::dpp_contract_versions::v8::CONTRACT_VERSIONS_V8;
use crate::version::dpp_versions::dpp_voting_versions::v4::VOTING_VERSION_V4;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_method_versions::v12::DRIVE_ABCI_METHOD_VERSIONS_V12;
use crate::version::drive_abci_versions::drive_abci_validation_versions::v12::DRIVE_ABCI_VALIDATION_VERSIONS_V12;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_data_contract_versions::v5::SYSTEM_DATA_CONTRACT_VERSIONS_V5;
use crate::version::system_limits::v6::SYSTEM_LIMITS_V6;
use crate::version::v15::PLATFORM_V15;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_16: ProtocolVersion = 16;

/// Introduced as the activation gate for the consensus changes of the 5.2 line.
///
/// Every table this version does not name is protocol version 15's (`..PLATFORM_V15`), so a
/// change made in place to an unreleased protocol version 15 table reaches this version too.
/// Each change that needs this gate lands in its own follow-up, adds a numbered note here and
/// names the table it bumps in `PLATFORM_V16` with a `// changed:` comment.
///
/// v16 hosts these consensus changes:
///
/// 1. **Token marketplace state**: the token marketplace starts with this version
///    (`TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`). This version admits tradeable tokens
///    (`marketplaceRules.tradeMode` `Tradeable`) and creates the escrow trees and the token
///    market contract that listings and offers will use; the transitions that place and fill
///    orders come in follow-ups. Protocol v15 and earlier hold none of it (v15 note 17).
///    - A token configuration, or a configuration update, that makes a token tradeable is
///      admitted; before this version it is refused unpaid as not active.
///    - `create_initial_state_structure` 5 (`DRIVE_VERSION_V11`) creates the two escrow trees at
///      genesis, and the upgrade to this version (`transition_to_version_16`) inserts them
///      through the same helper, `Drive::insert_token_order_escrow_trees`.
///    - `calculate_total_tokens_balance` 2 counts the escrowed tokens in the token
///      conservation check, and the escrow methods (`order_escrow`) are active
///      (`DRIVE_TOKEN_METHOD_VERSIONS_V3`).
///    - The escrow keys sit deeper in their layers than the keys beside them, so the cost
///      estimators of the balances, the token balances, the prefunded specialized balances and
///      the contract fee pots keep a deeper description of those layers (`DRIVE_VERSION_V11`).
///    - The token market contract v1 (`token_market: 1`, `SYSTEM_DATA_CONTRACT_VERSIONS_V5`) is
///      registered at genesis and stored without storage flags by the upgrade. Its `ask` and
///      `bid` types hold the open orders.
///
/// 2. **Emergency switches**: off switches for single features, defined in code and flipped by
///    the evonodes (`EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION`). A share of the evonodes
///    that are not banned pauses the feature a switch gates, and a larger share turns it off:
///    a quarter pauses it for an hour, a half for six hours, two thirds for ten days, each
///    once per switch ever, and three quarters turn it off until a later protocol version
///    turns it back on (`emergency_switch_pause_tiers` and the off share, in `SystemLimits`,
///    backfilled; `EmergencySwitchStatus::advance` 0, `VOTING_VERSION_V4`).
///    - The switches of this version (`EmergencySwitch::existing` 0, `VOTING_VERSION_V4`):
///      `StopTransfersToCore` gates withdrawals to Dash Core, `PlatformAddressSpends` every
///      transition that names a platform address as an input, one switch per identity key
///      type gates transitions signed with a key of that type and transitions adding one,
///      `ShieldedPools` gates every transition that carries a shielded bundle, for the credit
///      pool or for a token's pool, and `AssetLockFunding` gates every transition funded by an
///      asset lock.
///      Which switches gate a transition is `StateTransition::gating_emergency_switches`.
///    - A flip is a masternode vote, `Vote::EmergencySwitchVote`, which does not decode before
///      this version. Masternode vote `transform_into_action` 2
///      (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) holds it to the rules of a flip: only an
///      evonode votes, a flip changes at most `max_emergency_switch_flip_changes_per_evonode`
///      times, it is not withdrawn during a pause, and nothing is voted on a switch that is
///      off. The vote answers no poll and is paid from no fund: it is free. It is exempt from
///      the key type switches, since masternode voting keys are `ECDSA_HASH160`.
///    - Flips and statuses are stored under a new branch of the votes tree
///      (`DRIVE_VOTE_METHOD_VERSIONS_V5`), created at genesis by `create_initial_state_structure`
///      5 and by the upgrade to this version through the same helper,
///      `Drive::insert_emergency_switch_trees`. `register_identity_vote` 2 stores a flip and
///      `remove_all_votes_given_by_identities` 2 removes the flips of a masternode that left
///      the list.
///    - `evaluate_emergency_switches` `Some(0)` (`DRIVE_ABCI_METHOD_VERSIONS_V12`) advances
///      every switch once per block, after the masternode list is updated and before the
///      withdrawal steps and the state transitions, so a vote in one block takes effect in the
///      next. The statuses are kept in the platform state and read from Drive when it is
///      loaded.
///    - `validate_emergency_switches` `Some(0)` (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) refuses
///      a gated transition without a fee, in check tx and in a block.
///    - While `StopTransfersToCore` is paused or off, the withdrawal steps that move a
///      withdrawal towards Core do nothing: `rebroadcast_expired_withdrawal_documents` 3,
///      `dequeue_and_build_unsigned_withdrawal_transactions` 1 and
///      `pool_withdrawals_into_transactions_queue` 3, which still reads the Core blocks the
///      withdrawal limit is measured from. A transaction Core already holds is not recalled.
///    - The proofs of the statuses and of the flips are verified by
///      `DRIVE_VERIFY_METHOD_VERSIONS_V5`.
///
/// 3. **A document type from its typed definition**: `CONTRACT_VERSIONS_V8` selects
///    `try_from_definition` 0, which builds a document type from a `DocumentTypeDefinition`, the
///    typed form of its schema, to the document type its schema builds, and
///    `create_document_types_from_definitions` 0, which builds every document type of a
///    contract from its definitions, as serialization format version 3 holds them.
///    - A contract create or update transition carries its contract in format version 3
///      (`contract_transition_serialization_version` 3, `CONTRACT_VERSIONS_V8`), and one
///      carrying format version 0 or 1, the JSON schemas, is not active from this version: it is
///      refused unpaid (`StateTransitionNotActiveError`, 10603). Below this version one carrying
///      format version 3 is refused the same way, as software that cannot decode the format
///      refuses it.
///    - Query responses and clients keep format version 1 (`contract_serialization_version`).
///
/// 4. **ML_DSA_65 identity keys**: a key type whose signatures stay secure against a quantum
///    computer, the ML-DSA-65 scheme of FIPS 204, exists from this version
///    (`ML_DSA_65_KEY_INITIAL_PROTOCOL_VERSION`). It names no table of its own: the key type is
///    refused while a transition is decoded, so every method reads it only from this version on.
///    - `KeyType::ML_DSA_65` is 5. Its data is the 1,952 byte public key, stored whole, and its
///      signature is 3,309 bytes over the signable bytes themselves, with the empty context
///      string. Like an ECDSA_SECP256K1 or a BLS12_381 key it belongs to one identity and is
///      found by its hash.
///    - A transition registering one (`IdentityCreate`, `IdentityUpdate`,
///      `IdentityCreateFromAddresses`, `IdentityCreateFromShieldedPool`) is not active before
///      this version and is refused unpaid there (`StateTransitionNotActiveError`, 10603), as
///      software that cannot decode the key type refuses it.
///    - Key structure validation 1 refuses key data that is not 1,952 bytes
///      (`InvalidIdentityPublicKeyDataError`, 10511), and a key of the type registered for
///      ENCRYPTION or DECRYPTION, which a signing key cannot serve
///      (`IdentityPublicKeyTypeNotAllowedForPurposeError`, 10540).
///    - A proof of possession that does not verify is `BasicMLDSAError` (20019), and a
///      transition signature that does not verify is `InvalidStateTransitionSignatureError`
///      (20002), as for the other key types.
///    - Checking one signature costs `verify_signature_ml_dsa_65`, 100,000 credits, a new entry
///      of the signature fee table that no earlier version reads.
///    - The key type has its own emergency switch, `KeyTypeMlDsa65` (note 2), so the evonodes
///      can pause or turn off the scheme alone.
/// 5. **Token listings**: three token transitions of a batch, `TokenPlaceAsk` (lists an amount
///    of a tradeable token at a price in credits per whole token and moves it into escrow),
///    `TokenFillAsk` (buys part or all of a listing, paying the seller the change in the
///    listing's rounded-up running total) and `TokenCancelOrder` (returns what an order holds to
///    its owner). The batch's `is_allowed` gate refuses each, unpaid, before this version, as
///    software that cannot decode them refuses them.
///    - `TokenTradeMode::Tradeable` carries the token's minimum fill (`min_fill`, from 1 to
///      `i64::MAX`, else `InvalidTokenOrderFillRangeError` 10463, unpaid on contract create and
///      update, and charged on a `TokenConfigUpdate`), at a new tag (2). The fieldless form
///      protocol v15 decodes keeps tag 1 (`TradeableWithoutMinFill`) and is never admitted: below
///      this version it is refused as not active (v15 note 5), and from it as a minimum fill of
///      0. A 5.1 decoder fails on tag 2 instead of misreading the minimum fill.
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
/// 6. **Token offers**: `TokenPlaceBid` (offers credits per whole token for an amount of a
///    tradeable token, moving what the offer is worth, rounded up, from the buyer's balance into
///    the offer's escrow) and `TokenFillBid` (sells part or all of the amount still wanted, paid
///    the change in the offer's running total rounded down out of the escrow); a
///    `TokenCancelOrder` of the `bid` side returns the escrow. Refused below this version by the
///    same `is_allowed` gate as the listings (note 5).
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
/// 7. **Token marketplace history**: `SYSTEM_DATA_CONTRACT_VERSIONS_V5` selects the token
///    history contract v3, v2 plus the `orderPlaced`, `orderFilled` and `orderCancelled` document
///    types. A chain born at this version stores it at genesis, and `transition_to_version_16`
///    applies it keeping the stored contract's storage ownership, as `transition_to_version_14`
///    did for v2. The marketplace transitions of a token that keeps transfer history write the
///    matching history document. Protocol v15 and earlier keep v2 (`token_history: 2`).
///
/// 8. **A frozen identity's listings are destroyed with its balance**: a `TokenDestroyFrozenFunds`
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
///      protocol v15 and earlier keep, destroys the balance alone.
///    - The deleted listings share their owner's index trees, so every document operation of a
///      batch is built against the batch's earlier operations (`lower_document_operation` 1,
///      `DRIVE_VERSION_V11`): deletes that empty a tree together remove it and refund it, and an
///      insert into a tree an earlier delete of the batch empties keeps the tree. Protocol v15
///      and earlier keep `lower_document_operation` 0, which builds only a delete of a type that
///      keeps history against the batch.
pub const PLATFORM_V16: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_16,
    drive: DRIVE_VERSION_V11, // changed: create_initial_state_structure 5 creates the token order escrow trees; the token methods of the marketplace and the deeper escrow layer estimates (note 1); fetch_frozen_listings Some(0), token_destroy_frozen_funds_transition 1 and lower_document_operation 1 (note 8); the emergency switches' storage, with register_identity_vote 2 and remove_all_votes_given_by_identities 2 (note 2)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V12, // changed: evaluate_emergency_switches Some(0) advances the switches once per block, and the withdrawal steps towards Core do nothing while StopTransfersToCore is paused or off (note 2)
        validation_and_processing: DRIVE_ABCI_VALIDATION_VERSIONS_V12, // changed: validate_emergency_switches Some(0) refuses a gated state transition, and masternode vote transform_into_action 2 transforms a flip (note 2)
        ..PLATFORM_V15.drive_abci
    },
    dpp: DPPVersion {
        contract_versions: CONTRACT_VERSIONS_V8, // changed: try_from_definition Some(0) builds a document type from its typed definition, and contract transitions carry format version 3 (note 3)
        voting_versions: VOTING_VERSION_V4, // changed: the emergency switches exist and their status advances (note 2)
        ..PLATFORM_V15.dpp
    },
    system_limits: SYSTEM_LIMITS_V6, // changed: max_frozen_listings_destroyed_per_transition caps a destroy at 16 listings (note 8)
    system_data_contracts: SYSTEM_DATA_CONTRACT_VERSIONS_V5, // changed: the token market contract v1 (note 1); the token history contract v3 records the marketplace's events (note 7)
    ..PLATFORM_V15
};
