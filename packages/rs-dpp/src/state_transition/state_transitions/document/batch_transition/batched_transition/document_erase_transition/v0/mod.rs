mod from_document;
pub mod v0_methods;

use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransitionSplitContent;
use platform_serialization_derive::PlatformSplitContent;

use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::Display;

#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

pub use super::super::document_base_transition::IDENTIFIER_FIELDS;

/// Purges the retained revisions of a document that has already been deleted.
///
/// The transition carries nothing beyond the base: which chunk it removes, and
/// whether it starts or continues an erasure, are decided from the document's
/// committed lifecycle rather than from anything the submitter signs.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Default, Encode, Decode, PartialEq, Display, DecodeUntrusted)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[display("Base: {}", "base")]
#[derive(PlatformSplitContent)]
pub struct DocumentEraseTransitionV0 {
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    #[platform_split(nested)]
    pub base: DocumentBaseTransition,
}
