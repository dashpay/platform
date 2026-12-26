use super::subject::{refused, Stop, Subject};
use crate::execution::validation::state_transition::ValidationMode;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::smart_contract::abi::manifest::UpdatePolicy;
use dpp::smart_contract::action::{ContractCodeUpload, ContractDeployment};
use dpp::smart_contract::poll::{
    ContractPoll, ContractPollOutcome, ContractPollSubject, ContractPollV0,
};
use dpp::smart_contract::state::{
    ContractExecutionState, ContractManagementRefusal, PendingContractVersion,
};
use dpp::smart_contract::version::{ContractVersion, ContractVersionV0};
use dpp::ProtocolError;
use drive::state_transition_action::contract::smart_contract::SmartContractEffect;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive_contracts::admission::{
    admit_code, admit_version, precheck_code, precheck_version, Admission,
};
use drive_contracts::code::ContractRuntime;

/// Records that open no poll.
pub(super) fn records(operations: Vec<SmartContractOperationType>) -> SmartContractEffect {
    SmartContractEffect::Records {
        operations,
        fixed_fee: 0,
    }
}

impl Subject<'_, '_> {
    /// Stores the modules that are not stored yet, for a later deployment. The contract has no
    /// code before that.
    pub(super) fn store_code(
        &mut self,
        upload: &ContractCodeUpload,
        mode: ValidationMode,
    ) -> Result<SmartContractEffect, Stop> {
        self.require_replaceable()?;
        let admission = if mode == ValidationMode::Validator {
            admit_code(&upload.modules, self.platform_version)?
        } else {
            let checked_before = mode == ValidationMode::RecheckTx;
            precheck_code(&upload.modules, checked_before, self.platform_version)?
        };
        let modules = self.admitted(admission)?;
        let mut operations = vec![];
        for (hash, module) in modules {
            if self.stored_module(hash)?.is_none() {
                operations.push(add_module(module));
            }
        }
        Ok(records(operations))
    }

    /// Stores a version and has the evonodes report once they are ready to run it. It takes the
    /// place of a version that is still waiting. Only a block checks the modules that are stored
    /// already.
    pub(super) fn deploy(
        &mut self,
        deployment: &ContractDeployment,
        mode: ValidationMode,
    ) -> Result<SmartContractEffect, Stop> {
        let in_block = mode == ValidationMode::Validator;
        let ContractDeployment { manifest, modules } = deployment;
        let policy = self.require_replaceable()?;
        let contract = self.contract.clone();
        let platform_version = self.platform_version;
        let admission = if in_block {
            admit_version(
                &contract.contract,
                manifest,
                modules,
                |hash| self.stored_module(hash),
                platform_version,
            )?
        } else {
            precheck_version(
                &contract.contract,
                manifest,
                modules,
                mode == ValidationMode::RecheckTx,
                platform_version,
            )?
        };
        let admitted = self.admitted(admission)?;
        let manifest_hash = admitted.manifest_hash;
        if policy == UpdatePolicy::OwnerWithContractApproval && !self.approved(manifest_hash) {
            return Err(self.management_refused(ContractManagementRefusal::NotApprovedByContract));
        }
        let contract_id = self.id();
        if in_block {
            ContractRuntime::shared()?.deployed(contract_id);
        }
        let now_ms = self.block_info.time_ms;
        let last_version = self
            .state
            .as_ref()
            .map_or(0, |state| state.v0().last_version);
        let number = last_version
            .checked_add(1)
            .ok_or(ProtocolError::Overflow("too many versions of a contract"))?;
        let subject = ContractPollSubject::VersionReady {
            version: number,
            manifest_hash,
        };
        let mut operations = self.end_ready_poll()?;
        if self.state.is_none() {
            operations.push(SmartContractOperationType::AddExecutable { contract_id });
        }
        operations.extend(admitted.new_modules.into_values().map(add_module));
        operations.extend([
            SmartContractOperationType::SetVersion {
                contract_id,
                number,
                version: Box::new(ContractVersion::V0(ContractVersionV0 {
                    manifest: manifest.clone(),
                    deployed_at_ms: now_ms,
                    activated_at_ms: None,
                    deprecated: false,
                    unsupported_from_ms: None,
                })),
            },
            self.set_state(self.state_after(|state| {
                state.last_version = number;
                state.approved_manifest = None;
                state.pending = Some(PendingContractVersion {
                    version: number,
                    manifest_hash,
                    deployed_at_ms: now_ms,
                    activates_at_ms: None,
                });
            })),
            open_poll(contract_id, subject, now_ms, None)?,
        ]);
        Ok(SmartContractEffect::Records {
            operations,
            fixed_fee: self
                .platform_version
                .fee_version
                .smart_contract
                .version_poll_fee,
        })
    }

    /// Lets the poll of the waiting version close, when the evonodes have not decided it yet.
    pub(super) fn end_ready_poll(&mut self) -> Result<Vec<SmartContractOperationType>, Stop> {
        let Some(pending) = self
            .state
            .as_ref()
            .and_then(|state| state.v0().pending.clone())
            .filter(|pending| pending.activates_at_ms.is_none())
        else {
            return Ok(vec![]);
        };
        let poll_id = ContractPollSubject::VersionReady {
            version: pending.version,
            manifest_hash: pending.manifest_hash,
        }
        .poll_id(self.id())?;
        let poll = self.drive.fetch_contract_poll(
            poll_id,
            self.transaction,
            &mut self.reads,
            self.platform_version,
        )?;
        Ok(poll
            .map(|poll| SmartContractOperationType::SetPollDeadline {
                poll_id,
                poll: Box::new(poll),
                closes_at_ms: self.block_info.time_ms,
            })
            .into_iter()
            .collect())
    }

    pub(super) fn set_state(&self, state: ContractExecutionState) -> SmartContractOperationType {
        SmartContractOperationType::SetState {
            contract_id: self.id(),
            previous: self.state.clone().map(Box::new),
            state: Box::new(state),
        }
    }

    fn stored_module(&mut self, hash: [u8; 32]) -> Result<Option<Vec<u8>>, drive_contracts::Error> {
        Ok(self.drive.fetch_contract_module(
            hash,
            self.transaction,
            &mut self.reads,
            self.platform_version,
        )?)
    }

    /// Bills a check of code, whatever came of it.
    fn admitted<T>(&mut self, admission: Admission<T>) -> Result<T, Stop> {
        self.bill(admission.fee);
        admission.result.map_err(refused)
    }
}

fn add_module(module: BinaryData) -> SmartContractOperationType {
    SmartContractOperationType::AddModule {
        module: module.to_vec(),
    }
}

/// Opens a poll that nobody voted in yet.
pub(super) fn open_poll(
    contract_id: Identifier,
    subject: ContractPollSubject,
    opened_at_ms: u64,
    closes_at_ms: Option<u64>,
) -> Result<SmartContractOperationType, Stop> {
    Ok(SmartContractOperationType::OpenPoll {
        poll_id: subject.poll_id(contract_id)?,
        poll: Box::new(ContractPoll::V0(ContractPollV0 {
            contract_id,
            subject,
            opened_at_ms,
            closes_at_ms,
            in_favour: 0,
            outcome: ContractPollOutcome::Open,
        })),
    })
}
