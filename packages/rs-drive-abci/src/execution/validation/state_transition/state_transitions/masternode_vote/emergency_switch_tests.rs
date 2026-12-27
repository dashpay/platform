//! Emergency switches: the evonodes' votes, the share that pauses a feature and the share that
//! turns it off, and the refusal of what a paused or switched-off switch gates.

use crate::config::{PlatformConfig, PlatformTestConfig};
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::engine::order_rules::tests::{order_and_run, standing};
use crate::execution::engine::order_rules::Standing;
use crate::execution::validation::state_transition::processor::emergency_switches::StateTransitionEmergencySwitchValidationV0;
use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    create_dummy_serialized_action, dummy_transfer_fee, setup_address_with_balance,
    TestAddressSigner,
};
use crate::execution::validation::state_transition::state_transitions::tests::{
    setup_identity_with_withdrawal_key_and_system_credits, setup_masternode_voting_identity,
    setup_masternode_voting_identity_with_key_type,
};
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::{
    SuccessfulExecution, UnpaidConsensusError,
};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use crate::test::helpers::state_mutation_guard::check_tx_at_all_levels;
use assert_matches::assert_matches;
use dpp::address_funds::{AddressFundsFeeStrategyStep, P2pqkhWitnessForm, PlatformAddress};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock, Network, PrivateKey, ProTxHash};
use dpp::dashcore_rpc::dashcore_rpc_json::{MasternodeListItem, MasternodeType};
use dpp::identifier::Identifier;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{
    Identity, IdentityPublicKey, IdentityV0, KeyType, PartialIdentity, Purpose, SecurityLevel,
};
use dpp::prelude::IdentityNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::masternode_vote_transition::methods::MasternodeVoteTransitionMethodsV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchFlip, EmergencySwitchStatus};
use dpp::voting::vote_choices::yes_no_abstain_vote_choice::YesNoAbstainVoteChoice;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::yes_no_vote::v0::YesNoVoteV0;
use dpp::voting::votes::yes_no_vote::YesNoVote;
use dpp::voting::votes::Vote;
use dpp::withdrawal::Pooling;
use rand::prelude::StdRng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;
use std::ops::Deref;
use std::sync::Arc;

const START: u64 = 1_800_000_000_000;
const HOUR: u64 = 60 * 60 * 1000;
const DAY: u64 = 24 * HOUR;
const SWITCH: EmergencySwitch = EmergencySwitch::StopTransfersToCore;

/// A masternode with its voting key.
struct Voter {
    pro_tx_hash: Identifier,
    signer: SimpleSigner,
    voting_key: IdentityPublicKey,
    /// The nonce of its next vote.
    nonce: IdentityNonce,
}

/// A platform at the latest protocol version, its last committed block at [`START`].
fn setup_platform() -> TempPlatform<MockCoreRPCLike> {
    let platform = TestPlatformBuilder::new()
        .with_config(PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        })
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    fast_forward_to_block(&platform, START, 10, 42, 0, false);
    platform
}

/// Changes one masternode of the committed list.
fn change_masternode(
    platform: &TempPlatform<MockCoreRPCLike>,
    pro_tx_hash: Identifier,
    change: impl FnOnce(&mut MasternodeListItem),
) {
    let mut platform_state = platform.state.load().clone().deref().clone();
    change(
        platform_state
            .full_masternode_list_mut()
            .get_mut(&ProTxHash::from_byte_array(pro_tx_hash.to_buffer()))
            .expect("expected the masternode"),
    );
    platform.state.store(Arc::new(platform_state));
}

/// Adds `count` masternodes with voting keys, evonodes when asked, at consecutive seeds.
fn add_voters(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    count: u64,
    evonode: bool,
    start_seed: u64,
) -> Vec<Voter> {
    let platform_version = PlatformVersion::latest();
    (start_seed..start_seed + count)
        .map(|seed| {
            let (pro_tx_hash, _identity, signer, voting_key) =
                setup_masternode_voting_identity(platform, seed, platform_version);
            if evonode {
                change_masternode(platform, pro_tx_hash, |masternode| {
                    masternode.node_type = MasternodeType::Evo
                });
            }
            Voter {
                pro_tx_hash,
                signer,
                voting_key,
                nonce: 1,
            }
        })
        .collect()
}

/// Adds `count` evonodes whose voting key is of `key_type`, at consecutive seeds.
fn add_evonodes_voting_with_key_type(
    platform: &mut TempPlatform<MockCoreRPCLike>,
    count: u64,
    key_type: KeyType,
    start_seed: u64,
) -> Vec<Voter> {
    let platform_version = PlatformVersion::latest();
    (start_seed..start_seed + count)
        .map(|seed| {
            let (pro_tx_hash, _identity, signer, voting_key) =
                setup_masternode_voting_identity_with_key_type(
                    platform,
                    seed,
                    key_type,
                    platform_version,
                );
            change_masternode(platform, pro_tx_hash, |masternode| {
                masternode.node_type = MasternodeType::Evo
            });
            Voter {
                pro_tx_hash,
                signer,
                voting_key,
                nonce: 1,
            }
        })
        .collect()
}

/// The time of the last committed block: the time check tx validates at, and the time of the
/// block these tests then process, so both see a switch the same way.
fn now(platform: &TempPlatform<MockCoreRPCLike>) -> u64 {
    platform.state.load().last_block_info().time_ms
}

/// Starts a block at `time_ms`: the emergency switches are advanced as `run_block_proposal`
/// advances them, and the block is committed with the state they leave.
fn start_block(platform: &TempPlatform<MockCoreRPCLike>, time_ms: u64) {
    let platform_version = PlatformVersion::latest();
    let height = platform.state.load().last_committed_block_height() + 1;
    fast_forward_to_block(platform, time_ms, height, 42, 0, false);
    let block_info = BlockInfo {
        time_ms,
        height,
        core_height: 42,
        epoch: Default::default(),
    };
    let mut block_platform_state = PlatformState::clone(&platform.state.load());
    let transaction = platform.drive.grove.start_transaction();
    platform
        .evaluate_emergency_switches(
            &mut block_platform_state,
            &block_info,
            Some(&transaction),
            platform_version,
        )
        .expect("expected to evaluate the emergency switches");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit transaction");
    platform.state.store(Arc::new(block_platform_state));
}

fn status(
    platform: &TempPlatform<MockCoreRPCLike>,
    switch: EmergencySwitch,
) -> EmergencySwitchStatus {
    platform.state.load().emergency_switch_status(switch)
}

