//! Runs the WebAssembly modules of DashVM contracts deterministically.
//!
//! The crate knows no consensus state, and no storage but the machine code it may keep
//! ([`Runtime::keeping_artifacts_in`]). Its caller supplies modules that
//! [`dashvm_validation`] admitted and instrumented, a [`Budget`] and a [`Host`] that answers
//! what the guest asks for. The same modules, arguments, budget and answers give the same
//! result on every processor.
//!
//! What goes wrong is one of three things, and they are never confused ([`Stop`]): the guest
//! failed, which is part of the result; the host refused a request, whose reason the host
//! keeps; or this node could not run the guest, which says nothing about the call and must not
//! reach consensus.

#![deny(missing_docs)]
#![deny(unsafe_code)]

mod artifacts;
mod budget;
mod error;
mod invocation;
mod program;
mod protocol;
mod runtime;

pub use budget::Budget;
pub use dashvm_abi as abi;
pub use dashvm_validation as validation;
pub use error::{Failure, NodeFault, Refused, Stop};
pub use program::Program;
pub use runtime::{CompiledModule, Host, ModuleFacts, Runtime, RuntimeLimits};
