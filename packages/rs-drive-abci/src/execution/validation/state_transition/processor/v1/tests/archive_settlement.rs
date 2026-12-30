mod pv16_address;
pub(in crate::execution::validation::state_transition) mod split;

use super::super::shielded_tests::{notes, notes_of_value, shield_from_asset_lock};
use super::*;
use crate::execution::validation::state_transition::processor::process_state_transition;
use crate::execution::validation::state_transition::check_tx_verification::state_transition_to_execution_event_for_check_tx;
use crate::execution::check_tx::CheckTxResult;
use crate::execution::platform_events::state_transition_processing::test_fault_injection::with_metered_overrun;
use crate::execution::types::contract_work::ContractWork;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::processor::traits::shielded_proof::StateTransitionShieldedMinimumFeeValidationV0;
use crate::execution::validation::state_transition::shielded_withdrawal::StateTransitionShieldedWithdrawalTransitionActionTransformer;
use crate::execution::validation::state_transition::spendable_after_top_up;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::{pad_contract, resign_with_contract};
use crate::execution::validation::state_transition::state_transitions::shielded_common::read_pool_total_balance;
use crate::execution::validation::state_transition::state_transitions::test_helpers::setup_address_with_balance_and_system_credits;
use crate::platform_types::event_execution_result::EventExecutionResult;
use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
use dpp::address_funds::AddressFundsFeeStrategyStep::{DeductFromInput, ReduceOutput};
use dpp::address_funds::PlatformAddress;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::asset_lock::reduced_asset_lock_value::{AssetLockValue, AssetLockValueGettersV0};
use dpp::balances::credits::CreditOperation;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::dashcore::ScriptBuf;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::document::Document;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::fee::fee_result::FeeResult;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::{OptionallyAssetLockProved, asset_lock_proof::InstantAssetLockProof};
use dpp::platform_value::Bytes36;
use dpp::prelude::AssetLockProof;
use dpp::shielded::builder::pricing::SpendAmount;
use dpp::shielded::builder::{
    build_identity_top_up_from_shielded_pool_transition, build_shield_from_asset_lock_transition,
    build_shielded_transfer_transition, build_shielded_withdrawal_transition,
    build_unshield_transition,
};
use dpp::shielded::{
    compute_minimum_shielded_fee, compute_shielded_identity_top_up_fee,
    compute_shielded_unshield_fee, compute_shielded_verification_fee,
    compute_shielded_withdrawal_fee, max_shielded_actions_per_transition,
};
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::StateTransitionStructureValidation;
use dpp::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::tests::fixtures::{instant_asset_lock_proof_transaction_fixture, instant_asset_lock_is_lock_fixture};
use dpp::version::DefaultForPlatformVersion;
use dpp::version::TryIntoPlatformVersioned;
use dpp::withdrawal::{max_withdrawal_amount_with_core_fee, min_withdrawal_amount_with_core_fee};
use drive::state_transition_action::StateTransitionAction;
use drive::util::batch::{DriveOperation, SystemOperationType};
use tenderdash_abci::proto::abci::ExecTxResult;

const LOCK: Credits = 100_000_000_000;
type TestPlatform = TempPlatform<MockCoreRPCLike>;
type Outcome = StateTransitionExecutionResult;

/// What the identity-signed check charges, from protocol version 16, for hashing the signable
/// bytes of `raw`, a transition in the legacy form, and nothing before it.
fn signed_bytes_hash_fee(raw: &[u8], pv: &PlatformVersion) -> Credits {
    if pv
        .drive_abci
        .validation_and_processing
        .state_transitions
        .common_validation_methods
        .validate_state_transition_identity_signed
        < 3
    {
        return 0;
    }
    let transition = StateTransition::deserialize_from_bytes_untrusted(raw).unwrap();
    let blocks = transition.signable_bytes().unwrap().len() as u64 / 64;
    let rates = &pv.fee_version.hashing;
    rates.single_sha256_base + blocks * rates.sha256_per_block
}

// Keep the PV16 wire format (including the longer Unshield address) while
// comparing against the settlement generations that predate archive fees.
fn without_archive_fee(version: &PlatformVersion) -> PlatformVersion {
    let mut closed = version.clone();
    closed.dpp.methods.archive_fee = None;
    let methods = &mut closed.drive_abci.methods.state_transition_processing;
    methods.validate_fees_of_event = 1;
    methods.execute_event = 2;
    closed
}

fn check(
    p: &TestPlatform,
    raw: &[u8],
    level: CheckTxLevel,
    pv: &PlatformVersion,
) -> Result<CheckTxResult, Vec<ConsensusError>> {
    let state = state_at(p, pv.protocol_version);
    let result = p
        .check_tx(
            raw,
            level,
            &PlatformRef {
                drive: &p.drive,
                state: &state,
                config: &p.config,
                core_rpc: &p.core_rpc,
            },
            pv,
        )
        .unwrap();
    if result.is_valid() {
        Ok(result.into_data().unwrap())
    } else {
        Err(result.errors)
    }
}

fn execute(p: &TestPlatform, raw: Vec<u8>, pv: &PlatformVersion) -> Outcome {
    // The block dispatcher reads the canonical version back from the state.
    // For the local closed-gate comparison supply a zero byte charge directly
    // to the same validator and settlement path, keeping the PV16 wire format.
    if pv.dpp.methods.archive_fee.is_none() && pv.protocol_version >= 16 {
        let state = state_at(p, pv.protocol_version);
        let platform = PlatformRef {
            drive: &p.drive,
            state: &state,
            config: &p.config,
            core_rpc: &p.core_rpc,
        };
        let block = BlockInfo::default();
        let tx = p.drive.grove.start_transaction();
        let st = StateTransition::deserialize_from_bytes_untrusted(&raw).unwrap();
        let name = st.name().to_string();
        let validation = process_state_transition(
            &platform,
            &block,
            st,
            ArchiveBytes::default(),
            &ContractWork::default(),
            Some(&tx),
        )
        .unwrap();
        let result = p
            .process_validation_result(&platform, &raw, &name, validation, &block, &tx, &mut 0, pv)
            .unwrap();
        p.drive.grove.commit_transaction(tx).unwrap().unwrap();
        return result;
    }
    process_block(p, &state_at(p, pv.protocol_version), &[raw], pv)
        .execution_results
        .remove(0)
}

pub(in crate::execution::validation::state_transition) fn balance(
    p: &TestPlatform,
    id: Identifier,
) -> Credits {
    p.drive
        .fetch_identity_balance(id.to_buffer(), None, PlatformVersion::latest())
        .unwrap()
        .unwrap()
}

fn successful(result: Outcome, pv: &PlatformVersion) -> FeeResult {
    let gas: Option<ExecTxResult> = result.clone().try_into_platform_versioned(pv).unwrap();
    let Outcome::SuccessfulExecution { fee_result, .. } = result else {
        panic!("{result:?}")
    };
    assert_eq!(gas.unwrap().gas_used as u64, fee_result.total_base_fee());
    fee_result
}

async fn transfer_bytes(
    p: &mut TestPlatform,
    funds: Credits,
    increase: u16,
) -> (Identifier, Vec<u8>) {
    let who = sender(p, 112, funds);
    let recipient = sender(p, 114, 0);
    let mut st = transfer(
        who.identity.id(),
        recipient.identity.id(),
        1_000_000,
        1,
        2,
        &who.signer,
        &who.transfer_key,
    )
    .await;
    st.set_user_fee_increase(increase);
    (
        who.identity.id(),
        signed_with(st, &who.signer, &who.transfer_key)
            .await
            .serialize_to_bytes()
            .unwrap(),
    )
}

#[tokio::test]
async fn should_charge_bytes_once_independently_of_the_processing_bid() {
    let mut measurements = vec![];
    for (pv, increase) in [
        (PlatformVersion::get(15).unwrap(), 0),
        (&without_archive_fee(PlatformVersion::latest()), 0),
        (PlatformVersion::latest(), 0),
        (PlatformVersion::latest(), 1000),
    ] {
        let mut p = platform();
        let (id, raw) = transfer_bytes(&mut p, LOCK, increase).await;
        let archive = if pv.dpp.methods.archive_fee.is_some() {
            6750 * raw.len() as u64
        } else {
            0
        };
        let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
        let hash = signed_bytes_hash_fee(&raw, pv);
        let fee = successful(execute(&p, raw, pv), pv);
        assert_eq!(fee.archive_fee, archive);
        assert_eq!(first.fee_result.unwrap().archive_fee, archive);
        assert_eq!(
            balance(&p, id),
            LOCK - 1_000_000 - fee.storage_fee - fee.processing_fee - archive
        );
        measurements.push((first.gas_wanted, fee, hash));
    }
    // Protocol version 16 without the archive fee charges what 15 does and the hash of the
    // signable bytes, which 15 does not charge.
    assert_eq!(measurements[0].2, 0);
    assert!(measurements[1].2 > 0);
    assert_eq!(
        measurements[1].1,
        FeeResult {
            processing_fee: measurements[0].1.processing_fee + measurements[1].2,
            ..measurements[0].1.clone()
        }
    );
    let (closed, open) = (&measurements[1], &measurements[2]);
    assert_eq!(open.0 - closed.0, open.1.archive_fee);
    assert_eq!(
        open.1.total_base_fee() - closed.1.total_base_fee(),
        open.1.archive_fee
    );
    assert_eq!(measurements[3].1.processing_fee, open.1.processing_fee * 11);
}

