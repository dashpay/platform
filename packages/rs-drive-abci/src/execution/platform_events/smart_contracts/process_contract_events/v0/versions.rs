use super::{close, ContractEvents};
use crate::error::Error;
use crate::execution::platform_events::smart_contracts::missing;
use crate::rpc::core::CoreRPCLike;
use dpp::platform_value::Bytes32;
use dpp::prelude::Identifier;
use dpp::smart_contract::poll::ContractPoll;
use drive::util::batch::drive_op_batch::SmartContractOperationType;

impl<C: CoreRPCLike> ContractEvents<'_, '_, C> {
    /// Sets the time a version activates, now that enough evonodes have compiled it. Nothing
    /// that happens to the evonodes later takes it back.
    pub(super) fn version_is_ready(
        &mut self,
        poll_id: Identifier,
        poll: ContractPoll,
        version: u32,
        manifest_hash: Bytes32,
    ) -> Result<(), Error> {
        let contract_id = poll.v0().contract_id;
        let previous = self.state(contract_id)?;
        let mut state = previous.clone();
        let notice_ms = state.v0().notice_ms;
        let mut operations = vec![close(poll_id, poll, None)];
        // The poll about a version that was replaced closes in the next block, and may still get
        // here.
        if let Some(pending) = state.v0_mut().pending.as_mut().filter(|pending| {
            pending.version == version
                && pending.manifest_hash == manifest_hash
                && pending.activates_at_ms.is_none()
        }) {
            let limits = &self.limits.polls;
            pending.activates_at_ms = Some(pending.activation_time_ms(
                self.block_info.time_ms,
                notice_ms,
                limits.min_activation_wait_ms,
                limits.max_activation_wait_ms,
            )?);
            operations.push(SmartContractOperationType::SetState {
                contract_id,
                previous: Some(Box::new(previous)),
                state: Box::new(state),
            });
        }
        self.apply(operations)
    }

    /// Activates the versions whose time has come.
    pub(super) fn activate_due_versions(&mut self) -> Result<(), Error> {
        let due = self.drive.fetch_due_contract_activations(
            self.block_info.time_ms,
            self.limits.polls.max_counted_per_block,
            Some(self.transaction),
            self.platform_version,
        )?;
        for contract_id in due {
            let previous = self.state(contract_id)?;
            let mut state = previous.clone();
            let number = state
                .v0_mut()
                .pending
                .take()
                .ok_or_else(|| missing("a version that activates"))?
                .version;
            let mut version = self
                .drive
                .fetch_executable_version(
                    contract_id,
                    number,
                    Some(self.transaction),
                    &mut vec![],
                    self.platform_version,
                )?
                .ok_or_else(|| missing("a version that activates"))?;
            version.v0_mut().activated_at_ms = Some(self.block_info.time_ms);
            // A promise of notice holds for every later version.
            let promised_ms = version.manifest().policy().notice_ms;
            state.v0_mut().active_version = Some(number);
            // It was given by the version before, by its own rules.
            state.v0_mut().approved_manifest = None;
            state.v0_mut().notice_ms = state.v0().notice_ms.max(promised_ms);
            self.apply(vec![
                SmartContractOperationType::SetVersion {
                    contract_id,
                    number,
                    version: Box::new(version),
                },
                SmartContractOperationType::SetState {
                    contract_id,
                    previous: Some(Box::new(previous)),
                    state: Box::new(state),
                },
            ])?;
        }
        Ok(())
    }
}
