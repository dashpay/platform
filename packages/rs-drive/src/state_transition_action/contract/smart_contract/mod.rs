use crate::drive::contract::DataContractFetchInfo;
use crate::util::batch::drive_op_batch::SmartContractOperationType;
use derive_more::From;
use dpp::dashvm_abi::manifest::Manifest;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::prelude::{IdentityNonce, UserFeeIncrease};
use dpp::smart_contract::action::{ContractDeposit, ContractMethodCall};
use dpp::smart_contract::state::ContractExecutionState;
use std::sync::Arc;

/// The action of a smart contract transition.
#[derive(Debug, Clone, From)]
pub enum SmartContractTransitionAction {
    /// v0
    V0(SmartContractTransitionActionV0),
}

/// The action of a smart contract transition, version 0.
#[derive(Debug, Clone)]
pub struct SmartContractTransitionActionV0 {
    /// The identity that signed
    pub signer_id: Identifier,
    /// The contract
    pub data_contract_id: Identifier,
    /// The signer's nonce for the contract
    pub identity_contract_nonce: IdentityNonce,
    /// The fee multiplier
    pub user_fee_increase: UserFeeIncrease,
    /// What the transition does
    pub effect: SmartContractEffect,
}

/// What a smart contract transition does.
#[derive(Debug, Clone)]
pub enum SmartContractEffect {
    /// It writes these records, which validation settled.
    Records {
        /// The writes
        operations: Vec<SmartContractOperationType>,
        /// What it costs beside processing and storage: the polls it opens
        fixed_fee: Credits,
    },
    /// It runs the contract's code, or hands the contract something. What that writes is known
    /// only once it ran.
    Invocation(Box<SmartContractInvocation>),
}

/// The contract an invocation is for, as validation found it.
#[derive(Debug, Clone)]
pub struct SmartContractInvocation {
    /// The contract
    pub contract: Arc<DataContractFetchInfo>,
    /// Its state
    pub state: ContractExecutionState,
    /// What is asked of it
    pub request: SmartContractInvocationRequest,
}

/// What an invocation asks of a contract.
#[derive(Debug, Clone)]
pub enum SmartContractInvocationRequest {
    /// Run a method of this version
    Call {
        /// The version, which is the active one when the signer named none
        version: u32,
        /// The manifest of the version
        manifest: Arc<Manifest>,
        /// The call
        call: ContractMethodCall,
    },
    /// Take something in, without running code
    Deposit(ContractDeposit),
}

impl SmartContractTransitionAction {
    /// The action, version 0
    pub fn v0(&self) -> &SmartContractTransitionActionV0 {
        match self {
            SmartContractTransitionAction::V0(action) => action,
        }
    }

    /// The fee multiplier
    pub fn user_fee_increase(&self) -> UserFeeIncrease {
        self.v0().user_fee_increase
    }
}
