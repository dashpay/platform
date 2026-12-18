//! The envelope a failed batch call writes: `{"error": <typed refusal | null>, "intent":
//! <signed batch | null>}`, the same for `dash_sdk_batch_execute` and the wallet's entry
//! point.
//!
//! `intent` is present whenever the batch was signed, whatever ended the call: a typed
//! refusal, a timeout, a lost connection or an answer that could not be verified. An intent
//! whose state is `unresolved` was signed and may still execute: its nonces stay reserved,
//! and the host must not sign the items again, together or one by one. Only a proof resolves
//! it. `error` is null for a failure without a typed form.

use dash_sdk::dpp::state_transition::split_form::StateTransitionForm;
use dash_sdk::platform::transition::batch::{BatchError, BatchIntent, VerifiedTransactionReceipt};
use serde_json::{json, Value};

use super::error_json::batch_error_to_json;
use super::result_json::receipt_to_json;

/// What proofs established about a signed batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchIntentState {
    /// Nothing proves what became of the batch: it may still execute.
    Unresolved,
    /// A block holds the attempt with `attempt_id`, with the result `receipt` proves.
    Included {
        attempt_id: [u8; 32],
        receipt: VerifiedTransactionReceipt,
    },
    /// The batch's first nonce is proved consumed, so no attempt can be included any more.
    FirstNonceConsumed,
}

/// One signed attempt of a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchIntentAttempt {
    /// The transition id: the SHA-256 of the transaction bytes.
    pub id: [u8; 32],
    /// The form it was signed in.
    pub form: StateTransitionForm,
}

/// A batch that was signed: its attempts, in signing order, and what proofs established
/// about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBatch {
    /// The id of the first attempt, which names the intent.
    pub intent_id: [u8; 32],
    pub attempts: Vec<BatchIntentAttempt>,
    pub state: BatchIntentState,
}

impl SignedBatch {
    /// The attempts `intent` signed and what it proved so far.
    pub fn of(intent: &BatchIntent<'_>) -> Self {
        let attempts: Vec<BatchIntentAttempt> = intent
            .attempts()
            .iter()
            .map(|attempt| BatchIntentAttempt {
                id: attempt.id(),
                form: attempt.raw().form(),
            })
            .collect();
        let state = match intent.resolution() {
            Some((attempt_id, receipt)) => BatchIntentState::Included {
                attempt_id,
                receipt,
            },
            None if intent.is_resolved() => BatchIntentState::FirstNonceConsumed,
            None => BatchIntentState::Unresolved,
        };
        Self {
            intent_id: attempts
                .first()
                .map(|attempt| attempt.id)
                .unwrap_or_default(),
            attempts,
            state,
        }
    }
}

/// The JSON of a signed batch: `{"intent_id", "attempts": [{"id", "form"}], "state"}`, with
/// `state` tagged `unresolved` (0), `included` (1, with `attempt_id` and `receipt`) or
/// `first_nonce_consumed` (2), and `form` `split` or `legacy`. The wallet adds the nonces
/// its record holds to the same object.
pub fn signed_batch_to_json(batch: &SignedBatch) -> Value {
    let state = match batch.state {
        BatchIntentState::Unresolved => json!({"type": "unresolved", "tag": 0}),
        BatchIntentState::Included {
            attempt_id,
            receipt,
        } => json!({
            "type": "included",
            "tag": 1,
            "attempt_id": hex::encode(attempt_id),
            "receipt": receipt_to_json(&Some(receipt)),
        }),
        BatchIntentState::FirstNonceConsumed => {
            json!({"type": "first_nonce_consumed", "tag": 2})
        }
    };
    json!({
        "intent_id": hex::encode(batch.intent_id),
        "attempts": batch
            .attempts
            .iter()
            .map(|attempt| json!({
                "id": hex::encode(attempt.id),
                "form": match attempt.form {
                    StateTransitionForm::Split => "split",
                    StateTransitionForm::Legacy => "legacy",
                },
            }))
            .collect::<Vec<_>>(),
        "state": state,
    })
}

/// The envelope of a failed batch call, or `None` when the failure has neither a typed form
/// nor a signed batch: nothing was signed, and the error code says the rest.
pub fn batch_failure_to_json(error: &BatchError, intent: Option<Value>) -> Option<Value> {
    let typed = batch_error_to_json(error);
    if typed.is_none() && intent.is_none() {
        return None;
    }
    Some(json!({
        "error": typed,
        "intent": intent,
    }))
}
