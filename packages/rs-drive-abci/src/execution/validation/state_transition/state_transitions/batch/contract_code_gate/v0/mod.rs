mod guarded_write;

use super::GuardedWrites;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::contract_work::WorkDone;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::batch::holds_contract_role;
use crate::execution::validation::state_transition::common::validate_contract_not_wiped::{
    fetch_execution_state_of_contract, validate_contract_not_wiped,
};
use crate::platform_types::platform::PlatformStateRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::emergency_switch::state_transition_refused_by_emergency_switch_error::StateTransitionRefusedByEmergencySwitchError;
use dpp::consensus::state::smart_contract::{
    ContractCallFailedError, DocumentRefusedByContractError, SmartContractStoppedError,
};
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::prelude::{ConsensusValidationResult, DataContract};
use dpp::smart_contract::abi::manifest::Predicate;
use dpp::smart_contract::abi::predicate::PredicateOutput;
use dpp::smart_contract::receipt::ContractInvocation;
use dpp::smart_contract::state::ContractStop;
use dpp::smart_contract::version::ContractVersion;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::grovedb::{Transaction, TransactionArg};
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;
use drive_contracts::code::ContractRuntime;
use drive_contracts::invocation::{Allowance, Environment, Executable};
use drive_contracts::native::{Judged, NativeRules, TokenMove};
use drive_contracts::predicate::{ask, Question};
use guarded_write::documents_of;
use std::sync::Arc;

pub(super) use guarded_write::{action_of, subject_of, Subject};

/// Judges the items of one batch.
struct Gate<'a, 'db: 'a> {
    guarded_writes: GuardedWrites,
    platform: &'a PlatformStateRef<'a>,
    owner_id: Identifier,
    block_info: &'a BlockInfo,
    execution_context: &'a mut StateTransitionExecutionContext,
    transaction: TransactionArg<'db, 'a>,
    platform_version: &'a PlatformVersion,
}

/// Version 0. A contract the evonodes wiped takes no writes and its tokens are worth nothing.
/// The active version of any other contract with code may guard an action on a document type with
/// a predicate, which is asked about the write. A guarded write is refused while the code of the
/// contract is stopped, as nobody can be asked.
///
/// The items are judged one by one in the state before the batch, as the native rules judge
/// them. What a contract writes itself is not up to its own predicates: its code decided already,
/// and cannot run again further up its own calls.
pub(super) fn contract_code_gate_v0(
    mut validated: ConsensusValidationResult<StateTransitionAction>,
    guarded_writes: GuardedWrites,
    platform: &PlatformStateRef,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let mut batch = match validated.data.take() {
        Some(StateTransitionAction::BatchAction(batch)) => batch,
        data => {
            validated.data = data;
            return Ok(validated);
        }
    };
    let mut gate = Gate {
        guarded_writes,
        platform,
        owner_id: batch.owner_id(),
        block_info,
        execution_context,
        transaction,
        platform_version,
    };
    let mut items = vec![];
    for item in batch.transitions_take() {
        let item = match gate.refusal(&item)? {
            None => item,
            Some(error) => {
                validated.add_error(error);
                BatchedTransitionAction::BumpIdentityDataContractNonce(
                    BumpIdentityDataContractNonceAction::try_from_batched_transition_action(
                        item,
                        batch.owner_id(),
                        batch.user_fee_increase(),
                    )?,
                )
            }
        };
        items.push(item);
    }
    batch.set_transitions(items);
    validated.set_data(batch.into());
    Ok(validated)
}

impl Gate<'_, '_> {
    fn refusal(&mut self, item: &BatchedTransitionAction) -> Result<Option<ConsensusError>, Error> {
        let Some(Subject {
            contract_id,
            document_action,
            token_issuer_id,
        }) = subject_of(item)?
        else {
            return Ok(None);
        };
        if let Some(issuer_id) = token_issuer_id {
            let result = validate_contract_not_wiped(
                self.platform.drive,
                issuer_id,
                self.block_info,
                self.execution_context,
                self.transaction,
                self.platform_version,
            )?;
            if let Some(error) = result.errors.into_iter().next() {
                return Ok(Some(error));
            }
        }

        let state = fetch_execution_state_of_contract(
            self.platform.drive,
            contract_id,
            self.block_info,
            self.execution_context,
            self.transaction,
            self.platform_version,
        )?;
        let Some(state) = state else {
            return Ok(None);
        };
        if state.v0().wiped {
            return Ok(Some(
                SmartContractStoppedError::new(contract_id, ContractStop::Wiped).into(),
            ));
        }
        let guarded = document_action
            .filter(|_| contract_id != self.owner_id)
            .and_then(|action| Some((action, action_of(action)?)));
        let (Some(number), Some((action, kind))) = (state.v0().active_version, guarded) else {
            return Ok(None);
        };
        let ContractVersion::V0(version) = self.active_version(contract_id, number)?;
        let Some(predicate) = version
            .manifest
            .predicate(action.base().document_type_name(), kind)
            .cloned()
        else {
            return Ok(None);
        };
        if let Some(stop) = state.stop() {
            return Ok(Some(
                SmartContractStoppedError::new(contract_id, stop).into(),
            ));
        }
        let now_ms = self.block_info.time_ms;
        let switch = EmergencySwitch::SmartContracts;
        if self
            .platform
            .state
            .emergency_switch_blocks_at(switch, now_ms)
        {
            // A feature that is off has no end of a pause to report.
            let status = self.platform.state.emergency_switch_status(switch);
            let paused_until_ms = status.paused_until_ms().filter(|_| !status.is_off());
            return Ok(Some(
                StateTransitionRefusedByEmergencySwitchError::new(switch, paused_until_ms).into(),
            ));
        }
        if let GuardedWrites::Refuse(error) = &self.guarded_writes {
            return Ok(Some(error.as_ref().clone()));
        }
        let executable = Executable {
            contract: action.base().data_contract_fetch_info(),
            state,
            version: number,
            manifest: Arc::new(version.manifest),
        };
        self.ask(executable, &predicate, action)
    }

