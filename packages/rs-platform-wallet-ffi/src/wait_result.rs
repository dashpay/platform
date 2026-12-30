//! The evidence of a wallet write's waits, for the `*_with_wait_result` form of each write.
//!
//! A wallet write that waits for its result has two exported forms with the same arguments and
//! the same result: `platform_wallet_x` and `platform_wallet_x_with_wait_result`, which takes
//! one more argument, `wait_result_json_out`. Both call one inner function; the plain form
//! discards the evidence. On success the second form writes one JSON object to
//! `wait_result_json_out`, freed with `platform_wallet_string_free`; on failure it leaves it
//! null. A null `wait_result_json_out` gives the plain form's behaviour.
//!
//! The object lists the state transitions the write is made of, in the order they were sent
//! (`platform_wallet::WriteEvidence`):
//!
//! ```json
//! {"steps": [
//!   {"step": "identity_create",
//!    "wait_result": {"guarantee": {"type": "affected_state", "tag": 1}, "execution_proved": true,
//!                    "owner_balance": 1000, "metadata": {"height": 42},
//!                    "receipt": {"block_height": 42, "code": 0, "gas_used": 123},
//!                    "state_before_block": {"type": "not_in_response", "tag": 0}},
//!    "absent": null}
//! ]}
//! ```
//!
//! `step` names the transition (`platform_wallet::WriteStep::name`). `wait_result` is what this
//! call's wait for it established, in the shape `rs_sdk_ffi::wait_result_to_json` writes for
//! every write of the SDK's own C interface (see `rs_sdk_ffi::wait_result`; the `metadata`
//! above is shortened), so a host reads it with the parser it already has. Where the step
//! succeeded and this call holds no result of a wait for it, `wait_result` is null and `absent`
//! says why:
//!
//! - `{"type": "earlier_result_adopted", "tag": 0}`: an earlier call sent the transition; this
//!   one found its result with a proved read, sent nothing and waited for nothing.
//! - `{"type": "proved_by_later_read", "tag": 1}`: this call sent the transition and its wait
//!   returned no verified result; proved reads made afterwards showed that it executed.
//!
//! A call can succeed and hold no result of a write: an erase that was not submitted
//! (`platform_wallet_document_erase_and_observe`), or an app transition whose outcome is not
//! `CONFIRMED` (`platform_wallet_submit_app_transition`). Its value says which, and its
//! evidence is `{"steps": []}`: nothing was sent, or the transition is not known to have
//! executed.
//!
//! Nothing is read from the network to fill the evidence in: it is what the wait returned.

use crate::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use platform_wallet::{AbsentWait, StepEvidence, StepWait, WriteEvidence, Written};
use rs_sdk_ffi::wait_result::{WaitEvidence, WriteOutcome};
use rs_sdk_ffi::wait_result_to_json;
use serde_json::{json, Value};

impl WriteOutcome for PlatformWalletFFIResult {
    fn succeeded(&self) -> bool {
        self.code == PlatformWalletFFIResultCode::Success
    }
}

/// Keeps the evidence of a wallet write where it is wanted and returns the write's value.
pub(crate) fn keep<T>(out: &mut WaitEvidence, written: Written<T>) -> T {
    out.keep_json(|| write_evidence_to_json(&written.evidence));
    written.value
}

/// The evidence of a wallet write, as JSON: its steps in the order they were sent.
pub(crate) fn write_evidence_to_json(evidence: &WriteEvidence) -> Value {
    json!({
        "steps": evidence.steps().iter().map(step_to_json).collect::<Vec<_>>(),
    })
}

fn step_to_json(evidence: &StepEvidence) -> Value {
    let (wait_result, absent) = match &evidence.wait {
        StepWait::Waited(wait) => (wait_result_to_json(wait), Value::Null),
        StepWait::Absent(reason) => (
            Value::Null,
            json!({"type": reason.name(), "tag": absent_wait_tag(*reason)}),
        ),
    };
    json!({
        "step": evidence.step.name(),
        "wait_result": wait_result,
        "absent": absent,
    })
}

/// The tag a reason is written with beside its name. Stable: a new reason takes the next one.
fn absent_wait_tag(reason: AbsentWait) -> u8 {
    match reason {
        AbsentWait::EarlierResultAdopted => 0,
        AbsentWait::ProvedByLaterRead => 1,
    }
}

#[cfg(test)]
mod tests;
