use crate::version::dpp_versions::dpp_method_versions::v5::DPP_METHOD_VERSIONS_V5;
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
/// 3. **Largest withdrawal 4000 Dash**: the output of one withdrawal is at most 4000 Dash
///    (`SYSTEM_LIMITS_V6.max_withdrawal_amount`), the collateral of an evonode, where protocol
///    versions 1 to 15 let a withdrawal carry 500 Dash.
///    - The limit applies after the Core fee. From protocol version 14 that fee is carved out
///      of the withdrawn amount, so under a limit on the amount no withdrawal pays out the
///      limit itself. `max_withdrawal_amount_with_core_fee` `Some(0)`
///      (`DPP_METHOD_VERSIONS_V5`) is the most a withdrawal may reserve for Core: the limit
///      plus the Core fee of the asset unlock at the withdrawal's rate. A withdrawal of 4000
///      Dash plus its Core fee pays out exactly 4000 Dash. The identity, address and shielded
///      withdrawal validations compare the amount against it. It is `None` up to protocol
///      version 15, where it is `max_withdrawal_amount` itself and they compare as they did.
///    - `daily_withdrawal_limit` 3 (`DPP_METHOD_VERSIONS_V5`) floors the daily limit at the
///      most one withdrawal may reserve at the highest Core fee rate, 4000.0128535 Dash,
///      where version 2 floors it at `max_withdrawal_amount`. As before, no accepted
///      withdrawal is larger than the daily limit of a day in which nothing else was pooled.
///      The daily limit of a Platform holding less than about 26,667 Dash rises to that floor
///      with it, from 15% of its credits and at least 500 Dash; the Core-anchored limit still
///      holds such a Platform to what Core's credit pool may give up.
///    - The Core-anchored limit of protocol version 14 (v14 note 74) is unchanged: the pool
///      may drop by 15% of its window start balance, at least 1500 Dash. Its floor cannot
///      follow the largest withdrawal, because Core's own is 2000 Dash, so a withdrawal can
///      now be larger than the limit ever gets: a 4000 Dash withdrawal fits only while Core's
///      credit pool holds about 26,667 Dash or received as much inside the window. Until then
///      it stays queued; a queued withdrawal cannot be cancelled.
///    - `pool_withdrawals_into_transactions_queue` 3 (`DRIVE_ABCI_METHOD_VERSIONS_V12`, the
///      generation of note 2) keeps such a withdrawal from holding the queue. It reads the
///      first 16 queued withdrawals
///      (`SYSTEM_LIMITS_V6.withdrawal_pooling_candidates_per_block_limit`) in the queue's
///      order, by pooling type, then Core fee rate, then age, passes over one that does not
///      fit what the daily limit and the Core-anchored limit have left, and pools the ones
///      behind it that fit, up to the 4 a block pools; version 2 stops at the first that does
///      not fit. A withdrawal passed over stays queued, keeps its place in that order, and is
///      pooled in a later block where the limits have that much left when it is read. The
///      queue is therefore no longer served strictly in order: while the limits are short, a
///      smaller withdrawal is pooled before a larger one read ahead of it.
///    - Dash Core before its V24 fork admits no asset unlock above 2000 Dash
///      (`LimitAmountV22`), so it does not mine a larger withdrawal. This version does not
///      wait for V24: a network must have V24 active on Core before it activates protocol
///      version 16.
pub const PLATFORM_V16: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_16,
    drive: DRIVE_VERSION_V11, // changed: create_initial_state_structure 5 creates the token order escrow trees; the token methods of the marketplace and the deeper escrow layer estimates (note 1); the emergency switches' storage, with register_identity_vote 2 and remove_all_votes_given_by_identities 2 (note 2)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V12, // changed: evaluate_emergency_switches Some(0) advances the switches once per block, and the withdrawal steps towards Core do nothing while StopTransfersToCore is paused or off (note 2); pool_withdrawals_into_transactions_queue 3 also passes over a queued withdrawal that does not fit the limits (note 3)
        validation_and_processing: DRIVE_ABCI_VALIDATION_VERSIONS_V12, // changed: validate_emergency_switches Some(0) refuses a gated state transition, and masternode vote transform_into_action 2 transforms a flip (note 2)
        ..PLATFORM_V15.drive_abci
    },
    dpp: DPPVersion {
        methods: DPP_METHOD_VERSIONS_V5, // changed: max_withdrawal_amount_with_core_fee Some(0) applies the largest withdrawal after the Core fee, and daily_withdrawal_limit 3 floors the daily limit at the most one withdrawal may reserve (note 3)
        voting_versions: VOTING_VERSION_V4, // changed: the emergency switches exist and their status advances (note 2)
        ..PLATFORM_V15.dpp
    },
    system_data_contracts: SYSTEM_DATA_CONTRACT_VERSIONS_V5, // changed: the token market contract v1 (note 1)
    system_limits: SYSTEM_LIMITS_V6, // changed: max_withdrawal_amount is 4000 Dash and pooling considers 16 queued withdrawals per block (note 3)
    ..PLATFORM_V15
};
