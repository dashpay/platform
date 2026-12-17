//! `platform_wallet_batch_execute`: one atomic batch of document and token items, signed by
//! an identity of the wallet with the key the wallet chooses.
//!
//! The items are the same tagged JSON list `dash_sdk_batch_execute` takes, and the outcome
//! and the typed refusal the same JSON it returns. Beside them comes the wallet's record of
//! the batch (`intent`): what proofs established about it and the nonces it still holds.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

use dash_sdk::platform::transition::batch::BatchError;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::platform_value::string_encoding::Encoding;
use dpp::prelude::Identifier;
use dpp::state_transition::split_form::StateTransitionForm;
use platform_wallet::wallet::identity::network::{
    BatchSubmitOptions, PendingBatch, PendingBatchState, WalletBatchError, MIN_BATCH_ITEMS,
};
use rs_sdk_ffi::{
    batch_error_to_json, batch_items_from_json, batch_result_to_json, receipt_to_json, FFIError,
    ResolvedBatch, SignerHandle, VTableSigner,
};
use serde_json::{json, Value};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::block_on_worker;
use crate::types::read_identifier;
use crate::{unwrap_option_or_return, unwrap_result_or_return};

fn nonces(batch: &PendingBatch, held: bool) -> Value {
    let ranges = if held {
        batch.held_nonces()
    } else {
        batch.nonces.as_slice()
    };
    Value::Array(
        ranges
            .iter()
            .map(|range| {
                json!({
                    "contract_id": range.contract_id.to_string(Encoding::Base58),
                    "first": range.first,
                    "last": range.last,
                })
            })
            .collect(),
    )
}

/// The wallet's record of a batch: what proofs established about it, its attempts and the
/// nonces it reserved, still holds and consumed. Its `state` is tagged like every other
/// enum of the batch JSON: `unresolved` (0), `included` (1) or `first_nonce_consumed` (2).
pub fn pending_batch_to_json(batch: &PendingBatch) -> Value {
    let state = match batch.state {
        PendingBatchState::Unresolved => json!({"type": "unresolved", "tag": 0}),
        PendingBatchState::Included {
            attempt_id,
            receipt,
        } => json!({
            "type": "included",
            "tag": 1,
            "attempt_id": hex::encode(attempt_id),
            "receipt": receipt_to_json(&Some(receipt)),
        }),
        PendingBatchState::FirstNonceConsumed => {
            json!({"type": "first_nonce_consumed", "tag": 2})
        }
    };
    json!({
        "intent_id": hex::encode(batch.intent_id),
        "identity_id": batch.identity_id.to_string(Encoding::Base58),
        "state": state,
        "attempts": batch
            .attempts
            .iter()
            .map(|attempt| json!({
                "id": hex::encode(attempt.id),
                "form": match attempt.form() {
                    StateTransitionForm::Split => "split",
                    StateTransitionForm::Legacy => "legacy",
                },
            }))
            .collect::<Vec<_>>(),
        "nonces": nonces(batch, false),
        "held_nonces": nonces(batch, true),
        "consumed_nonces": batch
            .consumed_nonces()
            .into_iter()
            .map(|(contract_id, nonce)| json!({
                "contract_id": contract_id.to_string(Encoding::Base58),
                "nonce": nonce,
            }))
            .collect::<Vec<_>>(),
        "notes_spent_elsewhere": batch
            .notes_spent_elsewhere
            .iter()
            .map(hex::encode)
            .collect::<Vec<_>>(),
    })
}

/// Why the call returned no outcome.
enum Failure {
    /// The items were refused or Platform could not be read before anything was signed.
    Items(FFIError),
    /// The wallet's or the SDK's batch error.
    Batch(WalletBatchError),
}

/// The JSON a host reads beside a failed batch: the typed refusal, when it has one, and the
/// wallet's record of a batch that was signed. `None` when the failure has neither.
pub fn batch_failure_to_json(error: &BatchError, intent: Option<&PendingBatch>) -> Option<Value> {
    let typed = batch_error_to_json(error);
    if typed.is_none() && intent.is_none() {
        return None;
    }
    Some(json!({
        "error": typed,
        "intent": intent.map(pending_batch_to_json),
    }))
}

unsafe fn write_json(out: *mut *mut c_char, json: &Value) -> Result<(), PlatformWalletFFIResult> {
    let text = CString::new(json.to_string()).map_err(|e| {
        PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorSerialization,
            format!("the batch JSON could not be written: {e}"),
        )
    })?;
    *out = text.into_raw();
    Ok(())
}

