//! Token mint — issues `amount` of `(contract, token_position)`.
//! Drops a caller-supplied `recipient_id` when the contract sets
//! `minting_allow_choosing_destination = false` so co-sign replays do not trip
//! `ChoosingTokenMintRecipientNotAllowed`. Group-gateable.

use std::sync::Arc;

use dash_sdk::platform::tokens::builders::mint::TokenMintTransitionBuilder;
use dash_sdk::platform::tokens::transitions::MintResult;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::group::GroupStateTransitionInfoStatus;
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
    /// Mint tokens using a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_mint_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        amount: TokenAmount,
        recipient_id: Option<Identifier>,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<MintResult, dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::Mint,
        )?;

        let allow_choosing = data_contract
            .expected_token_configuration(token_position)
            .map_err(dash_sdk::Error::Protocol)?
            .distribution_rules()
            .minting_allow_choosing_destination();
        let recipient_id = if !allow_choosing {
            if let Some(supplied) = recipient_id.as_ref() {
                tracing::debug!(
                    supplied = %bs58::encode(supplied.to_buffer()).into_string(),
                    token_position,
                    "token_mint normalizing caller-supplied recipient_id to None: contract forbids choosing destination"
                );
            }
            None
        } else {
            recipient_id
        };

        let mut builder =
            TokenMintTransitionBuilder::new(data_contract, token_position, identity_id, amount);
        if let Some(recipient) = recipient_id {
            builder = builder.issued_to_identity_id(recipient);
        }
        let builder =
            apply_token_builder_opts!(builder, note: public_note, group: group_info, opts: options);
        self.sdk.token_mint(builder, signing_key, signer).await
    }

    /// Mint tokens with an external signer. Contract fetched internally.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_mint_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        recipient_id: Option<Identifier>,
        amount: TokenAmount,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<MintResult, PlatformWalletError> {
        execute_token_external!(
            self,
            contract_id: token_contract_id,
            actor_id: identity_id,
            position: token_position,
            action: TokenTransitionActionType::Mint,
            op_name: "mint",
            signer: signer,
            refs: (public_note),
            call: |dc, signing_key, witness| self.token_mint_with_signer(
                dc, token_position, identity_id, amount, recipient_id, &signing_key, witness,
                public_note.clone(), group_info, None,
            )
        )
    }
}
