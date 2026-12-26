//! Write smart contracts for Dash Platform in Rust.
//!
//! A contract stores ordinary Platform documents and runs in DashVM. Mark a struct
//! [`#[persistent]`](macro@persistent) to store its values, and a function or a method
//! [`#[entry]`](macro@entry) to let others call it:
//!
//! ```
//! use dash_sdk_contract::prelude::*;
//!
//! #[persistent(collection = "scores", write = "contract")]
//! #[index(name = "byClass", fields(class), count, sum = "points")]
//! pub struct Score {
//!     #[document_id]
//!     pub id: DocumentId,
//!     #[field(position = 0, max_chars = 63)]
//!     pub class: String,
//!     #[field(position = 1, min = 0, max = 1_000_000)]
//!     pub points: i64,
//! }
//!
//! impl Score {
//!     #[entry(name = "score.add")]
//!     pub fn add(&mut self, delta: i64) -> Result<()> {
//!         self.points = self.points.checked_add(delta).ok_or(Error::ARITHMETIC)?;
//!         Ok(())
//!     }
//! }
//!
//! #[entry(name = "score.create")]
//! pub fn create(ctx: &mut Context, class: String, points: i64) -> Result<DocumentId> {
//!     ctx.documents_mut::<Score>().insert(Score {
//!         id: DocumentId::UNSAVED,
//!         class,
//!         points,
//!     })
//! }
//!
//! #[entry(name = "score.total")]
//! pub fn total(ctx: &Context, class: String) -> Result<CountAndSum> {
//!     ctx.documents::<Score>().by_class().eq(class).count_and_sum()
//! }
//! # fn main() {}
//! ```
//!
//! What to know before writing one:
//!
//! - A value is stored when [`DocumentsMut::insert`](documents::DocumentsMut::insert) or
//!   [`DocumentsMut::edit`](documents::DocumentsMut::edit) says so, or when an entry that takes
//!   `&mut self` returns `Ok`. Changing any other value changes nothing, and nothing is stored
//!   when a value is dropped.
//! - An entry that returns an error, or panics, ends the whole transaction. So does whatever
//!   Platform refuses: a contract never sees a refusal, and cannot catch one.
//! - Whoever pays for a call pays for the storage of what it writes. A contract pays for it itself if
//!   its code says so, with [`StoragePayer`](documents::StoragePayer).
//! - Platform checks every write against the document type, its rules and the caller's rights.
//!   The macros declare those rules; they do not enforce them.
//! - A private Rust field is stored on a public chain like any other.

#![cfg_attr(target_arch = "wasm32", no_std)]
#![deny(missing_docs)]
#![deny(unsafe_code)]

extern crate alloc;

pub mod assets;
pub mod calls;
pub mod context;
pub mod declare;
pub mod documents;
pub mod entry;
pub mod error;
#[cfg(all(target_arch = "wasm32", feature = "guest"))]
mod guest;
pub mod host;
pub mod identifier;
pub mod jobs;
pub mod predicate;
pub mod prelude;
pub mod query;
pub mod randomness;
pub mod value;

pub use dash_contract_macros::{entry, interface, persistent, predicate, ContractType};
pub use dashvm_abi as abi;

/// What the macros use. Not for contracts.
#[doc(hidden)]
pub mod macros {
    pub use alloc::string::ToString;
    pub use alloc::vec;

    /// Exports the entry points of a module: what it does.
    #[cfg(all(target_arch = "wasm32", not(feature = "describe")))]
    #[macro_export]
    #[doc(hidden)]
    macro_rules! __export {
        (run { $($run:tt)* } describe { $($describe:tt)* }) => { $($run)* };
    }

    /// Exports the declarations of a module: what it consists of.
    #[cfg(all(target_arch = "wasm32", feature = "describe"))]
    #[macro_export]
    #[doc(hidden)]
    macro_rules! __export {
        (run { $($run:tt)* } describe { $($describe:tt)* }) => { $($describe)* };
    }

    /// A native build exports nothing. Its tests call the functions themselves.
    #[cfg(not(target_arch = "wasm32"))]
    #[macro_export]
    #[doc(hidden)]
    macro_rules! __export {
        (run { $($run:tt)* } describe { $($describe:tt)* }) => {};
    }
}
