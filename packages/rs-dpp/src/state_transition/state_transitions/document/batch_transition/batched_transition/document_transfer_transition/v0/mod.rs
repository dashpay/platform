mod from_document;
pub mod v0_methods;

use crate::prelude::Revision;
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransitionSplitContent;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::Display;
use platform_serialization_derive::PlatformSplitContent;

use platform_value::Identifier;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

pub use super::super::document_base_transition::IDENTIFIER_FIELDS;
use crate::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;

mod property_names {
    pub const REVISION: &str = "$revision";

    pub const RECIPIENT_OWNER_ID: &str = "recipientOwnerId";
}

#[derive(Debug, Clone, Default, Encode, Decode, PartialEq, Display, DecodeUntrusted)]
#[cfg_attr(feature = "json-conversion", crate::serialization::json_safe_fields)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(rename_all = "camelCase")
)]
#[display(
    "Base: {}, Revision: {}, Recipient: {:?}",
    "base",
    "revision",
    "recipient_owner_id"
)]
#[derive(PlatformSplitContent)]
pub struct DocumentTransferTransitionV0 {
    #[cfg_attr(feature = "serde-conversion", serde(flatten))]
    #[platform_split(nested)]
    pub base: DocumentBaseTransition,
    #[cfg_attr(feature = "serde-conversion", serde(rename = "$revision"))]
    pub revision: Revision,
    #[cfg_attr(feature = "serde-conversion", serde(rename = "recipientOwnerId"))]
    pub recipient_owner_id: Identifier,
}
