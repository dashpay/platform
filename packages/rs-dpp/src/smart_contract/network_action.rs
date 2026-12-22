use super::state::ContractExecutionState;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Identifier;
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
    /// Its code never runs again, its credits go to the fee pools, the tokens it issued cease to
    /// exist and its documents are removed. Its code stays stored.
    Wipe,
    /// Moves tokens of another issuer out of a wiped contract, which nobody can spend otherwise.
    RecoverTokens { recovery: ContractTokenRecovery },
}

/// The tokens a [`ContractNetworkAction::RecoverTokens`] moves, and where to.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ContractTokenRecovery {
    /// The bucket of the wiped contract that holds them.
    pub bucket: String,
    pub token_id: Identifier,
    pub amount: u64,
    /// The identity that receives them.
    pub recipient_id: Identifier,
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
    #[error("the contract has been wiped")]
    Wiped,
    #[error("the contract has not been wiped")]
    NotWiped,
    #[error("the contract does not hold that many of the tokens")]
    BalanceTooLow,
    #[error("the recipient does not exist")]
    UnknownRecipient,
    /// A rule every transfer of tokens goes by refused it.
    #[error("the transfer was refused with error {code}")]
    Refused {
        /// The code of the consensus error.
        code: u32,
    },
}

impl ContractNetworkAction {
    /// What about the state of the contract keeps the network from doing this, if anything
    /// does. A recovery also depends on what the contract holds.
    pub fn obstacle(&self, state: &ContractExecutionState) -> Option<ContractActionObstacle> {
        let state = state.v0();
        match self {
            ContractNetworkAction::RecoverTokens { .. } => {
                (!state.wiped).then_some(ContractActionObstacle::NotWiped)
            }
            _ if state.wiped => Some(ContractActionObstacle::Wiped),
            ContractNetworkAction::Freeze => state
                .frozen_by_network
                .then_some(ContractActionObstacle::AlreadyFrozen),
            ContractNetworkAction::Unfreeze => {
                (!state.frozen_by_network).then_some(ContractActionObstacle::NotFrozen)
            }
            ContractNetworkAction::Wipe => None,
        }
    }
}

impl fmt::Display for ContractNetworkAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractNetworkAction::Freeze => f.write_str("freeze"),
            ContractNetworkAction::Unfreeze => f.write_str("unfreeze"),
            ContractNetworkAction::Wipe => f.write_str("wipe"),
            ContractNetworkAction::RecoverTokens { recovery } => write!(
                f,
                "recover {} of token {} to {}",
                recovery.amount, recovery.token_id, recovery.recipient_id
            ),
        }
    }
}
