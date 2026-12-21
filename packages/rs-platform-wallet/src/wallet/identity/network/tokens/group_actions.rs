use super::super::switches_for_check;
use super::helpers::{check_token_signing_key, KeyCheckWitness};
use crate::wallet::identity::network::signing_key::SigningAttempts;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use std::sync::Arc;

use dash_sdk::platform::emergency_switches::EmergencySwitchSnapshot;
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
    ($action:literal, $kind_of_action:ident, $direct:ident, $held_to:ident, $external:ident,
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
            self.$held_to(
                data_contract,
                token_position,
                identity_id,
                $($input,)?
                signing_key,
                signer,
                public_note,
                group_info,
                options,
                switches_for_check(&self.core.sdk, signing_key).await.as_ref(),
            )
            .await
        }

        #[doc = concat!("[`Self::", stringify!($direct), "`] with `signing_key` held to `switches`, `None` for a key the wallet chose.")]
        #[allow(clippy::too_many_arguments)]
        async fn $held_to<S: Signer<IdentityPublicKey>>(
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
            switches: Option<&EmergencySwitchSnapshot>,
        ) -> Result<$outcome, dash_sdk::Error> {
            check_token_signing_key(signing_key, signer, &data_contract, token_position, TokenTransitionActionType::$kind_of_action, switches)?;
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
            let result = self.core.sdk.$submit(builder, signing_key, signer).await;
            self.refresh_balance_after_operation(&identity_id, result.is_ok())
                .await;
            result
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
                        self.$held_to(
                            Arc::clone(data_contract),
                            token_position,
                            identity_id,
                            $($external_input,)?
                            &signing_key,
                            signer,
                            public_note.clone(),
                            *group_info,
                            None,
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
        "burn", Burn, token_burn_with_signer, token_burn_held_to, token_burn_with_external_signer,
        TokenBurnTransitionBuilder::new, token_burn -> BurnResult, amount / amount: TokenAmount
    );
    group_action!(
        "freeze", Freeze, token_freeze_with_signer, token_freeze_held_to, token_freeze_with_external_signer,
        TokenFreezeTransitionBuilder::new, token_freeze -> FreezeResult,
        target_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "unfreeze", Unfreeze, token_unfreeze_with_signer, token_unfreeze_held_to, token_unfreeze_with_external_signer,
        TokenUnfreezeTransitionBuilder::new, token_unfreeze_identity -> UnfreezeResult,
        target_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "destroy frozen funds", DestroyFrozenFunds, token_destroy_frozen_funds_with_signer,
        token_destroy_frozen_funds_held_to, token_destroy_frozen_funds_with_external_signer,
        TokenDestroyFrozenFundsTransitionBuilder::new,
        token_destroy_frozen_funds -> DestroyFrozenFundsResult,
        frozen_identity_id / frozen_identity_id: Identifier
    );
    group_action!(
        "pause", EmergencyAction, token_pause_with_signer, token_pause_held_to, token_pause_with_external_signer,
        TokenEmergencyActionTransitionBuilder::pause, token_emergency_action -> EmergencyActionResult
    );
    group_action!(
        "resume", EmergencyAction, token_resume_with_signer, token_resume_held_to, token_resume_with_external_signer,
        TokenEmergencyActionTransitionBuilder::resume, token_emergency_action -> EmergencyActionResult
    );
}
