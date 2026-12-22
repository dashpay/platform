//! The configuration of a token, in the terms of guests and in those of Platform.

use dashvm::abi::host::{PowerHolder, TokenConfigurationChange, TokenPower, TokenPrice};
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem as Item;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
use dpp::smart_contract::refusal::ContractRequestRefusal as Refusal;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use std::collections::BTreeMap;

pub(super) fn change_item(change: TokenConfigurationChange) -> Item {
    match change {
        TokenConfigurationChange::MaxSupply(supply) => Item::MaxSupply(supply),
        TokenConfigurationChange::MintDestination(identity_id) => {
            Item::NewTokensDestinationIdentity(identity_id.map(Into::into))
        }
        TokenConfigurationChange::MintToAnybody(allowed) => {
            Item::MintingAllowChoosingDestination(allowed)
        }
        TokenConfigurationChange::MainGroup(group) => Item::MainControlGroup(group),
        TokenConfigurationChange::MinimumPoolNotes(notes) => {
            Item::MinimumPoolNotesForOutgoing(notes)
        }
        TokenConfigurationChange::Holder { power, holder } => {
            let holder = action_takers(holder);
            match power {
                TokenPower::Mint => Item::ManualMinting(holder),
                TokenPower::Burn => Item::ManualBurning(holder),
                TokenPower::Freeze => Item::Freeze(holder),
                TokenPower::Unfreeze => Item::Unfreeze(holder),
                TokenPower::DestroyFrozen => Item::DestroyFrozenFunds(holder),
                TokenPower::Pause => Item::EmergencyAction(holder),
                TokenPower::MaxSupply => Item::MaxSupplyControlGroup(holder),
                TokenPower::MintDestination => {
                    Item::NewTokensDestinationIdentityControlGroup(holder)
                }
                TokenPower::MintToAnybody => {
                    Item::MintingAllowChoosingDestinationControlGroup(holder)
                }
                TokenPower::Conventions => Item::ConventionsControlGroup(holder),
                TokenPower::Distribution => Item::PerpetualDistributionControlGroup(holder),
                TokenPower::TradeMode => Item::MarketplaceTradeModeControlGroup(holder),
                TokenPower::MinimumPoolNotes => {
                    Item::MinimumPoolNotesForOutgoingControlGroup(holder)
                }
            }
        }
        TokenConfigurationChange::Admin { power, holder } => {
            let holder = action_takers(holder);
            match power {
                TokenPower::Mint => Item::ManualMintingAdminGroup(holder),
                TokenPower::Burn => Item::ManualBurningAdminGroup(holder),
                TokenPower::Freeze => Item::FreezeAdminGroup(holder),
                TokenPower::Unfreeze => Item::UnfreezeAdminGroup(holder),
                TokenPower::DestroyFrozen => Item::DestroyFrozenFundsAdminGroup(holder),
                TokenPower::Pause => Item::EmergencyActionAdminGroup(holder),
                TokenPower::MaxSupply => Item::MaxSupplyAdminGroup(holder),
                TokenPower::MintDestination => Item::NewTokensDestinationIdentityAdminGroup(holder),
                TokenPower::MintToAnybody => {
                    Item::MintingAllowChoosingDestinationAdminGroup(holder)
                }
                TokenPower::Conventions => Item::ConventionsAdminGroup(holder),
                TokenPower::Distribution => Item::PerpetualDistributionAdminGroup(holder),
                TokenPower::TradeMode => Item::MarketplaceTradeModeAdminGroup(holder),
                TokenPower::MinimumPoolNotes => Item::MinimumPoolNotesForOutgoingAdminGroup(holder),
            }
        }
    }
}

fn action_takers(holder: PowerHolder) -> AuthorizedActionTakers {
    match holder {
        PowerHolder::Nobody => AuthorizedActionTakers::NoOne,
        PowerHolder::ContractOwner => AuthorizedActionTakers::ContractOwner,
        PowerHolder::Identity(id) => AuthorizedActionTakers::Identity(id.into()),
        PowerHolder::MainGroup => AuthorizedActionTakers::MainGroup,
        PowerHolder::Group(position) => AuthorizedActionTakers::Group(position),
    }
}

/// The price in Platform's terms, unless it names two prices for one amount.
pub(super) fn pricing_schedule(price: TokenPrice) -> Result<TokenPricingSchedule, Refusal> {
    match price {
        TokenPrice::PerUnit(credits) => Ok(TokenPricingSchedule::SinglePrice(credits)),
        TokenPrice::ByAmount(prices) => {
            let named = prices.len();
            let prices: BTreeMap<_, _> = prices.into_iter().collect();
            if prices.len() < named {
                return Err(Refusal::InvalidAmount);
            }
            Ok(TokenPricingSchedule::SetPrices(prices))
        }
    }
}
