//! `dash_sdk_batch_execute`: one atomic batch of document and token items, with a key and
//! a signer the host chooses.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use dash_sdk::dpp::identity::IdentityPublicKey;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::transition::batch::{
    BatchBuilder, BatchError, BatchItemRequest, ResolvedBatch,
};
use dash_sdk::platform::transition::broadcast::StateTransitionWaitResult;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dash_sdk::Sdk;
use tracing::warn;

use super::error_json::batch_error_to_dash_sdk_error;
use super::intent_json::{batch_failure_to_json, signed_batch_to_json, SignedBatch};
use super::item::{batch_items_from_json, MIN_BATCH_ITEMS};
use super::result_json::{merged_batch_state, signed_batch_result_to_json};
use crate::sdk::SDKWrapper;
use crate::signer::{VTableSigner, VTableSignerRef};
use crate::types::{DashSDKPutSettings, IdentityPublicKeyHandle, SDKHandle, SignerHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Why a batch returned no result: a failure before the SDK's batch call, or the SDK's
/// batch error with the batch it signed, if it got that far.
#[derive(Debug)]
pub enum BatchFailure {
    /// The items or the inputs were refused, or Platform could not be read, before anything
    /// was signed.
    Ffi(FFIError),
    /// The SDK's batch error. `intent` is the signed batch, present for every failure after
    /// signing, typed or not: unless it is resolved, it may still execute and must not be
    /// signed again.
    Batch {
        error: BatchError,
        intent: Option<SignedBatch>,
    },
}

impl From<FFIError> for BatchFailure {
    fn from(error: FFIError) -> Self {
        Self::Ffi(error)
    }
}

/// Resolve `items`, read the signer's proved balance, then build, sign, send and wait for
/// one atomic batch of `owner_id`, signed with `key`. The SDK reserves the nonces, checks
/// the floor and verifies the outcome. A batch that a proof does not resolve keeps its
/// nonces reserved for the life of the SDK; only proved usable nonces return to it.
pub async fn execute_batch(
    sdk: &Sdk,
    owner_id: Identifier,
    items: Vec<BatchItemRequest>,
    key: &IdentityPublicKey,
    signer: &VTableSigner,
    settings: Option<PutSettings>,
) -> Result<StateTransitionWaitResult, BatchFailure> {
    execute_signed_batch(sdk, owner_id, items, key, signer, settings)
        .await
        .map(|(wait, _)| wait)
}

async fn execute_signed_batch(
    sdk: &Sdk,
    owner_id: Identifier,
    items: Vec<BatchItemRequest>,
    key: &IdentityPublicKey,
    signer: &VTableSigner,
    settings: Option<PutSettings>,
) -> Result<(StateTransitionWaitResult, SignedBatch), BatchFailure> {
    if items.len() < MIN_BATCH_ITEMS {
        return Err(FFIError::InvalidParameter(format!(
            "a batch takes at least {MIN_BATCH_ITEMS} items; send one item with its own call"
        ))
        .into());
    }
    let resolved = ResolvedBatch::resolve(sdk, owner_id, items)
        .await
        .map_err(|error| BatchFailure::Batch {
            error,
            intent: None,
        })?;
    let balance = IdentityBalance::fetch(sdk, owner_id)
        .await
        .map_err(|e| FFIError::sdk_call_failed("fetch the signer's balance", e))?
        .ok_or_else(|| FFIError::NotFound(format!("identity {owner_id}")))?;

    let mut builder = BatchBuilder::new(owner_id, balance);
    if let Some(settings) = settings {
        builder = builder.with_settings(settings);
    }
    for item in resolved.batch_items().map_err(FFIError::SDKError)? {
        builder = builder.with_item(item);
    }
    let signer = VTableSignerRef(signer);
    let mut intent = builder
        .build(sdk, key, &signer, None)
        .await
        .map_err(|error| BatchFailure::Batch {
            error,
            intent: None,
        })?;
    let outcome = match intent.submit(&signer, None, None).await {
        Ok(()) => intent.wait().await,
        Err(error) => Err(error),
    };
    if let Err(e) = intent.reconcile_nonces().await {
        warn!(error = %e, "batch nonces could not be reconciled; all stay reserved");
    }
    // Check the proof shape while a failure can still carry the signed intent.
    outcome
        .and_then(|wait| {
            merged_batch_state(&wait)?;
            Ok((wait, SignedBatch::of(&intent)))
        })
        .map_err(|error| BatchFailure::Batch {
            error,
            intent: Some(SignedBatch::of(&intent)),
        })
}

unsafe fn write_error_json(out_error_json: *mut *mut c_char, json: Option<serde_json::Value>) {
    if out_error_json.is_null() {
        return;
    }
    *out_error_json = json
        .and_then(|json| CString::new(json.to_string()).ok())
        .map_or(std::ptr::null_mut(), CString::into_raw);
}

/// Build, sign, send and wait for one atomic batch of document and token items.
///
/// # Parameters
/// - `sdk_handle`: SDK handle
/// - `owner_id`: the 32-byte id of the identity that signs and pays for the batch
/// - `items_json`: a JSON list of at least two items in wire order, each an object whose
///   `kind` names it: `document_create`, `document_replace`, `document_delete`,
///   `document_transfer`, `document_update_price`, `document_purchase`, `token_mint`,
///   `token_burn`, `token_transfer`, `token_freeze`, `token_unfreeze`,
///   `token_destroy_frozen_funds`, `token_claim`, `token_emergency_action`, `token_set_price`
///   or `token_direct_purchase`, with the inputs of its single-item call. Identifiers are
///   base58 strings. A field an item does not take is refused.
/// - `identity_public_key_handle`: the `AUTHENTICATION` key that signs, at the highest
///   level any item demands (`CRITICAL` with a token item)
/// - `signer_handle`: the signer of that key
/// - `put_settings`: optional; its `user_fee_increase` applies to the whole batch, and its
///   `skip_state_before_block` set to true asks the node for no state before the block
/// - `out_error_json`: optional; on failure, set to `{"error": <typed refusal | null>,
///   "intent": <signed batch | null>}` whenever there is a typed refusal or a signed batch,
///   otherwise null (free it with `dash_sdk_string_free`)
///
/// # Returns
/// On success a string result: the JSON of the outcome, `{"items": [...], "batch_entries":
/// [...], "guarantee": {...}, "owner_balance": ..., "metadata": {...}, "receipt": ...,
/// "state_before_block": {...} }`, with
/// an additional signed `intent`, one item per batch item in wire order and `receipt` null when the node sent none.
/// `state_before_block` is `{"type": "not_in_response", "tag": 0}`, `{"type": "not_readable",
/// "tag": 1}` or `{"type": "verified", "tag": 2, "items": [...], "batch_entries": [...],
/// "owner_balance": ..., "metadata": {...}}`: what the batch's keys held at the block before
/// the outcome's, verified, in the shape of the outcome's final state. On
/// failure an error, and in `out_error_json` the typed refusal (`insufficient_balance`,
/// `refused`, `missing_detail`, `execution_not_proved`) or null, and the signed batch
/// (`{"intent_id", "attempts": [{"id", "form", "transaction", "witness"}], "state",
/// "may_still_execute", "never_sent"}`) or null. While `may_still_execute` is true the batch
/// was signed and may still execute, after a timeout or a lost connection as much as after a
/// refusal: its nonces stay reserved, and the items must not be signed again, together or one
/// by one. `never_sent` is always false here: only a wallet establishes it.
///
/// # Safety
/// - `sdk_handle`, `identity_public_key_handle` and `signer_handle` must be valid handles.
/// - `owner_id` must point to 32 readable bytes.
/// - `items_json` must be a NUL-terminated string.
/// - `put_settings` may be null; when non-null it must be a valid `DashSDKPutSettings`.
/// - `out_error_json` may be null; when non-null it must be writable.
/// - Free the result with `dash_sdk_result_free`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_batch_execute(
    sdk_handle: *mut SDKHandle,
    owner_id: *const u8,
    items_json: *const c_char,
    identity_public_key_handle: *const IdentityPublicKeyHandle,
    signer_handle: *const SignerHandle,
    put_settings: *const DashSDKPutSettings,
    out_error_json: *mut *mut c_char,
) -> DashSDKResult {
    write_error_json(out_error_json, None);
    if sdk_handle.is_null()
        || owner_id.is_null()
        || items_json.is_null()
        || identity_public_key_handle.is_null()
        || signer_handle.is_null()
    {
        return DashSDKResult::error(DashSDKError::new(
            DashSDKErrorCode::InvalidParameter,
            "One or more required parameters is null".to_string(),
        ));
    }
    let items = match CStr::from_ptr(items_json)
        .to_str()
        .map_err(FFIError::from)
        .and_then(batch_items_from_json)
    {
        Ok(items) => items,
        Err(e) => return DashSDKResult::error(e.into()),
    };
    let owner_id = match Identifier::from_bytes(std::slice::from_raw_parts(owner_id, 32)) {
        Ok(owner_id) => owner_id,
        Err(e) => {
            return DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::InvalidParameter,
                format!("Invalid owner id: {e}"),
            ))
        }
    };
    let wrapper = &*(sdk_handle as *const SDKWrapper);
    let key = &*(identity_public_key_handle as *const IdentityPublicKey);
    let signer = &*(signer_handle as *const VTableSigner);
    let settings = crate::identity::convert_put_settings(put_settings);

    // The worker thread the runtime drives the batch on is outside any Tokio runtime, so a
    // host calling from inside one gets an answer, not a panic.
    let outcome = match wrapper.runtime.try_block_on(execute_signed_batch(
        &wrapper.sdk,
        owner_id,
        items,
        key,
        signer,
        settings,
    )) {
        Ok(outcome) => outcome,
        Err(e) => return DashSDKResult::error(e.into()),
    };
    match outcome {
        Ok((result, intent)) => {
            let json = match signed_batch_result_to_json(&result, &intent) {
                Ok(json) => json,
                Err(error) => return DashSDKResult::error(error.into()),
            };
            match CString::new(json.to_string()) {
                Ok(json) => DashSDKResult::success_string(json.into_raw()),
                Err(e) => DashSDKResult::error(DashSDKError::new(
                    DashSDKErrorCode::SerializationError,
                    format!("the batch result could not be written as JSON: {e}"),
                )),
            }
        }
        Err(BatchFailure::Ffi(e)) => DashSDKResult::error(e.into()),
        Err(BatchFailure::Batch { error, intent }) => {
            let intent = intent.as_ref().map(signed_batch_to_json);
            write_error_json(out_error_json, batch_failure_to_json(&error, intent));
            DashSDKResult::error(batch_error_to_dash_sdk_error(error, owner_id))
        }
    }
}
