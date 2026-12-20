use super::*;
use crate::abci::app::FullAbciApplication;
use crate::execution::validation::state_transition::authorization::split_authorization_tests::proposals::{finalize, prepare, process_at, ready};
use crate::execution::validation::state_transition::processor::v1::tests::{sender, transfer};
use crate::execution::validation::state_transition::tests::setup_add_key_to_identity;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::InternalError;
use dpp::block::epoch::Epoch;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::state_transition::split_form::RawStateTransition;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy::{ContractOwner, PreferContractOwner};
use tenderdash_abci::proto::abci::{response_process_proposal::ProposalStatus, tx_record::TxAction};
use tenderdash_abci::Application;

const FUNDS: Credits = 100_000_000_000;

fn sponsored(mode: GasFeesPaidBy, owner_balance: Credits) -> Sponsorship {
    let pv = PlatformVersion::latest();
    let mut game = Sponsorship::build(pv, mode, false, owner_balance, 0, 15, None);
    game.platform
        .state
        .store(state_at(&game.platform, pv.protocol_version).into());
    game.user_key = setup_add_key_to_identity(
        &mut game.platform,
        &mut game.user,
        &mut game.user_signer,
        432,
        2,
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ML_DSA_65,
        None,
    );
    game
}

fn drain(game: &Sponsorship, amount: Credits) {
    game.platform
        .drive
        .remove_from_identity_balance(
            game.contract_owner.id().to_buffer(),
            amount,
            &BlockInfo::default(),
            true,
            None,
            game.platform_version,
        )
        .unwrap();
}

#[tokio::test]
async fn should_enforce_pv16_sponsor_reserves_to_the_credit() {
    for (mode, refusal) in [
        (ContractOwner, GAS_SPONSOR_INSUFFICIENT_BALANCE),
        (PreferContractOwner, IDENTITY_INSUFFICIENT_BALANCE),
    ] {
        // Keep the balance in the same encoded width as both thresholds.
        // Reading a larger balance can itself increase the estimate.
        let opening = 400_000_000;
        let game = sponsored(mode, opening);
        let st = game.card_creation(mode).await;
        assert_eq!(st.signature().unwrap().len(), 3309);
        let raw = st.serialize_to_bytes().unwrap();
        let archive = 6750 * raw.len() as u64;
        // CheckTx and block validation meter different work. Measure each
        // on the same signed transition before stepping down the balance.
        let quote = check(
            &game.platform,
            &raw,
            &[],
            FirstTimeCheck,
            game.platform_version,
        )
        .unwrap()
        .into_data()
        .unwrap()
        .fee_result
        .unwrap();
        assert_eq!(quote.archive_fee, archive);
        let admission = quote.total_base_fee();
        let required = {
            let tx = game.platform.drive.grove.start_transaction();
            let SuccessfulExecution {
                estimated_fees: Some(estimate),
                ..
            } = game.process(&st, &tx)
            else {
                panic!("expected sponsored creation")
            };
            assert_eq!(estimate.archive_fee, archive);
            estimate.total_base_fee()
        };
        assert!(admission > required);
        drain(&game, opening - admission);
        assert_eq!(game.check_tx(&st), Vec::<u32>::new());
        drain(&game, 1);
        assert_eq!(game.check_tx(&st), vec![refusal]);
        drain(&game, admission - 1 - required);
        {
            let tx = game.platform.drive.grove.start_transaction();
            let result = game.process(&st, &tx);
            let SuccessfulExecution {
                estimated_fees: Some(estimate),
                fee_result,
                ..
            } = result
            else {
                panic!("{result:?}")
            };
            assert_eq!(estimate.total_base_fee(), required);
            assert_eq!(fee_result.archive_fee, archive);
            assert_eq!(
                game.credits(&game.contract_owner, &tx),
                required - fee_result.total_base_fee()
            );
            assert_eq!(game.credits(&game.user, &tx), 0);
        }
        drain(&game, 1);
        assert_eq!(game.check_tx(&st), vec![refusal]);
        let tx = game.platform.drive.grove.start_transaction();
        assert_matches!(game.process(&st, &tx), UnpaidConsensusError(error) if error.code() == refusal);
        assert_eq!(game.credits(&game.contract_owner, &tx), required - 1);
        assert_eq!(game.credits(&game.user, &tx), 0);
    }
}

#[tokio::test]
async fn should_drop_pv16_sponsored_creations_after_sponsor_drain() {
    for (mode, code) in [
        (ContractOwner, GAS_SPONSOR_INSUFFICIENT_BALANCE),
        (PreferContractOwner, IDENTITY_INSUFFICIENT_BALANCE),
    ] {
        let game = sponsored(mode, FUNDS);
        let st = game.card_creation(mode).await;
        assert_eq!(game.check_tx(&st), Vec::<u32>::new());
        drain(&game, FUNDS);
        let tx = game.platform.drive.grove.start_transaction();
        assert_matches!(game.process(&st, &tx), UnpaidConsensusError(error) if error.code() == code);
        drop(tx);
        assert_dropped(game, st).await;
    }
}

