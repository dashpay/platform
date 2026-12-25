use super::{close, ContractEvents};
use crate::error::Error;
use dpp::prelude::Identifier;
use dpp::smart_contract::network_action::ContractNetworkAction;
use dpp::smart_contract::poll::{ContractPoll, ContractPollOutcome};
use dpp::smart_contract::state::ContractExecutionState;
use drive::util::batch::drive_op_batch::SmartContractOperationType;

impl ContractEvents<'_, '_> {
    /// Does what the evonodes decided, unless it is no longer possible. The poll says which.
    pub(super) fn act(
        &mut self,
        poll_id: Identifier,
        poll: ContractPoll,
        action: ContractNetworkAction,
    ) -> Result<(), Error> {
        let contract_id = poll.v0().contract_id;
        let state = self.state(contract_id)?;
        let outcome = match action.obstacle(&state) {
            Some(obstacle) => ContractPollOutcome::NotApplicable { obstacle },
            None => {
                let frozen = match action {
                    ContractNetworkAction::Freeze => true,
                    ContractNetworkAction::Unfreeze => false,
                };
                self.set_frozen(contract_id, state, frozen)?;
                ContractPollOutcome::Applied
            }
        };
        tracing::info!(
            contract_id = %contract_id,
            action = %action,
            outcome = ?outcome,
            height = self.block_info.height,
            "the evonodes decided about a contract",
        );
        self.apply(vec![close(poll_id, poll, Some(outcome))])
    }

    fn set_frozen(
        &mut self,
        contract_id: Identifier,
        previous: ContractExecutionState,
        frozen: bool,
    ) -> Result<(), Error> {
        let mut state = previous.clone();
        state.v0_mut().frozen_by_network = frozen;
        self.apply(vec![SmartContractOperationType::SetState {
            contract_id,
            previous: Some(Box::new(previous)),
            state: Box::new(state),
        }])
    }
}
