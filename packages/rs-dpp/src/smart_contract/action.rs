//! What a smart contract transition asks for.

use super::asset::{ContractAmount, ContractAsset, ContractRight};
use super::fee::CodeSize;
use super::module_hash;
use super::version::ContractVersionStatus;
use super::ComputationUnits;
use crate::fee::Credits;
use crate::identity::SecurityLevel;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use dashvm_abi::manifest::Manifest;
use platform_value::{BinaryData, Identifier};
use platform_version::version::PlatformVersion;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// What a smart contract transition asks for. Its JSON form is what people write, so an unknown
/// field in it is an error.
///
/// Append only: the bincode discriminant is the variant position.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase", deny_unknown_fields)
)]
pub enum SmartContractAction {
    /// Calls a method of the contract.
    Call(ContractMethodCall),
    /// Stores modules for a later deployment, when one transition cannot carry them all.
    StoreCode(ContractCodeUpload),
    /// Deploys a new version. It activates once the evonodes are ready to run it, and replaces
    /// a version that is still waiting.
    Deploy(ContractDeployment),
    /// Gives up the version that waits to activate.
    CancelPendingVersion { version: u32 },
    /// Warns against a version, or ends its support.
    SetVersionStatus {
        version: u32,
        status: ContractVersionStatus,
    },
    /// Cancels a scheduled call, as the identity it names as its cancel authority.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    CancelJob { job_id: Identifier },
    /// Gives the contract something without calling it.
    Deposit(ContractDeposit),
}

/// A call of a method.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase", deny_unknown_fields)
)]
pub struct ContractMethodCall {
    pub method: String,
    /// The version to call, while it is supported. None calls the active one.
    pub version: Option<u32>,
    /// The encoded arguments.
    pub arguments: BinaryData,
    /// What is given to the contract with the call.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub deposits: Vec<ContractAmount>,
    /// What the contract may do on the signer's behalf.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub rights: Vec<ContractRight>,
    /// The most computation units the call may use, everything it calls included.
    pub max_units: ComputationUnits,
    /// The most the call may cost, beside its deposits. The signer must hold it.
    pub max_fee: Credits,
}

impl ContractMethodCall {
    /// The tokens the call gives the contract or lets it take.
    pub fn tokens(&self) -> BTreeSet<Identifier> {
        let taken = self
            .rights
            .iter()
            .map(|ContractRight::Pull { amount }| amount);
        self.deposits
            .iter()
            .chain(taken)
            .filter_map(|amount| match amount.asset {
                ContractAsset::Token { token_id } => Some(token_id),
                ContractAsset::Credits => None,
            })
            .collect()
    }
}

/// Modules to store.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase", deny_unknown_fields)
)]
pub struct ContractCodeUpload {
    pub modules: Vec<BinaryData>,
}

/// A version to deploy.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase", deny_unknown_fields)
)]
pub struct ContractDeployment {
    pub manifest: Manifest,
    /// The modules the manifest binds that are not stored yet, for this contract or another one.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub modules: Vec<BinaryData>,
}

/// A gift to a contract's bucket.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase", deny_unknown_fields)
)]
pub struct ContractDeposit {
    pub bucket: String,
    pub amounts: Vec<ContractAmount>,
}

