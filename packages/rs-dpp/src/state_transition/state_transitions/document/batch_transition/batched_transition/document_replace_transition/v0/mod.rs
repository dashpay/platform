mod from_document;
pub mod v0_methods;

use crate::prelude::{BlockHeight, CoreBlockHeight, Revision, TimestampMillis};
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransitionSplitContent;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::Display;
use platform_serialization_derive::PlatformSplitContent;

use platform_value::{Identifier, Value};
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

use crate::block::block_info::BlockInfo;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::methods::DocumentTypeBasicMethods;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::document::{Document, DocumentV0};
use crate::{document, ProtocolError};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

pub use super::super::document_base_transition::IDENTIFIER_FIELDS;
use crate::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;

mod property_names {
    pub const REVISION: &str = "$revision";
}

#[derive(Debug, Clone, Default, Encode, Decode, PartialEq, Display, DecodeUntrusted)]
// Auto-injects `json_safe_u64` on `revision: Revision` (= u64).
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
// `Deserialize` is implemented manually below — see comments. Same
// catchall-vs-base-flatten conflict as `DocumentCreateTransitionV0`.
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize),
    serde(rename_all = "camelCase")
)]
#[display("Base: {}, Revision: {}, Data: {:?}", "base", "revision", "data")]
#[derive(PlatformSplitContent)]
pub struct DocumentReplaceTransitionV0 {
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    #[platform_split(nested)]
    pub base: DocumentBaseTransition,
    #[cfg_attr(feature = "serde-conversion", serde(rename = "$revision"))]
    pub revision: Revision,
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    pub data: BTreeMap<String, Value>,
}

// Manual `Deserialize` impl — see the equivalent on
// `DocumentCreateTransitionV0` for rationale and the `BASE_FIELD_NAMES`
// maintenance warning.
#[cfg(feature = "serde-conversion")]
impl<'de> Deserialize<'de> for DocumentReplaceTransitionV0 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error;

        const BASE_FIELD_NAMES: &[&str] = &[
            "$baseFormatVersion",
            "$id",
            "$identityContractNonce",
            "$type",
            "$dataContractId",
            "$tokenPaymentInfo",
            "$actionFeeAgreement",
        ];

        let mut map: BTreeMap<String, Value> = BTreeMap::deserialize(deserializer)?;

        let mut base_pairs: Vec<(Value, Value)> = Vec::with_capacity(BASE_FIELD_NAMES.len());
        for key in BASE_FIELD_NAMES {
            if let Some(value) = map.remove(*key) {
                base_pairs.push((Value::Text((*key).to_string()), value));
            }
        }
        let base = platform_value::from_value::<DocumentBaseTransition>(Value::Map(base_pairs))
            .map_err(D::Error::custom)?;

        let revision_value = map
            .remove("$revision")
            .ok_or_else(|| D::Error::missing_field("$revision"))?;
        // `json_safe_u64` stringifies u64 values above `MAX_SAFE_INTEGER` in
        // JSON HR — accept both numeric and string forms here so the manual
        // Deserialize doesn't reject large revisions.
        let revision: Revision = match revision_value {
            Value::Text(s) => s
                .parse()
                .map_err(|e| D::Error::custom(format!("invalid u64 string in $revision: {e}")))?,
            other => platform_value::from_value(other).map_err(D::Error::custom)?,
        };

        Ok(DocumentReplaceTransitionV0 {
            base,
            revision,
            data: map,
        })
    }
}

