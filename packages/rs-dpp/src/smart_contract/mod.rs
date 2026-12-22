//! Smart contracts: data contracts that have code (protocol version 17).
//!
//! A contract's code is a set of WebAssembly modules bound together by a manifest. This module
//! holds the types the network agrees on about them: what a transition may ask for
//! ([`action`]), what the evonodes vote on ([`poll`]), and what is stored
//! ([`state`], [`version`], [`receipt`], [`job`]). The manifest itself is defined by the
//! contract interface, [`dashvm_abi`], and running code is the business of the node alone.

pub mod action;
pub mod asset;
pub mod fee;
#[cfg(all(test, feature = "json-conversion"))]
mod golden;
pub mod holder;
pub mod job;
pub mod network_action;
pub mod outcome;
pub mod poll;
pub mod receipt;
pub mod refusal;
pub mod state;
mod validation;
pub mod value;
pub mod version;

pub use dashvm_abi as abi;

use crate::util::hash::hash_double;
use crate::ProtocolError;
use dashvm_abi::codec::CodecError;
use dashvm_abi::manifest::Manifest;
use platform_value::Bytes32;
use sha2::{Digest, Sha256};

/// Computation units: what the instructions of a contract, and the work the host does for it,
/// are counted in.
pub type ComputationUnits = u64;

/// The hash a module is stored and bound under: the SHA-256 of its bytes.
pub fn module_hash(module: &[u8]) -> [u8; 32] {
    Sha256::digest(module).into()
}

/// The hash that names a manifest: the SHA-256 of its encoding.
pub fn manifest_hash(manifest: &Manifest) -> Result<Bytes32, ProtocolError> {
    let encoded = dashvm_abi::codec::encode(manifest).map_err(codec_error)?;
    Ok(Bytes32::new(module_hash(&encoded)))
}

fn codec_error(error: CodecError) -> ProtocolError {
    ProtocolError::EncodingError(format!("smart contract manifest: {error}"))
}

/// An id derived from other ids and bytes, separated from every other kind of id by `domain`.
fn derived_id(domain: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut preimage = domain.to_vec();
    parts.iter().for_each(|part| preimage.extend(*part));
    hash_double(preimage)
}
