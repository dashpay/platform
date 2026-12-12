//! Token claim — claims a distribution payout for the actor identity.
//! Not group-gated.

use std::sync::Arc;

use dash_sdk::platform::tokens::builders::claim::TokenClaimTransitionBuilder;
use dash_sdk::platform::tokens::transitions::ClaimResult;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

use super::helpers::{apply_token_builder_opts, check_token_signing_key, execute_token_external};

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Claim a token distribution using a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_claim_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        distribution_type: TokenDistributionType,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<ClaimResult, dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::Claim,
        )?;
        let builder = apply_token_builder_opts!(
            TokenClaimTransitionBuilder::new(
                data_contract,
                token_position,
                identity_id,
                distribution_type,
            ),
            note: public_note,
            opts: options
        );
        self.sdk.token_claim(builder, signing_key, signer).await
    }

    /// Claim a token distribution with an external signer. Contract fetched internally.
    pub async fn token_claim_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        distribution_type: TokenDistributionType,
        public_note: Option<String>,
        signer: &S,
    ) -> Result<ClaimResult, PlatformWalletError> {
        execute_token_external!(
            self,
            contract_id: token_contract_id,
            actor_id: identity_id,
            position: token_position,
            action: TokenTransitionActionType::Claim,
            op_name: "claim",
            signer: signer,
            refs: (public_note),
            call: |dc, signing_key, witness| self.token_claim_with_signer(
                dc, token_position, identity_id, distribution_type, &signing_key, witness,
                public_note.clone(), None,
            )
        )
    }
}
