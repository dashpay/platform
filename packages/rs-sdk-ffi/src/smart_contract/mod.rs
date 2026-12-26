//! Contracts with code (protocol version 17): what a node can be asked about them, and the
//! vote of an evonode in a poll about one. Thin bindings over
//! `dash_sdk::platform::smart_contracts`: rs-sdk and Platform decide everything; these
//! functions read C arguments, call rs-sdk, and write the result.
//!
//! A contract is called, deployed and managed through the platform wallet, which signs with
//! the identity's keys: `platform_wallet_smart_contract_call` and
//! `platform_wallet_smart_contract_act` in `rs-platform-wallet-ffi`.
//!
//! # JSON
//!
//! Every shape is the serde form the types of `dpp::smart_contract` define, as in every other
//! SDK: identifiers are base58 strings, bytes base64, and an unsigned 64-bit integer above
//! 2^53 - 1 a string of digits, which is accepted for any other too. An evonode is named by
//! the base58 of its pro_tx_hash in `ProTxHash` order (the bytes Core displays as hex), not in
//! the wire order the vote functions take.

mod queries;
mod transitions;

pub use queries::*;
pub use transitions::*;

use crate::decision_proposal::required_str;
use crate::FFIError;
use serde::de::DeserializeOwned;
use std::ffi::c_char;

/// The value the JSON at `ptr` holds.
///
/// # Safety
/// `ptr` must be null or point to a NUL-terminated string.
unsafe fn required_json<T: DeserializeOwned>(
    ptr: *const c_char,
    field: &str,
) -> Result<T, FFIError> {
    serde_json::from_str(required_str(ptr, field)?)
        .map_err(|error| FFIError::InvalidParameter(format!("{field} is not valid: {error}")))
}
