//! Token mint — issues `amount` of `(contract, token_position)`.
//! `recipient_id == None` defers to the contract's
//! `newTokensDestinationIdentity`. When the contract sets
//! `minting_allow_choosing_destination = false`, this helper drops any
//! non-`None` `recipient_id` to keep co-sign replays from tripping the
//! chain-side `ChoosingTokenMintRecipientNotAllowed` validator.
//! Group-gateable.

use std::sync::Arc;

use dash_sdk::platform::emergency_switches::EmergencySwitchSnapshot;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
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
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
    ) -> Result<dash_sdk::platform::tokens::transitions::MintResult, dash_sdk::Error> {
        self.token_mint_held_to(
            data_contract,
            token_position,
            identity_id,
            amount,
            recipient_id,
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

    /// [`Self::token_mint_with_signer`] with `signing_key` held to `switches`, `None` for a key the
    /// wallet chose.
    #[expect(
        clippy::too_many_arguments,
        reason = "the operation's inputs and switches"
    )]
    async fn token_mint_held_to<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        amount: TokenAmount,
        recipient_id: Option<Identifier>,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
        switches: Option<&EmergencySwitchSnapshot>,
    ) -> Result<dash_sdk::platform::tokens::transitions::MintResult, dash_sdk::Error> {
        use dash_sdk::platform::tokens::builders::mint::TokenMintTransitionBuilder;

        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::Mint,
            switches,
        )?;

        let recipient_id = if !data_contract
            .expected_token_configuration(token_position)
            .map_err(dash_sdk::Error::Protocol)?
            .distribution_rules()
            .minting_allow_choosing_destination()
        {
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

        let builder =
            TokenMintTransitionBuilder::new(data_contract, token_position, identity_id, amount);

        let mut builder = if let Some(recipient) = recipient_id {
            builder.issued_to_identity_id(recipient)
        } else {
            builder
        };

        if let Some(note) = public_note {
            builder = builder.with_public_note(note);
        }

        if let Some(gi) = group_info {
            builder = builder.with_using_group_info(gi);
        }

        if let Some(opts) = options {
            builder = builder.with_state_transition_creation_options(opts);
        }

        let result = self.core.sdk.token_mint(builder, signing_key, signer).await;
        self.refresh_balance_after_operation(&identity_id, result.is_ok())
            .await;
        result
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
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<dash_sdk::platform::tokens::transitions::MintResult, PlatformWalletError> {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        let signer = &SigningAttempts::new(signer);
        let (data_contract, public_note, group_info) = (&data_contract, &public_note, &group_info);
        signer
            .sign_with_a_usable_key(
                || {
                    self.token_resolve_signing_key(
                        &identity_id,
                        token_contract_id,
                        token_position,
                        signer,
                        TokenTransitionActionType::Mint,
                    )
                },
                |signing_key| async move {
                    let signer = &KeyCheckWitness::new(signer);
                    self.token_mint_held_to(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        amount,
                        recipient_id,
                        &signing_key,
                        signer,
                        public_note.clone(),
                        *group_info,
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("mint", e))
                },
            )
            .await
    }
}
