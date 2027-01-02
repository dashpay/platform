mod versions;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::platform_events::smart_contracts::{apply_unpaid, missing};
use crate::execution::platform_events::voting::active_evonodes;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::Identifier;
use dpp::smart_contract::poll::{votes_to_be_ready, ContractPoll, ContractPollSubject};
use dpp::smart_contract::state::ContractExecutionState;
use dpp::version::system_limits::smart_contracts::SmartContractLimits;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::Transaction;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive_contracts::profile::limits;
use std::collections::{BTreeMap, BTreeSet};

/// What a block does about contracts before its state transitions.
struct ContractEvents<'a, 'db: 'a> {
    drive: &'a Drive,
    block_info: &'a BlockInfo,
    transaction: &'a Transaction<'db>,
    limits: &'a SmartContractLimits,
    platform_version: &'a PlatformVersion,
    /// What the fee pools owe for refunds.
    fees: FeeResult,
}

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    pub(super) fn process_contract_events_v0(
        &self,
        block_platform_state: &PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let mut events = ContractEvents {
            drive: &self.drive,
            block_info,
            transaction,
            limits: limits(platform_version)?,
            platform_version,
            fees: FeeResult::default(),
        };
        let evonodes = active_evonodes(block_platform_state);

        events.close_expired_polls()?;
        events.count_polls(&evonodes)?;
        events.activate_due_versions()?;
        events.remove_expired_receipts()?;
        Ok(events.fees)
    }
}

impl ContractEvents<'_, '_> {
    /// Closes the polls about versions that were replaced or cancelled.
    fn close_expired_polls(&mut self) -> Result<(), Error> {
        let expired = self.drive.fetch_expired_contract_polls(
            self.block_info.time_ms,
            self.limits.polls.max_counted_per_block,
            Some(self.transaction),
            self.platform_version,
        )?;
        for poll_id in expired {
            let poll = self.poll(poll_id)?;
            self.apply(vec![close(poll_id, poll)])?;
        }
        Ok(())
    }

    /// Decides the open polls that have enough votes. The votes of evonodes that were banned or
    /// are gone are deleted when it comes to that, and count for nothing. An evonode that comes
    /// back can vote again.
    fn count_polls(&mut self, evonodes: &BTreeSet<[u8; 32]>) -> Result<(), Error> {
        let total = u32::try_from(evonodes.len())
            .map_err(|_| ExecutionError::Overflow("the number of evonodes overflows a u32"))?;
        let Some(required) = votes_to_be_ready(total, &self.limits.polls) else {
            return Ok(());
        };
        let candidates = self.drive.fetch_contract_polls_with_votes(
            required,
            self.limits.polls.max_counted_per_block,
            Some(self.transaction),
            self.platform_version,
        )?;
        for poll_id in candidates {
            let mut poll = self.poll(poll_id)?;
            if !poll.takes_votes_at(self.block_info.time_ms) {
                continue;
            }
            let gone: BTreeMap<_, _> = self
                .drive
                .fetch_contract_poll_votes(poll_id, Some(self.transaction), self.platform_version)?
                .into_iter()
                .filter(|(pro_tx_hash, _)| !evonodes.contains(&pro_tx_hash.to_buffer()))
                .collect();
            if !gone.is_empty() {
                poll = self.drive.remove_contract_poll_votes(
                    poll_id,
                    &poll,
                    &gone,
                    Some(self.transaction),
                    self.platform_version,
                )?;
            }
            if poll.v0().in_favour < required {
                continue;
            }
            let ContractPollSubject::VersionReady {
                version,
                manifest_hash,
            } = poll.v0().subject;
            self.version_is_ready(poll_id, poll, version, manifest_hash)?;
        }
        Ok(())
    }

    fn remove_expired_receipts(&mut self) -> Result<(), Error> {
        let expired = self.drive.fetch_expired_contract_receipts(
            self.block_info.time_ms,
            self.limits.expired_receipts_per_block,
            Some(self.transaction),
            self.platform_version,
        )?;
        let mut operations = Vec::with_capacity(expired.len());
        for (contract_id, receipt_id) in expired {
            let receipt = self
                .drive
                .fetch_contract_receipt(
                    contract_id,
                    receipt_id,
                    Some(self.transaction),
                    &mut vec![],
                    self.platform_version,
                )?
                .ok_or_else(|| missing("a receipt that expires"))?;
            operations.push(SmartContractOperationType::RemoveReceipt {
                contract_id,
                receipt_id,
                receipt: Box::new(receipt),
            });
        }
        self.apply(operations)
    }

    fn apply(&mut self, operations: Vec<SmartContractOperationType>) -> Result<(), Error> {
        apply_unpaid(
            self.drive,
            operations,
            &mut self.fees,
            self.block_info,
            self.transaction,
            self.platform_version,
        )
    }

    fn poll(&self, poll_id: Identifier) -> Result<ContractPoll, Error> {
        self.drive
            .fetch_contract_poll(
                poll_id,
                Some(self.transaction),
                &mut vec![],
                self.platform_version,
            )?
            .ok_or_else(|| missing("an open poll about a contract"))
    }

    fn state(&self, contract_id: Identifier) -> Result<ContractExecutionState, Error> {
        self.drive
            .fetch_contract_execution_state(
                contract_id,
                Some(self.transaction),
                &mut vec![],
                self.platform_version,
            )?
            .ok_or_else(|| missing("the state of a contract with code"))
    }
}

fn close(poll_id: Identifier, poll: ContractPoll) -> SmartContractOperationType {
    SmartContractOperationType::ClosePoll {
        poll_id,
        poll: Box::new(poll),
    }
}
