use super::asset::ContractAsset;
use super::poll::ContractPoll;
use super::receipt::ContractReceipt;
use super::state::ContractExecutionState;
use super::version::ContractVersion;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use platform_value::{Bytes32, Identifier};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// What a smart contract transition left in the state, as the proof of its execution shows it.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum SmartContractActionOutcome {
    /// A call has this receipt, which says how it ended. It is absent when the contract keeps
    /// none and when the call did not run.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    Called {
        receipt_id: Identifier,
        receipt: Option<ContractReceipt>,
    },
    /// Modules are stored, under these hashes.
    CodeStored { hashes: Vec<Bytes32> },
    /// The contract's versions are in this state, after a deployment or a cancellation.
    StateChanged { state: ContractExecutionState },
    /// A version has a new status.
    VersionChanged { version: u32, info: ContractVersion },
    /// A job is gone.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    JobCancelled { job_id: Identifier },
    /// A bucket holds these assets, after a deposit.
    Deposited {
        bucket: String,
        balances: Vec<ContractBalance>,
    },
    /// A poll is open.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    ActionProposed {
        poll_id: Identifier,
        poll: ContractPoll,
    },
}

/// How much of an asset a bucket holds.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ContractBalance {
    pub asset: ContractAsset,
    pub balance: u64,
}
