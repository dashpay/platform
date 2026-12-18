//! A batch's typed refusal as the JSON a host decodes, beside the `DashSDKError` every
//! failure carries.
//!
//! The typed kinds are those of the SDK's `BatchError`: `insufficient_balance`, `refused`,
//! `missing_detail` and `execution_not_proved`, each with a fixed `tag`. Any other failure
//! (a network failure, an unverifiable answer) has no typed form and is reported by its
//! `DashSDKError` alone. A refusal's consensus error and item index are the node's word: a
//! receipt proves only that the refusal was included and paid, with its code.

use dash_sdk::dpp::consensus::codes::ErrorWithCode;
use dash_sdk::dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dash_sdk::dpp::consensus::ConsensusError;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::transition::batch::BatchError;
use serde_json::{json, Value};

use super::result_json::receipt_to_json;
use crate::{DashSDKConsensusErrorKind, DashSDKError, DashSDKErrorCode, FFIError};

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
            json!({
                "type": "refused",
                "tag": REFUSED_TAG,
                "consensus_code": code,
                "consensus_kind": consensus_kind(code),
                "message": refusal.error.to_string(),
                "item_index": refusal.item_index,
                "receipt": receipt_to_json(&refusal.receipt),
                "proved_included_paid": refusal.proved_included_paid(),
            })
        }
        BatchError::MissingDetail {
            code,
            message,
            item_index,
            receipt,
        } => json!({
            "type": "missing_detail",
            "tag": MISSING_DETAIL_TAG,
            "code": code,
            "message": message,
            "item_index": item_index,
            "receipt": receipt_to_json(receipt),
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

fn with_consensus_code(error: DashSDKError, code: u32) -> DashSDKError {
    let kind = DashSDKConsensusErrorKind::of_code(code);
    if kind == DashSDKConsensusErrorKind::ConsensusErrorKindNone {
        return error;
    }
    DashSDKError {
        consensus_code: code,
        consensus_kind: kind,
        ..error
    }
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
            with_consensus_code(
                DashSDKError::new(
                    DashSDKErrorCode::ProtocolError,
                    format!("insufficient balance: required {required}, found {found}"),
                ),
                consensus.code(),
            )
        }
        BatchError::Refused(refusal) => {
            let code = refusal.error.code();
            with_consensus_code(
                DashSDKError::new(
                    DashSDKErrorCode::ProtocolError,
                    format!("batch refused: {}", refusal.error),
                ),
                code,
            )
        }
        BatchError::MissingDetail { code, message, .. } => with_consensus_code(
            DashSDKError::new(
                DashSDKErrorCode::ProtocolError,
                format!("batch refused with code {code} (unverified node hint: {message})"),
            ),
            code,
        ),
        BatchError::Sdk(sdk) => match *sdk {
            dash_sdk::Error::ExecutionNotProved(message) => DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!(
                    "proof authenticates the transition's affected state only, not its \
                     execution: {message}"
                ),
            ),
            sdk => FFIError::SDKError(sdk).into(),
        },
        other => DashSDKError::new(DashSDKErrorCode::InternalError, other.to_string()),
    }
}
