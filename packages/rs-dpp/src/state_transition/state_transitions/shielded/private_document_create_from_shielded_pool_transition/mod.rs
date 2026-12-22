pub mod accessors;
pub mod methods;
mod state_transition_estimated_fee_validation;
mod state_transition_like;
mod state_transition_validation;
pub mod v0;
pub mod v1;
mod version;

use crate::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v0::{
    PrivateDocumentCreateFromShieldedPoolTransitionV0Signable,
    PrivateDocumentCreateFromShieldedPoolTransitionV0SplitContent,
};
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentCreateFromShieldedPoolTransitionV1;
#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    PrivateDocumentCreateFromShieldedPoolTransitionV1Signable,
    PrivateDocumentCreateFromShieldedPoolTransitionV1SplitContent,
};
use crate::state_transition::StateTransitionFieldTypes;

pub type PrivateDocumentCreateFromShieldedPoolTransitionLatest =
    PrivateDocumentCreateFromShieldedPoolTransitionV0;

use crate::identity::state_transition::OptionallyAssetLockProved;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
#[cfg(feature = "state-transitions")]
use crate::shielded::{
    private_document_create_from_shielded_pool_extra_sighash_data,
    private_document_create_targets_extra_sighash_data, PrivateDocumentCreateTargetSighashData,
};
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize, PlatformSignable,
    PlatformSplitContent,
};
#[cfg(feature = "state-transitions")]
use platform_version::version::PlatformVersion;
use platform_versioning::PlatformVersioned;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

/// Appends entries to a private document type's store, paid from the credit shielded pool
/// (protocol version 15).
///
/// The entries are opaque bytes of the type's `entrySize` that the chain never reads. The fee
/// is paid by an Orchard spend bundle in the credit pool whose value balance is exactly the
/// fee, so no identity signs and nothing names the sender. The target contract, type and every
/// entry are bound into the bundle's sighash, so a relay can not move the payment to other
/// entries.
#[derive(
    Debug,
    Clone,
    Encode,
    Decode,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    PlatformSerialize,
    PlatformSignable,
    PlatformSplitContent,
    PlatformVersioned,
    From,
    PartialEq,
    DecodeUntrusted,
)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(tag = "$formatVersion")
)]
#[cfg_attr(
    all(feature = "json-conversion", feature = "serde-conversion"),
    derive(JsonConvertible)
)]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[platform_serialize(unversioned)] //versioned directly, no need to use platform_version
#[platform_version_path_bounds(
    "dpp.state_transition_serialization_versions.private_document_create_from_shielded_pool_state_transition"
)]
pub enum PrivateDocumentCreateFromShieldedPoolTransition {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "0"))]
    #[platform_split(fields)]
    V0(PrivateDocumentCreateFromShieldedPoolTransitionV0),
    /// Names the stores its entries go to, one or several (protocol version 16).
    #[cfg_attr(feature = "serde-conversion", serde(rename = "1"))]
    #[platform_split(fields)]
    V1(PrivateDocumentCreateFromShieldedPoolTransitionV1),
}

impl OptionallyAssetLockProved for PrivateDocumentCreateFromShieldedPoolTransition {}

#[cfg(feature = "state-transitions")]
impl PrivateDocumentCreateFromShieldedPoolTransition {
    /// What the bundle's binding signature commits to beside the bundle, by this transition's
    /// version: the contract, the type name and every entry for version 0
    /// (`private_document_create_from_shielded_pool_extra_sighash_data`), and every target, each
    /// with its bucket too, for version 1
    /// (`private_document_create_targets_extra_sighash_data`). A builder signs over it and a
    /// node checks the proof against it: the one place that pairs a version with its data.
    pub fn extra_sighash_data(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        match self {
            Self::V0(v0) => private_document_create_from_shielded_pool_extra_sighash_data(
                &v0.data_contract_id.to_buffer(),
                &v0.document_type_name,
                &v0.entries,
                platform_version,
            ),
            Self::V1(v1) => {
                let contract_ids: Vec<[u8; 32]> = v1
                    .targets
                    .iter()
                    .map(|target| target.data_contract_id.to_buffer())
                    .collect();
                let targets: Vec<PrivateDocumentCreateTargetSighashData<'_>> = v1
                    .targets
                    .iter()
                    .zip(&contract_ids)
                    .map(|(target, contract_id)| {
                        (
                            contract_id,
                            target.document_type_name.as_str(),
                            target.bucket,
                            target.entries.as_slice(),
                        )
                    })
                    .collect();
                private_document_create_targets_extra_sighash_data(&targets, platform_version)
            }
        }
    }
}

