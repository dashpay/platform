//! Token set-price — configures the direct-purchase pricing schedule
//! for `(contract, token_position)`. Group-gateable.

use crate::WalletResult;
use std::sync::Arc;

use dash_sdk::platform::emergency_switches::EmergencySwitchSnapshot;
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

use super::super::switches_for_check;
use super::helpers::{check_token_signing_key, KeyCheckWitness};
use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::identity::network::signing_key::SigningAttempts;
use crate::wallet::identity::network::IdentityWallet;

fn flat_price_schedule(price_per_token: Credits) -> Option<TokenPricingSchedule> {
    (price_per_token != 0).then_some(TokenPricingSchedule::SinglePrice(price_per_token))
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Set price with a caller-supplied signer + key. Accepts the full
    /// `TokenPricingSchedule` so callers can express tiered pricing.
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
        self.token_set_price_held_to(
            data_contract,
            token_position,
            identity_id,
            token_pricing_schedule,
            signing_key,
            signer,
            public_note,
            group_info,
            options,
            switches_for_check(&self.core.sdk, signing_key)
                .await
                .as_ref(),
        )
        .await
    }

    /// [`Self::token_set_price_with_signer`] with `signing_key` held to `switches`, `None` for a
    /// key the wallet chose.
    #[expect(
        clippy::too_many_arguments,
        reason = "the operation's inputs and switches"
    )]
    async fn token_set_price_held_to<S: Signer<IdentityPublicKey>>(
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
        switches: Option<&EmergencySwitchSnapshot>,
    ) -> Result<SetPriceResult, dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::SetPriceForDirectPurchase,
            switches,
        )?;

        let mut builder = TokenChangeDirectPurchasePriceTransitionBuilder::new(
            data_contract,
            token_position,
            identity_id,
        );

        if let Some(pricing_schedule) = token_pricing_schedule {
            builder = builder.with_token_pricing_schedule(pricing_schedule);
        }

        if let Some(note) = public_note {
            builder = builder.with_public_note(note);
        }

        if let Some(gi) = group_info {
            builder = builder.with_using_group_info(gi);
        }

        if let Some(opts) = options {
            builder = builder.with_state_transition_creation_options(opts);
        }

        let result = self
            .core
            .sdk
            .token_set_price_for_direct_purchase(builder, signing_key, signer)
            .await;
        self.refresh_balance_after_operation(&identity_id, result.is_ok())
            .await;
        result
    }

    /// Set, replace or clear the pricing schedule with an external
    /// signer.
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
    ) -> WalletResult<SetPriceResult> {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        let signer = &SigningAttempts::new(signer);
        let (data_contract, pricing_schedule, public_note, group_info) =
            (&data_contract, &pricing_schedule, &public_note, &group_info);
        signer
            .sign_with_a_usable_key(
                || {
                    self.token_resolve_signing_key(
                        &identity_id,
                        token_contract_id,
                        token_position,
                        signer,
                        TokenTransitionActionType::SetPriceForDirectPurchase,
                    )
                },
                |signing_key| async move {
                    let signer = &KeyCheckWitness::new(signer);
                    self.token_set_price_held_to(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        pricing_schedule.clone(),
                        &signing_key,
                        signer,
                        public_note.clone(),
                        *group_info,
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("set price", e))
                },
            )
            .await
    }

    /// Set a flat price with an external signer.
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
    ) -> WalletResult<SetPriceResult> {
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
