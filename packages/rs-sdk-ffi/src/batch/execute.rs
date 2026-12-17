//! `dash_sdk_batch_execute`: one atomic batch of document and token items, with a key and
//! a signer the host chooses.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use dash_sdk::dpp::identity::IdentityPublicKey;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::transition::batch::{BatchBuilder, BatchError, BatchResult};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dash_sdk::Sdk;
use tracing::warn;

use super::error_json::{batch_error_to_dash_sdk_error, batch_error_to_json};
use super::item::{batch_items_from_json, BatchItemJson, ResolvedBatch, MIN_BATCH_ITEMS};
use super::result_json::batch_result_to_json;
use crate::sdk::SDKWrapper;
use crate::signer::{VTableSigner, VTableSignerRef};
use crate::types::{DashSDKPutSettings, IdentityPublicKeyHandle, SDKHandle, SignerHandle};
use crate::{DashSDKError, DashSDKErrorCode, DashSDKResult, FFIError};

/// Why a batch returned no result: a failure before the SDK's batch call, or the SDK's
/// batch error.
#[derive(Debug)]
pub enum BatchFailure {
    /// The items or the inputs were refused, or Platform could not be read, before anything
    /// was signed.
    Ffi(FFIError),
    /// The SDK's batch error.
    Batch(BatchError),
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
    items: Vec<BatchItemJson>,
    key: &IdentityPublicKey,
    signer: &VTableSigner,
    settings: Option<PutSettings>,
) -> Result<BatchResult, BatchFailure> {
    if items.len() < MIN_BATCH_ITEMS {
        return Err(FFIError::InvalidParameter(format!(
            "a batch takes at least {MIN_BATCH_ITEMS} items; send one item with its own call"
        ))
        .into());
    }
    let resolved = ResolvedBatch::resolve(sdk, owner_id, items).await?;
    let balance = IdentityBalance::fetch(sdk, owner_id)
        .await
        .map_err(|e| FFIError::sdk_call_failed("fetch the signer's balance", e))?
        .ok_or_else(|| FFIError::NotFound(format!("identity {owner_id}")))?;

    let mut builder = BatchBuilder::new(owner_id, balance);
    if let Some(settings) = settings {
        builder = builder.with_settings(settings);
    }
    for item in resolved.batch_items()? {
        builder = builder.with_item(item);
    }
    let signer = VTableSignerRef(signer);
    let mut intent = builder
        .build(sdk, key, &signer, None)
        .await
        .map_err(BatchFailure::Batch)?;
    let outcome = match intent.submit(&signer, None, None).await {
        Ok(()) => intent.wait().await,
        Err(error) => Err(error),
    };
    if let Err(e) = intent.reconcile_nonces().await {
        warn!(error = %e, "batch nonces could not be reconciled; all stay reserved");
    }
    outcome.map_err(BatchFailure::Batch)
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
/// - `put_settings`: optional; its `user_fee_increase` applies to the whole batch
/// - `out_error_json`: optional; on a typed batch error, set to its JSON (free it with
///   `dash_sdk_string_free`), otherwise null
///
/// # Returns
/// On success a string result: the JSON of the outcome, `{"items": [...], "batch_cells":
/// [...], "guarantee": {...}, "owner_balance": ..., "metadata": {...}, "receipt": ... }`, with
/// one item per batch item in wire order and `receipt` null when the node sent none. On
/// failure an error, with `out_error_json` set for `insufficient_balance`, `refused`,
/// `missing_detail` and `execution_not_proved`. A batch that was sent and not proved
/// resolved may still execute: its nonces stay reserved and the items must not be sent
/// again one by one.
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

    let outcome = wrapper.runtime.block_on(execute_batch(
        &wrapper.sdk,
        owner_id,
        items,
        key,
        signer,
        settings,
    ));
    match outcome {
        Ok(result) => match CString::new(batch_result_to_json(&result).to_string()) {
            Ok(json) => DashSDKResult::success_string(json.into_raw()),
            Err(e) => DashSDKResult::error(DashSDKError::new(
                DashSDKErrorCode::SerializationError,
                format!("the batch result could not be written as JSON: {e}"),
            )),
        },
        Err(BatchFailure::Ffi(e)) => DashSDKResult::error(e.into()),
        Err(BatchFailure::Batch(e)) => {
            write_error_json(out_error_json, batch_error_to_json(&e));
            DashSDKResult::error(batch_error_to_dash_sdk_error(e, owner_id))
        }
    }
}