async fn bad_create(who: &Sender, pv: &PlatformVersion) -> Vec<u8> {
    let mut contract = json_document_to_contract_with_ids(
        "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
        None,
        Some(who.identity.id()),
        false,
        pv,
    )
    .unwrap();
    contract.set_config(DataContractConfig::default_for_version(pv).unwrap());
    let mut create = DataContractCreateTransition::new_from_data_contract(
        contract,
        1,
        &who.identity.clone().into_partial_identity_info(),
        who.critical_key.id(),
        &who.signer,
        pv,
        None,
    )
    .await
    .unwrap();
    resign_with_contract(
        &mut create,
        |contract| {
            // Only the typed format has room for a 100 kB contract.
            let wrong_id = Identifier::new([0xab; 32]);
            if matches!(contract, DataContractInSerializationFormat::V3(_)) {
                pad_contract(contract, 100_000, pv);
            }
            match contract {
                DataContractInSerializationFormat::V3(c) => c.id = wrong_id,
                DataContractInSerializationFormat::V1(c) => c.id = wrong_id,
                _ => panic!("unexpected contract format"),
            }
        },
        &who.critical_key,
        &who.signer,
    )
    .await
}

#[tokio::test]
async fn should_charge_a_large_wrong_contract_id_even_on_paid_refusal() {
    for pv in [
        PlatformVersion::get(15).unwrap(),
        &without_archive_fee(PlatformVersion::latest()),
        PlatformVersion::latest(),
    ] {
        let mut p = platform();
        let who = sender(&mut p, 120, 2 * LOCK);
        let raw = bad_create(&who, pv).await;
        let archive = if pv.dpp.methods.archive_fee.is_some() {
            6750 * raw.len() as u64
        } else {
            0
        };
        assert!(check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).is_err());
        // A refusal with a fee pays the hash of the signable bytes too, from protocol
        // version 16: 1,562 blocks of the padded contract.
        let processing = 343_020 + signed_bytes_hash_fee(&raw, pv);
        let result = execute(&p, raw, pv);
        let Outcome::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidDataContractIdError(_)),
            actual_fees,
            ..
        } = result
        else {
            panic!("{result:?}")
        };
        assert_eq!(actual_fees.processing_fee, processing);
        assert_eq!(actual_fees.archive_fee, archive);
        assert_eq!(
            balance(&p, who.identity.id()),
            2 * LOCK - processing - archive
        );
    }
}

fn indebted(net: Credits) -> (TestPlatform, Identifier, Vec<u8>) {
    let mut p = platform();
    let who = sender(&mut p, 116, 0);
    let pv = PlatformVersion::latest();
    let op = p
        .drive
        .update_identity_negative_credit_operation(who.identity.id().to_buffer(), LOCK - net, pv)
        .unwrap();
    p.drive
        .apply_batch_low_level_drive_operations(None, None, vec![op], &mut vec![], &pv.drive)
        .unwrap();
    (
        p,
        who.identity.id(),
        top_up(&who.identity, 118).serialize_to_bytes().unwrap(),
    )
}

#[test]
fn should_refuse_grossly_funded_top_up_before_retiring_debt() {
    let pv = PlatformVersion::latest();
    let (p, _, raw) = indebted(0);
    for legacy in [
        &without_archive_fee(PlatformVersion::latest()),
        &without_archive_fee(&TEST_PLATFORM_V7),
    ] {
        let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, legacy).unwrap();
        assert_eq!(first.fee_result.unwrap().archive_fee, 0);
    }
    assert!(check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).is_err());
    let before = state_root(&p);
    assert_matches!(
        execute(&p, raw, pv),
        Outcome::UnpaidConsensusError(ConsensusError::StateError(
            StateError::IdentityInsufficientBalanceError(_)
        ))
    );
    assert_eq!(state_root(&p), before);
}

#[test]
fn should_recheck_net_top_up_separately_from_the_lock_floor() {
    let (p, _, raw) = indebted(0);
    assert!(check(&p, &raw, CheckTxLevel::Recheck, PlatformVersion::latest()).is_err());
}

fn process(p: &TestPlatform, raw: &[Vec<u8>], proposing: bool) -> StateTransitionsProcessingResult {
    let pv = PlatformVersion::latest();
    let tx = p.drive.grove.start_transaction();
    let block_info = BlockInfo {
        height: 10,
        ..Default::default()
    };
    let result = p
        .platform
        .process_raw_state_transitions(
            raw,
            &state_at(p, pv.protocol_version),
            &block_info,
            &tx,
            pv,
            proposing,
            None,
        )
        .unwrap();
    p.platform
        .store_address_balances_to_recent_block_storage(
            &result.address_balances_updated,
            &block_info,
            &tx,
            pv,
        )
        .unwrap();
    p.drive.grove.commit_transaction(tx).unwrap().unwrap();
    result
}

#[tokio::test]
async fn should_refuse_one_credit_short_without_changing_state() {
    let pv = PlatformVersion::latest();
    let mut probe = platform();
    let (_, raw) = transfer_bytes(&mut probe, LOCK, 0).await;
    let fee = check(&probe, &raw, CheckTxLevel::FirstTimeCheck, pv)
        .unwrap()
        .fee_result
        .unwrap();
    let mut p = platform();
    let (_, raw) = transfer_bytes(&mut p, 1_000_000 + fee.total_base_fee() - 1, 0).await;
    let before = state_root(&p);
    assert!(check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).is_err());
    assert_matches!(execute(&p, raw, pv), Outcome::UnpaidConsensusError(_));
    assert_eq!(state_root(&p), before);
}

#[test]
fn should_require_the_entire_estimate_after_repayment_and_never_book_debt_as_archive() {
    let pv = PlatformVersion::latest();
    let (probe, _, raw) = indebted(LOCK - 1);
    let estimate = check(&probe, &raw, CheckTxLevel::FirstTimeCheck, pv)
        .unwrap()
        .fee_result
        .unwrap();
    assert!(estimate.processing_fee > 0);
    let (p, _, raw) = indebted(estimate.total_base_fee() - 1);
    let before = state_root(&p);
    assert!(check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).is_err());
    assert_matches!(execute(&p, raw, pv), Outcome::UnpaidConsensusError(_));
    assert_eq!(state_root(&p), before);
    assert!(spendable_after_top_up(&p.drive, Identifier::new([35; 32]), LOCK, None, pv).is_err());

    let net = estimate.total_base_fee() + 1_000_000;
    let (p, id, raw) = indebted(net);
    assert!(check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).is_ok());
    let archive = 6750 * raw.len() as u64;
    let fee = successful(execute(&p, raw, pv), pv);
    assert_eq!(fee.archive_fee, archive);
    assert_eq!(balance(&p, id), net - fee.total_base_fee());
    assert_eq!(
        p.drive
            .get_epoch_processing_credits_for_distribution(&BlockInfo::default().epoch, None, pv)
            .unwrap(),
        LOCK - net
    );

    let (p, id, raw) = indebted(net);
    let result = with_metered_overrun(0, net, || process(&p, &[raw], true));
    let charged = successful(result.execution_results()[0].clone(), pv);
    assert_eq!(charged.archive_fee, archive);
    assert_eq!(charged.storage_fee, fee.storage_fee);
    assert_eq!(charged.total_base_fee(), net);
    assert_eq!(balance(&p, id), 0);
    assert_eq!(
        p.drive
            .fetch_identity_balance_include_debt(id.to_buffer(), None, pv)
            .unwrap(),
        Some(-(fee.total_base_fee() as i64))
    );

    let (p, _, raw) = indebted(net);
    let before = state_root(&p);
    let result = with_metered_overrun(net - fee.storage_fee - archive + 1, 0, || {
        process(&p, &[raw], true)
    });
    assert_eq!(result.failed_count(), 1);
    assert_eq!(result.aggregated_fees().total_base_fee(), 0);
    assert_eq!(result.credit_mints(), 0);
    assert_eq!(state_root(&p), before);
}

