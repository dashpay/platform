use super::derived_id;
use crate::prelude::TimestampMillis;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
use crate::serialization::PlatformSerializable;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::{Bytes32, Identifier};
use platform_version::version::system_limits::smart_contracts::SmartContractPollLimits;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

const POLL_DOMAIN: &[u8] = b"dash platform contract poll";

/// What the evonodes vote on about a contract. One evonode that is not banned has one vote.
///
/// Append only: the serialized subject is part of the poll's id.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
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
    serde(tag = "$type", rename_all = "camelCase")
)]
#[platform_serialize(unversioned)]
pub enum ContractPollSubject {
    /// Whether the voter's node has compiled this version and is ready to run it.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    VersionReady {
        version: u32,
        manifest_hash: Bytes32,
    },
}

/// An open poll about a contract, as Drive keeps it. A poll that closed is deleted.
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
pub enum ContractPoll {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ContractPollV0),
}

#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ContractPollV0 {
    pub contract_id: Identifier,
    pub subject: ContractPollSubject,
    pub opened_at_ms: TimestampMillis,
    /// The block time it closes at without a decision. None for a poll that stays open until it
    /// is decided.
    pub closes_at_ms: Option<TimestampMillis>,
    /// The votes in favour, of evonodes that may have left or been banned since.
    pub in_favour: u32,
}

/// One evonode's vote in a poll about a contract, as Drive keeps it.
#[derive(
    Debug,
    Clone,
    Copy,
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
#[platform_serialize(unversioned)]
pub enum StoredContractVote {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(StoredContractVoteV0),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct StoredContractVoteV0 {
    pub in_favour: bool,
    /// How many times the evonode has voted in this poll.
    pub changes: u16,
}

impl ContractPollSubject {
    /// The id of the poll about this subject.
    pub fn poll_id(&self, contract_id: Identifier) -> Result<Identifier, ProtocolError> {
        let subject = self.serialize_to_bytes()?;
        Ok(derived_id(POLL_DOMAIN, &[contract_id.as_slice(), &subject]).into())
    }
}

/// The least votes in favour that make a version ready among `evonodes`, or `None` when nothing
/// can.
pub fn votes_to_be_ready(evonodes: u32, limits: &SmartContractPollLimits) -> Option<u32> {
    let required = (u64::from(evonodes) * u64::from(limits.ready_share_numerator))
        .div_ceil(u64::from(limits.ready_share_denominator).max(1));
    u32::try_from(required).ok().filter(|votes| *votes > 0)
}

impl ContractPoll {
    pub fn v0(&self) -> &ContractPollV0 {
        match self {
            ContractPoll::V0(v0) => v0,
        }
    }

    pub fn v0_mut(&mut self) -> &mut ContractPollV0 {
        match self {
            ContractPoll::V0(v0) => v0,
        }
    }

    /// Whether its time has not run out.
    pub fn takes_votes_at(&self, time_ms: TimestampMillis) -> bool {
        let is_over = |closes_at_ms| closes_at_ms <= time_ms;
        !self.v0().closes_at_ms.is_some_and(is_over)
    }
}

impl StoredContractVote {
    pub fn new(in_favour: bool, changes: u16) -> Self {
        StoredContractVote::V0(StoredContractVoteV0 { in_favour, changes })
    }

    pub fn in_favour(&self) -> bool {
        match self {
            StoredContractVote::V0(v0) => v0.in_favour,
        }
    }

    pub fn changes(&self) -> u16 {
        match self {
            StoredContractVote::V0(v0) => v0.changes,
        }
    }
}

impl fmt::Display for ContractPollSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractPollSubject::VersionReady { version, .. } => {
                write!(f, "version {version} is ready")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_version::version::PlatformVersion;
    use std::collections::BTreeSet;

    fn limits() -> SmartContractPollLimits {
        PlatformVersion::latest()
            .system_limits
            .smart_contracts
            .expect("should have the limits of smart contracts")
            .polls
    }

    #[test]
    fn should_need_four_fifths_of_the_evonodes_for_a_version() {
        let required = |evonodes| votes_to_be_ready(evonodes, &limits());
        assert_eq!(required(0), None);
        assert_eq!(required(1), Some(1));
        assert_eq!(required(5), Some(4));
        assert_eq!(required(6), Some(5));
        assert_eq!(required(400), Some(320));
    }

    #[test]
    fn should_give_each_version_a_poll_of_its_own() {
        let id = |contract, version, manifest| {
            ContractPollSubject::VersionReady {
                version,
                manifest_hash: Bytes32::new([manifest; 32]),
            }
            .poll_id(Identifier::new([contract; 32]))
            .expect("should hash")
        };
        let ids = [id(1, 1, 1), id(1, 1, 2), id(1, 2, 1), id(2, 1, 1)];
        assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len());
    }
}