/// Sign, send and wait for one atomic batch of `identity_id`, an identity of the wallet.
///
/// `items_json` is a JSON list of at least two items in wire order, each an object whose
/// `kind` names it, the list `dash_sdk_batch_execute` takes. The wallet chooses the signing
/// key: an `AUTHENTICATION` key at the highest level any item demands (`CRITICAL` with a
/// token item) whose bounds cover every item; a `TRANSFER` key never signs a batch of
/// several items. `user_fee_increase` applies to the whole batch, 0 for none.
///
/// On success `*out_result_json` is `{"result": <outcome>, "intent": <record>}`: the
/// outcome in the JSON of `dash_sdk_batch_execute`, the final state and, when the node sent
/// one, the receipt that proves execution, and the wallet's record of the batch. On failure
/// `*out_error_json` is `{"error": <typed refusal or null>, "intent": <record or null>}`
/// whenever there is a typed refusal or a signed batch, and null otherwise. A record that is
/// `unresolved` may still execute: its nonces stay reserved and the wallet keeps both
/// attempts, the exact bytes sent, until a proof resolves it; never send its items again one
/// by one. Free both strings with `platform_wallet_string_free`.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `items_json` must be a NUL-terminated string.
/// - `signer_handle` must be a valid `SignerHandle`, which the caller keeps owning.
/// - `out_result_json` and `out_error_json` must be writable.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_batch_execute(
    wallet_handle: Handle,
    identity_id: *const u8,
    items_json: *const c_char,
    user_fee_increase: u16,
    signer_handle: *mut SignerHandle,
    out_result_json: *mut *mut c_char,
    out_error_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(items_json);
    check_ptr!(signer_handle);
    check_ptr!(out_result_json);
    check_ptr!(out_error_json);
    *out_result_json = ptr::null_mut();
    *out_error_json = ptr::null_mut();

    let identity_id: Identifier = unwrap_result_or_return!(read_identifier(identity_id));
    let items = match CStr::from_ptr(items_json)
        .to_str()
        .map_err(FFIError::from)
        .and_then(batch_items_from_json)
    {
        Ok(items) => items,
        Err(e) => {
            return PlatformWalletFFIResult::err(
                PlatformWalletFFIResultCode::ErrorInvalidParameter,
                e.to_string(),
            )
        }
    };
    if items.len() < MIN_BATCH_ITEMS {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            format!(
                "a batch takes at least {MIN_BATCH_ITEMS} items; send one item with its own call"
            ),
        );
    }
    let settings = (user_fee_increase > 0).then(|| PutSettings {
        user_fee_increase: Some(user_fee_increase),
        ..Default::default()
    });
    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wallet = wallet.clone();
        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let resolved = ResolvedBatch::resolve(wallet.sdk(), identity_id, items)
                .await
                .map_err(Failure::Items)?;
            let items = resolved.batch_items().map_err(Failure::Items)?;
            let store = wallet.pending_batch_store();
            wallet
                .identity()
                .submit_batch(
                    &identity_id,
                    items,
                    signer,
                    BatchSubmitOptions {
                        settings,
                        ..Default::default()
                    },
                    &*store,
                )
                .await
                .map_err(Failure::Batch)
        })
    });
    let outcome = unwrap_option_or_return!(option);
    match outcome {
        Ok(outcome) => {
            let json = json!({
                "result": batch_result_to_json(&outcome.result),
                "intent": pending_batch_to_json(&outcome.intent),
            });
            unwrap_result_or_return!(write_json(out_result_json, &json));
            PlatformWalletFFIResult::ok()
        }
        Err(Failure::Items(e)) => {
            // Platform could not be read, or the items are not what Platform holds.
            let code = match e {
                FFIError::SDKError(_) | FFIError::SDKCallFailed { .. } => {
                    PlatformWalletFFIResultCode::ErrorWalletOperation
                }
                _ => PlatformWalletFFIResultCode::ErrorInvalidParameter,
            };
            PlatformWalletFFIResult::err(code, e.to_string())
        }
        Err(Failure::Batch(WalletBatchError::Wallet(e))) => e.into(),
        Err(Failure::Batch(WalletBatchError::Batch { error, intent })) => {
            if let Some(json) = batch_failure_to_json(&error, intent.as_deref()) {
                unwrap_result_or_return!(write_json(out_error_json, &json));
            }
            PlatformWalletFFIResult::from_batch_error(error, intent.is_some())
        }
    }
}

#[cfg(test)]
mod tests;
