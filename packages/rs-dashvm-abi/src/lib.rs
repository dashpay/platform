//! The boundary between a DashVM contract and Platform.
//!
//! A contract's modules, the node, the contract SDK and the build tools all speak these types.
//! The crate has no standard library and depends on no node crate, so a guest links it without
//! Drive, DPP or the execution engine.
//!
//! - [`manifest`]: what one version of a contract consists of and what it declares;
//! - [`host`]: what a guest may ask of the host, and what it is answered;
//! - [`context`]: who called, with what, in which block;
//! - [`value`]: the values documents and arguments are made of;
//! - [`predicate`]: what a predicate is asked and may answer;
//! - [`codec`]: the one encoding of all of them.
//!
//! The arguments of a method are the encoding of a list of [`value::Value`]s, in the order the
//! method takes them, and a method returns the encoding of one [`value::Value`]. The host passes
//! both on without reading them, so a contract checks what it gets.

#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

extern crate alloc;

pub mod codec;
pub mod context;
pub mod host;
pub mod imports;
pub mod manifest;
pub mod predicate;
pub mod value;

/// The generation of this interface a module is built against.
pub const ABI_VERSION: u16 = 1;

/// An identity, contract, document or token id.
pub type Id = [u8; 32];

/// The name of a credit or token bucket of a contract.
pub type Bucket = alloc::string::String;

/// The bucket deposits, storage refunds and payouts use when a contract names no other.
pub const MAIN_BUCKET: &str = "main";
