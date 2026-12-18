//! Token claim — claims a distribution payout for the actor identity.
//! Not group-gated.

use std::sync::Arc;

use dash_sdk::platform::emergency_switches::EmergencySwitchSnapshot;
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
    /// Claim a token distribution using a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_claim_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        distribution_type: dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
    ) -> Result<dash_sdk::platform::tokens::transitions::ClaimResult, dash_sdk::Error> {
        self.token_claim_held_to(
            data_contract,
            token_position,
            identity_id,
            distribution_type,
            signing_key,
            signer,
            public_note,
            options,
            switches_for_check(&self.core.sdk, signing_key)
                .await
                .as_ref(),
        )
        .await
    }

    /// [`Self::token_claim_with_signer`] with `signing_key` held to `switches`, `None` for a key
    /// the wallet chose.
    #[expect(
        clippy::too_many_arguments,
        reason = "the operation's inputs and switches"
    )]
    async fn token_claim_held_to<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        distribution_type: dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
        switches: Option<&EmergencySwitchSnapshot>,
    ) -> Result<dash_sdk::platform::tokens::transitions::ClaimResult, dash_sdk::Error> {
        use dash_sdk::platform::tokens::builders::claim::TokenClaimTransitionBuilder;

        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::Claim,
            switches,
        )?;

        let mut builder = TokenClaimTransitionBuilder::new(
            data_contract,
            token_position,
            identity_id,
            distribution_type,
        );

        if let Some(note) = public_note {
            builder = builder.with_public_note(note);
        }

        if let Some(opts) = options {
            builder = builder.with_state_transition_creation_options(opts);
        }

        let result = self
            .core
            .sdk
            .token_claim(builder, signing_key, signer)
            .await;
        self.refresh_balance_after_operation(&identity_id, result.is_ok())
            .await;
        result
    }

    /// Claim a token distribution with an external signer. Contract
    /// fetched internally. Claim is not group-gated.
    pub async fn token_claim_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        distribution_type: dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType,
        public_note: Option<String>,
        signer: &S,
    ) -> Result<dash_sdk::platform::tokens::transitions::ClaimResult, PlatformWalletError> {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        let signer = &SigningAttempts::new(signer);
        let (data_contract, public_note) = (&data_contract, &public_note);
        signer
            .sign_with_a_usable_key(
                || {
                    self.token_resolve_signing_key(
                        &identity_id,
                        token_contract_id,
                        token_position,
                        signer,
                        TokenTransitionActionType::Claim,
                    )
                },
                |signing_key| async move {
                    let signer = &KeyCheckWitness::new(signer);
                    self.token_claim_held_to(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        distribution_type,
                        &signing_key,
                        signer,
                        public_note.clone(),
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("claim", e))
                },
            )
            .await
    }
}
