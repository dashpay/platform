use super::*;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use platform_version::version::mocks::v9_test::TEST_PLATFORM_V9;
use std::sync::Arc;

const FUNDS: Credits = 100_000_000_000;

fn game(
    mode: GasFeesPaidBy,
    owner: Credits,
    user: Credits,
    gold: TokenAmount,
    budget: Option<Credits>,
) -> Sponsorship {
    let mut game = Sponsorship::build(
        PlatformVersion::latest(),
        mode,
        false,
        owner,
        user,
        gold,
        budget,
    );
    game.platform_version = &TEST_PLATFORM_V9;
    let mut state = game.platform.state.load().as_ref().clone();
    state.set_current_protocol_version_in_consensus(TEST_PLATFORM_V9.protocol_version);
    game.platform.state.store(Arc::new(state));
    game
}

#[tokio::test]
async fn should_check_state_when_signer_only_covers_the_old_floor() {
    let floor = TEST_PLATFORM_V9
        .fee_version
        .state_transition_min_fees
        .document_batch_sub_transition;
    let game = game(
        GasFeesPaidBy::ContractOwner,
        FUNDS,
        floor,
        CARD_COST - 1,
        None,
    );
    let transition = game.card_creation(GasFeesPaidBy::ContractOwner).await;
    for level in [FirstTimeCheck, Recheck] {
        assert_eq!(
            game.check_tx_at(&transition, level),
            vec![IDENTITY_DOES_NOT_HAVE_ENOUGH_TOKEN_BALANCE]
        );
    }
}

#[tokio::test]
async fn should_assign_archive_to_the_gas_payer_and_the_bid_to_the_signer() {
    let mode = GasFeesPaidBy::PreferContractOwner;
    let mut required = 0;
    for (index, bid) in [0, 100, 0].into_iter().enumerate() {
        let owner = if index == 2 { required - 1 } else { FUNDS };
        let user = if index == 0 { 0 } else { FUNDS };
        let setup = game(mode, owner, user, 15, None);
        let transition = setup.card_creation_with_fee_increase(mode, bid).await;
        assert!(setup.check_tx(&transition).is_empty());
        let tx = setup.platform.drive.grove.start_transaction();
        let SuccessfulExecution {
            estimated_fees: Some(estimate),
            fee_result: fee,
            ..
        } = setup.process(&transition, &tx)
        else {
            panic!("expected creation")
        };
        let archive = 6750 * transition.serialize_to_bytes().unwrap().len() as u64;
        assert_eq!(fee.archive_fee, archive);
        assert_eq!(estimate.archive_fee, archive);
        if index == 0 {
            required = estimate.total_base_fee();
        }
        let signer_paid = if index == 2 {
            fee.total_base_fee()
        } else if bid == 100 {
            fee.processing_fee / 2
        } else {
            0
        };
        assert_eq!(setup.credits(&setup.user, &tx), user - signer_paid);
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            owner - (fee.total_base_fee() - signer_paid)
        );
    }

    let setup = game(mode, FUNDS, FUNDS, CARD_COST - 1, None);
    let st = setup.card_creation(mode).await;
    let tx = setup.platform.drive.grove.start_transaction();
    assert!(setup.check_tx(&st).is_empty());
    let StateTransitionExecutionResult::PaidConsensusError { actual_fees, .. } =
        setup.process(&st, &tx)
    else {
        panic!("expected paid refusal")
    };
    assert_eq!(
        actual_fees.archive_fee,
        6750 * st.serialize_to_bytes().unwrap().len() as u64
    );
    assert_eq!(setup.credits(&setup.contract_owner, &tx), FUNDS);
    assert_eq!(
        setup.credits(&setup.user, &tx),
        FUNDS - actual_fees.total_base_fee()
    );
}
