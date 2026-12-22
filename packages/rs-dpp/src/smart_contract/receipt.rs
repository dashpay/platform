use super::derived_id;
use super::refusal::ContractRequestRefusal;
use crate::fee::Credits;
use crate::prelude::{BlockHeight, CoreBlockHeight, IdentityNonce, TimestampMillis};
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::smart_contract::ComputationUnits;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::{BinaryData, Bytes32, Identifier};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};
use std::fmt;

const RECEIPT_DOMAIN: &[u8] = b"dash platform contract receipt";

/// What one outer invocation of a contract did. A nested call leaves no receipt of its own.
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
pub enum ContractReceipt {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    V0(ContractReceiptV0),
}

#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct ContractReceiptV0 {
    pub invocation: ContractInvocation,
    /// The version that ran.
    pub version: u32,
    pub method: String,
    pub outcome: ContractCallOutcome,
    /// The computation units it used.
    pub units: ComputationUnits,
    /// What it cost before the receipt itself was stored.
    pub fee: Credits,
    pub block_height: BlockHeight,
    pub block_time_ms: TimestampMillis,
    pub core_block_height: CoreBlockHeight,
    /// The block time it is deleted at. None keeps it until the contract deletes it.
    pub expires_at_ms: Option<TimestampMillis>,
}

/// What started an invocation.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractInvocation {
    /// A transaction of an identity.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    Transaction {
        identity_id: Identifier,
        /// The identity's nonce for the contract, which the transaction used.
        nonce: IdentityNonce,
    },
    /// A scheduled job of the contract.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    Job {
        job_id: Identifier,
        /// Which run of the job this is, from 0.
        run: u64,
        /// Which attempt at this run, from 1.
        attempt: u8,
    },
}

/// How an invocation ended.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractCallOutcome {
    /// Everything it did was kept.
    Succeeded { returned: ReturnedValue },
    /// Nothing it did was kept, and it was paid for.
    Failed { failure: ContractCallFailure },
}

/// What a method returned, or its hash when a receipt cannot hold it.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ReturnedValue {
    Bytes { bytes: BinaryData },
    Hash { length: u32, sha256: Bytes32 },
}

/// Why an invocation failed. The same on every node.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$type", rename_all = "camelCase")
)]
pub enum ContractCallFailure {
    /// It would have used more computation units than it was allowed.
    OutOfUnits,
    /// It would have cost more than its caller agreed to pay.
    OutOfFee,
    /// Its calls nested too deeply.
    StackOverflow,
    /// It asked for more memory than a call may take.
    OutOfMemory,
    /// It panicked, or did something WebAssembly refuses.
    Trapped,
    /// The host refused something it asked for.
    Request { refusal: ContractRequestRefusal },
    /// The contract, or one it called, rejected the call with an error of its own.
    #[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
    Rejected {
        contract_id: Identifier,
        code: u32,
        message: String,
    },
    /// A rule every transaction goes by refused what it asked for.
    Refused {
        /// The code of the consensus error.
        code: u32,
    },
    /// Every rule allowed what it asked for, and Platform could not do it all the same. Only a
    /// scheduled call ends like this: a block leaves out a transaction that would.
    Internal,
}

impl ContractReceipt {
    pub fn v0(&self) -> &ContractReceiptV0 {
        match self {
            ContractReceipt::V0(v0) => v0,
        }
    }

    /// The value the call returned, encoded, if the call succeeded and the receipt holds it.
    pub fn returned_bytes(&self) -> Option<&[u8]> {
        match &self.v0().outcome {
            ContractCallOutcome::Succeeded {
                returned: ReturnedValue::Bytes { bytes },
            } => Some(bytes.as_slice()),
            _ => None,
        }
    }
}

