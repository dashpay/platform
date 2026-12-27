use crate::abci::AbciError;
use crate::error::Error;
use crate::metrics::HistogramTiming;
use crate::platform_types::epoch_info::EpochInfo;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::{block_execution_outcome, block_proposal};
use crate::rpc::core::CoreRPCLike;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Runs a block proposal with segregated-witness sidecar budgeting and validation
    /// before delegating to the shared block-execution path.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_block_proposal_v1(
        &self,
        mut block_proposal: block_proposal::v0::BlockProposal,
        known_from_us: bool,
        epoch_info: EpochInfo,
        transaction: &Transaction,
        platform_state: &PlatformState,
        block_platform_state: PlatformState,
        last_committed_platform_version: &PlatformVersion,
        block_platform_version: &'static PlatformVersion,
        timer: Option<&HistogramTiming>,
    ) -> Result<ValidationResult<block_execution_outcome::v0::BlockExecutionOutcome, Error>, Error>
    {
        if let Some(rejection) = self.prepare_and_validate_proposal_witnesses(
            &mut block_proposal,
            known_from_us,
            platform_state,
            transaction,
            last_committed_platform_version,
        )? {
            return Ok(rejection);
        }

        self.run_block_proposal_v0(
            block_proposal,
            known_from_us,
            epoch_info,
            transaction,
            platform_state,
            block_platform_state,
            block_platform_version,
            timer,
        )
    }

    fn prepare_and_validate_proposal_witnesses(
        &self,
        block_proposal: &mut block_proposal::v0::BlockProposal,
        known_from_us: bool,
        platform_state: &PlatformState,
        transaction: &Transaction,
        last_committed_platform_version: &PlatformVersion,
    ) -> Result<
        Option<ValidationResult<block_execution_outcome::v0::BlockExecutionOutcome, Error>>,
        Error,
    > {
        // Activation is based on the committed version, even when this block
        // upgrades. Legacy proposals carry no sidecar and skip the record read.
        let inputs = &mut block_proposal.raw_state_transitions;
        if platform_state.split_form_active_at_height(block_proposal.height)? {
            let limit = if inputs.has_envelope() {
                self.effective_max_witness_bytes(
                    Some(transaction),
                    last_committed_platform_version,
                )?
            } else {
                0
            };
            if known_from_us {
                inputs.budget = inputs.budget.min(limit);
            } else if !inputs.valid_sidecar(limit) {
                return Ok(Some(ValidationResult::new_with_error(
                    AbciError::BadRequest("invalid proposal witness sidecar".to_string()).into(),
                )));
            }
        } else if !known_from_us
            && (inputs.witnesses.is_some_and(|entries| {
                !entries.is_empty()
                    && (entries.len() != inputs.txs.len() || entries.iter().any(|w| !w.is_empty()))
            }) || inputs.has_envelope())
        {
            // On the upgrade block itself the split decoder is selected, but
            // split envelopes and witnesses become valid only at the next height.
            return Ok(Some(ValidationResult::new_with_error(
                AbciError::BadRequest("witnesses are not active at this height".to_string()).into(),
            )));
        }

        Ok(None)
    }
}
