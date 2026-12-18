//! Token destroy-frozen-funds — destroys the entire frozen balance of
//! a target identity for `(contract, token_position)`. Group-gateable.
//! The Rust builder takes no `amount` — the action always destroys the
//! full frozen balance.

use std::sync::Arc;

use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;

use super::helpers::{check_token_signing_key, KeyCheckWitness};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::signing_key::SigningAttempts;
use crate::wallet::identity::network::IdentityWallet;

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Destroy frozen funds with a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_destroy_frozen_funds_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        frozen_identity_id: Identifier,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
    ) -> Result<dash_sdk::platform::tokens::transitions::DestroyFrozenFundsResult, dash_sdk::Error>
    {
        use dash_sdk::platform::tokens::builders::destroy::TokenDestroyFrozenFundsTransitionBuilder;

        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::DestroyFrozenFunds,
        )?;

        let mut builder = TokenDestroyFrozenFundsTransitionBuilder::new(
            data_contract,
            token_position,
            identity_id,
            frozen_identity_id,
        );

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
            .sdk
            .token_destroy_frozen_funds(builder, signing_key, signer)
            .await;
        self.refresh_balance_after_operation(&identity_id, result.is_ok())
            .await;
        result
    }

    /// Destroy frozen funds with an external signer. Contract fetched
    /// internally.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_destroy_frozen_funds_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        frozen_identity_id: Identifier,
        public_note: Option<String>,
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<
        dash_sdk::platform::tokens::transitions::DestroyFrozenFundsResult,
        PlatformWalletError,
    > {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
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
                        TokenTransitionActionType::DestroyFrozenFunds,
                    )
                },
                |signing_key| async move {
                    let signer = &KeyCheckWitness::new(signer);
                    self.token_destroy_frozen_funds_with_signer(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        frozen_identity_id,
                        &signing_key,
                        signer,
                        public_note.clone(),
                        *group_info,
                        None,
                    )
                    .await
                    // Keeps the SDK error, so a consensus rejection reaches the FFI
                    // boundary with its code instead of as rendered text.
                    .map_err(|e| signer.failure("destroy frozen funds", e))
                },
            )
            .await
    }
}
