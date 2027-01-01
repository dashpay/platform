//! Token claim — claims a distribution payout for the actor identity.
//! Not group-gated.

use std::sync::Arc;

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
    /// Claim a token distribution using a caller-supplied signer + key. Returns the claim's
    /// result with what the wait for it established (`WriteStep::TokenClaim`).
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
    ) -> Result<Written<dash_sdk::platform::tokens::transitions::ClaimResult>, dash_sdk::Error>
    {
        use dash_sdk::platform::tokens::builders::claim::TokenClaimTransitionBuilder;

        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::Claim,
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

        let step = builder.step();
        let waited = self
            .core
            .sdk
            .token_claim_with_wait_result(builder, signing_key, signer)
            .await;
        self.settle_token_write(&identity_id, step, waited).await
    }

    /// Claim a token distribution with an external signer. Contract
    /// fetched internally. Claim is not group-gated. Returns the claim's result with what the
    /// wait for it established (`WriteStep::TokenClaim`).
    pub async fn token_claim_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        distribution_type: dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType,
        public_note: Option<String>,
        signer: &S,
    ) -> Result<Written<dash_sdk::platform::tokens::transitions::ClaimResult>, PlatformWalletError>
    {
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
                    self.token_claim_with_signer(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        distribution_type,
                        &signing_key,
                        signer,
                        public_note.clone(),
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("claim", e))
                },
            )
            .await
    }
}
