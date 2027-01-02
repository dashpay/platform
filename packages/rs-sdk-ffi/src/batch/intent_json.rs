//! The envelope a failed batch call writes: `{"error": <typed refusal | null>, "intent":
//! <signed batch | null>}`, the same for `dash_sdk_batch_execute` and the wallet's entry
//! points.
//!
//! `intent` is present whenever the batch was signed, whatever ended the call: a typed
//! refusal, a timeout, a lost connection or an answer that could not be verified. Its
//! `may_still_execute` is the answer a host acts on, for the failure as for the record: while
//! it is true, the batch's nonces stay reserved and the host must not sign the items again,
//! together or one by one. A host passes it on and never works it out from the state or the
//! payment class. `error` is null for a failure without a typed form.

use crate::transition::attempt_json;
use dash_sdk::dpp::state_transition::split_form::RawStateTransition;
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
    /// The batch's first nonce on at least one of its contracts is proved consumed, so no
    /// attempt can be included any more. Which contract, by which transition, and whether the
    /// batch itself executed before is not said.
    FirstNonceConsumed,
}

/// One signed attempt of a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchIntentAttempt {
    /// Exact signed bytes, including any witness.
    pub raw: RawStateTransition,
}

impl BatchIntentAttempt {
    /// The transition id is determined by the transaction bytes alone.
    pub fn id(&self) -> [u8; 32] {
        self.raw.id()
    }
}

/// A batch that was signed: its attempts, in signing order, and what proofs established
/// about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBatch {
    /// The id of the first attempt, which names the intent.
    pub intent_id: [u8; 32],
    pub attempts: Vec<BatchIntentAttempt>,
    pub state: BatchIntentState,
    /// Whether an attempt may still be included, so that the items must not be signed again.
    pub may_still_execute: bool,
    /// Whether it is established that no attempt was ever sent, so that the batch cannot
    /// execute whatever its state says.
    pub never_sent: bool,
}

impl SignedBatch {
    /// The attempts `intent` signed and what it proved so far. The SDK does not say that a
    /// signed batch was never sent: until a proof resolves it, it may still execute.
    pub fn of(intent: &BatchIntent<'_>) -> Self {
        let attempts: Vec<BatchIntentAttempt> = intent
            .attempts()
            .iter()
            .map(|attempt| BatchIntentAttempt {
                raw: attempt.raw().clone(),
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
                .map(BatchIntentAttempt::id)
                .unwrap_or_default(),
            attempts,
            state,
            may_still_execute: intent.may_still_execute(),
            never_sent: false,
        }
    }
}

/// The JSON of a signed batch: `{"intent_id", "attempts": [{"id", "form", "transaction",
/// "witness"}], "state", "may_still_execute", "never_sent"}`, with `state` tagged
/// `unresolved` (0), `included` (1, with `attempt_id` and `receipt`) or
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
            .map(|attempt| attempt_json(&attempt.raw))
            .collect::<Vec<_>>(),
        "state": state,
        "may_still_execute": batch.may_still_execute,
        "never_sent": batch.never_sent,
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