/// Runs a serialized transition through check tx at both levels, then through a block at the
/// time of the last committed block, and reports how the block went. A transition the block
/// accepts must pass check tx at both levels, and one the block refuses must be refused by the
/// first check.
fn process(
    platform: &TempPlatform<MockCoreRPCLike>,
    serialized_transition: Vec<u8>,
) -> Result<(), StateTransitionExecutionResult> {
    let platform_version = PlatformVersion::latest();
    let check_tx_verdicts: Vec<(CheckTxLevel, bool)> =
        check_tx_at_all_levels(platform, &serialized_transition)
            .into_iter()
            .map(|(level, result)| {
                (
                    level,
                    result.expect("expected check tx to answer").is_valid(),
                )
            })
            .collect();
    let platform_state = platform.state.load();
    let block_info = BlockInfo::default_with_time(now(platform));
    let transaction = platform.drive.grove.start_transaction();
    let processing_result = platform
        .platform
        .process_raw_state_transitions(
            &[serialized_transition],
            &platform_state,
            &block_info,
            &transaction,
            platform_version,
            false,
            None,
        )
        .expect("expected to process state transition");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit transaction");
    match processing_result.into_execution_results().remove(0) {
        SuccessfulExecution { .. } => {
            for (level, admitted) in check_tx_verdicts {
                assert!(
                    admitted,
                    "check tx {level:?} must admit what a block accepts"
                );
            }
            Ok(())
        }
        other => {
            let (level, admitted) = &check_tx_verdicts[0];
            assert!(
                !admitted,
                "check tx {level:?} must refuse what a block refuses ({other:?})"
            );
            Err(other)
        }
    }
}

/// Casts a vote on an emergency switch and reports how the block took it.
async fn vote(
    platform: &TempPlatform<MockCoreRPCLike>,
    voter: &mut Voter,
    switch: EmergencySwitch,
    flipped: bool,
) -> Result<(), StateTransitionExecutionResult> {
    let transition = MasternodeVoteTransition::try_from_vote_with_signer(
        Vote::EmergencySwitchVote(EmergencySwitchVote::new(switch, flipped)),
        &voter.signer,
        voter.pro_tx_hash,
        &voter.voting_key,
        voter.nonce,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("expected to make the vote transition");
    let result = process(
        platform,
        transition
            .serialize_to_bytes()
            .expect("expected to serialize the vote"),
    );
    // A refused vote is not charged and leaves the voter's nonce where it was.
    if result.is_ok() {
        voter.nonce += 1;
    }
    result
}

/// Flips `switch` for each of `voters`.
async fn flip_all(
    platform: &TempPlatform<MockCoreRPCLike>,
    voters: &mut [Voter],
    switch: EmergencySwitch,
) {
    for voter in voters {
        vote(platform, voter, switch, true)
            .await
            .expect("expected the flip to be accepted");
    }
}

fn refusal(result: Result<(), StateTransitionExecutionResult>) -> StateError {
    match result.expect_err("expected the transition to be refused") {
        UnpaidConsensusError(ConsensusError::StateError(error)) => error,
        other => panic!("expected an unpaid state error, got {other:?}"),
    }
}

#[tokio::test]
async fn should_store_an_evonodes_flip_and_its_withdrawal() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut voters = add_voters(&mut platform, 1, true, 10);
    let voter = &mut voters[0];
    let stored_flip = |platform: &TempPlatform<MockCoreRPCLike>, pro_tx_hash: Identifier| {
        platform
            .drive
            .fetch_emergency_switch_flip(
                SWITCH,
                pro_tx_hash.to_buffer(),
                None,
                &mut vec![],
                platform_version,
            )
            .expect("expected to read the flip")
    };
    assert_eq!(stored_flip(&platform, voter.pro_tx_hash), None);

    vote(&platform, voter, SWITCH, true)
        .await
        .expect("expected the flip to be accepted");
    assert_eq!(
        stored_flip(&platform, voter.pro_tx_hash),
        Some(EmergencySwitchFlip::new(true, 1))
    );

    // The same flip again changes nothing, and neither does a flip of another switch.
    assert_matches!(
        refusal(vote(&platform, voter, SWITCH, true).await),
        StateError::EmergencySwitchFlipUnchangedError(_)
    );
    assert_eq!(
        platform
            .drive
            .fetch_emergency_switch_flip(
                EmergencySwitch::KeyTypeBls12381,
                voter.pro_tx_hash.to_buffer(),
                None,
                &mut vec![],
                platform_version,
            )
            .expect("expected to read the flip"),
        None
    );

    vote(&platform, voter, SWITCH, false)
        .await
        .expect("expected the withdrawal to be accepted");
    assert_eq!(
        stored_flip(&platform, voter.pro_tx_hash),
        Some(EmergencySwitchFlip::new(false, 2))
    );
}

#[tokio::test]
async fn should_refuse_a_regular_masternode_and_a_withdrawal_of_no_flip() {
    let mut platform = setup_platform();
    let mut regular = add_voters(&mut platform, 1, false, 10);
    let mut evonodes = add_voters(&mut platform, 1, true, 20);

    assert_matches!(
        refusal(vote(&platform, &mut regular[0], SWITCH, true).await),
        StateError::EmergencySwitchVoterNotEvonodeError(_)
    );
    // An evonode that never flipped the switch has no flip to withdraw.
    assert_matches!(
        refusal(vote(&platform, &mut evonodes[0], SWITCH, false).await),
        StateError::EmergencySwitchFlipUnchangedError(_)
    );
    // Nothing was stored, so no block ever gives the switch a status.
    start_block(&platform, START + 1000);
    assert_eq!(status(&platform, SWITCH), EmergencySwitchStatus::default());
    assert!(platform.state.load().emergency_switch_statuses().is_empty());
}

