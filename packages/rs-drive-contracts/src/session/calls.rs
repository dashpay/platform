//! Calls of other contracts.

use super::assets::Holder;
use super::{Entry, Frame, Interrupt, Session};
use crate::invocation::why_not_callable;
use dashvm::abi::context::{Amount, Caller, Right};
use dashvm::abi::host::{ContractCall, HostResponse};
use dashvm::abi::manifest::Manifest;
use dashvm::Budget;
use dpp::prelude::Identifier;
use dpp::smart_contract::refusal::ContractRequestRefusal as Refusal;
use dpp::smart_contract::state::{ContractExecutionState, ContractStop};
use drive::drive::contract::DataContractFetchInfo;
use std::sync::Arc;

/// The version of a contract that new calls run.
pub(super) struct ActiveVersion {
    state: ContractExecutionState,
    number: u32,
    pub(super) manifest: Arc<Manifest>,
}

impl Session<'_, '_> {
    pub(super) fn call_contract(
        &mut self,
        call: ContractCall,
        budget: &mut Budget,
    ) -> Result<HostResponse, Interrupt> {
        let own_id = self.own_id()?;
        let contract_id = Identifier::new(call.contract_id);
        if self.frames.len() >= usize::from(self.limits.call.max_contract_depth) {
            return Err(Refusal::TooDeep.into());
        }
        if self.frames.iter().any(|frame| frame.id() == contract_id) {
            return Err(Refusal::Reentrant.into());
        }
        self.check_arguments(&call.arguments)?;

        let target = self.active_version(contract_id)?;
        let method = target
            .manifest
            .method(&call.method)
            .filter(|method| method.callers.contracts)
            .ok_or(Refusal::MethodNotCallable)?
            .clone();
        if why_not_callable(&target.state, &method).is_some() {
            return Err(Refusal::ContractStopped.into());
        }
        let contract = self.contract(contract_id)?;

        let max_amounts = usize::from(self.limits.call.max_amounts);
        if call.rights.len().max(call.deposits.len()) > max_amounts {
            return Err(Refusal::TooLong.into());
        }
        let rights = self.lend(call.rights)?;
        self.check_bucket(&call.bucket)?;
        for deposit in &call.deposits {
            if !method.deposits.take(&deposit.asset) {
                return Err(Refusal::DepositNotAccepted.into());
            }
            let bucket = method.deposits.bucket.clone();
            self.transfer(
                (own_id, &call.bucket),
                &deposit.asset,
                vec![(
                    Holder::Bucket {
                        contract_id,
                        bucket,
                    },
                    deposit.amount,
                )],
            )?;
        }

        let frame = Frame {
            contract,
            state: target.state,
            version: target.number,
            manifest: target.manifest,
            caller: Caller::Contract(own_id.to_buffer()),
            method: method.name,
            deposits: call.deposits,
            deposit_bucket: method.deposits.bucket,
            rights,
        };
        let entry = Entry {
            module: &method.module,
            export: &method.export,
        };
        let (returned, frame) = self.enter(frame, entry, call.arguments, budget)?;
        self.take_back(frame.rights)?;
        Ok(HostResponse::Returned(returned))
    }

    fn check_arguments(&self, arguments: &[u8]) -> Result<(), Interrupt> {
        if arguments.len() > self.limits.call.max_argument_bytes as usize {
            return Err(Refusal::TooLong.into());
        }
        Ok(())
    }

    /// The version of a contract that new calls run, whether or not the contract is frozen.
    pub(super) fn active_version(
        &mut self,
        contract_id: Identifier,
    ) -> Result<ActiveVersion, Interrupt> {
        let state = self.state(contract_id)?.ok_or(Refusal::UnknownContract)?;
        let number = match state.stop() {
            Some(ContractStop::Wiped | ContractStop::NotActivated) => None,
            _ => state.v0().active_version,
        }
        .ok_or(Refusal::ContractStopped)?;
        let stored = self
            .read(|env, operations| {
                env.drive.fetch_executable_version(
                    contract_id,
                    number,
                    Some(env.transaction),
                    operations,
                    env.platform_version,
                )
            })?
            .ok_or_else(|| {
                Interrupt::Fault(crate::Error::Corrupted(format!(
                    "contract {contract_id} has no version {number}, which is active"
                )))
            })?;
        if !stored.is_callable_at(self.env.block_info.time_ms) {
            return Err(Refusal::ContractStopped.into());
        }
        Ok(ActiveVersion {
            state,
            number,
            manifest: Arc::new(stored.manifest().clone()),
        })
    }

    /// A data contract. The call pays for it the first time it uses it, whether or not this node
    /// still has it in memory.
    pub(super) fn contract(
        &mut self,
        contract_id: Identifier,
    ) -> Result<Arc<DataContractFetchInfo>, Interrupt> {
        if let Some(contract) = self.contracts.get(&contract_id) {
            return Ok(contract.clone());
        }
        let env = self.env;
        let (fee, contract) = env
            .drive
            .get_contract_with_fetch_info_and_fee(
                contract_id.to_buffer(),
                Some(&env.block_info.epoch),
                true,
                Some(env.transaction),
                env.platform_version,
            )
            .map_err(|error| Interrupt::Fault(error.into()))?;
        if let Some(fee) = fee {
            self.meter.charge(fee)?;
        }
        let contract = contract.ok_or(Refusal::UnknownContract)?;
        self.contracts.insert(contract_id, contract.clone());
        Ok(contract)
    }

    pub(super) fn state(
        &mut self,
        contract_id: Identifier,
    ) -> Result<Option<ContractExecutionState>, Interrupt> {
        self.read(|env, operations| {
            env.drive.fetch_contract_execution_state(
                contract_id,
                Some(env.transaction),
                operations,
                env.platform_version,
            )
        })
    }

    /// Takes the rights a call passes on out of those of its contract.
    fn lend(&mut self, rights: Vec<Right>) -> Result<Vec<Amount>, Interrupt> {
        rights
            .into_iter()
            .map(|Right::Pull(amount)| {
                self.use_right(&amount)?;
                Ok(amount)
            })
            .collect()
    }

    /// Returns what a call did not use.
    fn take_back(&mut self, rights: Vec<Amount>) -> Result<(), Interrupt> {
        let own = &mut self.frame_mut()?.rights;
        for left in rights {
            if let Some(right) = own.iter_mut().find(|right| right.asset == left.asset) {
                // It was taken from this right, so the sum is one it held before.
                right.amount = right.amount.saturating_add(left.amount);
            }
        }
        Ok(())
    }

    /// Uses up part of a right of the running contract.
    pub(super) fn use_right(&mut self, amount: &Amount) -> Result<(), Interrupt> {
        let right = self
            .frame_mut()?
            .rights
            .iter_mut()
            .find(|right| right.asset == amount.asset)
            .ok_or(Refusal::NoRight)?;
        right.amount = right
            .amount
            .checked_sub(amount.amount)
            .ok_or(Refusal::NoRight)?;
        Ok(())
    }
}
