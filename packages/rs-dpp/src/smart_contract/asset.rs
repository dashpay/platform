#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use bincode::{Decode, DecodeUntrusted, Encode};
use dashvm_abi::context::{Amount, Asset};
use platform_value::Identifier;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

/// The most a contract can hold of one asset: what the trees that sum it can count.
pub const MAX_AMOUNT: u64 = i64::MAX as u64;

/// Whether this much of an asset can be moved at once.
pub fn is_valid_amount(amount: u64) -> bool {
    (1..=MAX_AMOUNT).contains(&amount)
}

/// Something of value a contract can hold.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode, DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractAsset {
    /// Platform credits.
    Credits,
    /// A token.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    Token { token_id: Identifier },
}

/// An amount of an asset.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ContractAmount {
    /// What is moved.
    pub asset: ContractAsset,
    /// How much of it.
    pub amount: u64,
}

/// A right the signer of a call delegates to the contract it calls. Nothing else of the
/// signer's authority is delegated.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractRight {
    /// The contract may move up to this much of an asset from the signer to itself.
    Pull { amount: ContractAmount },
}

impl fmt::Display for ContractAsset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractAsset::Credits => f.write_str("credits"),
            ContractAsset::Token { token_id } => write!(f, "token {token_id}"),
        }
    }
}

impl From<ContractAsset> for Asset {
    fn from(asset: ContractAsset) -> Self {
        match asset {
            ContractAsset::Credits => Asset::Credits,
            ContractAsset::Token { token_id } => Asset::Token(token_id.to_buffer()),
        }
    }
}

impl From<ContractAmount> for Amount {
    fn from(ContractAmount { asset, amount }: ContractAmount) -> Self {
        Amount {
            asset: asset.into(),
            amount,
        }
    }
}