#[tokio::test]
async fn should_allow_only_processing_debt_when_a_paid_transfer_exceeds_its_estimate() {
    let pv = PlatformVersion::latest();
    let mut control = platform();
    let (id, raw) = transfer_bytes(&mut control, LOCK, 0).await;
    let archive = 6750 * raw.len() as u64;
    let fee = successful(execute(&control, raw, pv), pv);
    let remaining = balance(&control, id);

    let mut p = platform();
    let (id, raw) = transfer_bytes(&mut p, LOCK, 0).await;
    let result = with_metered_overrun(0, remaining + 1, || process(&p, &[raw], true));
    let charged = successful(result.execution_results()[0].clone(), pv);
    assert_eq!(charged.archive_fee, archive);
    assert_eq!(charged.storage_fee, fee.storage_fee);
    assert_eq!(charged.processing_fee, fee.processing_fee + remaining);
    assert_eq!(balance(&p, id), 0);
    assert_eq!(
        p.drive
            .fetch_identity_balance_include_debt(id.to_buffer(), None, pv)
            .unwrap(),
        Some(-1)
    );

    // Exceed the post-transfer balance by one before any processing is paid.
    let mut p = platform();
    let (_, raw) = transfer_bytes(&mut p, LOCK, 0).await;
    let before = state_root(&p);
    let result = with_metered_overrun(remaining + fee.processing_fee + 1, 0, || {
        process(&p, &[raw], true)
    });
    assert_matches!(result.execution_results()[0], Outcome::InternalError(_));
    assert_eq!(result.aggregated_fees().total_base_fee(), 0);
    assert_eq!(state_root(&p), before);
}

#[tokio::test]
async fn should_charge_seven_failed_updates_and_drop_the_remaining_thirteen() {
    let pv = PlatformVersion::latest();
    let mut probe = platform();
    let mut who = sender(&mut probe, 211, LOCK);
    who.identity.set_revision(2);
    let mut raw = Vec::new();
    for nonce in 1..=20 {
        let update = IdentityUpdateTransition::try_from_identity_with_signer(
            &who.identity,
            &0,
            vec![],
            vec![2],
            nonce,
            0,
            &who.signer,
            pv,
            None,
        )
        .await
        .unwrap();
        raw.push(update.serialize_to_bytes().unwrap());
    }
    probe
        .state
        .store(Arc::new(state_at(&probe, pv.protocol_version)));
    let tx = probe.drive.grove.start_transaction();
    let EventExecutionResult::UnsuccessfulPaidExecution(Some(estimate), actual_fees, _) =
        probe.execute_tx(raw[0].clone(), &tx).unwrap()
    else {
        panic!("expected a paid revision error")
    };
    // The last admitted update still has to cover the full dry-run estimate.
    let funds = actual_fees.total_base_fee() * 6 + estimate.total_base_fee();
    for (proposing, count) in [(true, 20), (false, 8)] {
        let mut p = platform();
        let id = sender(&mut p, 211, funds).identity.id();
        assert!(check(&p, &raw[0], CheckTxLevel::FirstTimeCheck, pv).is_err());
        let result = process(&p, &raw[..count], proposing);
        assert_eq!(result.invalid_paid_count(), 7);
        assert_eq!(
            result.invalid_unpaid_count() + result.failed_count(),
            count - 7
        );
        assert_eq!(
            result.aggregated_fees().archive_fee,
            7 * actual_fees.archive_fee
        );
        assert_eq!(
            result.aggregated_fees().total_base_fee(),
            7 * actual_fees.total_base_fee()
        );
        assert_eq!(
            balance(&p, id),
            funds - result.aggregated_fees().total_base_fee()
        );
    }
}

fn address_balance(p: &TestPlatform, address: PlatformAddress) -> Credits {
    p.drive
        .fetch_balance_and_nonce(&address, None, PlatformVersion::latest())
        .unwrap()
        .unwrap_or_default()
        .1
}

#[tokio::test]
async fn should_charge_each_address_strategy_once_and_reject_uncovered_fees() {
    let pv = PlatformVersion::latest();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pkh([32; 32]);
    let output = create_p2pqkh_address(44);
    for (strategy, spend, extra, valid) in [
        (vec![DeductFromInput(0)], LOCK, LOCK, true),
        (vec![ReduceOutput(0)], LOCK, 0, true),
        (vec![DeductFromInput(0), ReduceOutput(0)], LOCK, 100, true),
        (
            vec![ReduceOutput(0), DeductFromInput(0)],
            1_000_000,
            LOCK,
            true,
        ),
        (vec![DeductFromInput(0)], LOCK, 100, false),
    ] {
        let st = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
            BTreeMap::from([(input, (1, spend))]),
            BTreeMap::from([(output, spend)]),
            strategy.clone(),
            &signer,
            0,
            pv,
        )
        .await
        .unwrap();
        let raw = st.serialize_to_bytes().unwrap();
        let mut gas = vec![];
        for version in [&without_archive_fee(PlatformVersion::latest()), pv] {
            let mut p = platform();
            setup_address_with_balance_and_system_credits(&mut p, input, 0, spend + extra);
            let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, version);
            let outcome = execute(&p, raw.clone(), version);
            if !valid {
                assert!(first.is_err());
                assert_matches!(outcome, Outcome::UnpaidConsensusError(_));
                assert_eq!(address_balance(&p, input), spend + extra);
                continue;
            }
            let fee = successful(outcome, version);
            let total = fee.checked_total_fee().unwrap();
            let archive = if version.dpp.methods.archive_fee.is_some() {
                6750 * raw.len() as u64
            } else {
                0
            };
            assert_eq!(fee.archive_fee, archive);
            let first = first.unwrap();
            assert_eq!(first.fee_result.unwrap().archive_fee, archive);
            gas.push((first.gas_wanted, total));
            let from_input = match strategy[0] {
                DeductFromInput(_) => extra.min(total),
                ReduceOutput(_) => total.saturating_sub(spend),
            };
            assert_eq!(address_balance(&p, input), extra - from_input);
            assert_eq!(address_balance(&p, output), spend - (total - from_input));
        }
        if valid {
            assert_eq!(gas[1].0 - gas[0].0, 6750 * raw.len() as u64);
            assert_eq!(gas[1].1 - gas[0].1, 6750 * raw.len() as u64);
        }
    }
}

#[tokio::test]
async fn should_charge_the_identity_funded_by_the_lock_and_advertise_the_same_archive_fee() {
    let create = identity_create(510, KeyType::ML_DSA_65_HASH256).await;
    for creating in [true, false] {
        let mut gas = vec![];
        for pv in [
            &without_archive_fee(PlatformVersion::latest()),
            PlatformVersion::latest(),
        ] {
            let mut p = platform();
            let (id, st) = if creating {
                (
                    create
                        .optional_asset_lock_proof()
                        .unwrap()
                        .create_identifier()
                        .unwrap(),
                    create.clone(),
                )
            } else {
                let who = sender(&mut p, 515, 0);
                (who.identity.id(), top_up(&who.identity, 516))
            };
            let raw = st.serialize_to_bytes().unwrap();
            let archive = if pv.dpp.methods.archive_fee.is_some() {
                6750 * raw.len() as u64
            } else {
                0
            };
            let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
            let fee = successful(execute(&p, raw, pv), pv);
            assert_eq!(balance(&p, id), LOCK - fee.total_base_fee());
            assert_eq!(first.fee_result.unwrap().archive_fee, archive);
            assert_eq!(fee.archive_fee, archive);
            gas.push((first.gas_wanted, fee));
        }
        let archive = gas[1].1.archive_fee;
        assert_eq!(gas[1].0 - gas[0].0, archive);
        assert_eq!(
            gas[1].1.total_base_fee() - gas[0].1.total_base_fee(),
            archive
        );
    }
}

pub(in crate::execution::validation::state_transition) fn padded_lock(
    seed: u64,
    duffs: u64,
    padding: usize,
) -> (AssetLockProof, Vec<u8>) {
    let (_, key) = asset_lock(seed);
    let mut tx = instant_asset_lock_proof_transaction_fixture(
        Some(
            PrivateKey::from_byte_array(key.as_slice().try_into().unwrap(), Network::Testnet)
                .unwrap(),
        ),
        Some(duffs),
    );
    tx.input[0].script_sig = ScriptBuf::from_bytes(vec![0; padding]);
    let proof = InstantAssetLockProof::new(instant_asset_lock_is_lock_fixture(tx.txid()), tx, 0);
    (AssetLockProof::Instant(proof), key)
}

