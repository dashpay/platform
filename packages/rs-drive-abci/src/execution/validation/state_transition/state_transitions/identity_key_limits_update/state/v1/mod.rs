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
    /// v1 runs the v0 transformation, then holds a temporary classical key, as it will be
    /// stored after the update, to the bounds a key added from protocol version 16 is held to:
    /// a total budget, of at most `max_temporary_classical_key_budget`, and an expiry at most
    /// `max_temporary_classical_key_lifetime_ms` after the time of this block. Each limit is
    /// the value the transition sets, or the stored one where it sets none. An extension
    /// therefore renews the key for one more period at most, and an expired key can still be
    /// revived. The refusal is paid for by bumping the identity nonce, as every refusal of v0.
    ///
    /// Which keys are temporary classical keys is dpp's decision
    /// (`IdentityPublicKeyInCreation::is_temporary_classical_key`). A key added from protocol
    /// version 16 is within both bounds whenever an update can reach it, since its expiry was
    /// at most one period after a block no later than this one. A key stored before protocol
    /// version 16 may be outside them (no budget, a larger one, an expiry years away): it keeps
    /// working until it expires or is spent, but an update that would leave it outside either
    /// bound is refused, so its limits cannot be raised and it cannot be renewed. Otherwise
    /// renewing such a key would keep a classical key alive with no bound on what it spends,
    /// or topping it up would give more to spend to a key that lasts for years.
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

/// The first bound of a temporary classical key that the stored key, with this update applied,
/// would be outside of, if any: the budget, then the expiry.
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
    let limits = &platform_version.system_limits;

    let max_total_budget = limits
        .max_temporary_classical_key_budget
        .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "key limits update transformation 1 needs max_temporary_classical_key_budget",
        )))?;
    // v0 refused a limit the key does not have, so a budget the transition sets replaces one
    // the key has.
    let total_budget = transition.total_budget().or(key.total_budget());
    if !total_budget.is_some_and(|total_budget| total_budget <= max_total_budget) {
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

    let max_lifetime_ms =
        limits
            .max_temporary_classical_key_lifetime_ms
            .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "key limits update transformation 1 needs max_temporary_classical_key_lifetime_ms",
            )))?;
    let latest_expiry = block_info.time_ms.saturating_add(max_lifetime_ms);
    let expires_at = transition.expires_at().or(key.expires_at());
    if !expires_at.is_some_and(|expires_at| expires_at <= latest_expiry) {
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

    Ok(None)
}