impl SmartContractAction {
    /// The name of the action, as its JSON form tags it.
    pub fn name(&self) -> &'static str {
        match self {
            SmartContractAction::Call(_) => "call",
            SmartContractAction::StoreCode(_) => "storeCode",
            SmartContractAction::Deploy(_) => "deploy",
            SmartContractAction::CancelPendingVersion { .. } => "cancelPendingVersion",
            SmartContractAction::SetVersionStatus { .. } => "setVersionStatus",
            SmartContractAction::CancelJob { .. } => "cancelJob",
            SmartContractAction::Deposit(_) => "deposit",
        }
    }

    /// The security levels of the authentication keys that may sign the action, the strongest
    /// first. Only a call that hands the contract nothing of the signer's takes one below the
    /// critical level.
    pub fn signing_security_levels(&self) -> &'static [SecurityLevel] {
        match self {
            SmartContractAction::Call(call)
                if call.deposits.is_empty() && call.rights.is_empty() =>
            {
                &[SecurityLevel::CRITICAL, SecurityLevel::HIGH]
            }
            _ => &[SecurityLevel::CRITICAL],
        }
    }

    /// Whether the action decides which code the contract runs. That lasts longer than the key that
    /// signs it, so only a key without a budget or an expiry may.
    pub fn changes_code(&self) -> bool {
        match self {
            SmartContractAction::StoreCode(_)
            | SmartContractAction::Deploy(_)
            | SmartContractAction::CancelPendingVersion { .. }
            | SmartContractAction::SetVersionStatus { .. } => true,
            SmartContractAction::Call(_)
            | SmartContractAction::CancelJob { .. }
            | SmartContractAction::Deposit(_) => false,
        }
    }

    /// What the action costs at least, before the storage it takes: the whole fee a call agrees
    /// to, since it is refused without it, and the fixed part of any other action.
    pub fn minimum_fee(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let fees = &platform_version.fee_version.smart_contract;
        match self {
            SmartContractAction::Call(call) => Ok(call.max_fee),
            SmartContractAction::StoreCode(upload) => {
                CodeSize::of(&upload.modules).admission_fee(fees)
            }
            SmartContractAction::Deploy(deployment) => {
                let carried: BTreeSet<[u8; 32]> = deployment
                    .modules
                    .iter()
                    .map(|module| module_hash(module.as_slice()))
                    .collect();
                let names_stored = deployment
                    .manifest
                    .modules()
                    .iter()
                    .any(|module| !carried.contains(&module.code_hash));
                let admission = match platform_version
                    .system_limits
                    .smart_contracts
                    .as_ref()
                    .filter(|_| names_stored)
                {
                    Some(limits) => CodeSize::worst_case_stored_fee(
                        &limits.version,
                        fees,
                        &platform_version.fee_version.storage,
                    )?,
                    None => CodeSize::of(&deployment.modules).admission_fee(fees)?,
                };
                admission
                    .checked_add(self.fixed_fee(platform_version))
                    .ok_or(ProtocolError::Overflow("the fee of a deployment overflows"))
            }
            SmartContractAction::CancelPendingVersion { .. }
            | SmartContractAction::SetVersionStatus { .. }
            | SmartContractAction::CancelJob { .. }
            | SmartContractAction::Deposit(_) => Ok(0),
        }
    }

    /// The part of [`Self::minimum_fee`] that is charged as it is, whatever fee increase the signer
    /// chose: what the poll about a new version costs.
    pub fn fixed_fee(&self, platform_version: &PlatformVersion) -> Credits {
        match self {
            SmartContractAction::Deploy(_) => {
                platform_version.fee_version.smart_contract.version_poll_fee
            }
            SmartContractAction::Call(_)
            | SmartContractAction::StoreCode(_)
            | SmartContractAction::CancelPendingVersion { .. }
            | SmartContractAction::SetVersionStatus { .. }
            | SmartContractAction::CancelJob { .. }
            | SmartContractAction::Deposit(_) => 0,
        }
    }

    /// The credits the signer gives the contract.
    pub fn deposited_credits(&self) -> Credits {
        self.deposits()
            .iter()
            .filter(|deposit| deposit.asset == ContractAsset::Credits)
            .fold(0, |sum: Credits, deposit| {
                sum.saturating_add(deposit.amount)
            })
    }

    /// What the signer gives the contract.
    pub fn deposits(&self) -> &[ContractAmount] {
        match self {
            SmartContractAction::Call(call) => &call.deposits,
            SmartContractAction::Deposit(deposit) => &deposit.amounts,
            _ => &[],
        }
    }
}

impl fmt::Display for SmartContractAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}
