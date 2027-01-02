//! Predicates: code that decides whether a document may be written.
//!
//! A predicate guards the writes of users, which go to Platform without calling the contract.
//! It runs after every rule of the document type held, reads and never writes, and the user
//! pays for it. What the contract writes itself is not shown to it.
//!
//! Prefer the rules of the document type where they can say it: `propertyConstraints`,
//! `permissions` and `immutable` cost less and show in the schema.
//!
//! ```
//! use dash_sdk_contract::prelude::*;
//!
//! #[persistent(collection = "notes")]
//! pub struct Note {
//!     #[document_id]
//!     pub id: DocumentId,
//!     #[field(position = 0, max_chars = 280)]
//!     pub text: String,
//! }
//!
//! #[predicate(actions(create, replace), max_units = 100_000)]
//! pub fn no_shouting(_ctx: &Context, write: &Write<Note>) -> Result<()> {
//!     let shouts = |note: &Note| note.text.chars().all(|c| !c.is_lowercase());
//!     ensure!(!write.new.as_ref().is_some_and(shouts), Error::new(1, "do not shout"));
//!     Ok(())
//! }
//! # fn main() {}
//! ```

use crate::documents::Persistent;
use crate::error::Result;
use crate::identifier::IdentityId;
pub use dashvm_abi::predicate::DocumentAction;
use dashvm_abi::predicate::PredicateInput;

/// The write a predicate decides on.
#[derive(Clone, Debug, PartialEq)]
pub struct Write<T> {
    /// What is done.
    pub action: DocumentAction,
    /// The identity that signed it.
    pub signer: IdentityId,
    /// The value as it is stored. `None` when it is created.
    pub old: Option<T>,
    /// The value as it would be stored. `None` when it is deleted.
    pub new: Option<T>,
}

impl<T: Persistent> Write<T> {
    /// Reads what the host shows a predicate.
    #[doc(hidden)]
    pub fn from_input(input: PredicateInput) -> Result<Self> {
        Ok(Self {
            action: input.action,
            signer: input.signer.into(),
            old: input.old.map(T::from_document).transpose()?,
            new: input.new.map(T::from_document).transpose()?,
        })
    }
}

/// Runs a predicate. An error is a refusal of the write.
#[cfg(target_arch = "wasm32")]
#[doc(hidden)]
pub fn run<T: Persistent>(
    input: crate::entry::Incoming,
    predicate: impl FnOnce(&crate::context::Context, &Write<T>) -> Result<()>,
) {
    use crate::context::Context;
    use crate::entry::finish;
    use crate::error::Error;
    use dashvm_abi::codec::decode;
    use dashvm_abi::predicate::PredicateOutput;

    let answer = decode::<PredicateInput>(&input.read())
        .map_err(|_| Error::ARGUMENTS)
        .and_then(Write::from_input)
        .and_then(|write| predicate(&Context::new(), &write));
    finish(&match answer {
        Ok(()) => PredicateOutput::Allow,
        Err(error) => PredicateOutput::Deny {
            code: error.code,
            message: error.message.into_owned(),
        },
    });
}
