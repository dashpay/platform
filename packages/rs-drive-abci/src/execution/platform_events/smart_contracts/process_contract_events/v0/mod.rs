mod network_action;
mod versions;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::platform_events::smart_contracts::{apply_unpaid, missing, undo_unless};
use crate::execution::platform_events::voting::active_evonodes;
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::Identifier;
use dpp::smart_contract::poll::{
    ContractPoll, ContractPollKind, ContractPollOutcome, ContractPollSubject,
};
use dpp::smart_contract::state::ContractExecutionState;
use dpp::version::system_limits::smart_contracts::SmartContractLimits;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::Transaction;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive_contracts::profile::limits;
use std::collections::{BTreeMap, BTreeSet};

/// What a block does about contracts before its state transitions.
struct ContractEvents<'a, 'db: 'a, C> {
    platform: &'a PlatformRef<'a, C>,
    drive: &'a Drive,
    block_info: &'a BlockInfo,
    transaction: &'a Transaction<'db>,
    limits: &'a SmartContractLimits,
    platform_version: &'a PlatformVersion,
    /// What the fee pools gain, and owe for refunds.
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
        let platform = PlatformRef {
            drive: &self.drive,
            state: block_platform_state,
            config: &self.config,
            core_rpc: &self.core_rpc,
        };
        let mut events = ContractEvents {
            platform: &platform,
            drive: &self.drive,
            block_info,
            transaction,
            limits: limits(platform_version)?,
            platform_version,
            fees: FeeResult::default(),
        };
        let evonodes = active_evonodes(block_platform_state);

        // An action is decided before its deadline or not at all, so what ran out goes first. A
        // version that is due activates before the network acts, which may stop the contract.
        events.close_expired_polls()?;
        events.count_polls(ContractPollKind::VersionReady, &evonodes)?;
        events.activate_due_versions()?;
        events.count_polls(ContractPollKind::NetworkAction, &evonodes)?;
        events.remove_expired_receipts()?;
        events.clean_wiped_contract()?;
        Ok(events.fees)
    }
}

impl<C: CoreRPCLike> ContractEvents<'_, '_, C> {
    fn close_expired_polls(&mut self) -> Result<(), Error> {
        let expired = self.drive.fetch_expired_contract_polls(
            self.block_info.time_ms,
            self.limits.polls.max_counted_per_block,
            Some(self.transaction),
            self.platform_version,
        )?;
        for poll_id in expired {
            let poll = self.poll(poll_id)?;
            // The poll about a version that was replaced or cancelled leaves nothing to know.
            let outcome = match &poll.v0().subject {
                ContractPollSubject::VersionReady { .. } => None,
                ContractPollSubject::NetworkAction { .. } => Some(ContractPollOutcome::Expired),
            };
            self.apply(vec![close(poll_id, poll, outcome)])?;
        }
        Ok(())
    }

    /// Decides the open polls that have enough votes. The votes of evonodes that were banned or
    /// are gone are deleted when it comes to that, and count for nothing. An evonode that comes
    /// back can vote again.
    fn count_polls(
        &mut self,
        kind: ContractPollKind,
        evonodes: &BTreeSet<[u8; 32]>,
    ) -> Result<(), Error> {
        let total = u32::try_from(evonodes.len())
            .map_err(|_| ExecutionError::Overflow("the number of evonodes overflows a u32"))?;
        let Some(required) = kind.required_votes(total, &self.limits.polls) else {
            return Ok(());
        };
        let candidates = self.drive.fetch_contract_polls_with_votes(
            kind,
            required,
            self.limits.polls.max_counted_per_block,
            Some(self.transaction),
            self.platform_version,
        )?;
        for poll_id in candidates {
            let mut poll = self.poll(poll_id)?;
            let is_over = |closes_at_ms| closes_at_ms <= self.block_info.time_ms;
            if poll.v0().closes_at_ms.is_some_and(is_over) {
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
            match poll.v0().subject.clone() {
                ContractPollSubject::VersionReady {
                    version,
                    manifest_hash,
                } => self.version_is_ready(poll_id, poll, version, manifest_hash)?,
                ContractPollSubject::NetworkAction { action, .. } => {
                    self.act(poll_id, poll, action)?
                }
            }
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

    /// Removes some of what a wiped contract stored. Types of older protocol versions can hold
    /// sums that go out of their range on the way, and a step that fails like that fails on every
    /// node and in every block. So the contract is left as it is then, out of anybody's reach.
    fn clean_wiped_contract(&mut self) -> Result<(), Error> {
        let wiped = self.drive.fetch_contracts_to_clean(
            1,
            Some(self.transaction),
            self.platform_version,
        )?;
        let (drive, transaction) = (self.drive, self.transaction);
        let limit = self.limits.wipe_elements_per_block;
        for contract_id in wiped {
            let step = SmartContractOperationType::CleanWipedContract { contract_id, limit };
            let cleaned = undo_unless(drive, transaction, || self.apply(vec![step]), |()| true);
            match cleaned {
                Err(Error::Drive(error)) if !error.is_storage_failure() => {
                    tracing::error!(%contract_id, %error, "a wiped contract cannot be cleaned");
                    drive.stop_cleaning_wiped_contract(
                        contract_id,
                        Some(transaction),
                        self.platform_version,
                    )?;
                }
                cleaned => cleaned?,
            }
        }
        Ok(())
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
            .filter(ContractPoll::is_open)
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

/// Closes a poll, and keeps it with its outcome if there is one.
fn close(
    poll_id: Identifier,
    poll: ContractPoll,
    outcome: Option<ContractPollOutcome>,
) -> SmartContractOperationType {
    let closed = outcome.map(|outcome| {
        let mut closed = poll.clone();
        closed.v0_mut().outcome = outcome;
        Box::new(closed)
    });
    SmartContractOperationType::ClosePoll {
        poll_id,
        poll: Box::new(poll),
        closed,
    }
}
