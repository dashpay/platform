//! Token purchase — buy `amount` of `(contract, token_position)` at
//! the on-chain pricing schedule. Not group-gated; the buyer's
//! identity is the only actor.

use std::sync::Arc;

use dash_sdk::platform::emergency_switches::EmergencySwitchSnapshot;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;

use super::super::switches_for_check;
use super::helpers::{check_token_signing_key, KeyCheckWitness};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::signing_key::SigningAttempts;
use crate::wallet::identity::network::IdentityWallet;

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Purchase with a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_purchase_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        amount: TokenAmount,
        total_agreed_price: dpp::fee::Credits,
        signing_key: &IdentityPublicKey,
        signer: &S,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
    ) -> Result<dash_sdk::platform::tokens::transitions::DirectPurchaseResult, dash_sdk::Error>
    {
        self.token_purchase_held_to(
            data_contract,
            token_position,
            identity_id,
            amount,
            total_agreed_price,
            signing_key,
            signer,
            options,
            switches_for_check(&self.core.sdk, signing_key)
                .await
                .as_ref(),
        )
        .await
    }

    /// [`Self::token_purchase_with_signer`] with `signing_key` held to `switches`, `None` for a key
    /// the wallet chose.
    #[expect(
        clippy::too_many_arguments,
        reason = "the operation's inputs and switches"
    )]
    async fn token_purchase_held_to<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        amount: TokenAmount,
        total_agreed_price: dpp::fee::Credits,
        signing_key: &IdentityPublicKey,
        signer: &S,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
        switches: Option<&EmergencySwitchSnapshot>,
    ) -> Result<dash_sdk::platform::tokens::transitions::DirectPurchaseResult, dash_sdk::Error>
    {
        use dash_sdk::platform::tokens::builders::purchase::TokenDirectPurchaseTransitionBuilder;

        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::DirectPurchase,
            switches,
        )?;

        let mut builder = TokenDirectPurchaseTransitionBuilder::new(
            data_contract,
            token_position,
            identity_id,
            amount,
            total_agreed_price,
        );

        if let Some(opts) = options {
            builder = builder.with_state_transition_creation_options(opts);
        }

        let result = self
            .core
            .sdk
            .token_purchase(builder, signing_key, signer)
            .await;
        self.refresh_balance_after_operation(&identity_id, result.is_ok())
            .await;
        result
    }

    /// Purchase with an external signer. Contract fetched internally.
    pub async fn token_purchase_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        total_agreed_price: dpp::fee::Credits,
        signer: &S,
    ) -> Result<dash_sdk::platform::tokens::transitions::DirectPurchaseResult, PlatformWalletError>
    {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        let signer = &SigningAttempts::new(signer);
        let data_contract = &data_contract;
        signer
            .sign_with_a_usable_key(
                || {
                    self.token_resolve_signing_key(
                        &identity_id,
                        token_contract_id,
                        token_position,
                        signer,
                        TokenTransitionActionType::DirectPurchase,
                    )
                },
                |signing_key| async move {
                    let signer = &KeyCheckWitness::new(signer);
                    self.token_purchase_held_to(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        amount,
                        total_agreed_price,
                        &signing_key,
                        signer,
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("purchase", e))
                },
            )
            .await
    }
}