#[tokio::test]
async fn should_drop_pv16_stale_replacement_when_signer_cannot_pay_for_refusal() {
    let game = sponsored(ContractOwner, FUNDS);
    game.give_the_user_game_tokens(5);
    let creation = game.card_creation(ContractOwner).await;
    assert_matches!(
        game.process_and_commit(&creation),
        SuccessfulExecution { .. }
    );
    let st = game.card_replacement(2).await;
    assert_eq!(game.check_tx(&st), Vec::<u32>::new());
    // Advance only the document so the signed nonce remains valid.
    rewrite_card_for(
        &game,
        game.contract_owner.id(),
        |card| card.set_revision(Some(2)),
        game.platform_version,
    );
    assert_eq!(
        game.check_tx_at(&st, Recheck),
        vec![INVALID_DOCUMENT_REVISION]
    );
    let tx = game.platform.drive.grove.start_transaction();
    assert_matches!(game.process(&st, &tx), InternalError(message) if message.contains("invalid revision"));
    drop(tx);
    assert_dropped(game, st).await;
}

async fn assert_dropped(mut game: Sponsorship, unpaid: StateTransition) {
    let pv = game.platform_version;
    let balances = game.committed_credits();
    assert_eq!(balances.0, 0);
    // The card fixture writes identities directly. Back their remaining
    // credits before initializing the block and checking the sum trees.
    game.platform
        .drive
        .add_to_system_credits(balances.1, None, pv)
        .unwrap();
    let payer = sender(&mut game.platform, 45, FUNDS);
    let recipient = sender(&mut game.platform, 60, FUNDS);
    let amount = 1_000_000;
    let neighbor = transfer(
        payer.identity.id(),
        recipient.identity.id(),
        amount,
        1,
        payer.transfer_key.id(),
        &payer.signer,
        &payer.transfer_key,
    )
    .await;
    ready(&mut game.platform, pv);
    let p = &game.platform;
    let drive = &p.drive;
    let contract_nonce = || {
        drive
            .fetch_identity_contract_nonce(
                game.user.id().to_buffer(),
                game.contract.id().to_buffer(),
                true,
                None,
                pv,
            )
            .unwrap()
    };
    let pools = || {
        (
            drive
                .get_storage_fees_from_distribution_pool(None, pv)
                .unwrap(),
            drive
                .get_archive_fees_from_distribution_pool(None, pv)
                .unwrap(),
        )
    };
    let nonce = contract_nonce();
    let (storage, archive) = pools();
    let tx = drive.grove.start_transaction();
    let SuccessfulExecution {
        fee_result: fee, ..
    } = game.process(&neighbor, &tx)
    else {
        panic!("expected transfer")
    };
    drop(tx);

    let pairs = [unpaid, neighbor].map(|st| RawStateTransition {
        transaction: st.serialize_to_bytes().unwrap(),
        witness: None,
    });
    let injected = process_at(&pairs, pv);
    let mut clean = process_at(&pairs[1..], pv);
    clean.hash = vec![9; 32];
    let app = FullAbciApplication::new(&p.platform);
    let proposed = app.prepare_proposal(prepare(&injected, 0)).unwrap();
    assert_eq!(proposed.tx_records.len(), 2);
    for (i, action) in [TxAction::Removed, TxAction::Unmodified]
        .into_iter()
        .enumerate()
    {
        assert_eq!(proposed.tx_records[i].action(), action);
        assert_eq!(proposed.tx_records[i].tx, pairs[i].transaction);
    }
    assert_eq!(proposed.tx_results.len(), 1);
    assert_eq!(proposed.tx_results[0].code, 0);
    let rejected = app.process_proposal(injected).unwrap();
    assert_eq!(rejected.status(), ProposalStatus::Reject);
    // Only rejection after execution returns the computed state root.
    assert_eq!(rejected.app_hash.len(), 32);
    assert_ne!(rejected.app_hash, [0; 32]);
    // A fresh validator executes the neighbor alone, without a proposer cache.
    let accepted = FullAbciApplication::new(&p.platform)
        .process_proposal(clean.clone())
        .unwrap();
    assert_eq!(accepted.status(), ProposalStatus::Accept);
    assert_eq!(accepted.tx_results, proposed.tx_results);
    assert_eq!(accepted.app_hash, proposed.app_hash);
    // A fresh application forces FinalizeBlock to replay the clean block.
    FullAbciApplication::new(&p.platform)
        .finalize_block(finalize(p, &clean, proposed.app_hash.clone()))
        .unwrap();
    assert_eq!(p.state.load().last_committed_block_height(), 3);
    assert_eq!(
        drive
            .grove
            .root_hash(None, &pv.drive.grove_version)
            .unwrap()
            .unwrap()
            .to_vec(),
        proposed.app_hash
    );
    assert_eq!(game.committed_credits(), balances);
    assert_eq!(contract_nonce(), nonce);
    // The skipped blocks initialize the epoch without any processing fees.
    assert_eq!(
        drive
            .get_epoch_processing_credits_for_distribution(&Epoch::new(0).unwrap(), None, pv)
            .unwrap(),
        fee.processing_fee
    );
    assert_eq!(
        pools(),
        (storage + fee.storage_fee, archive + fee.archive_fee)
    );
    assert!(drive
        .calculate_total_credits_balance(None, &pv.drive)
        .unwrap()
        .ok()
        .unwrap());
    let tx = drive.grove.start_transaction();
    assert_eq!(
        game.credits(&payer.identity, &tx),
        FUNDS - amount - fee.total_base_fee()
    );
    assert_eq!(game.credits(&recipient.identity, &tx), FUNDS + amount);
    assert_eq!(
        drive
            .fetch_identity_nonce(payer.identity.id().to_buffer(), true, None, pv)
            .unwrap(),
        Some(1)
    );
}
