//! Read-only group-action discovery for token contracts.

use crate::error::PlatformWalletError;
use dash_sdk::platform::group_actions::{GroupActionSignersQuery, GroupActionsQuery};
use dash_sdk::platform::FetchMany;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::group::GroupMemberPower;
use dpp::data_contract::{GroupContractPosition, TokenContractPosition};
use dpp::fee::Credits;
use dpp::group::action_event::GroupActionEvent;
use dpp::group::group_action::{GroupAction, GroupActionAccessors};
use dpp::group::group_action_status::GroupActionStatus;
use dpp::prelude::Identifier;
use dpp::tokens::emergency_action::TokenEmergencyAction;
use dpp::tokens::token_event::TokenEvent;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;

/// Flattened pending or closed group-action proposal on a token contract.
#[derive(Debug, Clone)]
pub struct GroupActionEntry {
    pub action_id: Identifier,
    pub proposer: Identifier,
    pub token_contract_position: TokenContractPosition,
    pub status: GroupActionStatus,
    pub params: GroupActionParams,
}

/// Co-sign-relevant parameters extracted from a `TokenEvent` (encrypted notes are omitted).
#[derive(Debug, Clone)]
pub enum GroupActionParams {
    Mint {
        amount: TokenAmount,
        recipient: Identifier,
        public_note: Option<String>,
    },
    Burn {
        amount: TokenAmount,
        burn_from: Identifier,
        public_note: Option<String>,
    },
    Freeze {
        target: Identifier,
        public_note: Option<String>,
    },
    Unfreeze {
        target: Identifier,
        public_note: Option<String>,
    },
    DestroyFrozenFunds {
        target: Identifier,
        amount: TokenAmount,
        public_note: Option<String>,
    },
    EmergencyAction {
        action: TokenEmergencyAction,
        public_note: Option<String>,
    },
    SetPrice {
        price_per_token: Option<u64>,
        public_note: Option<String>,
    },
    DirectPurchase {
        amount: TokenAmount,
        total_cost: Credits,
    },
    ConfigUpdate {
        change_item: TokenConfigurationChangeItem,
        public_note: Option<String>,
    },
    /// Variants without a co-sign path; `name` is `associated_document_type_name()` or `"directPricingTiered"`.
    Other { name: String },
}

/// One signer on a group-action proposal: identity id and group power.
#[derive(Debug, Clone)]
pub struct GroupActionSignerEntry {
    pub identity_id: Identifier,
    pub power: u32,
}
fn group_action_params(token_event: TokenEvent) -> GroupActionParams {
    match token_event {
        TokenEvent::Mint(amount, recipient, public_note) => GroupActionParams::Mint {
            amount,
            recipient,
            public_note,
        },
        TokenEvent::Burn(amount, burn_from, public_note) => GroupActionParams::Burn {
            amount,
            burn_from,
            public_note,
        },
        TokenEvent::Freeze(target, public_note) => GroupActionParams::Freeze {
            target,
            public_note,
        },
        TokenEvent::Unfreeze(target, public_note) => GroupActionParams::Unfreeze {
            target,
            public_note,
        },
        TokenEvent::DestroyFrozenFunds(target, amount, public_note) => {
            GroupActionParams::DestroyFrozenFunds {
                target,
                amount,
                public_note,
            }
        }
        TokenEvent::EmergencyAction(action, public_note) => GroupActionParams::EmergencyAction {
            action,
            public_note,
        },
        TokenEvent::ChangePriceForDirectPurchase(schedule, public_note) => match schedule {
            None => GroupActionParams::SetPrice {
                price_per_token: None,
                public_note,
            },
            Some(TokenPricingSchedule::SinglePrice(price)) => GroupActionParams::SetPrice {
                price_per_token: Some(price),
                public_note,
            },
            Some(_) => GroupActionParams::Other {
                name: "directPricingTiered".to_string(),
            },
        },
        TokenEvent::DirectPurchase(amount, total_cost) => {
            GroupActionParams::DirectPurchase { amount, total_cost }
        }
        TokenEvent::ConfigUpdate(change_item, public_note) => GroupActionParams::ConfigUpdate {
            change_item,
            public_note,
        },
        other => GroupActionParams::Other {
            name: other.associated_document_type_name().to_string(),
        },
    }
}

