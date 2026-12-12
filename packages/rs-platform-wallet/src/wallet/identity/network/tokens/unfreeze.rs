//! Token unfreeze — releases a frozen target identity's balance for
//! `(contract, token_position)`. Group-gateable.

use std::sync::Arc;

use dash_sdk::platform::tokens::builders::unfreeze::TokenUnfreezeTransitionBuilder;
use dash_sdk::platform::tokens::transitions::UnfreezeResult;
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
    /// Unfreeze with a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_unfreeze_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        target_identity_id: Identifier,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<UnfreezeResult, dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::Unfreeze,
        )?;
        let builder = apply_token_builder_opts!(
            TokenUnfreezeTransitionBuilder::new(
                data_contract,
                token_position,
                identity_id,
                target_identity_id,
            ),
            note: public_note,
            group: group_info,
            opts: options
        );
        self.sdk
            .token_unfreeze_identity(builder, signing_key, signer)
            .await
    }

    /// Unfreeze with an external signer. Contract fetched internally.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_unfreeze_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        frozen_identity_id: Identifier,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<UnfreezeResult, PlatformWalletError> {
        execute_token_external!(
            self,
            contract_id: token_contract_id,
            actor_id: identity_id,
            position: token_position,
            action: TokenTransitionActionType::Unfreeze,
            op_name: "unfreeze",
            signer: signer,
            refs: (public_note),
            call: |dc, signing_key, witness| self.token_unfreeze_with_signer(
                dc, token_position, identity_id, frozen_identity_id, &signing_key, witness,
                public_note.clone(), group_info, None,
            )
        )
    }
}
