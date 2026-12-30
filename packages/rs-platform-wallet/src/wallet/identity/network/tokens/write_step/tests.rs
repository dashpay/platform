use super::*;
use crate::test_support::prelude::*;
use crate::write_evidence::test_steps::every_write_step;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::DataContract;
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

/// The step of the transition each token builder makes, built as the token writes build
/// them, in the order the steps are declared.
fn step_of_each_token_builder() -> Vec<WriteStep> {
    let contract = || -> Arc<DataContract> {
        Arc::new(
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("a contract"),
        )
    };
    let (actor, other) = (identifier(1), identifier(2));
    vec![
        TokenClaimTransitionBuilder::new(contract(), 0, actor, TokenDistributionType::Perpetual)
            .step(),
        TokenMintTransitionBuilder::new(contract(), 0, actor, 5).step(),
        TokenBurnTransitionBuilder::new(contract(), 0, actor, 5).step(),
        TokenFreezeTransitionBuilder::new(contract(), 0, actor, other).step(),
        TokenUnfreezeTransitionBuilder::new(contract(), 0, actor, other).step(),
        TokenDestroyFrozenFundsTransitionBuilder::new(contract(), 0, actor, other).step(),
        TokenEmergencyActionTransitionBuilder::pause(contract(), 0, actor).step(),
        TokenEmergencyActionTransitionBuilder::resume(contract(), 0, actor).step(),
        TokenDirectPurchaseTransitionBuilder::new(contract(), 0, actor, 5, 50).step(),
        TokenChangeDirectPurchasePriceTransitionBuilder::new(contract(), 0, actor).step(),
        TokenTransferTransitionBuilder::new(contract(), 0, actor, other, 5).step(),
        TokenConfigUpdateTransitionBuilder::new(
            contract(),
            0,
            actor,
            TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
        )
        .step(),
    ]
}

/// A token write takes its step from the builder of its transition, so this is the one
/// place a token operation is paired with a step: each builder gives the step of what it
/// makes, a pause and a resume their own, and every token step there is has its builder.
#[test]
fn should_give_each_token_builder_the_step_of_the_transition_it_makes() {
    assert_eq!(
        step_of_each_token_builder(),
        [
            WriteStep::TokenClaim,
            WriteStep::TokenMint,
            WriteStep::TokenBurn,
            WriteStep::TokenFreeze,
            WriteStep::TokenUnfreeze,
            WriteStep::TokenDestroyFrozenFunds,
            WriteStep::TokenPause,
            WriteStep::TokenResume,
            WriteStep::TokenDirectPurchase,
            WriteStep::TokenSetPrice,
            WriteStep::TokenTransfer,
            WriteStep::TokenConfigUpdate,
        ]
    );

    let token_steps: Vec<WriteStep> = every_write_step()
        .into_iter()
        .filter(|step| step.name().starts_with("token_"))
        .collect();
    assert_eq!(step_of_each_token_builder(), token_steps);
}
