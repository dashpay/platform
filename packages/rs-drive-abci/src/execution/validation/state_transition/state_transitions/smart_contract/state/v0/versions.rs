use super::code::records;
use super::subject::{refused, Stop, Subject};
use dpp::consensus::state::smart_contract::{
    ContractJobCancelNotAllowedError, ContractJobNotFoundError,
    ContractPendingVersionMismatchError, ContractVersionNotCallableError,
    ContractVersionNotFoundError, ContractVersionStatusUnchangedError,
};
use dpp::prelude::Identifier;
use dpp::smart_contract::abi::manifest::UpdatePolicy;
use dpp::smart_contract::state::ContractManagementRefusal;
use dpp::smart_contract::version::ContractVersionStatus;
use dpp::ProtocolError;
use drive::state_transition_action::contract::smart_contract::SmartContractEffect;
use drive::util::batch::drive_op_batch::SmartContractOperationType;

impl Subject<'_, '_> {
    /// Gives up the version that waits to activate. Its code stays stored.
    pub(super) fn cancel_pending_version(
        &mut self,
        version: u32,
    ) -> Result<SmartContractEffect, Stop> {
        self.require_owner()?;
        let pending = self.code_state()?.v0().pending.as_ref();
        if pending.is_none_or(|pending| pending.version != version) {
            return Err(refused(ContractPendingVersionMismatchError::new(
                self.id(),
                version,
            )));
        }
        let mut operations = self.end_ready_poll()?;
        operations.push(self.set_state(self.state_after(|state| state.pending = None)));
        Ok(records(operations))
    }

    /// Warns against a version, or ends its support once the notice the contract promised has
    /// passed.
    pub(super) fn set_version_status(
        &mut self,
        number: u32,
        status: ContractVersionStatus,
    ) -> Result<SmartContractEffect, Stop> {
        self.require_owner()?;
        let notice_ms = self.code_state()?.v0().notice_ms;
        let contract_id = self.id();
        let mut version = self
            .version(number)?
            .ok_or_else(|| refused(ContractVersionNotFoundError::new(contract_id, number)))?;
        if version.v0().activated_at_ms.is_none() {
            return Err(refused(ContractVersionNotCallableError::new(
                contract_id,
                number,
            )));
        }
        let unchanged = match status {
            ContractVersionStatus::Deprecated => version.v0().deprecated,
            ContractVersionStatus::Unsupported => version.v0().unsupported_from_ms.is_some(),
        };
        if unchanged {
            return Err(refused(ContractVersionStatusUnchangedError::new(
                contract_id,
                number,
                status,
            )));
        }
        match status {
            ContractVersionStatus::Deprecated => version.v0_mut().deprecated = true,
            ContractVersionStatus::Unsupported => {
                self.require_support_may_end(number)?;
                let unsupported_from_ms = self
                    .block_info
                    .time_ms
                    .checked_add(notice_ms)
                    .ok_or(ProtocolError::Overflow("the end of a version's support"))?;
                version.v0_mut().unsupported_from_ms = Some(unsupported_from_ms);
            }
        }
        Ok(records(vec![SmartContractOperationType::SetVersion {
            contract_id,
            number,
            version: Box::new(version),
        }]))
    }

    /// Cancels a scheduled call, as the identity the contract let do so. A contract cancels its
    /// own from its code.
    pub(super) fn cancel_job(&mut self, job_id: Identifier) -> Result<SmartContractEffect, Stop> {
        self.code_state()?;
        let contract_id = self.id();
        let job = self
            .drive
            .fetch_contract_job(
                contract_id,
                job_id,
                self.transaction,
                &mut self.reads,
                self.platform_version,
            )?
            .ok_or_else(|| refused(ContractJobNotFoundError::new(contract_id, job_id)))?;
        if job.v0().cancel_authority != Some(self.signer_id) {
            return Err(refused(ContractJobCancelNotAllowedError::new(
                contract_id,
                job_id,
                self.signer_id,
            )));
        }
        Ok(records(vec![SmartContractOperationType::RemoveJob {
            contract_id,
            job_id,
            job: Box::new(job),
        }]))
    }

    /// Ending the support of the active version replaces it with nothing, so it needs what
    /// replacing it needs. An older one may always go: a contract whose last version nobody can
    /// replace would have to run its flaws forever.
    fn require_support_may_end(&mut self, version: u32) -> Result<(), Stop> {
        if !self.is_active(version) {
            return Ok(());
        }
        if self.require_replaceable()? == UpdatePolicy::OwnerWithContractApproval {
            return Err(self.management_refused(ContractManagementRefusal::NotApprovedByContract));
        }
        Ok(())
    }
}