fn proof_of(st: &StateTransition) -> &AssetLockProof {
    match st {
        StateTransition::AddressFundingFromAssetLock(funding) => funding.asset_lock_proof(),
        _ => st.optional_asset_lock_proof().unwrap(),
    }
}

pub(in crate::execution::validation::state_transition) fn record_lock(
    p: &TestPlatform,
    st: &StateTransition,
    remaining: Credits,
    attempts: u8,
) {
    let pv = PlatformVersion::latest();
    let proof = proof_of(st);
    let AssetLockProof::Instant(instant) = proof else {
        panic!("expected instant proof")
    };
    let script = instant.output().unwrap().script_pubkey.to_bytes();
    let tags = (0..attempts).map(|i| Bytes32([i; 32])).collect();
    let value = AssetLockValue::new(LOCK, script, remaining, tags, pv).unwrap();
    let op = DriveOperation::SystemOperation(SystemOperationType::AddUsedAssetLock {
        asset_lock_outpoint: Bytes36::new(proof.out_point().unwrap().into()),
        asset_lock_value: value,
    });
    p.drive
        .apply_drive_operations(vec![op], true, &BlockInfo::default(), None, pv)
        .unwrap();
}

fn lock_state(p: &TestPlatform, st: &StateTransition) -> StoredAssetLockInfo {
    let point = proof_of(st).out_point().unwrap();
    p.drive
        .fetch_asset_lock_outpoint_info(
            &Bytes36::new(point.into()),
            None,
            &PlatformVersion::latest().drive,
        )
        .unwrap()
}

#[tokio::test]
async fn should_charge_archive_before_clamping_the_lock_penalty() {
    let pv = PlatformVersion::latest();
    // BLS12_381 keys: a classical type a new identity may no longer register, so the create
    // is refused and charged to the lock. (An ECDSA_SECP256K1 key set is still taken.)
    let st = identity_create_with_lock(
        601,
        KeyType::BLS12_381,
        padded_lock(601, 100_000_000, 36_000),
    )
    .await;
    let raw = st.serialize_to_bytes().unwrap();
    let archive = 6750 * raw.len() as u64;
    assert!(
        archive
            > st.required_asset_lock_balance_for_processing_start(pv)
                .unwrap()
    );
    for available in [LOCK - 1, archive + 1, archive - 1] {
        let p = platform();
        record_lock(&p, &st, available, 1);
        assert!(check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).is_err());
        let before = state_root(&p);
        let result = process(&p, std::slice::from_ref(&raw), true);
        if available < archive {
            assert_eq!(result.failed_count(), 1);
            assert_eq!(state_root(&p), before);
            continue;
        }
        let Outcome::PaidConsensusError { actual_fees, .. } = &result.execution_results()[0] else {
            panic!("{result:?}")
        };
        assert_eq!(actual_fees.archive_fee, archive);
        assert_eq!(
            actual_fees.processing_fee,
            (available - archive).min(12_865_700)
        );
        assert_eq!(result.credit_mints(), actual_fees.total_base_fee());
        match lock_state(&p, &st) {
            StoredAssetLockInfo::PartiallyConsumed(value) => assert_eq!(
                value.remaining_credit_value(),
                available - actual_fees.total_base_fee()
            ),
            StoredAssetLockInfo::FullyConsumed => {
                assert_eq!(available, actual_fees.total_base_fee())
            }
            _ => panic!("missing usage record"),
        }
    }
}

#[tokio::test]
async fn should_enforce_the_lock_floor_without_adding_archive_to_it() {
    let pv = PlatformVersion::latest();
    let mut rich = platform();
    let who = sender(&mut rich, 613, LOCK);
    for st in [
        top_up(&who.identity, 614),
        identity_create(615, KeyType::ML_DSA_65_HASH256).await,
        address_funding(616).await,
    ] {
        let raw = st.serialize_to_bytes().unwrap();
        let minimum = st
            .required_asset_lock_balance_for_processing_start(pv)
            .unwrap();
        assert!(minimum >= 6750 * raw.len() as u64);
        for available in [minimum - 1, minimum] {
            let mut p = platform();
            sender(&mut p, 613, LOCK);
            record_lock(&p, &st, available, 1);
            let answer = check(&p, &raw, CheckTxLevel::Recheck, pv);
            assert_eq!(answer.is_ok(), available == minimum, "{minimum} {answer:?}");
        }
    }
    let st = identity_create_with_lock(
        617,
        KeyType::ML_DSA_65_HASH256,
        padded_lock(617, 216_000, 36_000),
    )
    .await;
    let raw = st.serialize_to_bytes().unwrap();
    let minimum = st
        .required_asset_lock_balance_for_processing_start(pv)
        .unwrap();
    assert!(minimum <= 216_000_000 && 216_000_000 < 6750 * raw.len() as u64);
    for stored in [false, true] {
        let p = platform();
        if stored {
            record_lock(&p, &st, minimum, 1);
        }
        assert!(check(
            &p,
            &raw,
            CheckTxLevel::Recheck,
            &without_archive_fee(PlatformVersion::latest())
        )
        .is_ok());
        assert!(check(&p, &raw, CheckTxLevel::Recheck, pv).is_err());
    }
}

#[tokio::test]
async fn should_keep_the_fixed_vote_fee_unchanged() {
    let mut fees = vec![];
    for pv in [
        &without_archive_fee(PlatformVersion::latest()),
        PlatformVersion::latest(),
    ] {
        let mut p = platform();
        let v = voter(&mut p).await;
        let raw = serialized_dpns_name_vote(
            &v.dpns_contract,
            ResourceVoteChoice::TowardsIdentity(v.contender_id),
            "quantum",
            &v.signer,
            v.pro_tx_hash,
            &v.voting_key,
            1,
            pv,
        )
        .await;
        let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
        let outcome = execute(&p, raw, pv);
        let Outcome::SuccessfulExecution { fee_result, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(fee_result.archive_fee, 0);
        fees.push((first.gas_wanted, fee_result));
    }
    assert_eq!(fees[0], fees[1]);
}

async fn funding_with_input(
    spend: Credits,
    explicit: Credits,
    remainder: PlatformAddress,
    padding: usize,
    strategy: AddressFundsFeeStrategy,
) -> (StateTransition, PlatformAddress) {
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pkh([23; 32]);
    let (proof, key) = padded_lock(620, 100_000_000, padding);
    let st =
        AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
            proof,
            &key,
            BTreeMap::from([(input, (1, spend))]),
            BTreeMap::from([
                (create_p2pqkh_address(1), Some(explicit)),
                (remainder, None),
            ]),
            strategy,
            &signer,
            0,
            PlatformVersion::latest(),
        )
        .await
        .unwrap();
    (st, input)
}

