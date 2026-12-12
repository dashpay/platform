//! Token set-price — configures the direct-purchase pricing schedule for
//! `(contract, token_position)`. Group-gateable.

use std::sync::Arc;

use dash_sdk::platform::tokens::builders::set_price::TokenChangeDirectPurchasePriceTransitionBuilder;
use dash_sdk::platform::tokens::transitions::SetPriceResult;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::fee::Credits;
use dpp::group::GroupStateTransitionInfoStatus;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::tokens::token_pricing_schedule::TokenPricingSchedule;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

use super::helpers::{apply_token_builder_opts, check_token_signing_key, execute_token_external};

fn flat_price_schedule(price_per_token: Credits) -> Option<TokenPricingSchedule> {
    (price_per_token != 0).then_some(TokenPricingSchedule::SinglePrice(price_per_token))
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Set price with a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_set_price_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        token_pricing_schedule: Option<TokenPricingSchedule>,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<SetPriceResult, dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::SetPriceForDirectPurchase,
        )?;
        let mut builder = TokenChangeDirectPurchasePriceTransitionBuilder::new(
            data_contract,
            token_position,
            identity_id,
        );
        if let Some(pricing_schedule) = token_pricing_schedule {
            builder = builder.with_token_pricing_schedule(pricing_schedule);
        }
        let builder =
            apply_token_builder_opts!(builder, note: public_note, group: group_info, opts: options);
        self.sdk
            .token_set_price_for_direct_purchase(builder, signing_key, signer)
            .await
    }

    /// Set, replace, or clear the pricing schedule with an external signer.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_set_price_schedule_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        pricing_schedule: Option<TokenPricingSchedule>,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<SetPriceResult, PlatformWalletError> {
        execute_token_external!(
            self,
            contract_id: token_contract_id,
            actor_id: identity_id,
            position: token_position,
            action: TokenTransitionActionType::SetPriceForDirectPurchase,
            op_name: "set price",
            signer: signer,
            refs: (pricing_schedule, public_note),
            call: |dc, signing_key, witness| self.token_set_price_with_signer(
                dc, token_position, identity_id, pricing_schedule.clone(), &signing_key, witness,
                public_note.clone(), group_info, None,
            )
        )
    }

    /// Set a flat price with an external signer (`0` clears the schedule).
    #[allow(clippy::too_many_arguments)]
    pub async fn token_set_price_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        price_per_token: u64,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<SetPriceResult, PlatformWalletError> {
        self.token_set_price_schedule_with_external_signer(
            identity_id,
            token_contract_id,
            token_position,
            flat_price_schedule(price_per_token),
            public_note,
            group_info,
            signer,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_clear_the_schedule_for_a_zero_flat_price() {
        assert_eq!(flat_price_schedule(0), None);
    }

    #[test]
    fn should_lift_a_non_zero_flat_price_to_a_single_price() {
        for price in [1, 4_200, u64::MAX] {
            assert_eq!(
                flat_price_schedule(price),
                Some(TokenPricingSchedule::SinglePrice(price))
            );
        }
    }
}
