//! Token transfer — moves `amount` of `(contract, token_position)`
//! from one identity to another. Not group-gated.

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
    /// Transfer tokens using a caller-supplied signer + key. Returns the SDK's `TransferResult` so
    /// the caller can inspect the proof-verified outcome.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_transfer_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        from_identity_id: Identifier,
        to_identity_id: Identifier,
        amount: TokenAmount,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
    ) -> Result<dash_sdk::platform::tokens::transitions::TransferResult, dash_sdk::Error> {
        self.token_transfer_held_to(
            data_contract,
            token_position,
            from_identity_id,
            to_identity_id,
            amount,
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

    /// [`Self::token_transfer_with_signer`] with `signing_key` held to `switches`, `None` for a key
    /// the wallet chose.
    #[expect(
        clippy::too_many_arguments,
        reason = "the operation's inputs and switches"
    )]
    async fn token_transfer_held_to<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        from_identity_id: Identifier,
        to_identity_id: Identifier,
        amount: TokenAmount,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
        switches: Option<&EmergencySwitchSnapshot>,
    ) -> Result<dash_sdk::platform::tokens::transitions::TransferResult, dash_sdk::Error> {
        use dash_sdk::platform::tokens::builders::transfer::TokenTransferTransitionBuilder;

        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::Transfer,
            switches,
        )?;

        let mut builder = TokenTransferTransitionBuilder::new(
            data_contract,
            token_position,
            from_identity_id,
            to_identity_id,
            amount,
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
            .token_transfer(builder, signing_key, signer)
            .await;
        self.refresh_balance_after_operation(&from_identity_id, result.is_ok())
            .await;
        result
    }

    /// Transfer tokens using an external signer. The contract is fetched internally and the signing
    /// key is selected via the shared `token_resolve_signing_key` helper.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_transfer_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        from_identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        to_identity_id: Identifier,
        amount: TokenAmount,
        public_note: Option<String>,
        signer: &S,
    ) -> Result<dash_sdk::platform::tokens::transitions::TransferResult, PlatformWalletError> {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        let signer = &SigningAttempts::new(signer);
        let (data_contract, public_note) = (&data_contract, &public_note);
        signer
            .sign_with_a_usable_key(
                || {
                    self.token_resolve_signing_key(
                        &from_identity_id,
                        token_contract_id,
                        token_position,
                        signer,
                        TokenTransitionActionType::Transfer,
                    )
                },
                |signing_key| async move {
                    let signer = &KeyCheckWitness::new(signer);
                    self.token_transfer_held_to(
                        Arc::clone(data_contract),
                        token_position,
                        from_identity_id,
                        to_identity_id,
                        amount,
                        &signing_key,
                        signer,
                        public_note.clone(),
                        None,
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("transfer", e))
                },
            )
            .await
    }
}
