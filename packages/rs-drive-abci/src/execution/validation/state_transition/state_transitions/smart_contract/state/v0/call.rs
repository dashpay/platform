use super::subject::{refused, shared_manifest, Stop, Subject};
use dpp::consensus::state::smart_contract::{
    ContractDepositNotAcceptedError, ContractMethodNotCallableError,
    ContractVersionNotCallableError, ContractVersionNotFoundError,
};
use dpp::smart_contract::abi::manifest::Deposits;
use dpp::smart_contract::action::{ContractDeposit, ContractMethodCall};
use dpp::smart_contract::asset::{ContractAmount, ContractAsset};
use dpp::smart_contract::state::ContractStop;
use drive::state_transition_action::contract::smart_contract::{
    SmartContractEffect, SmartContractInvocation, SmartContractInvocationRequest,
};
use drive_contracts::invocation::why_not_callable;

impl Subject<'_, '_> {
    /// A call of a method that is open to identities, of the version the signer names or of the
    /// active one.
    pub(super) fn call(&mut self, call: &ContractMethodCall) -> Result<SmartContractEffect, Stop> {
        let state = self.code_state()?.clone();
        let contract_id = self.id();
        let (number, version) = match call.version {
            Some(number) => {
                let version = self.version(number)?.ok_or_else(|| {
                    refused(ContractVersionNotFoundError::new(contract_id, number))
                })?;
                (number, version)
            }
            None => self.required_active_version()?,
        };
        if !version.is_callable_at(self.block_info.time_ms) {
            return Err(refused(ContractVersionNotCallableError::new(
                contract_id,
                number,
            )));
        }
        let manifest = shared_manifest(version);
        let method = manifest
            .method(&call.method)
            .filter(|method| method.callers.identities)
            .ok_or_else(|| {
                refused(ContractMethodNotCallableError::new(
                    contract_id,
                    number,
                    call.method.clone(),
                ))
            })?;
        if let Some(stop) = why_not_callable(&state, method) {
            return Err(self.stopped(stop));
        }
        self.require_taken(&method.deposits, &call.deposits)?;
        Ok(SmartContractEffect::Invocation(Box::new(
            SmartContractInvocation {
                contract: self.contract.clone(),
                state,
                request: SmartContractInvocationRequest::Call {
                    version: number,
                    manifest,
                    call: call.clone(),
                },
            },
        )))
    }

    /// A gift to the bucket the contract takes gifts in. A frozen contract still takes them.
    pub(super) fn deposit(
        &mut self,
        deposit: &ContractDeposit,
    ) -> Result<SmartContractEffect, Stop> {
        let state = self.code_state()?.clone();
        if state.v0().wiped {
            return Err(self.stopped(ContractStop::Wiped));
        }
        let (_, version) = self.required_active_version()?;
        let policy = &version.manifest().policy().deposits;
        if policy.bucket != deposit.bucket {
            let asset = deposit
                .amounts
                .first()
                .map_or(ContractAsset::Credits, |amount| amount.asset);
            return Err(refused(ContractDepositNotAcceptedError::new(
                self.id(),
                asset,
            )));
        }
        self.require_taken(policy, &deposit.amounts)?;
        Ok(SmartContractEffect::Invocation(Box::new(
            SmartContractInvocation {
                contract: self.contract.clone(),
                state,
                request: SmartContractInvocationRequest::Deposit(deposit.clone()),
            },
        )))
    }

    fn require_taken(&self, policy: &Deposits, amounts: &[ContractAmount]) -> Result<(), Stop> {
        match amounts
            .iter()
            .find(|amount| !policy.take(&amount.asset.into()))
        {
            Some(amount) => Err(refused(ContractDepositNotAcceptedError::new(
                self.id(),
                amount.asset,
            ))),
            None => Ok(()),
        }
    }
}
