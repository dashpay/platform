#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use dashvm_abi::manifest::Manifest;
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

/// One version of a contract's code, as Drive keeps it forever.
#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    From,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[platform_serialize(unversioned)]
pub enum ContractVersion {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ContractVersionV0),
}

#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ContractVersionV0 {
    pub manifest: Manifest,
    /// The block time it was deployed at, in milliseconds.
    pub deployed_at_ms: u64,
    /// The block time it activated at. None while it waits, and forever when it was replaced or
    /// cancelled before.
    pub activated_at_ms: Option<u64>,
    /// Its owner warns against using it.
    pub deprecated: bool,
    /// The block time from which it can no longer be called.
    pub unsupported_from_ms: Option<u64>,
}

/// What a contract's owner says about one of its versions.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub enum ContractVersionStatus {
    /// It still runs, and its owner warns against using it.
    Deprecated,
    /// It can no longer be called, once the notice the contract promised has passed.
    Unsupported,
}

impl ContractVersion {
    pub fn v0(&self) -> &ContractVersionV0 {
        match self {
            ContractVersion::V0(v0) => v0,
        }
    }

    pub fn v0_mut(&mut self) -> &mut ContractVersionV0 {
        match self {
            ContractVersion::V0(v0) => v0,
        }
    }

    pub fn manifest(&self) -> &Manifest {
        &self.v0().manifest
    }

    /// Whether the version can be called in a block of this time.
    pub fn is_callable_at(&self, time_ms: u64) -> bool {
        let version = self.v0();
        version.activated_at_ms.is_some()
            && version
                .unsupported_from_ms
                .is_none_or(|unsupported_from_ms| time_ms < unsupported_from_ms)
    }
}

impl fmt::Display for ContractVersionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ContractVersionStatus::Deprecated => "deprecated",
            ContractVersionStatus::Unsupported => "unsupported",
        })
    }
}