    fn active_version(
        &mut self,
        contract_id: Identifier,
        number: u32,
    ) -> Result<ContractVersion, Error> {
        let drive = self.platform.drive;
        let mut reads = vec![];
        let version = drive
            .fetch_executable_version(
                contract_id,
                number,
                self.transaction,
                &mut reads,
                self.platform_version,
            )?
            .ok_or_else(|| {
                ExecutionError::CorruptedDriveResponse(format!(
                    "active version {number} of contract {contract_id} is not stored"
                ))
            })?;
        self.execution_context
            .add_operation(ValidationOperation::PrecalculatedOperation(
                drive.calculate_fee(
                    None,
                    Some(reads),
                    &self.block_info.epoch,
                    self.platform_version,
                )?,
            ));
        Ok(version)
    }

    fn ask(
        &mut self,
        executable: Executable,
        predicate: &Predicate,
        action: &DocumentTransitionAction,
    ) -> Result<Option<ConsensusError>, Error> {
        let contract_id = action.base().data_contract_id();
        let failed = |failure| {
            Some(
                ContractCallFailedError::new(contract_id, predicate.export.clone(), failure).into(),
            )
        };
        let documents = documents_of(
            action,
            self.owner_id,
            self.platform.drive,
            self.block_info,
            self.execution_context,
            self.transaction,
            self.platform_version,
        )?;
        let transaction = self
            .transaction
            .ok_or(ExecutionError::CorruptedCodeExecution(
                "the code of contracts is asked in the transaction of a block",
            ))?;
        // Before anything runs, so that the block can still do without the transition.
        let work = self.execution_context.contract_work().clone();
        let reserved = work.reserve(predicate.max_units, self.platform_version)?;

        let rules = ReadOnlyRules {
            platform: self.platform,
            block_info: self.block_info,
            transaction,
            platform_version: self.platform_version,
        };
        let env = Environment {
            drive: self.platform.drive,
            transaction,
            block_info: *self.block_info,
            runtime: ContractRuntime::shared()?,
            native: &rules,
            platform_version: self.platform_version,
        };
        let price = self.platform_version.fee_version.smart_contract.unit_price;
        let verdict = ask(
            &env,
            Question {
                executable,
                predicate,
                signer_id: self.owner_id,
                old: documents.old.as_ref(),
                new: documents.new.as_ref(),
                invocation_id: ContractInvocation::Transaction {
                    identity_id: self.owner_id,
                    nonce: action.base().identity_contract_nonce(),
                }
                .receipt_id(contract_id),
                allowance: Allowance {
                    max_units: predicate.max_units,
                    max_cost: predicate.max_units.saturating_mul(price),
                    user_fee_increase: 0,
                },
            },
        )?;
        let done = WorkDone {
            units: verdict.units,
            processing_fee: verdict.work,
        };
        work.settle(reserved, done);
        self.execution_context
            .add_operation(ValidationOperation::PrecalculatedOperation(verdict.fee));
        Ok(match verdict.answer {
            Ok(PredicateOutput::Allow) => None,
            Ok(PredicateOutput::Deny { code, message }) => Some(
                DocumentRefusedByContractError::new(
                    contract_id,
                    predicate.document_type.clone(),
                    action.action_name().to_string(),
                    code,
                    message,
                )
                .into(),
            ),
            Err(failure) => failed(failure),
        })
    }
}

/// What a predicate may ask the native rules, which is only to read.
struct ReadOnlyRules<'a, 'db: 'a> {
    platform: &'a PlatformStateRef<'a>,
    block_info: &'a BlockInfo,
    transaction: &'a Transaction<'db>,
    platform_version: &'a PlatformVersion,
}

impl NativeRules for ReadOnlyRules<'_, '_> {
    fn act(
        &self,
        _: Identifier,
        _: BatchedTransition,
        _: [u8; 32],
        _: Credits,
    ) -> Result<Judged<()>, drive_contracts::Error> {
        Err(writes())
    }

    fn move_tokens(&self, _: TokenMove, _: [u8; 32]) -> Result<Judged<()>, drive_contracts::Error> {
        Err(writes())
    }

    fn holds_role(
        &self,
        contract: &DataContract,
        role: &str,
        identity_id: Identifier,
        left: Credits,
    ) -> Result<Judged<Option<bool>>, drive_contracts::Error> {
        holds_contract_role(
            contract,
            role,
            identity_id,
            left,
            self.platform,
            self.block_info,
            Some(self.transaction),
            self.platform_version,
        )
        .map_err(|error| drive_contracts::Error::Native(Box::new(error)))
    }
}

fn writes() -> drive_contracts::Error {
    drive_contracts::Error::Corrupted("a predicate got to write something".to_string())
}