#[tokio::test]
async fn should_mint_only_the_uncovered_part_of_a_funding_penalty_and_record_each_attempt() {
    let pv = PlatformVersion::latest();
    for (funds, attempts, short) in [
        (LOCK, 0, false),
        (1_000_000, 0, false),
        (LOCK, 1, true),
        (1_000_000, 15, false),
    ] {
        let mut p = platform();
        let (st, input) = funding_with_input(
            1_000_000,
            3 * LOCK,
            create_p2pqkh_address(2),
            if short { 10_000 } else { 0 },
            vec![ReduceOutput(0), DeductFromInput(0)],
        )
        .await;
        let raw = st.serialize_to_bytes().unwrap();
        let archive = 6750 * raw.len() as u64;
        setup_address_with_balance_and_system_credits(&mut p, input, 0, funds);
        let available = if short { archive - 1 } else { LOCK - 1 };
        if attempts > 0 {
            assert!(
                available
                    >= st
                        .required_asset_lock_balance_for_processing_start(pv)
                        .unwrap()
            );
            record_lock(&p, &st, available, attempts);
        }
        let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv);
        assert_eq!(first.is_ok(), !short, "{first:?}");
        let root = state_root(&p);
        let before = p
            .drive
            .calculate_total_credits_balance(None, &pv.drive)
            .unwrap();
        let result = process(&p, std::slice::from_ref(&raw), true);
        let after = p
            .drive
            .calculate_total_credits_balance(None, &pv.drive)
            .unwrap();
        if short {
            assert_eq!(result.failed_count(), 1);
            assert_eq!(state_root(&p), root);
            assert_eq!(result.credit_mints(), 0);
            assert_eq!(result.aggregated_fees().total_base_fee(), 0);
            continue;
        }
        let Outcome::PaidConsensusError {
            actual_fees,
            address_balance_changes,
            ..
        } = &result.execution_results()[0]
        else {
            panic!("{result:?}")
        };
        assert_eq!(actual_fees.archive_fee, archive);
        assert_eq!(first.unwrap().fee_result.unwrap(), *actual_fees);
        let mut closed = platform();
        setup_address_with_balance_and_system_credits(&mut closed, input, 0, funds);
        if attempts > 0 {
            record_lock(&closed, &st, available, attempts);
        }
        let Outcome::PaidConsensusError {
            actual_fees: old, ..
        } = execute(
            &closed,
            raw.clone(),
            &without_archive_fee(PlatformVersion::latest()),
        )
        else {
            panic!("expected the original penalty")
        };
        assert_eq!(actual_fees.processing_fee, old.processing_fee);
        assert_eq!(actual_fees.storage_fee, 0);
        let charge = actual_fees.processing_fee + archive;
        let minted = charge.saturating_sub(funds);
        let remaining = funds.saturating_sub(charge);
        assert_eq!(address_balance(&p, input), remaining);
        let expected = BTreeMap::from([(input, CreditOperation::SetCredits(remaining))]);
        assert_eq!(address_balance_changes, &expected);
        assert_eq!(result.address_balances_updated, expected);
        let recent = p
            .drive
            .fetch_recent_address_balance_changes(10, None, None, pv)
            .unwrap();
        assert_eq!(recent, vec![(10, expected)]);
        assert_eq!(result.credit_mints(), minted);
        assert_eq!(
            after.total_credits_in_platform - before.total_credits_in_platform,
            minted
        );
        assert_eq!(
            before.total_in_trees().unwrap() + minted,
            after.total_in_trees().unwrap() + charge
        );
        if attempts == 15 {
            assert_eq!(lock_state(&p, &st), StoredAssetLockInfo::FullyConsumed);
        } else {
            let StoredAssetLockInfo::PartiallyConsumed(value) = lock_state(&p, &st) else {
                panic!("expected partial lock")
            };
            assert_eq!(value.remaining_credit_value(), LOCK - minted);
            assert_eq!(value.used_tags_ref().len(), 1);
            assert!(check(&p, &raw, CheckTxLevel::Recheck, pv).is_err());
        }
    }
}

#[tokio::test]
async fn should_recheck_address_inputs_even_when_the_chain_lock_value_is_unknown() {
    let pv = PlatformVersion::latest();
    let (proof, key) = asset_lock(622);
    let proof = AssetLockProof::Chain(ChainAssetLockProof::new(
        100,
        proof.out_point().unwrap().into(),
    ));
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pkh([23; 32]);
    let raw =
        AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
            proof,
            &key,
            BTreeMap::from([(input, (1, LOCK))]),
            BTreeMap::from([(create_p2pqkh_address(1), None)]),
            vec![ReduceOutput(0)],
            &signer,
            0,
            pv,
        )
        .await
        .unwrap()
        .serialize_to_bytes()
        .unwrap();

    for (nonce, funds, keep) in [(0, LOCK, true), (0, LOCK - 1, false), (1, LOCK, false)] {
        let mut p = platform();
        setup_address_with_balance_and_system_credits(&mut p, input, nonce, funds);
        let result = check(&p, &raw, CheckTxLevel::Recheck, pv);
        assert_eq!(
            result.is_ok(),
            keep,
            "nonce {nonce}, funds {funds}, {result:?}"
        );
    }
}

#[tokio::test]
async fn should_recheck_funding_penalty_against_the_lock_alone() {
    let pv = PlatformVersion::latest();
    let spend = LOCK / 10;
    let (st, input) = funding_with_input(
        spend,
        LOCK + spend + 1,
        create_p2pqkh_address(2),
        10_000,
        vec![ReduceOutput(0), DeductFromInput(0)],
    )
    .await;
    let raw = st.serialize_to_bytes().unwrap();
    let archive = archive_fee(ArchiveBytes::legacy(raw.len() as u64), pv).unwrap();
    assert!(
        archive
            > st.required_asset_lock_balance_for_processing_start(pv)
                .unwrap()
    );
    let mut p = platform();
    setup_address_with_balance_and_system_credits(&mut p, input, 0, LOCK);
    check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
    check(&p, &raw, CheckTxLevel::Recheck, pv).unwrap();
    record_lock(&p, &st, archive, 1);
    check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
    check(&p, &raw, CheckTxLevel::Recheck, pv).unwrap();
    record_lock(&p, &st, archive - 1, 2);
    let errors = check(&p, &raw, CheckTxLevel::Recheck, pv).unwrap_err();
    assert_matches!(
        &errors[0],
        ConsensusError::BasicError(BasicError::IdentityAssetLockTransactionOutPointNotEnoughBalanceError(e))
            if e.credits_left() == archive - 1 && e.credits_required() == archive
    );

    let mut spent = platform();
    setup_address_with_balance_and_system_credits(&mut spent, input, 1, LOCK);
    let errors = check(&spent, &raw, CheckTxLevel::Recheck, pv).unwrap_err();
    assert_matches!(
        &errors[0],
        ConsensusError::StateError(StateError::AddressInvalidNonceError(_))
    );
}

#[tokio::test]
async fn should_recheck_funding_principal_and_only_the_archive_part_of_the_fee() {
    let pv = PlatformVersion::latest();
    let spend = LOCK / 10;
    for (step, extra, keep) in [
        (ReduceOutput(0), 0, true),
        (DeductFromInput(0), 40_000_000, true),
        (DeductFromInput(0), 1, false),
    ] {
        let (st, input) =
            funding_with_input(spend, LOCK + spend, create_p2pqkh_address(2), 0, vec![step]).await;
        let raw = st.serialize_to_bytes().unwrap();
        let mut p = platform();
        setup_address_with_balance_and_system_credits(&mut p, input, 0, spend + extra);
        let answer = check(&p, &raw, CheckTxLevel::Recheck, pv);
        assert_eq!(answer.is_ok(), keep, "{answer:?}");
        if keep {
            let estimate = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv)
                .unwrap()
                .fee_result
                .unwrap();
            if extra > 0 {
                assert!(estimate.total_base_fee() <= extra);
                assert!(
                    extra
                        < st.required_asset_lock_balance_for_processing_start(pv)
                            .unwrap()
                            + estimate.archive_fee
                );
            }
            successful(execute(&p, raw.clone(), pv), pv);
            let mut spent = platform();
            setup_address_with_balance_and_system_credits(&mut spent, input, 1, 1);
            assert!(check(&spent, &raw, CheckTxLevel::Recheck, pv).is_err());
        }
    }
}

#[tokio::test]
async fn should_meter_shielded_identity_creation_in_check_and_execution() {
    let notes = notes(1);
    let raw = notes
        .identity_create(0, 4200)
        .await
        .serialize_to_bytes()
        .unwrap();
    let mut gas = vec![];
    for pv in [
        &without_archive_fee(PlatformVersion::latest()),
        PlatformVersion::latest(),
    ] {
        let p = platform();
        notes.record_in(&p);
        let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
        let fee = successful(execute(&p, raw.clone(), pv), pv);
        assert_eq!(first.fee_result.unwrap().archive_fee, fee.archive_fee);
        gas.push((first.gas_wanted, fee));
    }
    let archive = 6750 * raw.len() as u64;
    assert_eq!(gas[1].1.archive_fee, archive);
    assert_eq!(gas[1].0 - gas[0].0, archive);
    assert_eq!(
        gas[1].1.total_base_fee() - gas[0].1.total_base_fee(),
        archive
    );
}

#[test]
fn should_recheck_shield_principal_compute_and_archive_together() {
    let pv = PlatformVersion::latest();
    let st = shield_from_asset_lock(3401).0;
    let raw = st.serialize_to_bytes().unwrap();
    let StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(shield)) = &st
    else {
        panic!("expected shield")
    };
    let required = shield.value_balance
        + compute_minimum_shielded_fee(shield.actions.len(), pv).unwrap()
        + st.required_asset_lock_balance_for_processing_start(pv)
            .unwrap()
        + 6750 * raw.len() as u64;
    for available in [required - 1, required] {
        let p = platform();
        record_lock(&p, &st, available, 1);
        assert_eq!(
            check(&p, &raw, CheckTxLevel::Recheck, pv).is_ok(),
            available == required
        );
    }
}

