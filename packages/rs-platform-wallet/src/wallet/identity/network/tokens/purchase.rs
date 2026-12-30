//! Token purchase — buy `amount` of `(contract, token_position)` at
//! the on-chain pricing schedule. Not group-gated; the buyer's
//! identity is the only actor.

use std::sync::Arc;

use dpp::balances::credits::TokenAmount;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;

use super::helpers::{check_token_signing_key, KeyCheckWitness};
use super::write_step::TokenWriteStep;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::signing_key::SigningAttempts;
use crate::wallet::identity::network::IdentityWallet;
use crate::write_evidence::Written;

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Purchase with a caller-supplied signer + key. Returns the purchase's result with what
    /// the wait for it established (`WriteStep::TokenDirectPurchase`).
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
    ) -> Result<
        Written<dash_sdk::platform::tokens::transitions::DirectPurchaseResult>,
        dash_sdk::Error,
    > {
        use dash_sdk::platform::tokens::builders::purchase::TokenDirectPurchaseTransitionBuilder;

        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::DirectPurchase,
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

        let step = builder.step();
        let waited = self
            .core
            .sdk
            .token_purchase_with_wait_result(builder, signing_key, signer)
            .await;
        self.settle_token_write(&identity_id, step, waited).await
    }

    /// Purchase with an external signer. Contract fetched internally. Returns the purchase's
    /// result with what the wait for it established (`WriteStep::TokenDirectPurchase`).
    pub async fn token_purchase_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        total_agreed_price: dpp::fee::Credits,
        signer: &S,
    ) -> Result<
        Written<dash_sdk::platform::tokens::transitions::DirectPurchaseResult>,
        PlatformWalletError,
    > {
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
                    self.token_purchase_with_signer(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        amount,
                        total_agreed_price,
                        &signing_key,
                        signer,
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("purchase", e))
                },
            )
            .await
    }
}
