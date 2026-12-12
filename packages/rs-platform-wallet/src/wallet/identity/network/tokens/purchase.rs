//! Token purchase — buy `amount` of `(contract, token_position)` at the
//! on-chain pricing schedule (`total_agreed_price`). Not group-gated.

use std::sync::Arc;

use dash_sdk::platform::tokens::builders::purchase::TokenDirectPurchaseTransitionBuilder;
use dash_sdk::platform::tokens::transitions::DirectPurchaseResult;
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::fee::Credits;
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
    /// Purchase with a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_purchase_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        amount: TokenAmount,
        total_agreed_price: Credits,
        signing_key: &IdentityPublicKey,
        signer: &S,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<DirectPurchaseResult, dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::DirectPurchase,
        )?;
        let builder = apply_token_builder_opts!(
            TokenDirectPurchaseTransitionBuilder::new(
                data_contract,
                token_position,
                identity_id,
                amount,
                total_agreed_price,
            ),
            opts: options
        );
        self.sdk.token_purchase(builder, signing_key, signer).await
    }

    /// Purchase with an external signer. Contract fetched internally.
    pub async fn token_purchase_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        amount: TokenAmount,
        total_agreed_price: Credits,
        signer: &S,
    ) -> Result<DirectPurchaseResult, PlatformWalletError> {
        execute_token_external!(
            self,
            contract_id: token_contract_id,
            actor_id: identity_id,
            position: token_position,
            action: TokenTransitionActionType::DirectPurchase,
            op_name: "purchase",
            signer: signer,
            refs: (),
            call: |dc, signing_key, witness| self.token_purchase_with_signer(
                dc, token_position, identity_id, amount, total_agreed_price, &signing_key, witness,
                None,
            )
        )
    }
}
