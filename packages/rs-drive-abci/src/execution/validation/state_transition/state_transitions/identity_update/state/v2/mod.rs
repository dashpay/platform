use super::v1::IdentityUpdateStateTransitionStateValidationV1;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::identity::duplicated_identity_public_key_state_error::DuplicatedIdentityPublicKeyStateError;
use dpp::identity::KeyID;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceAction;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::identity_update) trait IdentityUpdateStateTransitionStateValidationV2
{
    fn validate_state_v2<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        state_transition_execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityUpdateStateTransitionStateValidationV2 for IdentityUpdateTransition {
    /// v2 refuses an added key that the identity already holds, then runs the v1 checks.
    ///
    /// A key of a type that is not unique (a hash key, and from protocol version 16 an
    /// ML_KEM_768, ML_KEM_1024 or ML_KEM_768_ECDH_P384 key) may be registered by any number of identities, and each
    /// identity is listed once under the key's hash. An identity that adds key data it already
    /// holds, under another key id, would be listed twice: Drive cannot write that, so before
    /// this generation the update failed when its keys were written, as an internal error that
    /// kept it out of every block. Here it is refused with a fee, like an added key of a
    /// unique type that is already registered. A key the identity has disabled still counts:
    /// it stays listed under its hash.
    ///
    /// Keys of unique types are left to v1, which refuses one registered anywhere.
    ///
    /// Each lookup is charged, on the update that goes on and on the one refused here.
    fn validate_state_v2<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        state_transition_execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let identity_id = self.identity_id().to_buffer();
        let mut already_held_key_ids: Vec<KeyID> = vec![];
        for key in self.public_keys_to_add() {
            if key.key_type().is_unique_key_type() {
                continue;
            }
            let (already_held, fee) = platform
                .drive
                .has_non_unique_public_key_hash_already_for_identity_with_costs(
                    key.hash()?,
                    identity_id,
                    &block_info.epoch,
                    tx,
                    platform_version,
                )?;
            // The lookup is paid for whatever it finds: by an update that goes on, and by
            // one refused here.
            state_transition_execution_context
                .add_operation(ValidationOperation::PrecalculatedOperation(fee));
            if already_held {
                already_held_key_ids.push(key.id());
            }
        }
        if !already_held_key_ids.is_empty() {
            let bump_action = StateTransitionAction::BumpIdentityNonceAction(
                BumpIdentityNonceAction::from_borrowed_identity_update_transition(self),
            );
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                bump_action,
                vec![DuplicatedIdentityPublicKeyStateError::new(already_held_key_ids).into()],
            ));
        }

        self.validate_state_v1(
            platform,
            block_info,
            state_transition_execution_context,
            tx,
            platform_version,
        )
    }
}
