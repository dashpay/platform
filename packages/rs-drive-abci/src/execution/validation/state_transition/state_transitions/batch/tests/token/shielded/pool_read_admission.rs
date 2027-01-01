//! What the mempool does with the token shielded pool reads of a batch of one item.
//!
//! A block reads the anchor and the nullifiers of a spend in the pool action's state validation,
//! bills the batch for those reads, and refuses a stale anchor with a fee. A batch of one item
//! is admitted on another path than a batch of several, and that path has to reach the same
//! conclusions: a stale anchor is refused with the block's error and without a fee, on the first
//! check and on the recheck, and the reads of a batch that passes are in the fee estimate, in the
//! balance its payer is held to and in the gas it reports.
//!
//! The helpers here serve the split form too (`split_batch::check_tx`).

use super::token_shielded_pool_tests::{
    build_shield_bundle, build_spend_bundle, enable_shielded_pool, insert_token_pool_anchor,
    platform_with_latest_version, process_at_protocol_version, spendable_note, SHIELD_AMOUNT,
};
use super::*;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::execution::check_tx::{CheckTxLevel, CheckTxResult};
use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::check_tx::{
    check, OMIT_POOL_READ_COST,
};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::consensus::codes::ErrorWithCode;
use dpp::fee::fee_result::FeeResult;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::shielded::token_unshield_extra_sighash_data_v0;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::validation::ValidationResult;

type Platform = TempPlatform<MockCoreRPCLike>;

/// 2 Dash, more than any batch here is held to.
const AMPLE_BALANCE: u64 = 200_000_000_000;

fn submit(
    platform: &Platform,
    transaction: &[u8],
    witness: &[u8],
    level: CheckTxLevel,
    platform_version: &PlatformVersion,
) -> ValidationResult<CheckTxResult, ConsensusError> {
    check(platform, transaction, witness, level, platform_version).expect("check tx")
}

fn set_balance(
    platform: &Platform,
    identity: Identifier,
    target: u64,
    platform_version: &PlatformVersion,
) {
    let id = identity.to_buffer();
    let balance = platform
        .drive
        .fetch_identity_balance(id, None, platform_version)
        .expect("fetch balance")
        .expect("identity exists");
    if balance > target {
        platform
            .drive
            .remove_from_identity_balance(
                id,
                balance - target,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("remove balance");
    } else if balance < target {
        platform
            .drive
            .add_to_identity_balance(
                id,
                target - balance,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("add balance");
    }
}

/// What reading `anchor` and each of `nullifiers` in the pool of `token_id` costs: the pool holds
/// the anchor and none of the nullifiers.
pub(super) fn pool_reads_fee(
    platform: &Platform,
    token_id: Identifier,
    anchor: &[u8; 32],
    nullifiers: &[[u8; 32]],
    platform_version: &PlatformVersion,
) -> FeeResult {
    let mut operations = vec![];
    assert!(platform
        .drive
        .has_token_pool_anchor(
            &token_id.to_buffer(),
            anchor,
            None,
            &mut operations,
            platform_version,
        )
        .expect("anchor read"));
    let anchor_reads = operations.len();
    assert!(anchor_reads > 0);
    for nullifier in nullifiers {
        assert!(!platform
            .drive
            .has_token_pool_nullifier(
                &token_id.to_buffer(),
                nullifier,
                None,
                &mut operations,
                platform_version,
            )
            .expect("nullifier read"));
    }
    assert!(operations.len() > anchor_reads);
    let fee = platform
        .drive
        .calculate_fee(
            None,
            Some(operations),
            &BlockInfo::default().epoch,
            platform_version,
        )
        .expect("fee of the pool reads");
    assert!(fee.processing_fee > 0);
    fee
}

/// Check tx refuses the transaction for its anchor at both levels, without an estimate and so
/// without a fee. Returns the code of the refusal.
pub(super) fn assert_stale_anchor_is_refused_unpaid(
    platform: &Platform,
    transaction: &[u8],
    witness: &[u8],
    anchor: [u8; 32],
    platform_version: &PlatformVersion,
) -> u32 {
    let codes = [FirstTimeCheck, Recheck].map(|level| {
        let refusal = submit(platform, transaction, witness, level, platform_version);
        assert_matches!(
            refusal.errors.as_slice(),
            [ConsensusError::StateError(StateError::InvalidAnchorError(error))]
                if error.anchor() == anchor,
            "{level:?}: {refusal:?}"
        );
        let code = refusal.errors[0].code();
        let data = refusal.data.expect("check tx result");
        assert!(data.fee_result.is_none(), "{level:?}");
        assert_eq!(data.gas_wanted, 0, "{level:?}");
        code
    });
    assert_eq!(codes[0], codes[1]);
    codes[0]
}

/// The balance check tx admits the transaction at, found by giving the payer what each refusal
/// asks for.
fn balance_that_admits(
    platform: &Platform,
    payer: Identifier,
    transaction: &[u8],
    witness: &[u8],
    level: CheckTxLevel,
    platform_version: &PlatformVersion,
) -> u64 {
    let mut balance = 1;
    for _ in 0..4 {
        set_balance(platform, payer, balance, platform_version);
        let result = submit(platform, transaction, witness, level, platform_version);
        if result.is_valid() {
            return balance;
        }
        let [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))] =
            result.errors.as_slice()
        else {
            panic!("{level:?} at {balance}: {result:?}")
        };
        assert!(error.required_balance > balance, "{level:?}: {error:?}");
        balance = error.required_balance;
    }
    panic!("{level:?}: not admitted at {balance}")
}

