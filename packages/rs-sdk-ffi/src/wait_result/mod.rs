//! The evidence of a typed write's wait, for the `*_with_wait_result` form of each write.
//!
//! Every typed write that waits has two exported forms with the same arguments and the same
//! result: `dash_sdk_x` and `dash_sdk_x_with_wait_result`, which takes one more argument,
//! `wait_result_json_out`. Both call one inner function; the plain form discards the evidence.
//! On success the second form writes one JSON object to `wait_result_json_out`, freed with
//! `dash_sdk_string_free`; on failure it leaves it null. A write that succeeded has waited, so
//! it has evidence and the pointer is set. A host still reads success from the result, never
//! from the pointer: a form that kept no evidence has a bug, and [`with_wait_result`] then
//! returns its result as it is, with the pointer null, and logs an error. The object is what
//! the SDK established
//! beside the typed value (`TypedWaitResult` without its `value`). The proofs and the receipt
//! are verified; the metadata's `epoch` is what the node reports, not covered by the quorum
//! signature:
//!
//! ```json
//! {"guarantee": {"type": "affected_state", "tag": 1},
//!  "execution_proved": true,
//!  "owner_balance": 1000,
//!  "metadata": {"height": 42, "core_chain_locked_height": 7, "epoch": 3, "time_ms": 1, "protocol_version": 16, "chain_id": "c"},
//!  "receipt": {"block_height": 42, "code": 0, "gas_used": 123},
//!  "state_before_block": {"type": "not_in_response", "tag": 0}}
//! ```
//!
//! `execution_proved` is `TypedWaitResult::is_execution_proved`: the proof binds the
//! execution, or a verified receipt reports code 0. `receipt` is null when the node sent none.
//! `state_before_block` is written by [`state_before_block_to_json`], which lists its shapes.
//! The pieces are the ones the batch outcome uses, in the same tagged style.
//!
//! The wallet's C interface (`platform-wallet-ffi`) hands out the evidence of its own writes
//! the same way: it uses [`with_wait_result`] with its own result type ([`WriteOutcome`]) and
//! keeps, through [`WaitEvidence::keep_json`], one object per state transition of the write,
//! each written by [`wait_result_to_json`].

use crate::DashSDKResult;
use crate::{
    metadata_to_json, proof_guarantee_to_json, receipt_to_json, state_before_block_to_json,
};
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use serde_json::{json, Value};
use std::ffi::CString;
use std::os::raw::c_char;
use std::ptr;

/// The evidence of a typed write's wait, as JSON.
pub fn wait_result_to_json<T>(wait: &TypedWaitResult<T>) -> Value {
    json!({
        "guarantee": proof_guarantee_to_json(wait.guarantee),
        "execution_proved": wait.is_execution_proved(),
        "owner_balance": wait.owner_balance,
        "metadata": metadata_to_json(&wait.metadata),
        "receipt": receipt_to_json(&wait.receipt),
        "state_before_block": state_before_block_to_json(&wait.state_before_block),
    })
}

/// The result of a write's C function, as far as [`with_wait_result`] reads it: whether the
/// write succeeded.
pub trait WriteOutcome {
    /// Whether the write succeeded. The evidence is handed out only then.
    fn succeeded(&self) -> bool;
}

impl WriteOutcome for DashSDKResult {
    fn succeeded(&self) -> bool {
        self.error.is_null()
    }
}

/// Where a write's inner function leaves the evidence of its wait. The plain form of a write
/// passes [`WaitEvidence::discard`], which serializes nothing.
pub struct WaitEvidence {
    wanted: bool,
    json: Option<Value>,
}

impl WaitEvidence {
    /// For the plain form of a write: the evidence is not kept.
    pub fn discard() -> Self {
        Self {
            wanted: false,
            json: None,
        }
    }

    /// Keeps the evidence of `wait` when it is wanted and returns the typed value.
    pub fn keep<T>(&mut self, wait: TypedWaitResult<T>) -> T {
        self.keep_json(|| wait_result_to_json(&wait));
        wait.value
    }

    /// Keeps `json()` as the evidence when it is wanted: for a write whose evidence is more
    /// than one wait's, as a wallet write of several steps. `json` writes each wait with
    /// [`wait_result_to_json`], so that one transition's evidence has one shape everywhere.
    pub fn keep_json(&mut self, json: impl FnOnce() -> Value) {
        if self.wanted {
            self.json = Some(json());
        }
    }
}

/// What is logged when a `*_with_wait_result` form succeeded and kept no evidence
/// ([`with_wait_result`]).
const SUCCESS_WITHOUT_EVIDENCE: &str = "a `_with_wait_result` form succeeded without keeping \
     its evidence: every path of its inner function that ends in success must call \
     `WaitEvidence::keep` or `WaitEvidence::keep_json` first";

/// The body of a `*_with_wait_result` form: runs `call` with a [`WaitEvidence`] that keeps the
/// evidence, and writes it to `out` when `call` succeeded. `out` is null on every failure, and
/// a null `out` gives the plain form's behaviour.
///
/// A write that succeeded always has evidence (an SDK write has waited; a wallet write with no
/// wait of its own names its steps and why they have none), so every path of `call` that ends
/// in success keeps it first, with [`WaitEvidence::keep`] or [`WaitEvidence::keep_json`], and
/// `out` is set. A form that succeeds with nothing kept has a bug. The write it reports has
/// happened, so its result is returned unchanged: `out` stays null and an error is logged. It
/// does not panic, which would end the host's process at this C boundary and lose the result
/// of a write the signer may have paid for, and it does not turn the success into a failure,
/// which would invite sending the write again.
///
/// # Safety
/// `out` is null or points to a writable `*mut c_char`.
pub unsafe fn with_wait_result<R: WriteOutcome>(
    out: *mut *mut c_char,
    call: impl FnOnce(&mut WaitEvidence) -> R,
) -> R {
    if out.is_null() {
        return call(&mut WaitEvidence::discard());
    }
    *out = ptr::null_mut();
    let mut evidence = WaitEvidence {
        wanted: true,
        json: None,
    };
    let result = call(&mut evidence);
    if result.succeeded() {
        if evidence.json.is_none() {
            tracing::error!("{}", SUCCESS_WITHOUT_EVIDENCE);
        }
        // JSON text never holds a NUL byte, so this conversion cannot fail.
        *out = evidence
            .json
            .and_then(|json| CString::new(json.to_string()).ok())
            .map_or(ptr::null_mut(), CString::into_raw);
    }
    result
}

#[cfg(test)]
mod tests;
