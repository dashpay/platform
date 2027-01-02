//! What a predicate is asked and may answer.
//!
//! A predicate is an exported function that decides whether a write to a document of its own
//! contract may happen, after every native check passed. It reads and never writes.

use crate::context::Block;
use crate::value::Document;
use crate::Id;
use alloc::string::String;
use bincode::{Decode, DecodeUntrusted, Encode};

/// The document actions a predicate can be bound to.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode, DecodeUntrusted,
)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum DocumentAction {
    /// A document is created.
    Create,
    /// A document is replaced.
    Replace,
    /// A document is deleted.
    Delete,
    /// A document changes hands without a payment.
    Transfer,
    /// A document's price is set.
    UpdatePrice,
    /// A document is bought.
    Purchase,
}

/// The write a predicate decides on.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub struct PredicateInput {
    /// The document type.
    pub document_type: String,
    /// The action.
    pub action: DocumentAction,
    /// The identity that signed the write.
    pub signer: Id,
    /// The document as it is stored, before this write. Absent for a create.
    pub old: Option<Document>,
    /// The document as it would be stored. Absent for a delete.
    pub new: Option<Document>,
    /// The block.
    pub block: Block,
}

/// What a predicate answers.
#[derive(Clone, Debug, PartialEq, Eq, Encode, DecodeUntrusted)]
pub enum PredicateOutput {
    /// The write may happen.
    Allow,
    /// The write is refused.
    Deny {
        /// The contract's own error code.
        code: u32,
        /// Why, for people.
        message: String,
    },
}