#[tokio::test]
async fn should_keep_zero_remainder_indices_in_check_recheck_and_both_processors() {
    let spend = LOCK / 10;
    let explicit = create_p2pqkh_address(1);
    for remainder in [create_p2pqkh_address(0), create_p2pqkh_address(2)] {
        for index in [0, 1] {
            let (st, input) =
                funding_with_input(spend, LOCK + spend, remainder, 0, vec![ReduceOutput(index)])
                    .await;
            let raw = st.serialize_to_bytes().unwrap();
            let payable = index == u16::from(remainder < explicit);
            for pv in [PlatformVersion::latest(), &TEST_PLATFORM_V7] {
                let mut p = platform();
                setup_address_with_balance_and_system_credits(&mut p, input, 0, spend);
                let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv);
                let recheck = check(&p, &raw, CheckTxLevel::Recheck, pv);
                let outcome = execute(&p, raw.clone(), pv);
                if payable {
                    let fee = successful(outcome, pv);
                    assert_eq!(
                        address_balance(&p, explicit),
                        LOCK + spend - fee.total_base_fee()
                    );
                    assert_eq!(address_balance(&p, remainder), 0);
                } else {
                    assert_matches!(outcome, Outcome::UnpaidConsensusError(_));
                    assert_eq!(address_balance(&p, input), spend);
                }
                assert_eq!(
                    (first.is_ok(), recheck.is_ok()),
                    (payable, payable),
                    "remainder {remainder:?}, index {index}, first {first:?}, recheck {recheck:?}"
                );
            }
        }
    }
}

#[test]
fn should_evict_shielded_transfer_when_archive_pricing_changes() {
    let notes = notes(1);
    let closed = PlatformVersion::get(15).unwrap();
    let raw = notes.transfer_at(0, closed).serialize_to_bytes().unwrap();
    let p = platform();
    notes.record_in(&p);
    let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, closed).unwrap();
    assert_eq!(first.gas_wanted, 0);
    check(&p, &raw, CheckTxLevel::Recheck, closed).unwrap();
    let errors =
        check(&p, &raw, CheckTxLevel::Recheck, PlatformVersion::latest()).expect_err("old fee");
    assert_matches!(
        errors[0],
        ConsensusError::StateError(StateError::InsufficientShieldedFeeError(_))
    );
}

pub(in crate::execution::validation::state_transition::processor::v1) fn exact_amount(
    st: &mut StateTransition,
) -> &mut Credits {
    match st {
        StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(t)) => {
            &mut t.value_balance
        }
        StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V0(t),
        ) => &mut t.value_balance,
        StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V1(t),
        ) => &mut t.value_balance,
        StateTransition::TokenShieldedTransferWithShieldedFee(
            TokenShieldedTransferWithShieldedFeeTransition::V0(t),
        ) => &mut t.credit_amount,
        StateTransition::TokenUnshieldWithShieldedFee(
            TokenUnshieldWithShieldedFeeTransition::V0(t),
        ) => &mut t.credit_amount,
        StateTransition::TokenPurchaseFromShieldedPool(
            TokenPurchaseFromShieldedPoolTransition::V0(t),
        ) => &mut t.credit_amount,
        _ => panic!("expected an exact-fee transition"),
    }
}

fn pool_gas_wanted(p: &TestPlatform, st: &StateTransition, pv: &PlatformVersion) -> Credits {
    if pv.dpp.methods.archive_fee.is_some() || pv.protocol_version < 16 {
        return check(
            p,
            &st.serialize_to_bytes().unwrap(),
            CheckTxLevel::FirstTimeCheck,
            pv,
        )
        .unwrap()
        .gas_wanted;
    }
    // Pool transforms resolve the canonical version from state. Use the
    // closed schedule and a zero byte count for this local comparison.
    let state = state_at(p, pv.protocol_version);
    let platform = PlatformRef {
        drive: &p.drive,
        state: &state,
        config: &p.config,
        core_rpc: &p.core_rpc,
    };
    let checked = state_transition_to_execution_event_for_check_tx(
        &platform,
        st,
        ArchiveBytes::default(),
        CheckTxLevel::FirstTimeCheck,
        &p.check_tx_proof_verifier,
        pv,
    )
    .unwrap()
    .into_data()
    .unwrap()
    .unwrap();
    assert!(checked.reserved_bounds.is_empty());
    p.validate_fees_of_event(&checked.event, &BlockInfo::default(), None, pv)
        .unwrap()
        .into_data()
        .unwrap()
        .total_base_fee()
}

pub(in crate::execution::validation::state_transition) fn assert_pool_spend(
    p: &TestPlatform,
    mut st: StateTransition,
    flat: Credits,
    recipient: Credits,
    exact: bool,
    pv: &PlatformVersion,
) {
    let raw = st.serialize_to_bytes().unwrap();
    let archive = if pv.dpp.methods.archive_fee.is_some() {
        raw.len() as u64 * 6750
    } else {
        0
    };
    let fee = flat + archive;
    let pool = || read_pool_total_balance(&p.drive, None, &mut vec![], pv).unwrap();
    let before = pool();
    if exact {
        assert_eq!(*exact_amount(&mut st), fee + recipient);
        for amount in [fee + recipient - 1, fee + recipient + 1, fee] {
            if amount == fee + recipient {
                continue;
            }
            *exact_amount(&mut st) = amount;
            let bad = st.serialize_to_bytes().unwrap();
            let required = flat
                + recipient
                + if pv.dpp.methods.archive_fee.is_some() {
                    bad.len() as u64 * 6750
                } else {
                    0
                };
            let errors =
                check(p, &bad, CheckTxLevel::FirstTimeCheck, pv).expect_err("wrong balance");
            let Outcome::UnpaidConsensusError(error) = execute(p, bad, pv) else {
                panic!("expected an unpaid error")
            };
            assert_eq!(errors.first(), Some(&error));
            if amount >= recipient && amount < required {
                assert_matches!(
                    error,
                    ConsensusError::StateError(StateError::InsufficientShieldedFeeError(_))
                );
            } else {
                assert_matches!(
                    error,
                    ConsensusError::BasicError(BasicError::ShieldedInvalidValueBalanceError(_))
                );
            }
            assert_eq!(pool(), before);
        }
        *exact_amount(&mut st) = fee + recipient;
    }
    let gas_wanted = pool_gas_wanted(p, &st, pv);
    let enabled = pv.dpp.methods.archive_fee.is_some();
    match &st {
        StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(t))
            if t.actions.len() == 2 =>
        {
            assert_eq!(gas_wanted, if enabled { 169_415_750 } else { 0 });
        }
        StateTransition::Unshield(UnshieldTransition::V0(t)) if t.actions.len() == 2 => {
            assert_eq!(gas_wanted, if enabled { 176_378_900 } else { 0 });
        }
        _ => {}
    }
    assert_eq!(gas_wanted, if enabled { fee } else { 0 });
    assert!(gas_wanted <= 57_631_392_000);
    let paid = successful(execute(p, raw, pv), pv);
    assert_eq!(paid.archive_fee, archive);
    assert_eq!(paid.storage_fee + paid.processing_fee, flat);
    assert_eq!(before - pool(), recipient + fee);
}

#[test]
fn should_settle_shielded_archive_fees_and_pay_the_exact_net() {
    for pv in [
        &without_archive_fee(PlatformVersion::latest()),
        PlatformVersion::latest(),
    ] {
        for count in [2, max_shielded_actions_per_transition(pv) as usize] {
            if count > 2 && pv.dpp.methods.archive_fee.is_none() {
                continue;
            }
            let notes = notes(count as u8);
            let spends = || (0..count).map(|i| notes.note(i)).collect();
            let change = notes.change_address();
            let fvk = &notes.full_viewing_key;
            let ask = &notes.spend_authorizing_key;
            let new_platform = || {
                let p = platform();
                notes.record_in(&p);
                p
            };
            let (transfer, _) = build_shielded_transfer_transition(
                spends(),
                &test_orchard_recipient(),
                1_000_000,
                &change,
                fvk,
                ask,
                notes.anchor,
                &TestOrchardProver,
                [0; 36],
                pv,
            )
            .unwrap();
            assert_pool_spend(
                &new_platform(),
                transfer,
                compute_minimum_shielded_fee(count, pv).unwrap(),
                0,
                true,
                pv,
            );
            let address = PlatformAddress::P2pqkh([7; 32]);
            let net = 1_000_000_000;
            let (unshield, _) = build_unshield_transition(
                spends(),
                address,
                net,
                &change,
                fvk,
                ask,
                notes.anchor,
                &TestOrchardProver,
                [0; 36],
                pv,
            )
            .unwrap();
            let p = new_platform();
            assert_pool_spend(
                &p,
                unshield,
                compute_shielded_unshield_fee(count, pv).unwrap(),
                net,
                false,
                pv,
            );
            assert_eq!(address_balance(&p, address), net);
            let mut p = new_platform();
            let id = sender(&mut p, 6124, net).identity.id();
            let (top_up, _) = build_identity_top_up_from_shielded_pool_transition(
                spends(),
                id,
                net,
                &change,
                fvk,
                ask,
                notes.anchor,
                &TestOrchardProver,
                [0; 36],
                pv,
            )
            .unwrap();
            assert_pool_spend(
                &p,
                top_up,
                compute_shielded_identity_top_up_fee(count, pv).unwrap(),
                net,
                false,
                pv,
            );
            assert_eq!(balance(&p, id), 2 * net);
            let (withdrawal, _) = build_shielded_withdrawal_transition(
                spends(),
                net,
                CoreScript::new_p2pkh([8; 20]),
                1,
                Pooling::Never,
                &change,
                fvk,
                ask,
                notes.anchor,
                &TestOrchardProver,
                [0; 36],
                pv,
            )
            .unwrap();
            assert_pool_spend(
                &new_platform(),
                withdrawal,
                compute_shielded_withdrawal_fee(count, pv).unwrap(),
                net,
                false,
                pv,
            );
        }
    }
}

