use super::{close, ContractEvents};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::platform_events::smart_contracts::native_transaction_rules::NativeTransactionRules;
use crate::execution::platform_events::smart_contracts::recovery_obstacle;
use crate::rpc::core::CoreRPCLike;
use dpp::consensus::codes::ErrorWithCode;
use dpp::prelude::Identifier;
use dpp::smart_contract::holder::token_holder_id;
use dpp::smart_contract::network_action::{
    ContractActionObstacle, ContractNetworkAction, ContractTokenRecovery,
};
use dpp::smart_contract::poll::{ContractPoll, ContractPollOutcome, ContractPollSubject};
use dpp::smart_contract::state::{ContractExecutionState, PendingContractVersion};
use dpp::ProtocolError;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive_contracts::native::{Denied, NativeRules, TokenMove};

impl<C: CoreRPCLike> ContractEvents<'_, '_, C> {
    /// Does what the evonodes decided, unless it is no longer possible. The poll says which.
    pub(super) fn act(
        &mut self,
        poll_id: Identifier,
        poll: ContractPoll,
        action: ContractNetworkAction,
    ) -> Result<(), Error> {
        let contract_id = poll.v0().contract_id;
        let state = self.state(contract_id)?;
        let obstacle = match action.obstacle(&state) {
            Some(obstacle) => Some(obstacle),
            None => match &action {
                ContractNetworkAction::Freeze => self.set_frozen(contract_id, state, true)?,
                ContractNetworkAction::Unfreeze => self.set_frozen(contract_id, state, false)?,
                ContractNetworkAction::Wipe => self.wipe(contract_id, state)?,
                ContractNetworkAction::RecoverTokens { recovery } => {
                    self.recover_tokens(poll_id, contract_id, recovery)?
                }
            },
        };
        let outcome = match obstacle {
            Some(obstacle) => ContractPollOutcome::NotApplicable { obstacle },
            None => ContractPollOutcome::Applied,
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
    ) -> Result<Option<ContractActionObstacle>, Error> {
        let mut state = previous.clone();
        state.v0_mut().frozen_by_network = frozen;
        self.apply(vec![SmartContractOperationType::SetState {
            contract_id,
            previous: Some(Box::new(previous)),
            state: Box::new(state),
        }])?;
        Ok(None)
    }

    /// Ends a contract. Its credits go to the processing fees of this block at once. The blocks
    /// from here on delete what it stored.
    fn wipe(
        &mut self,
        contract_id: Identifier,
        previous: ContractExecutionState,
    ) -> Result<Option<ContractActionObstacle>, Error> {
        let mut state = previous.clone();
        state.v0_mut().wiped = true;
        let mut operations = vec![];
        if let Some(PendingContractVersion {
            version,
            manifest_hash,
            activates_at_ms: None,
            ..
        }) = state.v0_mut().pending.take()
        {
            let subject = ContractPollSubject::VersionReady {
                version,
                manifest_hash,
            };
            let poll_id = subject.poll_id(contract_id)?;
            operations.push(close(poll_id, self.poll(poll_id)?, None));
        }
        operations.push(SmartContractOperationType::SetState {
            contract_id,
            previous: Some(Box::new(previous)),
            state: Box::new(state),
        });
        self.apply(operations)?;

        let credits = self.drive.take_credits_of_wiped_contract(
            contract_id,
            Some(self.transaction),
            self.platform_version,
        )?;
        self.fees.processing_fee =
            self.fees
                .processing_fee
                .checked_add(credits)
                .ok_or(ProtocolError::Overflow(
                    "the credits of a wiped contract overflow the fees of a block",
                ))?;
        Ok(None)
    }

    fn recover_tokens(
        &mut self,
        poll_id: Identifier,
        contract_id: Identifier,
        recovery: &ContractTokenRecovery,
    ) -> Result<Option<ContractActionObstacle>, Error> {
        let (obstacle, _) = recovery_obstacle(
            self.drive,
            contract_id,
            recovery,
            self.block_info,
            Some(self.transaction),
            self.platform_version,
        )?;
        if obstacle.is_some() {
            return Ok(obstacle);
        }
        let native = NativeTransactionRules {
            platform: self.platform,
            block_info: self.block_info,
            transaction: self.transaction,
            payer_id: contract_id,
            platform_version: self.platform_version,
        };
        let moved = NativeRules::move_tokens(
            &native,
            TokenMove {
                token_id: recovery.token_id,
                sender_id: token_holder_id(contract_id, &recovery.bucket),
                recipient_id: recovery.recipient_id,
                amount: recovery.amount,
            },
            poll_id.to_buffer(),
        )?;
        match moved.result {
            Ok(()) => Ok(None),
            Err(Denied::Refused(error)) => {
                Ok(Some(ContractActionObstacle::Refused { code: error.code() }))
            }
            Err(Denied::TooExpensive) => Err(ExecutionError::CorruptedCodeExecution(
                "what the evonodes decided costs nobody anything",
            )
            .into()),
        }
    }
}