/// Check tx admits the transaction at both levels with `reads`, what its pool reads cost, in
/// the estimate, in the gas it reports and in the balance its payer is held to.
pub(super) fn assert_pool_reads_are_metered(
    platform: &Platform,
    payer: Identifier,
    transaction: &[u8],
    witness: &[u8],
    reads: &FeeResult,
    platform_version: &PlatformVersion,
) {
    let submit = |level| submit(platform, transaction, witness, level, platform_version);
    let set_balance = |target| set_balance(platform, payer, target, platform_version);
    for level in [FirstTimeCheck, Recheck] {
        // What the same batch is held to with its pool reads left out of the estimate
        OMIT_POOL_READ_COST.set(true);
        set_balance(AMPLE_BALANCE);
        let unmetered = submit(level);
        assert!(unmetered.is_valid(), "{level:?}: {unmetered:?}");
        let unmetered = unmetered.into_data().expect("check tx result");
        let unmetered_balance = balance_that_admits(
            platform,
            payer,
            transaction,
            witness,
            level,
            platform_version,
        );
        OMIT_POOL_READ_COST.set(false);

        set_balance(AMPLE_BALANCE);
        let metered = submit(level);
        assert!(metered.is_valid(), "{level:?}: {metered:?}");
        let metered = metered.into_data().expect("check tx result");
        let mut expected = unmetered.fee_result.expect("estimate without the reads");
        expected
            .checked_add_assign(reads.clone())
            .expect("no overflow");
        assert_eq!(metered.fee_result, Some(expected), "{level:?}");
        assert_eq!(
            metered.gas_wanted,
            unmetered.gas_wanted + reads.processing_fee,
            "{level:?}"
        );

        // The balance that paid for everything but the reads no longer admits the batch
        set_balance(unmetered_balance);
        let short = submit(level);
        assert_matches!(
            short.errors.as_slice(),
            [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))]
                if error.required_balance == unmetered_balance + reads.processing_fee,
            "{level:?}: {short:?}"
        );
        set_balance(unmetered_balance + reads.processing_fee);
        let paid = submit(level);
        assert!(paid.is_valid(), "{level:?}: {paid:?}");
    }
    set_balance(AMPLE_BALANCE);
}

/// The error a block charges the transaction for. The block is not committed, so the
/// transaction can be checked again afterwards.
fn paid_error_in_a_block(
    platform: &Platform,
    transaction: &[u8],
    platform_version: &PlatformVersion,
) -> ConsensusError {
    let state = platform.state.load();
    let block = platform.drive.grove.start_transaction();
    let result = platform
        .platform
        .process_raw_state_transitions(
            &[transaction.to_vec()],
            &state,
            &BlockInfo::default(),
            &block,
            platform_version,
            false,
            None,
        )
        .expect("process state transition");
    drop(block);
    // Dropping the GroveDB transaction does not discard the contracts the block cached
    platform.drive.cache.data_contracts.clear_block_cache();
    let [StateTransitionExecutionResult::PaidConsensusError { error, .. }] =
        result.execution_results().as_slice()
    else {
        panic!("expected a paid refusal, got {result:?}")
    };
    error.clone()
}