#[test]
fn should_refuse_a_shielded_lock_fee_below_the_archive_charge() {
    let event = ExecutionEvent::PaidFromAssetLockToPool {
        archive_fee: 100,
        fees_to_add_to_pool: 99,
        added_to_balance_outputs: None,
        operations: vec![],
        execution_operations: vec![],
    };
    let result = platform()
        .validate_fees_of_event(
            &event,
            &BlockInfo::default(),
            None,
            PlatformVersion::latest(),
        )
        .expect("a shortfall is a consensus refusal");
    let (offered, errors) = result.into_data_and_errors().unwrap();
    assert_eq!(offered.total_base_fee(), 99);
    assert_matches!(
        errors.as_slice(),
        [ConsensusError::StateError(
            StateError::InvalidShieldedProofError(_)
        )]
    );
}

#[test]
fn should_price_shielded_lock_surplus_separately_from_archive_storage() {
    let pv = PlatformVersion::latest();
    let flat = compute_minimum_shielded_fee(2, pv).unwrap() + 50_000_000;
    let (proof, key) = padded_lock(8690, 100_000_000, 0);
    let x = 80_000_000_000;
    let shield = |amount, surplus| {
        build_shield_from_asset_lock_transition(
            &test_orchard_recipient(),
            amount,
            proof.clone(),
            &key,
            &TestOrchardProver,
            [0; 36],
            None,
            surplus,
            0,
            pv,
        )
        .unwrap()
    };
    let address = PlatformAddress::P2pqkh([27; 32]);
    let folded = shield(x, None);
    let archive = folded.serialize_to_bytes().unwrap().len() as u64 * 6750;
    let matched = shield(x - archive, None);
    let cap = pv
        .drive_abci
        .validation_and_processing
        .event_constants
        .shielded_implicit_fee_cap;
    let exact = LOCK - flat - archive;
    let at_cap = shield(exact - cap, None);
    for amount in [exact + 50_000_000, exact - cap - 1] {
        let bad = shield(amount, None).serialize_to_bytes().unwrap();
        let p = platform();
        assert!(check(&p, &bad, CheckTxLevel::FirstTimeCheck, pv).is_err());
        let Outcome::UnpaidConsensusError(ConsensusError::BasicError(error)) = execute(&p, bad, pv)
        else {
            panic!("expected an unpaid asset lock refusal")
        };
        if amount > exact {
            let BasicError::IdentityAssetLockTransactionOutPointNotEnoughBalanceError(shortfall) =
                error
            else {
                panic!("unexpected error: {error:?}")
            };
            assert_eq!(
                shortfall.credits_required() - shortfall.credits_left(),
                50_000_000
            );
        } else {
            assert_matches!(error, BasicError::ShieldedImplicitFeeCapExceededError(_));
        }
    }
    let surplus = shield(x, Some(address));
    for (version, st, paid) in [
        (
            &without_archive_fee(PlatformVersion::latest()),
            &folded,
            LOCK - x,
        ),
        (pv, &folded, LOCK - x),
        (pv, &matched, LOCK - x + archive),
        (pv, &at_cap, flat + archive + cap),
        (
            &without_archive_fee(PlatformVersion::latest()),
            &surplus,
            flat,
        ),
        (
            pv,
            &surplus,
            flat + 6750 * surplus.serialize_to_bytes().unwrap().len() as u64,
        ),
    ] {
        let p = platform();
        let raw = st.serialize_to_bytes().unwrap();
        assert_eq!(pool_gas_wanted(&p, st, version), paid);
        let expected = if version.dpp.methods.archive_fee.is_some() {
            6750 * raw.len() as u64
        } else {
            0
        };
        let fees = successful(execute(&p, raw, version), version);
        assert_eq!(fees.archive_fee, expected);
        assert_eq!(fees.total_base_fee(), paid);
        if st == &surplus {
            assert_eq!(address_balance(&p, address), LOCK - x - paid);
        }
    }
}

#[tokio::test]
async fn should_include_fixed_shield_from_identity_fee_once_after_the_processing_bid() {
    let pv = PlatformVersion::latest();
    let mut fees = vec![];
    for bid in [0, 100] {
        let mut p = platform();
        let who = sender(&mut p, 900, dash_to_credits!(5.0));
        let st = build_shield_from_identity_transition(
            &who.identity,
            &test_orchard_recipient(),
            5_000,
            1,
            &who.signer,
            Some(&who.transfer_key),
            bid,
            &TestOrchardProver,
            [0; 36],
            None,
            pv,
        )
        .await
        .unwrap();
        let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(shield)) = &st
        else {
            panic!("expected a shield from identity")
        };
        let fixed = compute_shielded_verification_fee(shield.actions.len(), pv).unwrap();
        let raw = st.serialize_to_bytes().unwrap();
        let archive = 6750 * raw.len() as u64;
        // With the gate closed the estimate includes the bid but omits both flat charges.
        let metered = check(
            &p,
            &raw,
            CheckTxLevel::FirstTimeCheck,
            &without_archive_fee(PlatformVersion::latest()),
        )
        .unwrap()
        .fee_result
        .unwrap();
        let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
        let estimate = first.fee_result.unwrap();
        assert_eq!(
            first.gas_wanted,
            metered.storage_fee + metered.processing_fee + fixed + archive
        );
        assert_eq!(estimate.processing_fee, metered.processing_fee + fixed);
        assert_eq!(estimate.archive_fee, archive);

        // Drive's dry run is conservative. Compare CheckTx with the block estimate
        // and verify the same flat charges on the actual gas used.
        let outcome = execute(&p, raw, pv);
        let Outcome::SuccessfulExecution { estimated_fees, .. } = &outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(estimated_fees.as_ref(), Some(&estimate));
        let fee = successful(outcome, pv);
        assert_eq!(fee.archive_fee, archive);
        fees.push((metered.processing_fee, fee.processing_fee - fixed));
    }
    assert_eq!(fees[1].0, fees[0].0 * 2);
    assert_eq!(fees[1].1, fees[0].1 * 2);
}

#[tokio::test]
async fn should_meter_shielded_identity_after_the_denomination_floor() {
    let pv = PlatformVersion::latest();
    for n in [2, max_shielded_actions_per_transition(pv) as usize] {
        let inputs = notes(n as u8);
        let p = platform();
        inputs.record_in(&p);
        let (st, _, _) = inputs.create_with_inputs(0..n, 5110, pv).await;
        let StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(create),
        ) = &st
        else {
            panic!()
        };
        let flat =
            dpp::shielded::compute_shielded_identity_create_fee(n, create.public_keys.len(), pv)
                .unwrap();
        let mut candidate = st.clone();
        for denomination in pv
            .drive_abci
            .validation_and_processing
            .event_constants
            .shielded_identity_create_denominations
            .iter()
            .copied()
            .chain([1])
        {
            let StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(ref mut fields),
            ) = candidate
            else {
                panic!()
            };
            fields.denomination = denomination;
            assert_eq!(
                candidate.validate_structure(pv).is_valid(),
                denomination != 1
            );
        }
        let remaining = create.denomination - flat;
        assert!(st
            .validate_minimum_shielded_fee(remaining, pv)
            .unwrap()
            .is_valid());
        assert!(!st
            .validate_minimum_shielded_fee(remaining + 1, pv)
            .unwrap()
            .is_valid());
        let pool = || read_pool_total_balance(&p.drive, None, &mut vec![], pv).unwrap();
        let before = pool();
        let raw = st.serialize_to_bytes().unwrap();
        let archive = raw.len() as u64 * 6750;
        check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
        let fee = successful(execute(&p, raw, pv), pv);
        assert_eq!(fee.archive_fee, archive);
        assert_eq!(before - pool(), create.denomination);
        assert_eq!(
            balance(&p, create.identity_id),
            create.denomination - fee.total_base_fee()
        );
    }
}