#[tokio::test]
async fn should_pause_at_each_share_once_and_turn_off_at_three_quarters() {
    let mut platform = setup_platform();
    // Regular masternodes are no part of the network a share is measured against.
    add_voters(&mut platform, 5, false, 100);
    let mut evonodes = add_voters(&mut platform, 8, true, 10);

    // One of eight: nothing fires, and the vote takes effect in the next block only.
    flip_all(&platform, &mut evonodes[0..1], SWITCH).await;
    assert_eq!(status(&platform, SWITCH), EmergencySwitchStatus::default());
    start_block(&platform, START + 1000);
    let one = status(&platform, SWITCH);
    assert_eq!(one.flipped_evonodes(), 1);
    assert_eq!(one.total_evonodes(), 8);
    assert_eq!(one.pause_tiers_fired(), 0);
    assert!(!one.blocks_at(START + 1000));

    // Two of eight is a quarter: an hour.
    flip_all(&platform, &mut evonodes[1..2], SWITCH).await;
    let quarter_at = START + 2000;
    start_block(&platform, quarter_at);
    let quarter = status(&platform, SWITCH);
    assert_eq!(quarter.pause_tiers_fired(), 1);
    assert_eq!(quarter.paused_until_ms(), Some(quarter_at + HOUR));

    // Later blocks during the pause leave it alone.
    start_block(&platform, quarter_at + HOUR - 1);
    assert_eq!(status(&platform, SWITCH), quarter);
    assert!(platform
        .state
        .load()
        .emergency_switch_blocks_at(SWITCH, quarter_at + HOUR - 1));

    // The pause ends, the share is still a quarter, and the quarter never fires again.
    start_block(&platform, quarter_at + 2 * HOUR);
    assert_eq!(status(&platform, SWITCH), quarter);
    assert!(!platform
        .state
        .load()
        .emergency_switch_blocks_at(SWITCH, quarter_at + 2 * HOUR));

    // Four of eight is a half: six hours.
    flip_all(&platform, &mut evonodes[2..4], SWITCH).await;
    let half_at = quarter_at + 3 * HOUR;
    start_block(&platform, half_at);
    let half = status(&platform, SWITCH);
    assert_eq!(half.pause_tiers_fired(), 2);
    assert_eq!(half.paused_until_ms(), Some(half_at + 6 * HOUR));

    // Five of eight is under two thirds; six of eight is three quarters, which is off.
    flip_all(&platform, &mut evonodes[4..5], SWITCH).await;
    start_block(&platform, half_at + 1000);
    assert_eq!(status(&platform, SWITCH).pause_tiers_fired(), 2);
    flip_all(&platform, &mut evonodes[5..6], SWITCH).await;
    let off_at = half_at + 2000;
    start_block(&platform, off_at);
    let off = status(&platform, SWITCH);
    assert!(off.is_off());
    assert_eq!(off.off_since_ms(), Some(off_at));

    // Off is latched: no vote changes it, a withdrawal included, and no block does.
    assert_matches!(
        refusal(vote(&platform, &mut evonodes[0], SWITCH, false).await),
        StateError::EmergencySwitchAlreadyOffError(_)
    );
    assert_matches!(
        refusal(vote(&platform, &mut evonodes[7], SWITCH, true).await),
        StateError::EmergencySwitchAlreadyOffError(_)
    );
    start_block(&platform, off_at + 100 * DAY);
    assert_eq!(status(&platform, SWITCH), off);
    assert!(platform
        .state
        .load()
        .emergency_switch_blocks_at(SWITCH, off_at + 100 * DAY));
    // The other switches are untouched.
    assert_eq!(
        status(&platform, EmergencySwitch::PlatformAddressSpends),
        EmergencySwitchStatus::default()
    );
}

#[tokio::test]
async fn should_pause_for_ten_days_at_two_thirds() {
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 3, true, 10);
    // Two of three at once: every tier below it is spent with it, and the longest pause runs.
    flip_all(&platform, &mut evonodes[0..2], SWITCH).await;
    start_block(&platform, START + 1000);
    let paused = status(&platform, SWITCH);
    assert_eq!(paused.pause_tiers_fired(), 3);
    assert_eq!(paused.paused_until_ms(), Some(START + 1000 + 10 * DAY));
    assert!(!paused.is_off());
}

#[tokio::test]
async fn should_hold_a_withdrawal_until_the_pause_ends_and_cap_the_changes() {
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 4, true, 10);
    let voter = &mut evonodes[0];

    // One of four is a quarter.
    vote(&platform, voter, SWITCH, true)
        .await
        .expect("expected the flip to be accepted");
    start_block(&platform, START + 1000);
    assert_eq!(status(&platform, SWITCH).pause_tiers_fired(), 1);

    // During the pause the flip stays.
    assert_matches!(
        refusal(vote(&platform, voter, SWITCH, false).await),
        StateError::EmergencySwitchFlipWithdrawalWhilePausedError(_)
    );
    start_block(&platform, START + 1000 + HOUR - 1);
    assert_matches!(
        refusal(vote(&platform, voter, SWITCH, false).await),
        StateError::EmergencySwitchFlipWithdrawalWhilePausedError(_)
    );

    // Once it has ended the flip is withdrawn, and the share falls in the next block.
    start_block(&platform, START + 1000 + HOUR);
    vote(&platform, voter, SWITCH, false)
        .await
        .expect("expected the withdrawal to be accepted");
    start_block(&platform, START + 2 * HOUR);
    assert_eq!(status(&platform, SWITCH).flipped_evonodes(), 0);

    // Flipping again reaches the quarter again, which is spent: no second pause.
    vote(&platform, voter, SWITCH, true)
        .await
        .expect("expected the second flip to be accepted");
    start_block(&platform, START + 3 * HOUR);
    let again = status(&platform, SWITCH);
    assert_eq!(again.flipped_evonodes(), 1);
    assert_eq!(again.pause_tiers_fired(), 1);
    assert!(!again.blocks_at(START + 3 * HOUR));

    // The fourth change is the last one this evonode has on this switch.
    vote(&platform, voter, SWITCH, false)
        .await
        .expect("expected the second withdrawal to be accepted");
    assert_matches!(
        refusal(vote(&platform, voter, SWITCH, true).await),
        StateError::EmergencySwitchFlipChangeLimitReachedError(_)
    );
    // Its changes on another switch are counted apart.
    vote(
        &platform,
        voter,
        EmergencySwitch::PlatformAddressSpends,
        true,
    )
    .await
    .expect("expected a flip of another switch to be accepted");
}