/// A batch of one unshield in the legacy form, at the protocol version `platform` runs: its
/// stale anchor is refused by check tx without a fee and charged by a block, with one error, and
/// once the pool holds the anchor the batch is admitted and pays for its pool reads.
async fn stale_anchor_then_metered_reads_of_a_legacy_form_batch_of_one_item(
    mut platform: Platform,
    platform_version: &PlatformVersion,
) {
    let mut rng = StdRng::seed_from_u64(71_210);

    let (identity, signer, key) = setup_identity(&mut platform, rng.gen(), AMPLE_BALANCE);
    let (recipient, _, _) = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.1));
    let (contract, token_id) = create_token_contract_with_owner_identity(
        &mut platform,
        identity.id(),
        Some(enable_shielded_pool),
        None,
        None,
        None,
        platform_version,
    );

    let shield = BatchTransition::new_token_shield_transition(
        token_id,
        identity.id(),
        contract.id(),
        0,
        SHIELD_AMOUNT,
        build_shield_bundle(
            SHIELD_AMOUNT,
            73,
            TokenTransitionActionType::Shield,
            token_id,
            identity.id(),
        ),
        &key,
        2,
        0,
        &signer,
        platform_version,
        None,
    )
    .await
    .expect("token shield transition");
    assert_matches!(
        process_at_protocol_version(&platform, &shield, platform_version)
            .execution_results()
            .as_slice(),
        [StateTransitionExecutionResult::SuccessfulExecution { .. }]
    );

    let (note, anchor, merkle_path) = spendable_note(6_000, 3);
    let amount = 4_000;
    let extra = token_unshield_extra_sighash_data_v0(
        &token_id.to_buffer(),
        &identity.id().to_buffer(),
        &recipient.id().to_buffer(),
        amount,
    );
    let (bundle, _) = build_spend_bundle(note, merkle_path, anchor, amount, &extra, 74);
    let nullifiers: Vec<[u8; 32]> = bundle
        .actions
        .iter()
        .map(|action| action.nullifier)
        .collect();
    let unshield = BatchTransition::new_token_unshield_transition(
        token_id,
        identity.id(),
        contract.id(),
        0,
        amount,
        recipient.id(),
        bundle,
        &key,
        3,
        0,
        &signer,
        platform_version,
        None,
    )
    .await
    .expect("token unshield transition")
    .serialize_to_bytes()
    .expect("serialize transition");

    // The pool does not hold the anchor the spend was built on.
    let code = assert_stale_anchor_is_refused_unpaid(
        &platform,
        &unshield,
        &[],
        anchor.to_bytes(),
        platform_version,
    );
    let charged = paid_error_in_a_block(&platform, &unshield, platform_version);
    assert_matches!(
        &charged,
        ConsensusError::StateError(StateError::InvalidAnchorError(error))
            if error.anchor() == anchor.to_bytes()
    );
    assert_eq!(charged.code(), code);

    // Once the pool holds it, the same batch is admitted and pays for the reads.
    insert_token_pool_anchor(&platform, token_id, &anchor);
    let reads = pool_reads_fee(
        &platform,
        token_id,
        &anchor.to_bytes(),
        &nullifiers,
        platform_version,
    );
    assert_pool_reads_are_metered(
        &platform,
        identity.id(),
        &unshield,
        &[],
        &reads,
        platform_version,
    );
}

#[tokio::test]
async fn should_refuse_a_stale_anchor_unpaid_and_meter_the_pool_reads_of_a_legacy_form_batch_of_one_item(
) {
    stale_anchor_then_metered_reads_of_a_legacy_form_batch_of_one_item(
        platform_with_latest_version(),
        PlatformVersion::latest(),
    )
    .await;
}

/// Protocol version 15 is the last shipped one, and it selects generation 0 of check tx and of
/// the event check tx builds, which this admission was added to in place. A block there charges
/// a stale anchor as it did before, and check tx there now gives the same answers as at the
/// latest protocol version.
#[tokio::test]
async fn should_charge_a_stale_anchor_in_a_block_and_refuse_it_in_check_tx_at_protocol_version_15()
{
    let platform_version = PlatformVersion::get(15).expect("protocol version 15");
    stale_anchor_then_metered_reads_of_a_legacy_form_batch_of_one_item(
        TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state(),
        platform_version,
    )
    .await;
}
