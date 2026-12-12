//! Token resume — emergency action re-enabling a paused
//! `(contract, token_position)`. Group-gateable.

use std::sync::Arc;

use dash_sdk::platform::tokens::builders::emergency_action::TokenEmergencyActionTransitionBuilder;
use dash_sdk::platform::tokens::transitions::EmergencyActionResult;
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
    /// Resume with a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_resume_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<EmergencyActionResult, dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::EmergencyAction,
        )?;
        let builder = apply_token_builder_opts!(
            TokenEmergencyActionTransitionBuilder::resume(data_contract, token_position, identity_id),
            note: public_note,
            group: group_info,
            opts: options
        );
        self.sdk
            .token_emergency_action(builder, signing_key, signer)
            .await
    }

    /// Resume with an external signer. Contract fetched internally.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_resume_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<EmergencyActionResult, PlatformWalletError> {
        execute_token_external!(
            self,
            contract_id: token_contract_id,
            actor_id: identity_id,
            position: token_position,
            action: TokenTransitionActionType::EmergencyAction,
            op_name: "resume",
            signer: signer,
            refs: (public_note),
            call: |dc, signing_key, witness| self.token_resume_with_signer(
                dc, token_position, identity_id, &signing_key, witness,
                public_note.clone(), group_info, None,
            )
        )
    }
}
