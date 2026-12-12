//! Token transfer — moves `amount` of `(contract, token_position)` from one
//! identity to another. Not group-gated.

use std::sync::Arc;

use dash_sdk::platform::tokens::builders::transfer::TokenTransferTransitionBuilder;
use dash_sdk::platform::tokens::transitions::TransferResult;
use dpp::balances::credits::TokenAmount;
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
    /// Transfer tokens using a caller-supplied signer + key.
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
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<TransferResult, dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::Transfer,
        )?;
        let builder = apply_token_builder_opts!(
            TokenTransferTransitionBuilder::new(
                data_contract,
                token_position,
                from_identity_id,
                to_identity_id,
                amount,
            ),
            note: public_note,
            opts: options
        );
        self.sdk.token_transfer(builder, signing_key, signer).await
    }

    /// Transfer tokens using an external signer. Contract fetched internally.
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
    ) -> Result<TransferResult, PlatformWalletError> {
        execute_token_external!(
            self,
            contract_id: token_contract_id,
            actor_id: from_identity_id,
            position: token_position,
            action: TokenTransitionActionType::Transfer,
            op_name: "transfer",
            signer: signer,
            refs: (public_note),
            call: |dc, signing_key, witness| self.token_transfer_with_signer(
                dc, token_position, from_identity_id, to_identity_id, amount,
                &signing_key, witness, public_note.clone(), None,
            )
        )
    }
}