#[tokio::test]
async fn should_count_only_evonodes_that_are_in_the_list_and_not_banned() {
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 8, true, 10);
    // One of eight, under a quarter.
    flip_all(&platform, &mut evonodes[0..1], SWITCH).await;
    start_block(&platform, START + 1000);
    assert_eq!(status(&platform, SWITCH).pause_tiers_fired(), 0);

    // Four evonodes are banned: one of four is a quarter, with no new vote.
    for evonode in &evonodes[4..8] {
        change_masternode(&platform, evonode.pro_tx_hash, |masternode| {
            masternode.state.pose_ban_height = Some(40)
        });
    }
    start_block(&platform, START + 2000);
    let quarter = status(&platform, SWITCH);
    assert_eq!(quarter.total_evonodes(), 4);
    assert_eq!(quarter.flipped_evonodes(), 1);
    assert_eq!(quarter.pause_tiers_fired(), 1);

    // A banned evonode may vote, and its flip counts for nothing while it is banned.
    flip_all(&platform, &mut evonodes[4..5], SWITCH).await;
    start_block(&platform, START + 3000);
    assert_eq!(status(&platform, SWITCH).flipped_evonodes(), 1);
    // Revived, it counts: two of five is under a half.
    change_masternode(&platform, evonodes[4].pro_tx_hash, |masternode| {
        masternode.state.pose_ban_height = None
    });
    start_block(&platform, START + 4000);
    let revived = status(&platform, SWITCH);
    assert_eq!(revived.total_evonodes(), 5);
    assert_eq!(revived.flipped_evonodes(), 2);
    assert_eq!(revived.pause_tiers_fired(), 1);

    // An evonode that left the list is counted nowhere, even before its flip is removed.
    let mut platform_state = platform.state.load().clone().deref().clone();
    platform_state
        .full_masternode_list_mut()
        .remove(&ProTxHash::from_byte_array(
            evonodes[0].pro_tx_hash.to_buffer(),
        ));
    platform.state.store(Arc::new(platform_state));
    start_block(&platform, START + 5000);
    let after_removal = status(&platform, SWITCH);
    assert_eq!(after_removal.total_evonodes(), 4);
    assert_eq!(after_removal.flipped_evonodes(), 1);
}

#[tokio::test]
async fn should_refuse_a_withdrawal_to_core_while_the_switch_is_paused() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 4, true, 10);
    let mut rng = StdRng::seed_from_u64(567);
    let (identity, signer, _, withdrawal_key) =
        setup_identity_with_withdrawal_key_and_system_credits(
            &mut platform,
            77,
            KeyType::ECDSA_SECP256K1,
            dash_to_credits!(0.5),
        );
    let withdrawal = |nonce: IdentityNonce, signer: SimpleSigner, rng: &mut StdRng| {
        let script = CoreScript::random_p2pkh(rng);
        let identity = identity.clone();
        let withdrawal_key = withdrawal_key.clone();
        async move {
            IdentityCreditWithdrawalTransition::try_from_identity(
                &identity,
                Some(script),
                dash_to_credits!(0.1),
                Pooling::Never,
                1,
                0,
                signer,
                Some(&withdrawal_key),
                PreferredKeyPurposeForSigningWithdrawal::Any,
                nonce,
                platform_version,
                None,
            )
            .await
            .expect("expected a credit withdrawal transition")
            .serialize_to_bytes()
            .expect("expected to serialize the withdrawal")
        }
    };

    // Before anyone flips the switch a withdrawal goes through.
    process(&platform, withdrawal(2, signer.clone(), &mut rng).await)
        .expect("expected the withdrawal to be accepted");

    // One of four evonodes pauses transfers to Core for an hour.
    flip_all(&platform, &mut evonodes[0..1], SWITCH).await;
    let paused_at = START + 1000;
    start_block(&platform, paused_at);
    let serialized_withdrawal = withdrawal(3, signer.clone(), &mut rng).await;
    let refused = refusal(process(&platform, serialized_withdrawal.clone()));
    assert_matches!(
        &refused,
        StateError::StateTransitionRefusedByEmergencySwitchError(error)
            if error.switch() == SWITCH && error.paused_until_ms() == Some(paused_at + HOUR)
    );
    // A recheck drops it from the mempool as well.
    let rechecked = check_tx_at_all_levels(&platform, &serialized_withdrawal)
        .into_iter()
        .find(|(level, _)| matches!(level, CheckTxLevel::Recheck))
        .expect("expected a recheck")
        .1
        .expect("expected check tx to answer");
    assert!(!rechecked.is_valid());
    // This pause does not depend on the key that signed, so a recheck reads no signing key
    // for it.
    let signing_identity = StateTransition::deserialize_from_bytes_untrusted_in_version(
        &serialized_withdrawal,
        platform_version,
    )
    .expect("expected to deserialize the withdrawal")
    .emergency_switch_signing_identity_for_recheck(
        &platform.drive,
        &platform.state.load(),
        now(&platform),
        platform_version,
    )
    .expect("expected the recheck lookup to run");
    assert!(signing_identity.is_none());

    // The pause over, the same withdrawal goes through: the refusal used nothing of it.
    start_block(&platform, paused_at + HOUR);
    process(&platform, serialized_withdrawal).expect("expected the withdrawal to be accepted");
}

#[tokio::test]
async fn should_refuse_the_signer_of_a_gated_key_type_and_spare_the_votes_on_switches() {
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 4, true, 10);
    // Masternode voting keys are of this type.
    assert_eq!(evonodes[0].voting_key.key_type(), KeyType::ECDSA_HASH160);
    let switch = EmergencySwitch::KeyTypeEcdsaHash160;

    // Three of four turn the key type off.
    flip_all(&platform, &mut evonodes[0..3], switch).await;
    start_block(&platform, START + 1000);
    assert!(status(&platform, switch).is_off());

    // A vote on an emergency switch is still taken, signed with a key of that very type.
    vote(&platform, &mut evonodes[3], SWITCH, true)
        .await
        .expect("expected a vote on another switch to be accepted");

    // Every other transition a key of that type signs is refused.
    let platform_state = platform.state.load();
    let signing_identity = PartialIdentity {
        id: evonodes[3].pro_tx_hash,
        loaded_public_keys: [(evonodes[3].voting_key.id(), evonodes[3].voting_key.clone())].into(),
        balance: None,
        revision: None,
        not_found_public_keys: Default::default(),
    };
    let yes_no_vote = MasternodeVoteTransition::try_from_vote_with_signer(
        Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
            vote_poll_id: Identifier::new([9; 32]),
            vote_choice: YesNoAbstainVoteChoice::Yes,
        })),
        &evonodes[3].signer,
        evonodes[3].pro_tx_hash,
        &evonodes[3].voting_key,
        evonodes[3].nonce,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("expected to make the vote transition");
    // Check tx refuses it at both levels. A recheck verifies no signature, so it reads the
    // signing key while a switch refuses something: a transition the mempool admitted before
    // the switch was flipped leaves it without waiting for a proposer to try it.
    let serialized_vote = yes_no_vote
        .serialize_to_bytes()
        .expect("expected to serialize the vote");
    for (level, result) in check_tx_at_all_levels(&platform, &serialized_vote) {
        let result = result.expect("expected check tx to answer");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::StateTransitionRefusedByEmergencySwitchError(error)
            )] if error.switch() == switch,
            "check tx {level:?}"
        );
    }
    let read_for_recheck = StateTransition::from(yes_no_vote.clone())
        .emergency_switch_signing_identity_for_recheck(
            &platform.drive,
            &platform_state,
            now(&platform),
            PlatformVersion::latest(),
        )
        .expect("expected the recheck lookup to run")
        .expect("expected the signing key to be read while a key type is refused");
    assert_eq!(
        read_for_recheck
            .loaded_public_keys
            .get(&evonodes[3].voting_key.id())
            .map(|key| key.key_type()),
        Some(KeyType::ECDSA_HASH160)
    );
    // No switch gates a vote on a switch, so a recheck reads no signing key for one.
    let switch_vote = MasternodeVoteTransition::try_from_vote_with_signer(
        Vote::EmergencySwitchVote(EmergencySwitchVote::new(SWITCH, false)),
        &evonodes[3].signer,
        evonodes[3].pro_tx_hash,
        &evonodes[3].voting_key,
        evonodes[3].nonce,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("expected to make the vote transition");
    let read_for_switch_vote = StateTransition::from(switch_vote)
        .emergency_switch_signing_identity_for_recheck(
            &platform.drive,
            &platform_state,
            now(&platform),
            PlatformVersion::latest(),
        )
        .expect("expected the recheck lookup to run");
    assert!(read_for_switch_vote.is_none());

    let result = StateTransition::from(yes_no_vote)
        .validate_emergency_switches(
            Some(&signing_identity),
            &platform_state,
            now(&platform),
            PlatformVersion::latest(),
        )
        .expect("expected the check to run");
    assert_matches!(
        result.errors.as_slice(),
        [ConsensusError::StateError(
            StateError::StateTransitionRefusedByEmergencySwitchError(error)
        )] if error.switch() == switch && error.paused_until_ms().is_none()
    );
}

