mod from_document;
pub mod v0_methods;

use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransitionSplitContent;
use platform_serialization_derive::PlatformSplitContent;

use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::Display;

use crate::fee::Credits;
use crate::prelude::Revision;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

pub use super::super::document_base_transition::IDENTIFIER_FIELDS;

#[derive(Debug, Clone, Default, Encode, Decode, PartialEq, Display, DecodeUntrusted)]
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[display("Base: {}", "base")]
#[derive(PlatformSplitContent)]
pub struct DocumentPurchaseTransitionV0 {
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    #[platform_split(nested)]
    pub base: DocumentBaseTransition,
    #[cfg_attr(feature = "serde-conversion", serde(rename = "$revision"))]
    pub revision: Revision,
    #[cfg_attr(feature = "serde-conversion", serde(rename = "price"))]
    pub price: Credits,
}