fn gross(st: &mut StateTransition) -> &mut Credits {
    match st {
        StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(t)) => {
            &mut t.unshielding_amount
        }
        StateTransition::Unshield(UnshieldTransition::V0(t)) => &mut t.unshielding_amount,
        StateTransition::IdentityTopUpFromShieldedPool(
            IdentityTopUpFromShieldedPoolTransition::V0(t),
        ) => &mut t.top_up_amount,
        _ => panic!(),
    }
}

fn assert_withdrawal(
    p: &TestPlatform,
    st: &StateTransition,
    net: Credits,
    bytes: ArchiveBytes,
    pv: &PlatformVersion,
) {
    let StateTransition::ShieldedWithdrawal(withdrawal) = st else {
        panic!()
    };
    let state = state_at(p, pv.protocol_version);
    let platform = PlatformRef {
        drive: &p.drive,
        state: &state,
        core_rpc: &p.core_rpc,
        config: &p.config,
    };
    let mut context = StateTransitionExecutionContext::default_for_platform_version(pv).unwrap();
    // This transform resolves PV16 from persisted state even for the local closed schedule.
    if pv.dpp.methods.archive_fee.is_some() {
        context.set_archive_bytes(bytes);
    }
    let action = withdrawal
        .transform_into_action_for_shielded_withdrawal_transition(
            &platform,
            &BlockInfo::default(),
            &context,
            None,
        )
        .unwrap()
        .into_data()
        .unwrap();
    let StateTransitionAction::ShieldedWithdrawalAction(action) = action else {
        panic!()
    };
    let Document::V0(doc) = action.prepared_withdrawal_document();
    assert_eq!(
        doc.properties["amount"],
        dpp::platform_value::Value::U64(net)
    );
    assert_eq!(
        doc.contract_version,
        Some(pv.system_data_contracts.withdrawals as u32)
    );
}

#[test]
fn should_enforce_shielded_net_bounds_and_spend_whole_notes() {
    for pv in [
        PlatformVersion::get(15).unwrap(),
        &without_archive_fee(PlatformVersion::latest()),
        PlatformVersion::latest(),
    ] {
        let inputs = notes_of_value(1, (1 << 32) + 1);
        let change = inputs.change_address();
        let address = PlatformAddress::P2pqkh([7; 32]);
        let fvk = &inputs.full_viewing_key;
        let ask = &inputs.spend_authorizing_key;
        for kind in 0..3 {
            let min = if kind == 2 {
                min_withdrawal_amount_with_core_fee(1, pv)
            } else {
                0
            };
            for request in [
                SpendAmount::Net(min),
                SpendAmount::Net(min + 1),
                SpendAmount::Gross((1 << 32) + 1),
            ] {
                if pv.protocol_version == 15 && (kind != 2 || request != SpendAmount::Net(min)) {
                    continue;
                }
                let mut p = platform();
                inputs.record_in(&p);
                let initial = 1_000_000_000;
                let id = sender(&mut p, 6134, initial).identity.id();
                let spend = vec![inputs.note(0)];
                let (mut st, fee) = match kind {
                    0 => build_unshield_transition(
                        spend,
                        address,
                        request,
                        &change,
                        fvk,
                        ask,
                        inputs.anchor,
                        &TestOrchardProver,
                        [0; 36],
                        pv,
                    ),
                    1 => build_identity_top_up_from_shielded_pool_transition(
                        spend,
                        id,
                        request,
                        &change,
                        fvk,
                        ask,
                        inputs.anchor,
                        &TestOrchardProver,
                        [0; 36],
                        pv,
                    ),
                    _ => build_shielded_withdrawal_transition(
                        spend,
                        request,
                        CoreScript::new_p2pkh([8; 20]),
                        1,
                        Pooling::Never,
                        &change,
                        fvk,
                        ask,
                        inputs.anchor,
                        &TestOrchardProver,
                        [0; 36],
                        pv,
                    ),
                }
                .unwrap();
                let net = match request {
                    SpendAmount::Gross(l) => l - fee,
                    SpendAmount::Net(n) => n,
                };
                assert_eq!(*gross(&mut st), net + fee);
                let raw = st.serialize_to_bytes().unwrap();
                if kind == 2 {
                    assert_withdrawal(
                        &p,
                        &st,
                        net,
                        ArchiveBytes {
                            tx_bytes: raw.len() as u64,
                            declared_witness_bytes: 0,
                        },
                        pv,
                    );
                }
                if request == SpendAmount::Net(min) {
                    let mut bad = st.clone();
                    *gross(&mut bad) -= 1;
                    let errors = check(
                        &p,
                        &bad.serialize_to_bytes().unwrap(),
                        CheckTxLevel::FirstTimeCheck,
                        pv,
                    )
                    .expect_err("below minimum");
                    if kind == 2 {
                        assert_matches!(
                            errors[0],
                            ConsensusError::BasicError(BasicError::WithdrawalBelowMinAmountError(
                                _
                            ))
                        );
                        for delta in [0, 1] {
                            *gross(&mut bad) =
                                max_withdrawal_amount_with_core_fee(1, pv).unwrap() + fee + delta;
                            let archive = if pv.dpp.methods.archive_fee.is_some() {
                                bad.serialize_to_bytes().unwrap().len() as u64 * 6750
                            } else {
                                0
                            };
                            *gross(&mut bad) = max_withdrawal_amount_with_core_fee(1, pv).unwrap()
                                + compute_shielded_withdrawal_fee(2, pv).unwrap()
                                + archive
                                + delta;
                            let result = bad.validate_minimum_shielded_fee(archive, pv).unwrap();
                            if delta == 0 {
                                assert!(result.is_valid());
                                assert!(bad.validate_structure(pv).is_valid());
                            } else {
                                assert_matches!(
                                    result.errors[0],
                                    ConsensusError::BasicError(
                                        BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(_)
                                    )
                                );
                            }
                        }
                    } else {
                        assert_matches!(
                            errors[0],
                            ConsensusError::StateError(StateError::InsufficientShieldedFeeError(_))
                        );
                    }
                }
                let gas = pool_gas_wanted(&p, &st, pv);
                assert_eq!(
                    gas,
                    if pv.dpp.methods.archive_fee.is_some() {
                        fee
                    } else {
                        0
                    }
                );
                let paid = successful(execute(&p, raw, pv), pv);
                assert_eq!(paid.total_base_fee(), fee);
                if kind == 0 {
                    assert_eq!(address_balance(&p, address), net);
                }
                if kind == 1 {
                    assert_eq!(balance(&p, id), initial + net);
                }
            }
        }
    }
}

#[test]
fn should_accept_the_repriced_shielded_chain_lock_at_both_height_widths() {
    let pv = PlatformVersion::latest();
    let (instant, key) = padded_lock(8770, 220_112, 0);
    let out_point = instant.out_point().unwrap();
    let build = |amount, proof| {
        build_shield_from_asset_lock_transition(
            &test_orchard_recipient(),
            amount,
            proof,
            &key,
            &TestOrchardProver,
            [0; 36],
            None,
            None,
            0,
            pv,
        )
        .unwrap()
    };
    let source = build(250, instant);
    for (height, amount, residual) in [(65535, 1000, 0), (65536, 250, 750)] {
        let p = platform();
        record_lock(&p, &source, 220_112_000, 0);
        let mut state = state_at(&p, pv.protocol_version);
        state.set_last_committed_block_info(Some(
            ExtendedBlockInfoV0 {
                basic_info: BlockInfo {
                    core_height: height,
                    ..Default::default()
                },
                app_hash: [0; 32],
                quorum_hash: [0; 32],
                block_id_hash: [0; 32],
                proposer_pro_tx_hash: [0; 32],
                signature: [0; 96],
                round: 0,
            }
            .into(),
        ));
        p.state.store(Arc::new(state));
        let proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: height,
            out_point,
        });
        let raw = build(amount, proof).serialize_to_bytes().unwrap();
        assert_eq!(raw.len(), 8292);
        let first = check(&p, &raw, CheckTxLevel::FirstTimeCheck, pv).unwrap();
        let paid = successful(execute(&p, raw, pv), pv);
        assert_eq!(paid.archive_fee, 55_971_000);
        assert_eq!(
            paid.total_base_fee(),
            164_140_000 + paid.archive_fee + residual
        );
        assert_eq!(first.gas_wanted, paid.total_base_fee());
    }
}