/// A masternode vote signed with an ML_DSA_44 voting key verifies: check tx admits it at both
/// levels and a block takes it. One whose signature the key did not make is refused unpaid.
///
/// The voter identities hold the key in the shape the system writes a voting key in (VOTING,
/// HIGH, read only), and are listed under the hash the key is found by. That is a fixture for
/// what a vote is checked against, not how a masternode comes to hold such a key.
#[tokio::test]
async fn should_take_a_vote_signed_with_an_ml_dsa_44_voting_key() {
    let mut platform = setup_platform();
    let mut evonodes = add_evonodes_voting_with_key_type(&mut platform, 4, KeyType::ML_DSA_44, 10);
    let voting_key = &evonodes[0].voting_key;
    assert_eq!(voting_key.key_type(), KeyType::ML_DSA_44);
    assert_eq!(voting_key.purpose(), Purpose::VOTING);
    assert_eq!(voting_key.security_level(), SecurityLevel::HIGH);
    assert!(voting_key.read_only());
    assert_eq!(voting_key.data().len(), 1312);

    vote(&platform, &mut evonodes[0], SWITCH, true)
        .await
        .expect("expected the vote of an ML_DSA_44 voting key to be accepted");
    start_block(&platform, START + 1000);
    assert!(status(&platform, SWITCH).is_paused_at(START + 1000));

    // The same evonode's next vote, signed with the seed of another key: the signature is a
    // well formed ML-DSA-44 signature that its voting key did not make.
    let mut forger = SimpleSigner::default();
    forger.add_identity_public_key(evonodes[1].voting_key.clone(), [0xEE; 32]);
    let forged = MasternodeVoteTransition::try_from_vote_with_signer(
        Vote::EmergencySwitchVote(EmergencySwitchVote::new(SWITCH, true)),
        &forger,
        evonodes[1].pro_tx_hash,
        &evonodes[1].voting_key,
        evonodes[1].nonce,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("expected to make the vote transition");
    assert_matches!(
        process(
            &platform,
            forged
                .serialize_to_bytes()
                .expect("expected to serialize the vote")
        ),
        Err(UnpaidConsensusError(ConsensusError::SignatureError(
            SignatureError::InvalidStateTransitionSignatureError(_)
        )))
    );
}

/// The switch of the ML_DSA_44 key type gates what a key of the type signs, a vote on a poll
/// included, and spares a vote on an emergency switch, as the switch of every key type does:
/// the exemption is for the kind of vote, whatever key signs it. So evonodes that vote with
/// ML_DSA_44 keys can turn the key type off and still vote on the switches.
#[tokio::test]
async fn should_spare_a_switch_vote_signed_with_an_ml_dsa_44_key_while_the_key_type_is_off() {
    let mut platform = setup_platform();
    let mut evonodes = add_evonodes_voting_with_key_type(&mut platform, 4, KeyType::ML_DSA_44, 10);
    let switch = EmergencySwitch::KeyTypeMlDsa44;

    // Three of four turn the key type off, each vote signed with a key of that very type.
    flip_all(&platform, &mut evonodes[0..3], switch).await;
    start_block(&platform, START + 1000);
    assert!(status(&platform, switch).is_off());
    // The switch of ML_DSA_65, the other parameter set of the scheme, is untouched.
    assert!(!status(&platform, EmergencySwitch::KeyTypeMlDsa65).is_off());

    // A vote on an emergency switch is still taken.
    vote(&platform, &mut evonodes[3], SWITCH, true)
        .await
        .expect("expected a vote on another switch to be accepted");

    // A vote on a poll, signed with the same key, is refused by the switch, in check tx at
    // both levels and when the switches are checked for a block.
    let yes_no_vote = MasternodeVoteTransition::try_from_vote_with_signer(
        Vote::YesNoVote(YesNoVote::V0(YesNoVoteV0 {
            vote_poll_id: Identifier::new([9; 32]),
            vote_choice: YesNoAbstainVoteChoice::Yes,
        })),
        &evonodes[3].signer,
        evonodes[3].pro_tx_hash,
        &evonodes[3].voting_key,
        evonodes[3].nonce,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("expected to make the vote transition");
    let serialized_vote = yes_no_vote
        .serialize_to_bytes()
        .expect("expected to serialize the vote");
    for (level, result) in check_tx_at_all_levels(&platform, &serialized_vote) {
        let result = result.expect("expected check tx to answer");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::StateTransitionRefusedByEmergencySwitchError(error)
            )] if error.switch() == switch,
            "check tx {level:?}"
        );
    }
    assert_matches!(
        refusal(process(&platform, serialized_vote)),
        StateError::StateTransitionRefusedByEmergencySwitchError(error)
            if error.switch() == switch && error.paused_until_ms().is_none()
    );
}

