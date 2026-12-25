use super::state::ContractExecutionState;
use bincode::{Decode, DecodeUntrusted, Encode};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;

/// What the evonodes can do to a contract, when more than two thirds of them back it.
///
/// Append only: the serialized action is part of the id of the poll about it.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractNetworkAction {
    /// Its code stops running, and only this vote's counterpart lets it run again.
    Freeze,
    /// Its code runs again.
    Unfreeze,
}

/// Why the network can not act against a contract now. Append only: it is stored with polls.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted, Error)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractActionObstacle {
    #[error("the contract has no code")]
    NoCode,
    #[error("the network has frozen the contract already")]
    AlreadyFrozen,
    #[error("the network has not frozen the contract")]
    NotFrozen,
}

impl ContractNetworkAction {
    /// What about the state of the contract keeps the network from doing this, if anything does.
    pub fn obstacle(&self, state: &ContractExecutionState) -> Option<ContractActionObstacle> {
        let state = state.v0();
        match self {
            ContractNetworkAction::Freeze => state
                .frozen_by_network
                .then_some(ContractActionObstacle::AlreadyFrozen),
            ContractNetworkAction::Unfreeze => {
                (!state.frozen_by_network).then_some(ContractActionObstacle::NotFrozen)
            }
        }
    }
}

impl fmt::Display for ContractNetworkAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ContractNetworkAction::Freeze => "freeze",
            ContractNetworkAction::Unfreeze => "unfreeze",
        })
    }
}
