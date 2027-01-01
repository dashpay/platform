//! What a host's local store does with a data contract it just fetched: the
//! rules the Swift and Kotlin SDKs share when they save one with its tokens.

use dash_sdk::platform::Identifier;
use dpp::platform_value::string_encoding::Encoding;
use serde_json::{Map, Value};

use crate::error::PlatformWalletError;
use crate::WalletResult;

/// The row a host already has under the fetched contract's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredContract {
    /// The stored contract version; 0 when the row records none.
    pub version: u32,
    /// Whether the row was stored for the network the contract was fetched
    /// from. A host store holds one row per contract id, and a system contract
    /// has the same id on every network.
    pub on_this_network: bool,
}

/// What saving a fetched contract does to the stored row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractSaveChange {
    /// The contract was not stored: the host adds its row.
    Added,
    /// The fetched version is newer: the host replaces the stored definition.
    Updated,
    /// The fetched version is the stored one. The host writes the definition
    /// again, which repairs a row an earlier build stored incompletely.
    Unchanged,
    /// The stored version is newer, so the node that answered is behind: the
    /// host keeps its row as it is.
    KeptNewer,
}

impl ContractSaveChange {
    /// The name the hosts know the change by.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
            Self::KeptNewer => "keptNewer",
        }
    }
}

/// What to do with a fetched contract ([`plan_contract_save`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractSavePlan {
    pub change: ContractSaveChange,
    /// The fetched contract's version.
    pub version: u32,
    /// The name to store a new row under when the user gave none. A row that
    /// is already stored keeps its name.
    pub default_name: String,
}

/// Decide what saving `contract_json`, fetched for `contract_id`, does to the
/// host's `stored` row.
///
/// `contract_json` is a contract as the contract fetch returns it.
/// `minimum_version` is the version the caller knows Platform holds, such as
/// that of an update just confirmed; 0 asks for none.
///
/// Refused, so that the host writes nothing: a contract of another id, one
/// with no usable `version`, one older than `minimum_version` (the node that
/// answered is behind; another fetch can succeed), and a row stored for
/// another network, which the save would otherwise take away from it.
pub fn plan_contract_save(
    contract_json: &str,
    contract_id: Identifier,
    stored: Option<StoredContract>,
    minimum_version: u32,
) -> WalletResult<ContractSavePlan> {
    let invalid = |message: String| PlatformWalletError::InvalidParameter(message);
    let Ok(Value::Object(contract)) = serde_json::from_str::<Value>(contract_json) else {
        return Err(invalid("The contract is not a JSON object.".to_string()));
    };

    let id = contract_id.to_string(Encoding::Base58);
    match contract.get("id").and_then(Value::as_str) {
        Some(fetched_id) if fetched_id == id => {}
        Some(fetched_id) => {
            return Err(invalid(format!(
                "The fetch returned contract {fetched_id}, not {id}."
            )))
        }
        None => return Err(invalid(format!("The fetched contract {id} carries no id."))),
    }
    let version = contract
        .get("version")
        .and_then(Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
        .ok_or_else(|| invalid(format!("The fetched contract {id} carries no version.")))?;

    if version < minimum_version {
        return Err(invalid(format!(
            "Platform returned version {version} of contract {id}, older than version \
             {minimum_version}; the stored copy was not changed. Try again later."
        )));
    }

    let change = match stored {
        None => ContractSaveChange::Added,
        Some(stored) if !stored.on_this_network => {
            return Err(invalid(format!(
                "Contract {id} is already stored for another network, and one row is kept per \
                 contract. Remove that copy to store it for this network."
            )))
        }
        Some(stored) if version > stored.version => ContractSaveChange::Updated,
        Some(stored) if version == stored.version => ContractSaveChange::Unchanged,
        Some(_) => ContractSaveChange::KeptNewer,
    };

    Ok(ContractSavePlan {
        change,
        version,
        default_name: default_contract_name(&contract, &id),
    })
}

/// A contract has no name of its own: one that only holds a token is named
/// after the token, one with documents after its first document type (in name
/// order), any other by the start of its id.
fn default_contract_name(contract: &Map<String, Value>, id: &str) -> String {
    let section = |name: &str| contract.get(name).and_then(Value::as_object);
    let documents = section("documentSchemas").or_else(|| section("documents"));
    if let Some(document_type) = documents.and_then(|documents| documents.keys().min()) {
        return format!("Contract with {document_type}");
    }
    let mut tokens = section("tokens").into_iter().flat_map(Map::values);
    if let (Some(token), None) = (tokens.next(), tokens.next()) {
        return match token
            .pointer("/conventions/localizations/en/singularForm")
            .and_then(Value::as_str)
        {
            Some(singular) => format!("{singular} Token Contract"),
            None => "Token Contract".to_string(),
        };
    }
    format!("Contract {}...", id.chars().take(8).collect::<String>())
}

#[cfg(test)]
mod tests;