/// A serialized transfer of a hundredth of a Dash from `input` to `output`.
async fn spend(
    signer: &TestAddressSigner,
    input: PlatformAddress,
    output: PlatformAddress,
    nonce: u32,
) -> Vec<u8> {
    AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        [(input, (nonce, dash_to_credits!(0.01)))].into(),
        [(output, dash_to_credits!(0.01))].into(),
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        signer,
        0,
        PlatformVersion::latest(),
    )
    .await
    .expect("expected to make the transfer")
    .serialize_to_bytes()
    .expect("expected to serialize the transfer")
}

/// A spend from a `P2pqkh` address is gated by the switch of the key type that signs it, in
/// both forms of its witness, and not by `PlatformAddressSpends`: stopping the ECDSA
/// addresses stops a `P2pkh` spend and lets a `P2pqkh` one through.
#[tokio::test]
async fn should_gate_a_p2pqkh_spend_by_its_key_type_and_not_by_platform_address_spends() {
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 4, true, 10);

    let mut signer = TestAddressSigner::new();
    let p2pkh = signer.add_p2pkh([1; 32]);
    let p2pqkh = signer.add_p2pqkh([2; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    for address in [p2pkh, p2pqkh] {
        setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));
    }
    // One of four evonodes pauses the ECDSA addresses for an hour. The P2PKH spend is
    // refused, and the P2PQKH spend, which stores its key on the way, goes through.
    flip_all(
        &platform,
        &mut evonodes[0..1],
        EmergencySwitch::PlatformAddressSpends,
    )
    .await;
    start_block(&platform, START + 1000);
    assert_matches!(
        refusal(process(&platform, spend(&signer, p2pkh, output, 1).await)),
        StateError::StateTransitionRefusedByEmergencySwitchError(error)
            if error.switch() == EmergencySwitch::PlatformAddressSpends
    );
    signer.set_p2pqkh_witness_form(&p2pqkh, P2pqkhWitnessForm::CarriesPublicKeyToStore);
    process(&platform, spend(&signer, p2pqkh, output, 1).await)
        .expect("expected the P2PQKH spend to go through");

    // The pause over, the P2PKH spend goes through. Then the key type is paused: both forms
    // of the P2PQKH witness are refused, and the P2PKH spend still goes through.
    start_block(&platform, START + 1000 + HOUR);
    process(&platform, spend(&signer, p2pkh, output, 1).await)
        .expect("expected the P2PKH spend to go through");
    flip_all(
        &platform,
        &mut evonodes[1..2],
        EmergencySwitch::KeyTypeMlDsa65,
    )
    .await;
    start_block(&platform, START + 2 * HOUR);
    for form in [
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    ] {
        signer.set_p2pqkh_witness_form(&p2pqkh, form);
        assert_matches!(
            refusal(process(&platform, spend(&signer, p2pqkh, output, 2).await)),
            StateError::StateTransitionRefusedByEmergencySwitchError(error)
                if error.switch() == EmergencySwitch::KeyTypeMlDsa65,
            "{form:?}"
        );
    }
    process(&platform, spend(&signer, p2pkh, output, 2).await)
        .expect("expected the P2PKH spend to go through");

    // The pause over, the witness that leaves the key out is taken.
    start_block(&platform, START + 3 * HOUR);
    process(&platform, spend(&signer, p2pqkh, output, 2).await)
        .expect("expected the P2PQKH spend to go through");
}

/// A spend from a `P2pqkh` address of an ML_DSA_65_ECDSA_P384 key is gated by the switch of
/// that key type alone. The switch of ML_DSA_65, the scheme of one of its halves, stops the
/// address of an ML-DSA-65 key and lets the composite one through, and the reverse.
#[tokio::test]
async fn should_gate_a_composite_p2pqkh_spend_by_the_switch_of_its_own_key_type() {
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 4, true, 10);

    let mut signer = TestAddressSigner::new();
    let ml_dsa_65 = signer.add_p2pqkh([1; 32]);
    let composite = signer.add_p2pqkh_of_key_type(KeyType::ML_DSA_65_ECDSA_P384, [2; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    for address in [ml_dsa_65, composite] {
        setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));
    }

    // One of four evonodes pauses ML_DSA_65 for an hour.
    flip_all(
        &platform,
        &mut evonodes[0..1],
        EmergencySwitch::KeyTypeMlDsa65,
    )
    .await;
    start_block(&platform, START + 1000);
    assert_matches!(
        refusal(process(&platform, spend(&signer, ml_dsa_65, output, 1).await)),
        StateError::StateTransitionRefusedByEmergencySwitchError(error)
            if error.switch() == EmergencySwitch::KeyTypeMlDsa65
    );
    signer.set_p2pqkh_witness_form(&composite, P2pqkhWitnessForm::CarriesPublicKeyToStore);
    process(&platform, spend(&signer, composite, output, 1).await)
        .expect("expected the composite spend to go through");

    // The pause over, another evonode pauses the composite key type: both forms of its
    // witness are refused, and the ML-DSA-65 address spends.
    start_block(&platform, START + 1000 + HOUR);
    flip_all(
        &platform,
        &mut evonodes[1..2],
        EmergencySwitch::KeyTypeMlDsa65EcdsaP384,
    )
    .await;
    start_block(&platform, START + 2 * HOUR);
    for form in [
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    ] {
        signer.set_p2pqkh_witness_form(&composite, form);
        assert_matches!(
            refusal(process(&platform, spend(&signer, composite, output, 2).await)),
            StateError::StateTransitionRefusedByEmergencySwitchError(error)
                if error.switch() == EmergencySwitch::KeyTypeMlDsa65EcdsaP384,
            "{form:?}"
        );
    }
    process(&platform, spend(&signer, ml_dsa_65, output, 1).await)
        .expect("expected the ML-DSA-65 spend to go through");

    // The pause over, the witness that leaves the composite key out is taken.
    start_block(&platform, START + 3 * HOUR);
    process(&platform, spend(&signer, composite, output, 2).await)
        .expect("expected the composite spend to go through");
}

