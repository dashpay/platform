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

/// Every write of a token's shielded pool, read off the list the shielded token pool code
/// takes its steps from. The match stops compiling when a write is added, so the list
/// cannot fall behind the writes.
fn step_of_each_token_pool_write() -> Vec<WriteStep> {
    for write in TokenPoolWrite::ALL {
        match write {
            TokenPoolWrite::PurchaseFromCreditPool
            | TokenPoolWrite::TransferWithShieldedFee
            | TokenPoolWrite::UnshieldWithShieldedFee
            | TokenPoolWrite::Shield
            | TokenPoolWrite::PurchaseToPool
            | TokenPoolWrite::MintToPool
            | TokenPoolWrite::Transfer
            | TokenPoolWrite::Unshield
            | TokenPoolWrite::Burn => {}
        }
    }
    TokenPoolWrite::ALL.map(TokenPoolWrite::step).to_vec()
}

/// A token write takes its step from the builder of its transition, and a write of a token's
/// shielded pool from the list of those writes, so this is the one place a token operation
/// is paired with a step: each builder gives the step of what it makes, a pause and a resume
/// their own, each pool write its own, and every token step there is has exactly one of
/// them as its owner.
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

    assert_eq!(
        step_of_each_token_pool_write(),
        [
            WriteStep::TokenPurchaseFromShieldedPool,
            WriteStep::TokenShieldedTransferWithShieldedFee,
            WriteStep::TokenUnshieldWithShieldedFee,
            WriteStep::TokenShield,
            WriteStep::TokenDirectPurchaseToPool,
            WriteStep::TokenMintToPool,
            WriteStep::TokenShieldedTransfer,
            WriteStep::TokenUnshield,
            WriteStep::TokenBurnFromPool,
        ]
    );

    // Every token step there is, in the order the steps are declared, is a builder's or a
    // pool write's, and none is both: the two lists after one another are all of them.
    let token_steps: Vec<WriteStep> = every_write_step()
        .into_iter()
        .filter(|step| step.name().starts_with("token_"))
        .collect();
    let owned: Vec<WriteStep> = step_of_each_token_builder()
        .into_iter()
        .chain(step_of_each_token_pool_write())
        .collect();
    assert_eq!(owned, token_steps);
    let distinct: std::collections::BTreeSet<&str> = owned.iter().map(|step| step.name()).collect();
    assert_eq!(distinct.len(), owned.len(), "a token step with two owners");
}
