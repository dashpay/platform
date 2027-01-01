use super::helpers::{check_token_signing_key, KeyCheckWitness};
use super::write_step::TokenWriteStep;
use crate::wallet::identity::network::signing_key::SigningAttempts;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use std::sync::Arc;

use dash_sdk::platform::tokens::builders::{
    burn::TokenBurnTransitionBuilder, destroy::TokenDestroyFrozenFundsTransitionBuilder,
    emergency_action::TokenEmergencyActionTransitionBuilder, freeze::TokenFreezeTransitionBuilder,
    unfreeze::TokenUnfreezeTransitionBuilder,
};
use dash_sdk::platform::tokens::transitions::{
    BurnResult, DestroyFrozenFundsResult, EmergencyActionResult, FreezeResult, UnfreezeResult,
};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::group::GroupStateTransitionInfoStatus;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::IdentityWallet;
use crate::write_evidence::Written;

macro_rules! group_action {
    ($action:literal, $kind_of_action:ident, $direct:ident, $external:ident,
     $build:path, $submit:ident -> $outcome:ty $(, $input:ident / $external_input:ident: $kind:ty)?) => {
        #[doc = concat!("Token ", $action, " with a caller-supplied contract, key and signer.")]
        #[doc = "Returns its result with what the wait for it established, under the step of the"]
        #[doc = "transition its builder makes (`TokenWriteStep`)."]
        #[allow(clippy::too_many_arguments)]
        pub async fn $direct<S: Signer<IdentityPublicKey>>(
            &self,
            data_contract: Arc<DataContract>,
            token_position: TokenContractPosition,
            identity_id: Identifier,
            $($input: $kind,)?
            signing_key: &IdentityPublicKey,
            signer: &S,
            public_note: Option<String>,
            group_info: Option<GroupStateTransitionInfoStatus>,
            options: Option<StateTransitionCreationOptions>,
        ) -> Result<Written<$outcome>, dash_sdk::Error> {
            check_token_signing_key(signing_key, signer, &data_contract, token_position, TokenTransitionActionType::$kind_of_action)?;
            let mut builder = $build(data_contract, token_position, identity_id $(, $input)?);
            if let Some(note) = public_note {
                builder = builder.with_public_note(note);
            }
            if let Some(group) = group_info {
                builder = builder.with_using_group_info(group);
            }
            if let Some(options) = options {
                builder = builder.with_state_transition_creation_options(options);
            }
            // The step is the builder's own: a pause and a resume share a builder.
            let step = builder.step();
            let waited = self.core.sdk.$submit(builder, signing_key, signer).await;
            self.settle_token_write(&identity_id, step, waited)
                .await
        }

        #[doc = concat!("Token ", $action, " with an external signer. Resolves the contract and key.")]
        #[doc = "Returns its result with what the wait for it established, under the step of the"]
        #[doc = "transition its builder makes (`TokenWriteStep`)."]
        #[allow(clippy::too_many_arguments)]
        pub async fn $external<S: Signer<IdentityPublicKey>>(
            &self,
            identity_id: Identifier,
            token_contract_id: Identifier,
            token_position: TokenContractPosition,
            $($external_input: $kind,)?
            public_note: Option<String>,
            group_info: Option<GroupStateTransitionInfoStatus>,
            signer: &S,
        ) -> Result<Written<$outcome>, PlatformWalletError> {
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
                            TokenTransitionActionType::$kind_of_action,
                        )
                    },
                    |signing_key| async move {
                        let signer = &KeyCheckWitness::new(signer);
                        self.$direct(
                            Arc::clone(data_contract),
                            token_position,
                            identity_id,
                            $($external_input,)?
                            &signing_key,
                            signer,
                            public_note.clone(),
                            *group_info,
                            None,
                        )
                        .await
                        .map_err(|e| signer.failure($action, e))
                    },
                )
                .await
        }
    };
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    group_action!(
        "burn", Burn, token_burn_with_signer, token_burn_with_external_signer,
        TokenBurnTransitionBuilder::new, token_burn_with_wait_result -> BurnResult,
        amount / amount: TokenAmount
    );
    group_action!(
        "freeze", Freeze, token_freeze_with_signer,
        token_freeze_with_external_signer,
        TokenFreezeTransitionBuilder::new, token_freeze_with_wait_result -> FreezeResult,
        target_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "unfreeze", Unfreeze, token_unfreeze_with_signer,
        token_unfreeze_with_external_signer,
        TokenUnfreezeTransitionBuilder::new,
        token_unfreeze_identity_with_wait_result -> UnfreezeResult,
        target_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "destroy frozen funds", DestroyFrozenFunds,
        token_destroy_frozen_funds_with_signer,
        token_destroy_frozen_funds_with_external_signer,
        TokenDestroyFrozenFundsTransitionBuilder::new,
        token_destroy_frozen_funds_with_wait_result -> DestroyFrozenFundsResult,
        frozen_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "pause", EmergencyAction, token_pause_with_signer,
        token_pause_with_external_signer,
        TokenEmergencyActionTransitionBuilder::pause,
        token_emergency_action_with_wait_result -> EmergencyActionResult
    );
    group_action!(
        "resume", EmergencyAction, token_resume_with_signer,
        token_resume_with_external_signer,
        TokenEmergencyActionTransitionBuilder::resume,
        token_emergency_action_with_wait_result -> EmergencyActionResult
    );
}