/// A withdrawal signed with an ML_DSA_65_ECDSA_P384_HASH256 key is gated by the switch of that
/// key type alone: pausing the composite key it is the hash of lets it through, and pausing its
/// own type refuses it until the pause ends.
#[tokio::test]
async fn should_gate_a_hashed_composite_identity_key_by_the_switch_of_its_own_key_type() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 4, true, 10);
    let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
    let private_key = [0x39; 80];
    let transfer_key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::TRANSFER,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: key_type
            .public_key_data_from_private_key_slice(&private_key, Network::Testnet)
            .expect("expected key data")
            .into(),
        disabled_at: None,
    }
    .into();
    let mut signer = SimpleSigner::default();
    signer
        .add_identity_public_key_with_private_key_bytes(transfer_key.clone(), private_key.to_vec());
    let identity: Identity = IdentityV0 {
        id: Identifier::from([0x5c; 32]),
        public_keys: [(transfer_key.id(), transfer_key.clone())].into(),
        balance: dash_to_credits!(0.5),
        revision: 0,
    }
    .into();
    platform
        .drive
        .add_new_identity(
            identity.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to add the identity");
    platform
        .drive
        .add_to_system_credits(dash_to_credits!(0.5), None, platform_version)
        .expect("expected to add the credits to the system");
    let mut rng = StdRng::seed_from_u64(568);
    let withdrawal = |nonce: IdentityNonce, rng: &mut StdRng| {
        let script = CoreScript::random_p2pkh(rng);
        let (identity, transfer_key, signer) = (&identity, &transfer_key, signer.clone());
        async move {
            IdentityCreditWithdrawalTransition::try_from_identity(
                identity,
                Some(script),
                dash_to_credits!(0.1),
                Pooling::Never,
                1,
                0,
                signer,
                Some(transfer_key),
                PreferredKeyPurposeForSigningWithdrawal::Any,
                nonce,
                platform_version,
                None,
            )
            .await
            .expect("expected a credit withdrawal transition")
            .serialize_to_bytes()
            .expect("expected to serialize the withdrawal")
        }
    };

    // One of four evonodes pauses the full composite key type: the hashed key signs on.
    flip_all(
        &platform,
        &mut evonodes[0..1],
        EmergencySwitch::KeyTypeMlDsa65EcdsaP384,
    )
    .await;
    start_block(&platform, START + 1000);
    process(&platform, withdrawal(1, &mut rng).await)
        .expect("expected the withdrawal to be accepted");

    // Another pauses the hashed key type, and a withdrawal is refused unpaid.
    let own = EmergencySwitch::KeyTypeMlDsa65EcdsaP384Hash256;
    flip_all(&platform, &mut evonodes[1..2], own).await;
    let paused_at = START + 2000;
    start_block(&platform, paused_at);
    let serialized_withdrawal = withdrawal(2, &mut rng).await;
    assert_matches!(
        refusal(process(&platform, serialized_withdrawal.clone())),
        StateError::StateTransitionRefusedByEmergencySwitchError(error)
            if error.switch() == own && error.paused_until_ms() == Some(paused_at + HOUR)
    );

    // The pause over, the same withdrawal goes through.
    start_block(&platform, paused_at + HOUR);
    process(&platform, serialized_withdrawal).expect("expected the withdrawal to be accepted");
}

#[tokio::test]
async fn should_refuse_a_shielded_transition_while_the_shielded_pools_switch_is_paused() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 4, true, 10);
    let switch = EmergencySwitch::ShieldedPools;

    // A shielded transfer of the right shape that pays the fee of its one action, with a
    // proof that proves nothing.
    let shielded_transfer = StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
        ShieldedTransferTransitionV0 {
            actions: vec![create_dummy_serialized_action()],
            value_balance: dummy_transfer_fee(1, platform_version),
            anchor: [42; 32],
            proof: vec![0; 100],
            binding_signature: [0; 64],
        },
    ))
    .serialize_to_bytes()
    .expect("expected to serialize the shielded transfer");
    let refused_by_the_switch = |result: &Result<(), StateTransitionExecutionResult>| {
        matches!(
            result,
            Err(UnpaidConsensusError(ConsensusError::StateError(
                StateError::StateTransitionRefusedByEmergencySwitchError(_)
            )))
        )
    };

    // Before anyone flips the switch the transfer reaches the pool's own checks, and those
    // refuse it.
    let before = process(&platform, shielded_transfer.clone());
    assert!(before.is_err());
    assert!(!refused_by_the_switch(&before), "{before:?}");

    // One of four evonodes pauses the shielded pools for an hour. The switch refuses the
    // transfer, in check tx and in a block, before anything of its bundle is verified.
    flip_all(&platform, &mut evonodes[0..1], switch).await;
    let paused_at = START + 1000;
    start_block(&platform, paused_at);
    for (level, result) in check_tx_at_all_levels(&platform, &shielded_transfer) {
        let result = result.expect("expected check tx to answer");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::StateTransitionRefusedByEmergencySwitchError(error)
            )] if error.switch() == switch,
            "check tx {level:?}"
        );
    }
    assert_matches!(
        refusal(process(&platform, shielded_transfer.clone())),
        StateError::StateTransitionRefusedByEmergencySwitchError(error)
            if error.switch() == switch && error.paused_until_ms() == Some(paused_at + HOUR)
    );
    // The other switches stand where they stood.
    assert_eq!(status(&platform, SWITCH), EmergencySwitchStatus::default());

    // The pause over, the transfer reaches the pool's own checks again.
    start_block(&platform, paused_at + HOUR);
    let after = process(&platform, shielded_transfer);
    assert!(after.is_err());
    assert!(!refused_by_the_switch(&after), "{after:?}");
}

