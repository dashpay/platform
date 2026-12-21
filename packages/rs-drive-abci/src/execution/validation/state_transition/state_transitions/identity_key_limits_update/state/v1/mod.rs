use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::identity_key_limits_update::state::v0::IdentityKeyLimitsUpdateStateTransitionStateValidationV0;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::identity::identity_public_key_limit_not_set_error::KeyLimit;
use dpp::consensus::state::identity::temporary_identity_public_key_limit_exceeded_error::TemporaryIdentityPublicKeyLimitExceededError;
use dpp::consensus::ConsensusError;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::identity_key_limits_update_transition::accessors::IdentityKeyLimitsUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_key_limits_update_transition::IdentityKeyLimitsUpdateTransition;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceAction;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::identity_key_limits_update) trait IdentityKeyLimitsUpdateStateTransitionStateValidationV1
{
    fn transform_into_action_v1<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityKeyLimitsUpdateStateTransitionStateValidationV1 for IdentityKeyLimitsUpdateTransition {
    /// v1 runs the v0 transformation, then holds a temporary classical key to the bounds it
    /// was added under, so that raising its limits cannot take it out of them: its total
    /// budget stays at most `max_temporary_classical_key_budget`, and its expiry moves at most
    /// `max_temporary_classical_key_lifetime_ms` past the time of this block. An extension
    /// therefore renews the key for one more period at most, and an expired key can still be
    /// revived. The refusal is paid for by bumping the identity nonce, as every refusal of v0.
    ///
    /// Which keys are temporary classical keys is dpp's decision
    /// (`IdentityPublicKeyInCreation::is_temporary_classical_key`), asked of the key as it will
    /// be stored. The key may have been stored before protocol version 16, with limits outside
    /// the bounds: it keeps them, and this only refuses a value the transition sets.
    fn transform_into_action_v1<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let result = self.transform_into_action_v0(
            platform,
            block_info,
            execution_context,
            tx,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }
        let Some(StateTransitionAction::IdentityKeyLimitsUpdateAction(action)) =
            result.data.as_ref()
        else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "a valid key limits update transformation carries its action",
            )));
        };

        match refusal_for_temporary_classical_key(
            self,
            action.stored_key(),
            block_info,
            platform_version,
        )? {
            Some(error) => Ok(ConsensusValidationResult::new_with_data_and_errors(
                StateTransitionAction::BumpIdentityNonceAction(
                    BumpIdentityNonceAction::from_borrowed_identity_key_limits_update_transition(
                        self,
                    ),
                ),
                vec![error],
            )),
            None => Ok(result),
        }
    }
}

/// The first bound of a temporary classical key that this update would take the stored key
/// out of, if any.
fn refusal_for_temporary_classical_key(
    transition: &IdentityKeyLimitsUpdateTransition,
    key: &IdentityPublicKey,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusError>, Error> {
    // v0 refused an expiry the key does not have, so the key has one after the update exactly
    // when it has one now.
    if !IdentityPublicKeyInCreation::is_temporary_classical_key(
        key.key_type(),
        key.purpose(),
        key.security_level(),
        key.expires_at().is_some(),
        platform_version,
    )? {
        return Ok(None);
    }
    let key_id = transition.key_id();

    if let Some(total_budget) = transition.total_budget() {
        let max_total_budget = platform_version
            .system_limits
            .max_temporary_classical_key_budget
            .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "key limits update transformation 1 needs max_temporary_classical_key_budget",
            )))?;
        if total_budget > max_total_budget {
            return Ok(Some(
                TemporaryIdentityPublicKeyLimitExceededError::new(
                    key_id,
                    KeyLimit::Budget,
                    total_budget,
                    max_total_budget,
                )
                .into(),
            ));
        }
    }

    if let Some(expires_at) = transition.expires_at() {
        let max_lifetime_ms = platform_version
            .system_limits
            .max_temporary_classical_key_lifetime_ms
            .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "key limits update transformation 1 needs max_temporary_classical_key_lifetime_ms",
            )))?;
        let latest_expiry = block_info.time_ms.saturating_add(max_lifetime_ms);
        if expires_at > latest_expiry {
            return Ok(Some(
                TemporaryIdentityPublicKeyLimitExceededError::new(
                    key_id,
                    KeyLimit::Expiry,
                    expires_at,
                    latest_expiry,
                )
                .into(),
            ));
        }
    }

    Ok(None)
}
