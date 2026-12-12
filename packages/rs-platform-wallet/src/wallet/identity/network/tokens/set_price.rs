//! Token set-price — configures the direct-purchase pricing schedule
//! for `(contract, token_position)`. Group-gateable.
//!
//! Two external-signer entry points share one path:
//!
//! - [`IdentityWallet::token_set_price_schedule_with_external_signer`]
//!   takes the schedule as rs-dpp defines it, so a tiered `SetPrices`
//!   schedule (volume pricing) goes through unchanged. `None` clears the
//!   schedule, which disables direct purchase.
//! - [`IdentityWallet::token_set_price_with_external_signer`] is the
//!   flat-price form: `0` clears the schedule, any other value becomes
//!   `TokenPricingSchedule::SinglePrice(price)`.
//!
//! Neither checks the schedule. rs-dpp's structure validation owns those
//! rules (it refuses an empty `SetPrices` map), and Platform's refusal
//! comes back as the SDK error with its consensus code.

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

use super::helpers::{check_token_signing_key, KeyCheckWitness};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::signing_key::SigningAttempts;
use crate::wallet::identity::network::IdentityWallet;

/// The schedule the flat-price form stands for: `0` clears the schedule,
/// any other value is one price for every amount.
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

        if let Some(note) = public_note {
            builder = builder.with_public_note(note);
        }

        if let Some(gi) = group_info {
            builder = builder.with_using_group_info(gi);
        }

        if let Some(opts) = options {
            builder = builder.with_state_transition_creation_options(opts);
        }

        self.core
            .sdk
            .token_set_price_for_direct_purchase(builder, signing_key, signer)
            .await
    }

    /// Set, replace or clear the pricing schedule with an external
    /// signer. Contract fetched internally. `None` clears the schedule
    /// (disables direct purchase); `Some` is sent as given, whether it is
    /// a `SinglePrice` or a tiered `SetPrices` schedule.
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
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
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
                    self.token_set_price_with_signer(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        pricing_schedule.clone(),
                        &signing_key,
                        signer,
                        public_note.clone(),
                        *group_info,
                        None,
                    )
                    .await
                    // Keeps the SDK error, so a consensus rejection reaches the FFI
                    // boundary with its code instead of as rendered text.
                    .map_err(|e| signer.failure("set price", e))
                },
            )
            .await
    }

    /// Set a flat price with an external signer. Contract fetched
    /// internally. `price_per_token == 0` clears the schedule (disables
    /// direct purchase); any other value lifts to `SinglePrice`.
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