/// document from replace transition v0
pub trait DocumentFromReplaceTransitionV0 {
    /// Attempts to create a new `Document` from the given `DocumentReplaceTransitionV0` reference. This operation is typically used to replace or update an existing document with new information.
    ///
    /// # Arguments
    ///
    /// * `value` - A reference to the `DocumentReplaceTransitionV0` containing the new information for the document.
    /// * `owner_id` - The `Identifier` of the document's owner.
    /// * `created_at` - An optional timestamp representing when the original document was created. This is preserved during replacement.
    /// * `created_at_block_height` - An optional height of the block at which the original document was created. This is preserved during replacement.
    /// * `created_at_core_block_height` - An optional core block height at which the original document was created. This is preserved during replacement.
    /// * `block_info` - Information about the current block at the time of this replace transition.
    /// * `document_type` - A reference to the `DocumentTypeRef` indicating the type of the document being replaced.
    /// * `platform_version` - A reference to the `PlatformVersion` indicating the version of the platform under which the document is being replaced.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>` - On successful replacement, returns a new `Document` object populated with the provided data. Returns a `ProtocolError` if the replacement fails due to validation errors or other issues.
    ///
    /// # Errors
    ///
    /// This function may return a `ProtocolError` if validation fails, required fields are missing, or if there are mismatches between field types and the schema defined in the data contract.
    #[allow(clippy::too_many_arguments)]
    fn try_from_replace_transition_v0(
        value: &DocumentReplaceTransitionV0,
        owner_id: Identifier,
        created_at: Option<TimestampMillis>,
        created_at_block_height: Option<BlockHeight>,
        created_at_core_block_height: Option<CoreBlockHeight>,
        transferred_at: Option<TimestampMillis>,
        transferred_at_block_height: Option<BlockHeight>,
        transferred_at_core_block_height: Option<CoreBlockHeight>,
        creator_id: Option<Identifier>,
        block_info: &BlockInfo,
        document_type: &DocumentTypeRef,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
    /// Attempts to create a new `Document` from the given `DocumentReplaceTransitionV0` instance. This function is similar to `try_from_replace_transition_v0` but consumes the `DocumentReplaceTransitionV0` instance, making it suitable for scenarios where the transition is owned and should not be reused after document creation.
    ///
    /// # Arguments
    ///
    /// * `value` - An owned `DocumentReplaceTransitionV0` instance containing the new information for the document.
    /// * `owner_id` - The `Identifier` of the document's owner.
    /// * `created_at` - An optional timestamp representing when the original document was created. This is preserved during replacement.
    /// * `created_at_block_height` - An optional height of the block at which the original document was created. This is preserved during replacement.
    /// * `created_at_core_block_height` - An optional core block height at which the original document was created. This is preserved during replacement.
    /// * `block_info` - Information about the current block at the time of this replace transition.
    /// * `document_type` - A reference to the `DocumentTypeRef` indicating the type of the document being replaced.
    /// * `platform_version` - A reference to the `PlatformVersion` indicating the version of the platform under which the document is being replaced.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>` - On successful replacement, returns a new `Document` object populated with the provided data. Returns a `ProtocolError` if the replacement fails due to validation errors or other issues.
    ///
    /// # Errors
    ///
    /// This function may return a `ProtocolError` for the same reasons as `try_from_replace_transition_v0`, including validation failures, missing required fields, or schema mismatches.
    #[allow(clippy::too_many_arguments)]
    fn try_from_owned_replace_transition_v0(
        value: DocumentReplaceTransitionV0,
        owner_id: Identifier,
        created_at: Option<TimestampMillis>,
        created_at_block_height: Option<BlockHeight>,
        created_at_core_block_height: Option<CoreBlockHeight>,
        transferred_at: Option<TimestampMillis>,
        transferred_at_block_height: Option<BlockHeight>,
        transferred_at_core_block_height: Option<CoreBlockHeight>,
        creator_id: Option<Identifier>,
        block_info: &BlockInfo,
        document_type: &DocumentTypeRef,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

impl DocumentFromReplaceTransitionV0 for Document {
    fn try_from_replace_transition_v0(
        value: &DocumentReplaceTransitionV0,
        owner_id: Identifier,
        created_at: Option<TimestampMillis>,
        created_at_block_height: Option<BlockHeight>,
        created_at_core_block_height: Option<CoreBlockHeight>,
        transferred_at: Option<TimestampMillis>,
        transferred_at_block_height: Option<BlockHeight>,
        transferred_at_core_block_height: Option<CoreBlockHeight>,
        creator_id: Option<Identifier>,
        block_info: &BlockInfo,
        document_type: &DocumentTypeRef,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DocumentReplaceTransitionV0 {
            base,
            revision,
            data,
        } = value;

        // The document the platform stores holds every generated property the transition
        // left out, generated on arrival. Inert before protocol version 14: the
        // `fill_generated_properties` slot is `None` there and leaves the data as it is.
        let mut data = data.clone();
        // In place, inert before protocol version 16: generations `None` and 0 never return
        // a refusal. Generation 1 refuses to fill a document whose left-out values pass
        // `max_document_generated_bytes`: the platform stores no such document.
        if let Some(refusal) =
            document_type.fill_generated_properties(&mut data, platform_version)?
        {
            return Err(ProtocolError::ConsensusError(Box::new(refusal)));
        }

        let id = base.id();

        let requires_updated_at = document_type
            .required_fields()
            .contains(document::property_names::UPDATED_AT);

        let requires_updated_at_block_height = document_type
            .required_fields()
            .contains(document::property_names::UPDATED_AT_BLOCK_HEIGHT);

        let requires_updated_at_core_block_height = document_type
            .required_fields()
            .contains(document::property_names::UPDATED_AT_CORE_BLOCK_HEIGHT);

        let updated_at = if requires_updated_at {
            Some(block_info.time_ms)
        } else {
            None
        };

        let updated_at_block_height = if requires_updated_at_block_height {
            Some(block_info.height)
        } else {
            None
        };

        let updated_at_core_block_height = if requires_updated_at_core_block_height {
            Some(block_info.core_height)
        } else {
            None
        };

        match platform_version
            .dpp
            .document_versions
            .document_structure_version
        {
            0 => Ok(DocumentV0 {
                contract_version: None,
                id,
                owner_id,
                properties: data,
                revision: Some(*revision),
                created_at,
                updated_at,
                transferred_at,
                created_at_block_height,
                updated_at_block_height,
                transferred_at_block_height,
                created_at_core_block_height,
                updated_at_core_block_height,
                transferred_at_core_block_height,
                creator_id,
                moderated_at: None,
                moderated_by: None,
                editor_id: None,
            }
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "Document::try_from_replace_transition".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    fn try_from_owned_replace_transition_v0(
        value: DocumentReplaceTransitionV0,
        owner_id: Identifier,
        created_at: Option<TimestampMillis>,
        created_at_block_height: Option<BlockHeight>,
        created_at_core_block_height: Option<CoreBlockHeight>,
        transferred_at: Option<TimestampMillis>,
        transferred_at_block_height: Option<BlockHeight>,
        transferred_at_core_block_height: Option<CoreBlockHeight>,
        creator_id: Option<Identifier>,
        block_info: &BlockInfo,
        document_type: &DocumentTypeRef,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DocumentReplaceTransitionV0 {
            base,
            revision,
            mut data,
        } = value;

        // The document the platform stores holds every generated property the transition
        // left out, generated on arrival. Inert before protocol version 14: the
        // `fill_generated_properties` slot is `None` there and leaves the data as it is.
        // In place, inert before protocol version 16: generations `None` and 0 never return
        // a refusal. Generation 1 refuses to fill a document whose left-out values pass
        // `max_document_generated_bytes`: the platform stores no such document.
        if let Some(refusal) =
            document_type.fill_generated_properties(&mut data, platform_version)?
        {
            return Err(ProtocolError::ConsensusError(Box::new(refusal)));
        }

        let id = base.id();

        let requires_updated_at = document_type
            .required_fields()
            .contains(document::property_names::UPDATED_AT);

        let requires_updated_at_block_height = document_type
            .required_fields()
            .contains(document::property_names::UPDATED_AT_BLOCK_HEIGHT);

        let requires_updated_at_core_block_height = document_type
            .required_fields()
            .contains(document::property_names::UPDATED_AT_CORE_BLOCK_HEIGHT);

        let updated_at = if requires_updated_at {
            Some(block_info.time_ms)
        } else {
            None
        };

        let updated_at_block_height = if requires_updated_at_block_height {
            Some(block_info.height)
        } else {
            None
        };

        let updated_at_core_block_height = if requires_updated_at_core_block_height {
            Some(block_info.core_height)
        } else {
            None
        };
        match platform_version
            .dpp
            .document_versions
            .document_structure_version
        {
            0 => Ok(DocumentV0 {
                contract_version: None,
                id,
                owner_id,
                properties: data,
                revision: Some(revision),
                created_at,
                updated_at,
                transferred_at,
                created_at_block_height,
                updated_at_block_height,
                transferred_at_block_height,
                created_at_core_block_height,
                updated_at_core_block_height,
                transferred_at_core_block_height,
                creator_id,
                moderated_at: None,
                moderated_by: None,
                editor_id: None,
            }
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "Document::try_from_replace_transition".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
