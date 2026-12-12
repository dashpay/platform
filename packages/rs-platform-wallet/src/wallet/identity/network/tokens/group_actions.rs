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

macro_rules! group_action {
    ($action:literal, $direct:ident, $external:ident,
     $build:path, $submit:ident -> $outcome:ty $(, $input:ident / $external_input:ident: $kind:ty)?) => {
        #[doc = concat!("Token ", $action, " with a caller-supplied contract, key and signer.")]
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
        ) -> Result<$outcome, dash_sdk::Error> {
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
            self.core.sdk.$submit(builder, signing_key, signer).await
        }

        #[doc = concat!("Token ", $action, " with an external signer. Resolves the contract and key.")]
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
        ) -> Result<$outcome, PlatformWalletError> {
            let contract = self.token_fetch_data_contract(token_contract_id).await?;
            let key = self.token_resolve_signing_key(&identity_id, signer).await?;
            self.$direct(
                contract, token_position, identity_id, $($external_input,)? &key, signer,
                public_note, group_info, None,
            )
            .await
            .map_err(|error| PlatformWalletError::token_operation_failed($action, error))
        }
    };
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    group_action!(
        "burn", token_burn_with_signer, token_burn_with_external_signer,
        TokenBurnTransitionBuilder::new, token_burn -> BurnResult, amount / amount: TokenAmount
    );
    group_action!(
        "freeze", token_freeze_with_signer, token_freeze_with_external_signer,
        TokenFreezeTransitionBuilder::new, token_freeze -> FreezeResult,
        target_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "unfreeze", token_unfreeze_with_signer, token_unfreeze_with_external_signer,
        TokenUnfreezeTransitionBuilder::new, token_unfreeze_identity -> UnfreezeResult,
        target_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "destroy frozen funds", token_destroy_frozen_funds_with_signer,
        token_destroy_frozen_funds_with_external_signer,
        TokenDestroyFrozenFundsTransitionBuilder::new,
        token_destroy_frozen_funds -> DestroyFrozenFundsResult,
        frozen_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "pause", token_pause_with_signer, token_pause_with_external_signer,
        TokenEmergencyActionTransitionBuilder::pause, token_emergency_action -> EmergencyActionResult
    );
    group_action!(
        "resume", token_resume_with_signer, token_resume_with_external_signer,
        TokenEmergencyActionTransitionBuilder::resume, token_emergency_action -> EmergencyActionResult
    );
}