impl StateTransitionFieldTypes for PrivateDocumentCreateFromShieldedPoolTransition {
    fn signature_property_paths() -> Vec<&'static str> {
        vec![]
    }

    fn identifiers_property_paths() -> Vec<&'static str> {
        vec![]
    }

    fn binary_property_paths() -> Vec<&'static str> {
        vec![]
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
pub(crate) mod json_convertible_tests {
    use super::*;
    use crate::shielded::SerializedAction;
    use platform_value::{BinaryData, Identifier};

    fn fixture_action() -> SerializedAction {
        SerializedAction {
            nullifier: [0x11; 32],
            rk: [0x22; 32],
            cmx: [0x33; 32],
            encrypted_note: vec![0x44; 216],
            cv_net: [0x55; 32],
            spend_auth_sig: [0x66; 64],
        }
    }

    pub(crate) fn fixture() -> PrivateDocumentCreateFromShieldedPoolTransition {
        PrivateDocumentCreateFromShieldedPoolTransition::V0(
            PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                data_contract_id: Identifier::new([0x10; 32]),
                document_type_name: "privateContactRequest".to_string(),
                entries: vec![
                    BinaryData::new(vec![0xab; 24]),
                    BinaryData::new(vec![0xcd; 24]),
                ],
                actions: vec![fixture_action()],
                value_balance: 131_000_007,
                anchor: [0x77; 32],
                proof: vec![0x88; 192],
                binding_signature: [0x99; 64],
            },
        )
    }

    #[test]
    fn should_round_trip_through_json() {
        use crate::serialization::JsonConvertible;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        assert_eq!(json["$formatVersion"], "0");
        assert_eq!(json["documentTypeName"], "privateContactRequest");
        assert_eq!(json["valueBalance"], 131_000_007);
        // Entries are base64 strings in JSON, as every other byte field is.
        assert!(json["entries"][0].is_string(), "{json}");
        let recovered =
            PrivateDocumentCreateFromShieldedPoolTransition::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    pub(crate) fn fixture_in_bucket() -> PrivateDocumentCreateFromShieldedPoolTransition {
        PrivateDocumentCreateFromShieldedPoolTransition::V1(
            PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                targets: vec![
                    PrivateDocumentEntriesTarget {
                        data_contract_id: Identifier::new([0x10; 32]),
                        document_type_name: "privateContactRequest".to_string(),
                        bucket: 9,
                        entries: vec![
                            BinaryData::new(vec![0xab; 24]),
                            BinaryData::new(vec![0xcd; 24]),
                        ],
                    },
                    PrivateDocumentEntriesTarget {
                        data_contract_id: Identifier::new([0x20; 32]),
                        document_type_name: "keyExchange".to_string(),
                        bucket: 0,
                        entries: vec![BinaryData::new(vec![0xef; 48])],
                    },
                ],
                actions: vec![fixture_action()],
                value_balance: 131_000_007,
                anchor: [0x77; 32],
                proof: vec![0x88; 192],
                binding_signature: [0x99; 64],
            },
        )
    }

    #[test]
    fn should_round_trip_version_1_through_json() {
        use crate::serialization::JsonConvertible;
        let original = fixture_in_bucket();
        let json = original.to_json().expect("to_json");
        assert_eq!(json["$formatVersion"], "1");
        assert_eq!(json["targets"][0]["bucket"], 9);
        assert_eq!(
            json["targets"][0]["documentTypeName"],
            "privateContactRequest"
        );
        assert_eq!(json["targets"][1]["documentTypeName"], "keyExchange");
        // Entries are base64 strings in JSON, in every target.
        assert!(json["targets"][1]["entries"][0].is_string(), "{json}");
        let recovered =
            PrivateDocumentCreateFromShieldedPoolTransition::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn should_round_trip_through_a_value() {
        use crate::serialization::ValueConvertible;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        let recovered = PrivateDocumentCreateFromShieldedPoolTransition::from_object(value)
            .expect("from_object");
        assert_eq!(original, recovered);
    }
}