#[tokio::test]
async fn should_refuse_an_asset_lock_while_asset_lock_funding_is_paused_and_leave_it_unused() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 4, true, 10);
    let switch = EmergencySwitch::AssetLockFunding;
    let mut rng = StdRng::seed_from_u64(567);
    let (identity, _, _, _) = setup_identity_with_withdrawal_key_and_system_credits(
        &mut platform,
        77,
        KeyType::ECDSA_SECP256K1,
        dash_to_credits!(0.5),
    );
    // A top up of the identity from an asset lock of its own, claimed with the lock's
    // one-time key.
    let top_up = |rng: &mut StdRng| {
        let (_, one_time_private_key) = KeyType::ECDSA_SECP256K1
            .random_public_and_private_key_data(rng, platform_version)
            .expect("expected a one-time key");
        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(
                PrivateKey::from_byte_array(&one_time_private_key, Network::Testnet)
                    .expect("expected a private key"),
            ),
            None,
        );
        IdentityTopUpTransition::try_from_identity_with_private_key(
            &identity,
            asset_lock_proof,
            one_time_private_key.as_slice(),
            0,
            platform_version,
            None,
        )
        .expect("expected an identity top up transition")
        .serialize_to_bytes()
        .expect("expected to serialize the top up")
    };
    let balance = |platform: &TempPlatform<MockCoreRPCLike>| {
        platform
            .drive
            .fetch_identity_balance(identity.id().into_buffer(), None, platform_version)
            .expect("expected to read the balance")
            .expect("expected the identity to have a balance")
    };

    // Before anyone flips the switch an asset lock tops the identity up.
    let balance_at_start = balance(&platform);
    process(&platform, top_up(&mut rng)).expect("expected the top up to be accepted");
    let balance_after_first = balance(&platform);
    assert!(balance_after_first > balance_at_start);

    // One of four evonodes pauses funding from Core for an hour. The switch refuses a top up
    // from another asset lock, in check tx and in a block, and nothing is credited.
    flip_all(&platform, &mut evonodes[0..1], switch).await;
    let paused_at = START + 1000;
    start_block(&platform, paused_at);
    let refused_top_up = top_up(&mut rng);
    for (level, result) in check_tx_at_all_levels(&platform, &refused_top_up) {
        let result = result.expect("expected check tx to answer");
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::StateTransitionRefusedByEmergencySwitchError(error)
            )] if error.switch() == switch,
            "check tx {level:?}"
        );
    }
    assert_matches!(
        refusal(process(&platform, refused_top_up.clone())),
        StateError::StateTransitionRefusedByEmergencySwitchError(error)
            if error.switch() == switch && error.paused_until_ms() == Some(paused_at + HOUR)
    );
    assert_eq!(balance(&platform), balance_after_first);
    // Transfers to Core are another switch, and it stands where it stood.
    assert_eq!(status(&platform, SWITCH), EmergencySwitchStatus::default());

    // The pause over, the same top up goes through: the refusal did not use its asset lock.
    start_block(&platform, paused_at + HOUR);
    process(&platform, refused_top_up).expect("expected the top up to be accepted");
    assert!(balance(&platform) > balance_after_first);
}

#[tokio::test]
async fn should_read_the_statuses_back_when_the_state_is_loaded() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut evonodes = add_voters(&mut platform, 2, true, 10);
    flip_all(&platform, &mut evonodes[0..1], SWITCH).await;
    start_block(&platform, START + 1000);
    let statuses = platform.state.load().emergency_switch_statuses().clone();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[&SWITCH].pause_tiers_fired(), 2);

    // The statuses are not in the saved record: a state loaded from storage reads them from
    // where the block wrote them.
    let committed_state = platform.state.load();
    let transaction = platform.drive.grove.start_transaction();
    platform
        .store_platform_state(&committed_state, Some(&transaction), platform_version)
        .expect("expected to store the platform state");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit transaction");
    let loaded =
        Platform::<MockCoreRPCLike>::fetch_platform_state(&platform.drive, None, platform_version)
            .expect("expected to fetch the platform state")
            .expect("expected a stored platform state");
    assert_eq!(loaded.emergency_switch_statuses(), &statuses);
}

#[tokio::test]
async fn should_do_nothing_before_the_switches_exist() {
    let platform_version = PlatformVersion::get(15).expect("protocol version 15 exists");
    let platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(15)
        .build_with_mock_rpc()
        .set_genesis_state();
    let root_hash = || {
        platform
            .drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("root hash")
    };
    let before = root_hash();
    let mut block_platform_state = PlatformState::clone(&platform.state.load());
    let transaction = platform.drive.grove.start_transaction();
    platform
        .evaluate_emergency_switches(
            &mut block_platform_state,
            &BlockInfo::default_with_time(START),
            Some(&transaction),
            platform_version,
        )
        .expect("expected the call to return");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit transaction");
    assert_eq!(root_hash(), before);
    assert!(block_platform_state.emergency_switch_statuses().is_empty());
}

#[tokio::test]
async fn should_exempt_an_emergency_flip_from_archive_settlement() {
    let mut fees = vec![];
    let mut closed = PlatformVersion::latest().clone();
    closed.dpp.methods.archive_fee = None;
    for pv in [&closed, PlatformVersion::latest()] {
        let mut p = setup_platform();
        let voters = add_voters(&mut p, 1, true, 10);
        let voter = &voters[0];
        let mut state = PlatformState::clone(&p.state.load());
        state.set_current_protocol_version_in_consensus(pv.protocol_version);
        p.state.store(Arc::new(state));
        let raw = MasternodeVoteTransition::try_from_vote_with_signer(
            Vote::EmergencySwitchVote(EmergencySwitchVote::new(SWITCH, true)),
            &voter.signer,
            voter.pro_tx_hash,
            &voter.voting_key,
            voter.nonce,
            pv,
            None,
        )
        .await
        .unwrap()
        .serialize_to_bytes()
        .unwrap();
        for (_, answer) in check_tx_at_all_levels(&p, &raw) {
            assert!(answer.unwrap().is_valid());
        }
        let tx = p.drive.grove.start_transaction();
        let block = p
            .platform
            .process_raw_state_transitions(
                &[raw],
                &p.state.load(),
                &BlockInfo::default_with_time(now(&p)),
                &tx,
                pv,
                false,
                None,
            )
            .unwrap();
        assert_eq!(block.valid_count(), 1);
        assert_eq!(block.aggregated_fees().archive_fee, 0);
        fees.push(block.aggregated_fees().clone());
    }
    assert_eq!(fees[0], fees[1]);
}

/// The second flip of an evonode changes nothing, and nobody pays for it.
#[tokio::test]
async fn should_order_one_flip_of_a_switch_by_an_evonode() {
    let mut platform = setup_platform();
    platform
        .core_rpc
        .expect_get_best_chain_lock()
        .returning(|| {
            Ok(ChainLock {
                block_height: 43,
                block_hash: BlockHash::all_zeros(),
                signature: [0; 96].into(),
            })
        });
    let version = PlatformVersion::latest();
    let voters = add_voters(&mut platform, 1, true, 100);
    let voter = &voters[0];
    let mut flips = Vec::new();
    for nonce in 1..=5 {
        let vote = MasternodeVoteTransition::try_from_vote_with_signer(
            Vote::EmergencySwitchVote(EmergencySwitchVote::new(SWITCH, true)),
            &voter.signer,
            voter.pro_tx_hash,
            &voter.voting_key,
            nonce,
            version,
            None,
        );
        flips.push(vote.await.unwrap());
    }
    let flips = flips.iter().map(|flip| flip.serialize_to_bytes().unwrap());
    let flips: Vec<_> = flips.collect();
    let time = now(&platform) + 1000;
    // The identity of a voter owns nothing, and a flip is free.
    assert_eq!(standing(&platform, &flips[0]), Standing::Funded);
    assert_eq!(order_and_run(&platform, &flips, time), (1, 0));
}
