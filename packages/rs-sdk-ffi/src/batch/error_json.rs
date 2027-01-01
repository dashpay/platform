//! A batch's typed refusal as the JSON a host decodes, beside the `DashSDKError` every
//! failure carries.
//!
//! The typed kinds are those of the SDK's `BatchError`: `insufficient_balance`, `refused`,
//! `missing_detail` and `execution_not_proved`, each with a fixed `tag`. Any other failure
//! (a network failure, an unverifiable answer) has no typed form and is reported by its
//! `DashSDKError` alone. Local preflight supplies its own error and index. For a remote
//! refusal, the node supplies both. A receipt proves only inclusion, payment and the code.
//!
//! A `refused` or `missing_detail` error carries `state_around_block` beside its receipt: the
//! verified state of the batch's keys around the receipt's block, the object
//! `{"before": ..., "after": ...}` [`refusal_state_around_block_to_json`] writes (the shape
//! `DashSDKError.refusal_state_around_block` has), or null. It is never present without the
//! receipt. It shows what the block changed in those keys, the other transitions of that block
//! included; the cost of the batch alone is the receipt's `gas_used`.

use dash_sdk::dpp::consensus::codes::ErrorWithCode;
use dash_sdk::dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dash_sdk::dpp::consensus::ConsensusError;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::transition::batch::BatchError;
use serde_json::{json, Value};

use super::result_json::{receipt_to_json, refusal_state_around_block_to_json};
use crate::{
    consensus_error_detail, DashSDKConsensusErrorKind, DashSDKError, DashSDKErrorCode, FFIError,
};

/// The tags of the typed batch errors. They are only ever added, never renumbered.
pub const INSUFFICIENT_BALANCE_TAG: u16 = 0;
pub const REFUSED_TAG: u16 = 1;
pub const MISSING_DETAIL_TAG: u16 = 2;
pub const EXECUTION_NOT_PROVED_TAG: u16 = 3;

fn consensus_kind(code: u32) -> Value {
    match DashSDKConsensusErrorKind::of_code(code) {
        DashSDKConsensusErrorKind::ConsensusErrorKindNone => Value::Null,
        DashSDKConsensusErrorKind::ConsensusErrorKindBasic => "basic".into(),
        DashSDKConsensusErrorKind::ConsensusErrorKindSignature => "signature".into(),
        DashSDKConsensusErrorKind::ConsensusErrorKindFee => "fee".into(),
        DashSDKConsensusErrorKind::ConsensusErrorKindState => "state".into(),
    }
}

/// The typed JSON of `error`, or `None` for a failure without a typed form.
pub fn batch_error_to_json(error: &BatchError) -> Option<Value> {
    Some(match error {
        BatchError::InsufficientBalance { required, found } => json!({
            "type": "insufficient_balance",
            "tag": INSUFFICIENT_BALANCE_TAG,
            "required": required,
            "found": found,
        }),
        BatchError::Refused(refusal) => {
            let code = refusal.error.code();
            let mut value = json!({
                "type": "refused",
                "tag": REFUSED_TAG,
                "consensus_code": code,
                "consensus_kind": consensus_kind(code),
                "consensus_detail": consensus_error_detail(&refusal.error),
                "message": refusal.error.to_string(),
                "item_index": refusal.item_index,
                "receipt": receipt_to_json(&refusal.receipt),
                "state_around_block": refusal
                    .state_around_block
                    .as_deref()
                    .map(refusal_state_around_block_to_json),
                "proved_included_paid": refusal.proved_included_paid(),
            });
            if let Some(amounts) = error.insufficient_balance_amounts() {
                value["required"] = amounts.required.into();
                value["found"] = amounts.found.into();
            }
            value
        }
        BatchError::MissingDetail {
            code,
            message,
            item_index,
            receipt,
            state_around_block,
        } => json!({
            "type": "missing_detail",
            "tag": MISSING_DETAIL_TAG,
            "code": code,
            "message": message,
            "item_index": item_index,
            "receipt": receipt_to_json(receipt),
            "state_around_block": state_around_block
                .as_deref()
                .map(refusal_state_around_block_to_json),
            "proved_included_paid": receipt.is_some_and(|receipt| receipt.code != 0),
        }),
        BatchError::Sdk(sdk) => match sdk.as_ref() {
            dash_sdk::Error::ExecutionNotProved(message) => json!({
                "type": "execution_not_proved",
                "tag": EXECUTION_NOT_PROVED_TAG,
                "message": message,
            }),
            _ => return None,
        },
        _ => return None,
    })
}

/// The `DashSDKError` of `error`, signed by `owner_id`. A typed refusal is a
/// `ProtocolError` stamped with its consensus code; an insufficient balance carries the code
/// of the node's balance refusal, whether the SDK or the node found it; `execution_not_proved`
/// is an `InvalidParameter` (the caller has to wait for a batch with the batch wait); any
/// other failure keeps the classification every SDK failure gets.
pub fn batch_error_to_dash_sdk_error(error: BatchError, owner_id: Identifier) -> DashSDKError {
    match error {
        BatchError::InsufficientBalance { required, found } => {
            let consensus: ConsensusError =
                IdentityInsufficientBalanceError::new(owner_id, found, required).into();
            DashSDKError::new(
                DashSDKErrorCode::ProtocolError,
                format!("insufficient balance: required {required}, found {found}"),
            )
            .with_consensus(consensus.code(), Some(&consensus))
        }
        BatchError::Refused(refusal) => {
            let code = refusal.error.code();
            DashSDKError::new(
                DashSDKErrorCode::ProtocolError,
                format!("batch refused: {}", refusal.error),
            )
            .with_consensus(code, Some(&refusal.error))
        }
        BatchError::MissingDetail { code, message, .. } => DashSDKError::new(
            DashSDKErrorCode::ProtocolError,
            format!("batch refused with code {code} (unverified node hint: {message})"),
        )
        .with_consensus(code, None),
        BatchError::Sdk(sdk) => match *sdk {
            dash_sdk::Error::ExecutionNotProved(message) => DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("state transition execution was not proved: {message}"),
            ),
            sdk => FFIError::SDKError(sdk).into(),
        },
        other => DashSDKError::new(DashSDKErrorCode::InternalError, other.to_string()),
    }
}
