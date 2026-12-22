#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Bytes32;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

/// What Drive keeps about a contract that has code: which version runs, which one is waiting,
/// and whether the contract may run at all. A contract without it has no code.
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
pub enum ContractExecutionState {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ContractExecutionStateV0),
}

#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ContractExecutionStateV0 {
    /// The version new calls run. None until the first one activates.
    pub active_version: Option<u32>,
    /// The number of the last version deployed. A number is never used twice.
    pub last_version: u32,
    /// The version waiting to activate.
    pub pending: Option<PendingContractVersion>,
    /// The longest notice any activated version promised, which every later one is held to.
    pub notice_ms: u64,
    /// The contract stopped its own code.
    pub frozen_by_contract: bool,
    /// The evonodes stopped its code.
    pub frozen_by_network: bool,
    /// The evonodes ended the contract. Nothing undoes it.
    pub wiped: bool,
    /// The manifest the contract's own code approved as its next version, for a contract whose
    /// policy asks for it.
    pub approved_manifest: Option<Bytes32>,
}

/// A version that waits for the evonodes to have compiled it, and then for its time to come.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct PendingContractVersion {
    pub version: u32,
    pub manifest_hash: Bytes32,
    /// The block time it was deployed at, in milliseconds.
    pub deployed_at_ms: u64,
    /// The block time it activates at. None until enough evonodes are ready.
    pub activates_at_ms: Option<u64>,
}

/// What keeps the code of a contract from running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub enum ContractStop {
    /// Its own code froze it.
    FrozenByContract,
    /// The evonodes froze it.
    FrozenByNetwork,
    /// The evonodes wiped it.
    Wiped,
    /// No version of it activated yet.
    NotActivated,
}

/// Why an identity may not change the code of a contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub enum ContractManagementRefusal {
    /// It does not own the contract.
    NotOwner,
    /// The contract's policy lets nobody replace its code.
    NeverReplaced,
    /// The contract's policy asks for its own approval, which this version does not have.
    NotApprovedByContract,
    /// The evonodes wiped the contract.
    Wiped,
    /// The contract promised its users not to change, to approve changes or to announce them. A
    /// contract update does none of that, so it leaves the document types as they are.
    DocumentTypesPromised,
}

impl fmt::Display for ContractStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ContractStop::FrozenByContract => "frozen by its own code",
            ContractStop::FrozenByNetwork => "frozen by the network",
            ContractStop::Wiped => "wiped",
            ContractStop::NotActivated => "waiting for its first version to activate",
        })
    }
}

impl fmt::Display for ContractManagementRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ContractManagementRefusal::NotOwner => "the signer does not own it",
            ContractManagementRefusal::NeverReplaced => "its policy lets nobody replace it",
            ContractManagementRefusal::NotApprovedByContract => {
                "its policy asks for the contract's own approval, which this version does not have"
            }
            ContractManagementRefusal::Wiped => "the network wiped it",
            ContractManagementRefusal::DocumentTypesPromised => {
                "what it promised about changes covers its document types"
            }
        })
    }
}

impl ContractExecutionState {
    pub fn v0(&self) -> &ContractExecutionStateV0 {
        match self {
            ContractExecutionState::V0(v0) => v0,
        }
    }

    pub fn v0_mut(&mut self) -> &mut ContractExecutionStateV0 {
        match self {
            ContractExecutionState::V0(v0) => v0,
        }
    }

    /// What keeps the contract's code from running, if anything does.
    pub fn stop(&self) -> Option<ContractStop> {
        let state = self.v0();
        if state.wiped {
            Some(ContractStop::Wiped)
        } else if state.frozen_by_network {
            Some(ContractStop::FrozenByNetwork)
        } else if state.frozen_by_contract {
            Some(ContractStop::FrozenByContract)
        } else if state.active_version.is_none() {
            Some(ContractStop::NotActivated)
        } else {
            None
        }
    }
}

impl Default for ContractExecutionState {
    fn default() -> Self {
        ContractExecutionState::V0(ContractExecutionStateV0::default())
    }
}

impl PendingContractVersion {
    /// When the version activates, once enough evonodes reported it ready at `ready_at_ms`: as
    /// long after as it took to get there, within the bounds of the network, and not before the
    /// contract's own notice has passed.
    pub fn activation_time_ms(
        &self,
        ready_at_ms: u64,
        notice_ms: u64,
        min_wait_ms: u64,
        max_wait_ms: u64,
    ) -> Result<u64, ProtocolError> {
        let took_ms = ready_at_ms.saturating_sub(self.deployed_at_ms);
        let wait_ms = took_ms.max(min_wait_ms).min(max_wait_ms);
        let after_wait = ready_at_ms.checked_add(wait_ms);
        let after_notice = self.deployed_at_ms.checked_add(notice_ms);
        after_wait
            .zip(after_notice)
            .map(|(after_wait, after_notice)| after_wait.max(after_notice))
            .ok_or(ProtocolError::Overflow(
                "the activation time of a contract version overflows",
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deployed_at(deployed_at_ms: u64) -> PendingContractVersion {
        PendingContractVersion {
            version: 1,
            manifest_hash: Bytes32::default(),
            deployed_at_ms,
            activates_at_ms: None,
        }
    }

    #[test]
    fn should_wait_as_long_as_the_evonodes_took_within_the_bounds() {
        let pending = deployed_at(1_000);
        for (took_ms, expected_wait_ms) in [
            (30_000, 120_000),
            (120_000, 120_000),
            (600_000, 600_000),
            (3_600_000, 3_600_000),
            (7_200_000, 3_600_000),
        ] {
            let ready_at_ms = 1_000 + took_ms;
            assert_eq!(
                pending
                    .activation_time_ms(ready_at_ms, 0, 120_000, 3_600_000)
                    .expect("should fit"),
                ready_at_ms + expected_wait_ms
            );
        }
    }

    #[test]
    fn should_not_activate_before_the_promised_notice_has_passed() {
        let day_ms = 86_400_000;
        assert_eq!(
            deployed_at(1_000)
                .activation_time_ms(31_000, day_ms, 120_000, 3_600_000)
                .expect("should fit"),
            1_000 + day_ms
        );
    }

    #[test]
    fn should_refuse_a_time_that_overflows() {
        assert!(deployed_at(1_000)
            .activation_time_ms(31_000, u64::MAX, 120_000, 3_600_000)
            .is_err());
    }
}
