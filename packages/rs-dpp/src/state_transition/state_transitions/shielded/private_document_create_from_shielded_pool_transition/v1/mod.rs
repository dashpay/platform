mod state_transition_like;
mod state_transition_validation;
pub use state_transition_validation::validate_private_document_create_targets;
mod types;
pub(super) mod v1_methods;
mod version;

use crate::prelude::Identifier;
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
use crate::shielded::{SerializedAction, SerializedActionSplitContent};
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize, PlatformSignable,
    PlatformSplitContent,
};
use platform_value::BinaryData;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// The entries a private document create of version 1 appends to one store: a bucket of a
/// private document type of a contract. A transition names from one to
/// `max_private_document_targets_per_transition` of them, each a different store.
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[derive(Debug, Clone, Encode, Decode, PartialEq, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
pub struct PrivateDocumentEntriesTarget {
    /// The contract that defines the private document type.
    pub data_contract_id: Identifier,
    /// The private document type the entries are appended to.
    pub document_type_name: String,
    /// The bucket of the type the entries are appended to, from 0 to one below the type's
    /// `buckets`.
    pub bucket: u16,
    /// The entries, appended in this order. Each takes exactly the type's `entrySize`.
    pub entries: Vec<BinaryData>,
}

impl PrivateDocumentEntriesTarget {
    /// What the fee of the transition takes of this target
    /// (`compute_private_document_create_targets_fee`): how many entries it appends, and the
    /// size of its first one, which basic structure holds every entry of the target to and the
    /// transform holds to its type's `entrySize`. The one reading of a target's size: the
    /// builder prices a transition with it and a node checks the fee paid with it.
    pub fn fee_input(&self) -> (usize, u32) {
        (
            self.entries.len(),
            // Basic structure caps an entry at a u32 size.
            self.entries
                .first()
                .map_or(0, |entry| entry.len().min(u32::MAX as usize) as u32),
        )
    }
}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for PrivateDocumentEntriesTarget {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for PrivateDocumentEntriesTarget {}

/// Entries appended to one or more stores of private document types, paid from the credit
/// shielded pool by one bundle, version 1 (protocol version 16).
///
/// Version 0 appends to the one store of one type. Version 1 names its targets: each is a
/// bucket of a private type of a contract (a private type may spread its entries over several
/// stores, `private.buckets`, and a reader downloads only the buckets it needs), and one
/// transition may append to several of them, of the same contract or of different ones, so
/// that what belongs together is paid for with one proof and one bundle and lands in one
/// block or not at all. Every target, in order, with its contract, type name, bucket and
/// every entry, is committed into the Orchard binding sighash
/// (`private_document_create_targets_extra_sighash_data`), so the payment can be moved
/// neither to other entries nor to another store.
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[derive(
    Debug,
    Clone,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PlatformSignable,
    PlatformSplitContent,
    PartialEq,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[platform_serialize(unversioned)]
pub struct PrivateDocumentCreateFromShieldedPoolTransitionV1 {
    /// The stores the transition appends to, each with its entries, appended in this order.
    /// No two name the same contract, type and bucket.
    pub targets: Vec<PrivateDocumentEntriesTarget>,
    /// Orchard actions (spend-output pairs) of the credit pool bundle that pays the fee.
    #[platform_split(into = "Vec<SerializedActionSplitContent>")]
    pub actions: Vec<SerializedAction>,
    /// Credits leaving the credit pool, the bundle's value balance: exactly the fee
    /// (`compute_private_document_create_targets_fee`, and the archive fee where one is
    /// charged).
    pub value_balance: u64,
    /// Sinsemilla root of the note commitment tree the bundle was built against.
    pub anchor: [u8; 32],
    /// Halo 2 proof of the bundle.
    #[platform_split(witness)]
    pub proof: Vec<u8>,
    /// RedPallas binding signature of the bundle.
    #[cfg_attr(
        all(feature = "serde-conversion", not(feature = "json-conversion")),
        serde(with = "crate::serialization::serde_bytes")
    )]
    #[platform_split(witness)]
    pub binding_signature: [u8; 64],
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};

    #[test]
    fn should_round_trip_through_platform_serialization() {
        let transition = PrivateDocumentCreateFromShieldedPoolTransitionV1 {
            targets: vec![
                PrivateDocumentEntriesTarget {
                    data_contract_id: Identifier::from([7u8; 32]),
                    document_type_name: "keyExchange".to_string(),
                    bucket: 11,
                    entries: vec![BinaryData::new(vec![1u8; 1371])],
                },
                PrivateDocumentEntriesTarget {
                    data_contract_id: Identifier::from([8u8; 32]),
                    document_type_name: "privateContactRequest".to_string(),
                    bucket: 0,
                    entries: vec![
                        BinaryData::new(vec![1u8; 585]),
                        BinaryData::new(vec![2u8; 585]),
                    ],
                },
            ],
            actions: vec![SerializedAction {
                nullifier: [1u8; 32],
                rk: [2u8; 32],
                cmx: [3u8; 32],
                encrypted_note: vec![4u8; 216],
                cv_net: [5u8; 32],
                spend_auth_sig: [6u8; 64],
            }],
            value_balance: 1000u64,
            anchor: [7u8; 32],
            proof: vec![8u8; 100],
            binding_signature: [9u8; 64],
        };
        let serialized = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        let deserialized =
            PrivateDocumentCreateFromShieldedPoolTransitionV1::deserialize_from_bytes_untrusted(
                serialized.as_slice(),
            )
            .expect("expected to deserialize");
        assert_eq!(transition, deserialized);
    }
}
