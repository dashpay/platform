pub(crate) mod gates;
mod item;
mod scopes;
mod settlement;

#[cfg(test)]
pub(crate) mod tests;

use super::BatchRewinds;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::types::batch_phase::BatchPhase;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, SplitStateTransitionAuthorization, StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::batch::validate_batch_state;
use crate::execution::validation::state_transition::processor::shielded_proof::{
    validate_shielded_proof, ShieldedProofToCheck,
};
use crate::execution::validation::state_transition::ValidationMode;
#[cfg(feature = "gate13-bench")]
use crate::gate13_bench::{self as bench, Span, Timer};
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::{
    NotExecutedReason, StateTransitionExecutionResult as Outcome,
};
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::MaxDocumentsTransitionsExceededError;
use dpp::state_transition::split_form::SplitStateTransitionV0;
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::validation::ConsensusValidationResult;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use dpp::ProtocolError;
use drive::grovedb::Transaction;
use scopes::Trial;

impl<C: CoreRPCLike> Platform<C> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_batch_v0(
        &self,
        platform: &PlatformRef<C>,
        transition: &StateTransition,
        tx_bytes: u64,
        split: Option<&SplitStateTransitionV0>,
        phase: BatchPhase<'_>,
        witness_budget_exceeded: bool,
        rewinds: &mut BatchRewinds,
        block_info: &BlockInfo,
        tx: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Outcome, Error> {
        let StateTransition::Batch(batch) = transition else {
            return Err(ExecutionError::CorruptedCodeExecution("expected a batch trial").into());
        };
        let mut trial = Trial {
            tx,
            entry_depth: tx.undo_scope_depth(),
            drive: &self.drive,
            owner: batch.owner_id(),
            proposer: phase.proposing(),
            witness_budget_exceeded,
            paid_limit: platform_version
                .system_limits
                .max_paid_rewinds_per_block
                .ok_or(ExecutionError::CorruptedCodeExecution(
                    "batch rewind limit is unset",
                ))?,
            rewinds,
            inner: false,
            clean: true,
        };
        trial.check()?;
        if block_info.height == self.config.abci.genesis_height {
            return trial.exit(Outcome::UnpaidConsensusError(
                MaxDocumentsTransitionsExceededError::new(1).into(),
            ));
        }
        if trial.proposer {
            if self
                .config
                .abci
                .proposer_batch_rewind_limit
                .saturating_sub(trial.rewinds.local)
                < 2
                || trial.rewinds.owners.contains(&trial.owner)
            {
                return trial.exit(Outcome::NotExecuted(
                    NotExecutedReason::ProposerRewindCapReached,
                ));
            }
            trial.begin()?;
        }

        let run = match split {
            Some(pair) => match ExecutionInput::from_split_form(pair, platform_version) {
                Ok(input) => self.run_batch(
                    platform,
                    &input,
                    &SplitStateTransitionAuthorization::new(pair, platform_version),
                    phase.authorizes(),
                    &mut trial,
                    block_info,
                    platform_version,
                ),
                Err(ProtocolError::ConsensusError(error)) => {
                    Ok(Outcome::UnpaidConsensusError(*error))
                }
                Err(error) => Err(error.into()),
            },
            None => ExecutionInput::from_legacy_form(transition, tx_bytes, platform_version)
                .and_then(|input| {
                    self.run_batch(
                        platform,
                        &input,
                        transition,
                        true,
                        &mut trial,
                        block_info,
                        platform_version,
                    )
                }),
        };
        #[cfg(feature = "gate13-bench")]
        {
            bench::items_done(&self.drive, tx, platform_version);
            if bench::bare() {
                // This disposable transaction ends at the target. It is never committed.
                return trial.exit(Outcome::InternalError("bare prefix complete".into()));
            }
        }
        // A journal failure escapes the ordinary per-transition error boundary.
        trial.check()?;
        let result = match run {
            Err(error @ Error::Execution(ExecutionError::CandidateStateUnrecoverable)) => {
                return Err(error)
            }
            Err(error) => {
                // A failed read or estimate can precede the first write. With
                // no scope to rewind, invalidate rewritten contracts here.
                if !trial.inner && trial.clean {
                    self.drive
                        .cache
                        .data_contracts
                        .drop_block_modified_entries();
                }
                Outcome::InternalError(error.to_string())
            }
            Ok(result) => result,
        };
        let keep = matches!(
            result,
            Outcome::SuccessfulExecution { .. } | Outcome::PaidConsensusError { .. }
        );
        if trial.inner {
            if keep {
                trial.finish()?;
            } else {
                trial.rewind()?;
            }
        }
        if trial.proposer {
            if keep || trial.clean {
                trial.finish()?;
            } else {
                trial.rewind()?;
            }
        }
        trial.exit(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_batch(
        &self,
        platform: &PlatformRef<C>,
        input: &ExecutionInput,
        authorization: &dyn StateTransitionAuthorization,
        authorize: bool,
        trial: &mut Trial,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Outcome, Error> {
        let StateTransition::Batch(batch) = input.state_transition() else {
            return Err(ExecutionError::CorruptedCodeExecution("missing batch content").into());
        };
        let mut overhead =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
        let gates = gates::validate(
            platform,
            batch,
            input,
            ValidationMode::Validator,
            if authorize { Some(authorization) } else { None },
            block_info,
            &mut overhead,
            Some(trial.tx),
            platform_version,
        )?;
        if let Some(error) = gates.errors.first() {
            return Ok(Outcome::UnpaidConsensusError(error.clone()));
        }
        let identity = gates.into_data()?;
        let (views, mut settlement) = gates::open(
            platform,
            batch,
            input,
            &identity,
            overhead,
            block_info,
            Some(trial.tx),
            platform_version,
        )?;
        let epoch = platform.state.last_committed_block_epoch_ref();

        #[cfg(feature = "gate13-bench")]
        bench::items();
        for view in views {
            let mut item =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
            let index = view.member_index;
            #[cfg(feature = "gate13-bench")]
            bench::attempt(index);
            let mut result = if let Some(error) =
                settlement.before_item(index, view.batch()?, view.form, platform_version)?
            {
                ConsensusValidationResult::new_with_error(error)
            } else {
                view.prepare(
                    platform,
                    &identity,
                    &settlement.sponsors,
                    ValidationMode::Validator,
                    block_info,
                    &mut item,
                    Some(trial.tx),
                    platform_version,
                )?
            };
            if index == 0 {
                // Actionless failures are unpaid. Hold a bump-bearing failure until the
                // whole split witness has been authorized, without rerunning preparation.
                if result.data.is_none() {
                    let error = result.errors.into_iter().next().ok_or(
                        ExecutionError::CorruptedCodeExecution("empty batch item result"),
                    )?;
                    return Ok(Outcome::UnpaidConsensusError(error));
                }
                if authorize && input.has_split_batch_bundles() {
                    let proof = validate_shielded_proof(
                        ShieldedProofToCheck::ExecutionInput {
                            execution_input: input,
                            authorization,
                        },
                        platform_version,
                    )?;
                    if let Some(error) = proof.errors.into_iter().next() {
                        return Ok(Outcome::UnpaidConsensusError(error));
                    }
                }
            }
            if result.is_valid() {
                // The full stripped batch is the source of split public inputs. The
                // original witnessed transition remains the legacy authorization.
                result = validate_batch_state(
                    batch,
                    view.form,
                    &[index],
                    authorization,
                    result.data,
                    &platform.into(),
                    block_info,
                    &mut item,
                    Some(trial.tx),
                    platform_version,
                )?;
            }
            // Only an authorized, executable candidate can be delayed for space.
            // Decide before opening the first write scope or settling a paid refusal.
            if trial.witness_budget_exceeded && result.data.is_some() {
                return Ok(Outcome::NotExecuted(
                    NotExecutedReason::WitnessBudgetExceeded,
                ));
            }
            let refusal = if let Some(error) = result.errors.first() {
                if index == 0 && result.data.is_none() {
                    return Ok(Outcome::UnpaidConsensusError(error.clone()));
                }
                error.clone()
            } else {
                let event = ExecutionEvent::create_from_state_transition_action(
                    result.into_data()?,
                    Some(identity.clone()),
                    epoch,
                    item.clone(),
                    platform_version,
                )?;
                match settlement.apply(self, event, trial, block_info, platform_version)? {
                    None => continue,
                    Some(error) if index == 0 => return Ok(Outcome::UnpaidConsensusError(error)),
                    Some(error) => error,
                }
            };

            #[cfg(feature = "gate13-bench")]
            {
                bench::items_done(&self.drive, trial.tx, platform_version);
                if bench::bare() {
                    return Ok(Outcome::InternalError("bare refusal".into()));
                }
            }
            if index > 0 {
                trial.rewind()?;
                if trial.rewinds.paid >= trial.paid_limit {
                    return Ok(Outcome::NotExecuted(
                        NotExecutedReason::PaidRewindLimitReached,
                    ));
                }
            }
            // The inner scope has been consumed. From here on even a partial
            // settlement belongs to the proposer's outer scope.
            trial.clean = false;
            #[cfg(feature = "gate13-bench")]
            let _timer = Timer::start(Span::Settlement);
            let paid = settlement.refuse(
                self,
                item,
                index,
                refusal,
                trial,
                block_info,
                platform_version,
            )?;
            if index > 0 {
                trial.rewinds.paid = trial
                    .rewinds
                    .paid
                    .checked_add(1)
                    .ok_or(ExecutionError::Overflow("paid batch rewind count"))?;
            }
            return Ok(paid);
        }
        #[cfg(feature = "gate13-bench")]
        bench::items_done(&self.drive, trial.tx, platform_version);
        #[cfg(feature = "gate13-bench")]
        let _timer = Timer::start(Span::Settlement);
        settlement.success(self, trial, block_info, platform_version)
    }
}
