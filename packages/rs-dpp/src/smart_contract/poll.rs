use super::derived_id;
use super::network_action::{ContractActionObstacle, ContractNetworkAction};
use crate::prelude::{IdentityNonce, TimestampMillis};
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
    /// Whether the network should act against the contract.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    NetworkAction {
        /// Who proposed it, and with which nonce for the contract, so the same action can be
        /// proposed again.
        proposer_id: Identifier,
        nonce: IdentityNonce,
        action: ContractNetworkAction,
    },
}

/// Which share of the evonodes decides a poll. Polls of one kind are counted together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub enum ContractPollKind {
    VersionReady,
    NetworkAction,
}

/// A poll about a contract, as Drive keeps it.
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
    /// The block time it closes at without a decision. None for a poll that stays open.
    pub closes_at_ms: Option<TimestampMillis>,
    /// The votes in favour, of evonodes that may have left or been banned since.
    pub in_favour: u32,
    pub outcome: ContractPollOutcome,
}

/// How a poll ended.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractPollOutcome {
    Open,
    /// Enough evonodes were in favour and what they decided was done.
    Applied,
    /// Enough evonodes were in favour, but what they decided was no longer possible.
    NotApplicable {
        obstacle: ContractActionObstacle,
    },
    /// Its time ran out.
    Expired,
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

    pub fn kind(&self) -> ContractPollKind {
        match self {
            ContractPollSubject::VersionReady { .. } => ContractPollKind::VersionReady,
            ContractPollSubject::NetworkAction { .. } => ContractPollKind::NetworkAction,
        }
    }
}

impl ContractPollKind {
    /// The least votes in favour that decide a poll among `evonodes`, or `None` when nothing
    /// can: a version is ready with at least its share of them, an action needs more than its
    /// share.
    pub fn required_votes(&self, evonodes: u32, limits: &SmartContractPollLimits) -> Option<u32> {
        if evonodes == 0 {
            return None;
        }
        let evonodes = u64::from(evonodes);
        let required = match self {
            ContractPollKind::VersionReady => (evonodes * u64::from(limits.ready_share_numerator))
                .div_ceil(u64::from(limits.ready_share_denominator).max(1)),
            ContractPollKind::NetworkAction => {
                evonodes * u64::from(limits.action_share_numerator)
                    / u64::from(limits.action_share_denominator).max(1)
                    + 1
            }
        };
        u32::try_from(required).ok()
    }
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

    pub fn is_open(&self) -> bool {
        self.v0().outcome == ContractPollOutcome::Open
    }

    /// Whether it is open and its time has not run out.
    pub fn takes_votes_at(&self, time_ms: TimestampMillis) -> bool {
        let is_over = |closes_at_ms| closes_at_ms <= time_ms;
        self.is_open() && !self.v0().closes_at_ms.is_some_and(is_over)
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
            ContractPollSubject::NetworkAction {
                proposer_id,
                action,
                ..
            } => {
                write!(f, "{action}, as {proposer_id} proposed")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_version::version::PlatformVersion;

    fn limits() -> SmartContractPollLimits {
        PlatformVersion::latest()
            .system_limits
            .smart_contracts
            .expect("should have the limits of smart contracts")
            .polls
    }

    #[test]
    fn should_need_four_fifths_of_the_evonodes_for_a_version() {
        let required =
            |evonodes| ContractPollKind::VersionReady.required_votes(evonodes, &limits());
        assert_eq!(required(0), None);
        assert_eq!(required(1), Some(1));
        assert_eq!(required(5), Some(4));
        assert_eq!(required(6), Some(5));
        assert_eq!(required(400), Some(320));
    }

    #[test]
    fn should_need_more_than_two_thirds_of_the_evonodes_for_an_action() {
        let required =
            |evonodes| ContractPollKind::NetworkAction.required_votes(evonodes, &limits());
        assert_eq!(required(0), None);
        assert_eq!(required(1), Some(1));
        assert_eq!(required(3), Some(3));
        assert_eq!(required(300), Some(201));
        assert_eq!(required(400), Some(267));
        assert_eq!(required(1_000), Some(667));
    }

    #[test]
    fn should_give_each_proposal_and_each_version_a_poll_of_its_own() {
        let contract_id = Identifier::new([1; 32]);
        let id = |subject: ContractPollSubject| subject.poll_id(contract_id).expect("should hash");
        let freeze = |nonce| {
            id(ContractPollSubject::NetworkAction {
                proposer_id: Identifier::new([9; 32]),
                nonce,
                action: ContractNetworkAction::Freeze,
            })
        };
        let ready = |version| {
            id(ContractPollSubject::VersionReady {
                version,
                manifest_hash: Bytes32::default(),
            })
        };

        assert_ne!(freeze(1), freeze(2));
        assert_ne!(ready(1), ready(2));
        assert_ne!(freeze(1), ready(1));
    }
}