/// Fetch group-action proposals on `(contract_id, group_contract_position)` filtered by `status`.
pub async fn pending_group_actions_external(
    sdk: &dash_sdk::Sdk,
    contract_id: Identifier,
    group_contract_position: GroupContractPosition,
    status: GroupActionStatus,
    start_at_action_id: Option<(Identifier, bool)>,
    limit: Option<u16>,
) -> Result<Vec<GroupActionEntry>, PlatformWalletError> {
    let query = GroupActionsQuery {
        contract_id,
        group_contract_position,
        status,
        start_at_action_id,
        limit,
    };
    let rows = GroupAction::fetch_many(sdk, query)
        .await
        .map_err(|e| PlatformWalletError::TokenError(format!("Fetch group actions failed: {e}")))?;
    Ok(rows
        .into_iter()
        .filter_map(|(action_id, action)| {
            let action = action?;
            let GroupActionEvent::TokenEvent(token_event) = action.event().clone();
            Some(GroupActionEntry {
                action_id,
                proposer: action.proposer_id(),
                token_contract_position: action.token_contract_position(),
                status,
                params: group_action_params(token_event),
            })
        })
        .collect())
}

/// Fetch signers (identity id + power) currently signed onto `action_id`.
pub async fn group_action_signers_external(
    sdk: &dash_sdk::Sdk,
    contract_id: Identifier,
    group_contract_position: GroupContractPosition,
    status: GroupActionStatus,
    action_id: Identifier,
) -> Result<Vec<GroupActionSignerEntry>, PlatformWalletError> {
    let query = GroupActionSignersQuery {
        contract_id,
        group_contract_position,
        status,
        action_id,
    };
    let rows = GroupMemberPower::fetch_many(sdk, query)
        .await
        .map_err(|e| {
            PlatformWalletError::TokenError(format!("Fetch group action signers failed: {e}"))
        })?;
    Ok(rows
        .into_iter()
        .filter_map(|(identity_id, power)| {
            Some(GroupActionSignerEntry {
                identity_id,
                power: power?,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{GroupActionParams as GAP, *};
    use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionTypeWithResolvedRecipient as Dist;
    use std::collections::BTreeMap;

    #[test]
    fn should_map_group_action_params_for_config_pricing_and_unsupported_events() {
        let item = TokenConfigurationChangeItem::MaxSupply(Some(5_000));
        let cfg = group_action_params(TokenEvent::ConfigUpdate(item.clone(), Some("cap".into())));
        assert!(matches!(
            cfg,
            GAP::ConfigUpdate { change_item, public_note }
                if change_item == item && public_note.as_deref() == Some("cap")
        ));
        let claim = TokenEvent::Claim(Dist::PreProgrammed(Identifier::default()), 10, None);
        let claim_name = claim.associated_document_type_name().to_string();
        let tiers = TokenPricingSchedule::SetPrices(BTreeMap::from([(1, 10), (100, 8)]));
        let tiered = TokenEvent::ChangePriceForDirectPurchase(Some(tiers), None);
        for (ev, exp) in [(claim, claim_name), (tiered, "directPricingTiered".into())] {
            assert!(matches!(group_action_params(ev), GAP::Other { name } if name == exp));
        }
        for (sched, exp) in [
            (Some(TokenPricingSchedule::SinglePrice(7)), Some(7)),
            (None, None),
        ] {
            let p = group_action_params(TokenEvent::ChangePriceForDirectPurchase(sched, None));
            assert!(matches!(p, GAP::SetPrice { price_per_token, .. } if price_per_token == exp));
        }
    }
}
