pub(crate) mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::batch_phase::BatchPhase;
use crate::execution::types::contract_work::ContractWork;
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::split_form::SplitStateTransitionV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct BatchRewinds {
    paid: u16,
    local: u16,
    owners: BTreeSet<Identifier>,
}

pub(crate) fn enabled(platform_version: &PlatformVersion) -> bool {
    platform_version
        .drive_abci
        .methods
        .state_transition_processing
        .process_batch
        .is_some()
        && platform_version
            .system_limits
            .max_transitions_in_documents_batch
            > 1
}

pub(crate) fn eligible(transition: &StateTransition, platform_version: &PlatformVersion) -> bool {
    enabled(platform_version) && within_batch_range(transition, platform_version)
}

pub(crate) fn within_batch_range(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> bool {
    let cap = platform_version
        .system_limits
        .max_transitions_in_documents_batch;
    matches!(transition, StateTransition::Batch(BatchTransition::V1(batch))
            if (2..=usize::from(cap)).contains(&batch.transitions.len()))
}

impl<C: CoreRPCLike> Platform<C> {
    /// Execute one atomic batch trial.
    ///
    /// # Parameters
    /// The decoded transaction, its wire length, optional split envelope, block phase, rewind and
    /// contract unit counters and transaction.
    ///
    /// # Returns
    /// One execution result, or a fatal error if the candidate transaction cannot be reused.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_batch(
        &self,
        platform: &PlatformRef<C>,
        transition: &StateTransition,
        tx_bytes: u64,
        split: Option<&SplitStateTransitionV0>,
        phase: BatchPhase<'_>,
        witness_budget_exceeded: bool,
        rewinds: &mut BatchRewinds,
        contract_work: &ContractWork,
        block_info: &BlockInfo,
        tx: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransitionExecutionResult, Error> {
        match platform_version
            .drive_abci
            .methods
            .state_transition_processing
            .process_batch
        {
            Some(0) => self.process_batch_v0(
                platform,
                transition,
                tx_bytes,
                split,
                phase,
                witness_budget_exceeded,
                rewinds,
                contract_work,
                block_info,
                tx,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "process_batch".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "process_batch".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
