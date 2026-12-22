//! Runs smart contracts against Drive.
//!
//! The engine ([`dashvm`]) knows no storage and Drive knows no code. This crate stands between
//! them: it admits code ([`admission`]), keeps the compiled modules of the node ([`code`]), which it
//! compiles beside its other work ([`background`]), and answers what a running contract asks for ([`invocation`]) in the state the block has built so
//! far. What a contract writes goes through the rules every transaction goes by, which the node
//! supplies ([`native`]); nothing here writes documents or tokens by itself.
//!
//! Undoing the writes of a failed call is the caller's: this crate only says that it failed.

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![allow(clippy::result_large_err)]

pub mod admission;
pub mod background;
pub mod code;
mod error;
pub mod invocation;
pub mod native;
pub mod predicate;
pub mod profile;
mod session;
mod values;

pub use dashvm;
pub use error::Error;