impl ContractInvocation {
    /// The id its receipt is stored under, known before it runs.
    pub fn receipt_id(&self, contract_id: Identifier) -> Identifier {
        match self {
            ContractInvocation::Transaction { identity_id, nonce } => derived_id(
                RECEIPT_DOMAIN,
                &[
                    contract_id.as_slice(),
                    &[0],
                    identity_id.as_slice(),
                    &nonce.to_be_bytes(),
                ],
            ),
            ContractInvocation::Job {
                job_id,
                run,
                attempt,
            } => derived_id(
                RECEIPT_DOMAIN,
                &[
                    contract_id.as_slice(),
                    &[1],
                    job_id.as_slice(),
                    &run.to_be_bytes(),
                    &[*attempt],
                ],
            ),
        }
        .into()
    }
}

impl ReturnedValue {
    /// The value as a receipt holds it: whole when it takes at most `max_bytes`.
    pub fn new(bytes: Vec<u8>, max_bytes: usize) -> Self {
        if bytes.len() <= max_bytes {
            ReturnedValue::Bytes {
                bytes: BinaryData::new(bytes),
            }
        } else {
            ReturnedValue::Hash {
                length: u32::try_from(bytes.len()).unwrap_or(u32::MAX),
                sha256: Bytes32::new(super::module_hash(&bytes)),
            }
        }
    }
}

/// A text a contract wrote, without the power to control the terminal it is printed on.
pub(crate) struct Printable<'a>(pub(crate) &'a str);

impl fmt::Display for Printable<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for character in self.0.chars() {
            if character.is_control() {
                write!(f, "{}", character.escape_default())?;
            } else {
                write!(f, "{character}")?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for ContractCallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractCallFailure::OutOfUnits => f.write_str("it ran out of computation units"),
            ContractCallFailure::OutOfFee => f.write_str("it reached the most it may cost"),
            ContractCallFailure::StackOverflow => f.write_str("its calls nested too deeply"),
            ContractCallFailure::OutOfMemory => f.write_str("it ran out of memory"),
            ContractCallFailure::Internal => f.write_str("Platform could not do what it asked for"),
            ContractCallFailure::Trapped => f.write_str("it trapped"),
            ContractCallFailure::Request { refusal } => {
                write!(f, "one of its requests was refused: {refusal}")
            }
            ContractCallFailure::Rejected {
                contract_id,
                code,
                message,
            } => write!(
                f,
                "contract {contract_id} rejected it ({code}): {}",
                Printable(message)
            ),
            ContractCallFailure::Refused { code } => {
                write!(f, "one of its requests was refused with error {code}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_not_print_control_characters_of_a_contract() {
        let failure = ContractCallFailure::Rejected {
            contract_id: Identifier::new([1; 32]),
            code: 5,
            message: "\u{1b}[2Jwallet's «empty»\n".to_string(),
        };
        assert!(failure
            .to_string()
            .ends_with("rejected it (5): \\u{1b}[2Jwallet's «empty»\\n"));
    }

    #[test]
    fn should_store_each_invocation_under_an_id_of_its_own() {
        let contract_id = Identifier::new([1; 32]);
        let other = Identifier::new([2; 32]);
        let transaction = |identity_id, nonce| {
            ContractInvocation::Transaction { identity_id, nonce }.receipt_id(contract_id)
        };
        let job = |run, attempt| {
            ContractInvocation::Job {
                job_id: other,
                run,
                attempt,
            }
            .receipt_id(contract_id)
        };

        let ids = [
            transaction(other, 0),
            transaction(other, 1),
            transaction(contract_id, 1),
            job(0, 1),
            job(0, 2),
            job(1, 1),
        ];
        for (index, id) in ids.iter().enumerate() {
            assert!(!ids[..index].contains(id));
        }
    }

    #[test]
    fn should_hold_a_short_value_whole_and_a_long_one_as_its_hash() {
        assert_eq!(
            ReturnedValue::new(vec![1, 2], 2),
            ReturnedValue::Bytes {
                bytes: BinaryData::new(vec![1, 2])
            }
        );
        assert!(matches!(
            ReturnedValue::new(vec![1, 2, 3], 2),
            ReturnedValue::Hash { length: 3, .. }
        ));
    }
}
