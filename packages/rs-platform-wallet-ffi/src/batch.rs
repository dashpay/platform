//! `platform_wallet_batch_execute`: one atomic batch of document and token items, signed by
//! an identity of the wallet with the key the wallet chooses.
//!
//! The items are the same tagged JSON list `dash_sdk_batch_execute` takes, and the outcome
//! and the typed refusal the same JSON it returns. Beside them comes the wallet's record of
//! the batch (`intent`): what proofs established about it and the nonces it still holds.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

use dash_sdk::platform::transition::batch::ResolvedBatch;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::Error as SdkError;
use dpp::platform_value::string_encoding::Encoding;
use dpp::prelude::Identifier;
use platform_wallet::wallet::identity::network::{
    BatchSubmitOptions, PendingBatch, PendingBatchState, WalletBatchError, WalletBatchOutcome,
    MIN_BATCH_ITEMS,
};
use platform_wallet::{
    handback_failure_payment_class, pending_batch_recovery_failure_payment_class,
    PendingBatchRecoveryError, PlatformWalletError,
};
use rs_sdk_ffi::{
    batch_failure_to_json, batch_items_from_json, batch_result_to_json, signed_batch_to_json,
    BatchIntentAttempt, BatchIntentState, FFIError, SignedBatch, SignerHandle, VTableSigner,
};
use serde_json::{json, Value};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::runtime::{block_on_worker, ensure_not_on_runtime};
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

/// The wallet's record of a batch: the signed batch every failure envelope carries
/// (`intent_id`, `attempts`, `state`, `may_still_execute`, `never_sent`, as
/// `dash_sdk_batch_execute` writes it), and the wallet's own fields beside it: the signer, the
/// nonces it reserved, still holds and consumed, and the notes of its bundle proved spent
/// elsewhere.
pub fn pending_batch_to_json(batch: &PendingBatch) -> Value {
    record_to_json(batch, batch.may_still_execute(), false)
}

/// The record of a batch with the wallet's answers on it: those of the record itself, or those
/// of the failure it is returned with, which also knows which step failed.
fn record_to_json(batch: &PendingBatch, may_still_execute: bool, never_sent: bool) -> Value {
    let state = match batch.state {
        PendingBatchState::Unresolved => BatchIntentState::Unresolved,
        PendingBatchState::Included {
            attempt_id,
            receipt,
        } => BatchIntentState::Included {
            attempt_id,
            receipt,
        },
        PendingBatchState::FirstNonceConsumed => BatchIntentState::FirstNonceConsumed,
    };
    let mut json = signed_batch_to_json(&SignedBatch {
        intent_id: batch.intent_id,
        attempts: batch
            .attempts
            .iter()
            .map(|attempt| BatchIntentAttempt { raw: attempt.raw() })
            .collect(),
        state,
        may_still_execute,
        never_sent,
    });
    if let Value::Object(fields) = &mut json {
        fields.insert(
            "identity_id".into(),
            batch.identity_id.to_string(Encoding::Base58).into(),
        );
        fields.insert(
            "first_contract".into(),
            batch.first_contract.to_string(Encoding::Base58).into(),
        );
        fields.insert("nonces".into(), nonces(batch, false));
        fields.insert("held_nonces".into(), nonces(batch, true));
        fields.insert(
            "consumed_nonces".into(),
            batch
                .consumed_nonces()
                .into_iter()
                .map(|(contract_id, nonce)| {
                    json!({
                        "contract_id": contract_id.to_string(Encoding::Base58),
                        "nonce": nonce,
                    })
                })
                .collect(),
        );
        fields.insert(
            "notes_spent_elsewhere".into(),
            batch
                .notes_spent_elsewhere
                .iter()
                .map(hex::encode)
                .collect(),
        );
    }
    json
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
/// The wallet keeps the batch in its durable store until a proof resolves it: the shielded
/// store its manager opened in `platform_wallet_manager_configure_shielded`, which every wallet
/// of that manager has from then on, whether it was created or loaded before or after. No
/// `platform_wallet_manager_bind_shielded` and no seed is needed. A wallet with no store
/// available signs nothing and returns the error of
/// `PlatformWalletError::PendingBatchStoreUnavailable` (code 110), with no envelope: its
/// manager has not configured shielded support (which a build without the `shielded` feature
/// cannot), and no Rust caller attached a store with `PlatformWallet::set_pending_batch_store`. `platform_wallet_batch_list_pending`,
/// `platform_wallet_batch_retry_pending` and `platform_wallet_batch_resolve_pending` read the
/// same store and return the same code without it.
///
/// On success `*out_result_json` is `{"result": <outcome>, "intent": <record>}`: the
/// outcome in the JSON of `dash_sdk_batch_execute`, the final state and, when the node sent
/// one, the receipt that proves execution, and the wallet's record of the batch. On failure
/// `*out_error_json` is the envelope `dash_sdk_batch_execute` writes, `{"error": <typed
/// refusal or null>, "intent": <record or null>}`, whenever there is a typed refusal or a
/// signed batch, and null otherwise. The record has the signed batch's fields (`intent_id`,
/// `attempts`, `state`, `may_still_execute`, `never_sent`) and the wallet's own beside them.
/// While its `may_still_execute` is true the batch was signed and may still execute: its
/// nonces stay reserved and the wallet keeps both attempts, the exact bytes sent, until a
/// proof resolves it; never sign its items again, together or one by one. `never_sent` is true
/// for a batch that was signed and never left the wallet: it cannot execute, although its
/// state is `unresolved`. A missing record does not show that nothing was sent: read the
/// result's payment class. `NotSent` signed nothing, and so did an argument this function
/// refused, which has no class. `MaybeSent` is an outcome that could not be handed back: the
/// batch may have executed, so do not sign its items again. That
/// `platform_wallet_batch_list_pending` does not list it shows nothing either, since an
/// executed batch leaves that list. Free both strings with `platform_wallet_string_free`.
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

    if let Err(result) = ensure_not_on_runtime("platform wallet batch") {
        return result;
    }
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wallet = wallet.clone();
        block_on_worker(async move {
            // Before anything is read, reserved or signed: a wallet with nowhere durable to
            // keep the batch signs none.
            let store = wallet.pending_batch_store()?;
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            let resolved = ResolvedBatch::resolve(wallet.sdk(), identity_id, items)
                .await
                .map_err(|error| WalletBatchError::Batch {
                    error,
                    intent: None,
                })?;
            let items = resolved
                .batch_items()
                .map_err(|error| WalletBatchError::Batch {
                    error: error.into(),
                    intent: None,
                })?;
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
        })
    });
    let outcome = unwrap_option_or_return!(option);
    match outcome.and_then(batch_outcome_to_json) {
        Ok(json) => {
            unwrap_result_or_return!(write_json(out_result_json, &json).map_err(not_handed_back));
            PlatformWalletFFIResult::ok()
        }
        Err(error) => {
            let (json, result) = batch_failure(error);
            if let Some(json) = json {
                unwrap_result_or_return!(write_json(out_error_json, &json).map_err(not_handed_back));
            }
            result
        }
    }
}

/// The failure of a batch whose outcome or record could not be written: it may have been sent,
/// and the host has no record that says so, so the class does.
fn not_handed_back(failure: PlatformWalletFFIResult) -> PlatformWalletFFIResult {
    failure.with_payment_class(handback_failure_payment_class())
}

fn batch_outcome_to_json(outcome: WalletBatchOutcome) -> Result<Value, WalletBatchError> {
    match batch_result_to_json(&outcome.result) {
        Ok(result) => Ok(json!({
            "result": result,
            "intent": pending_batch_to_json(&outcome.intent),
        })),
        Err(error) => Err(WalletBatchError::Batch {
            error: match error {
                FFIError::SDKError(source) => source,
                other => SdkError::Generic(other.to_string()),
            }
            .into(),
            intent: Some(Box::new(outcome.intent)),
        }),
    }
}

/// The failure envelope and the result of a batch that returned no outcome. The envelope's
/// `intent` is present whenever the batch was signed, its record kept or not, and carries the
/// wallet's answers on this failure.
pub(crate) fn batch_failure(error: WalletBatchError) -> (Option<Value>, PlatformWalletFFIResult) {
    let class = error.payment_class();
    let record = error
        .signed_intent()
        .map(|batch| record_to_json(batch, error.may_still_execute(), error.never_sent()));
    match error {
        WalletBatchError::Wallet(e) => (
            None,
            PlatformWalletFFIResult::from(e).with_payment_class(class),
        ),
        WalletBatchError::NotStored { error, .. } => (
            Some(json!({"error": null, "intent": record})),
            PlatformWalletFFIResult::from(error).with_payment_class(class),
        ),
        WalletBatchError::Batch { error, .. } => (
            batch_failure_to_json(&error, record),
            PlatformWalletFFIResult::from_batch_error(error, class),
        ),
    }
}

/// List the wallet's unresolved batches for this identity, oldest first. The result is
/// a JSON array of wallet intent records in the same format as `platform_wallet_batch_execute`.
/// Free the returned string with `platform_wallet_string_free`.
///
/// # Safety
/// `identity_id` must point to 32 readable bytes and `out_result_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_batch_list_pending(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_result_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    check_ptr!(out_result_json);
    *out_result_json = ptr::null_mut();
    check_ptr!(identity_id);
    catch_panic_to_code(
        "list pending batches",
        PlatformWalletFFIResultCode::ErrorPendingBatchLookup,
        None,
        "The pending batches could not be read.",
        || {
            unwrap_result_or_return!(ensure_not_on_runtime("list pending batches"));
            let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
            let wallet = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, Clone::clone);
            let wallet = unwrap_option_or_return!(wallet);
            let batches = block_on_worker(async move { wallet.pending_batches(identity_id).await });
            let batches = unwrap_result_or_return!(batches.map_err(lookup_error));
            let json = Value::Array(batches.iter().map(pending_batch_to_json).collect());
            unwrap_result_or_return!(write_json(out_result_json, &json));
            PlatformWalletFFIResult::ok()
        },
    )
}

fn lookup_error(error: PlatformWalletError) -> PlatformWalletFFIResult {
    if matches!(error, PlatformWalletError::PendingBatchStoreUnavailable) {
        return error.into();
    }
    PlatformWalletFFIResult::err(
        PlatformWalletFFIResultCode::ErrorPendingBatchLookup,
        error.to_string(),
    )
}

/// Resend the exact attempt stored by the wallet without signing. The returned
/// record can still be unresolved. Free the JSON with `platform_wallet_string_free`.
/// On failure, consult the pending records before making any further submission.
///
/// # Safety
/// Both ids must point to 32 readable bytes. The output slot must be writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_batch_retry_pending(
    wallet_handle: Handle,
    identity_id: *const u8,
    intent_id: *const u8,
    out_result_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    let class = pending_batch_recovery_failure_payment_class();
    let result = catch_panic_to_code(
        "retry pending batch",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        Some(class),
        "Do not sign again until resolved.",
        || {
            check_ptr!(out_result_json);
            *out_result_json = ptr::null_mut();
            check_ptr!(identity_id);
            check_ptr!(intent_id);
            unwrap_result_or_return!(ensure_not_on_runtime("retry pending batch"));
            let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
            let intent_id = *intent_id.cast::<[u8; 32]>();
            let wallet = unwrap_option_or_return!(
                PLATFORM_WALLET_STORAGE.with_item(wallet_handle, Clone::clone)
            );
            let batch = unwrap_result_or_return!(block_on_worker(async move {
                let store = wallet.pending_batch_store()?;
                wallet
                    .identity()
                    .retry_pending_batch(&identity_id, intent_id, &*store)
                    .await
            }));
            unwrap_result_or_return!(write_json(out_result_json, &pending_batch_to_json(&batch)));
            PlatformWalletFFIResult::ok()
        },
    );
    if result.code == PlatformWalletFFIResultCode::Success {
        result
    } else {
        result.with_payment_class(class)
    }
}

/// Reconcile a stored batch by proof, without signing or broadcasting. Call only after
/// submission has returned. Pass the 32 bytes decoded from the record's hex `intent_id`.
/// On success the result is the updated wallet intent record. An `unresolved` state still
/// holds its nonces. On a reconciliation error the error output carries
/// `{"error":null,"intent":<stored record>}`, whose `may_still_execute` is the wallet's answer
/// on the failed resolution. Lookup failures have no record to return.
/// Every failure carries `MaybeSent` and is non-retryable, even without an envelope.
/// Free each non-null string with `platform_wallet_string_free`.
///
/// # Safety
/// Both IDs must point to 32 readable bytes. The output slots must be distinct and writable.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_batch_resolve_pending(
    wallet_handle: Handle,
    identity_id: *const u8,
    intent_id: *const u8,
    out_result_json: *mut *mut c_char,
    out_error_json: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    // Guards and output failures have no wallet error to carry the recovery class.
    let mut class = pending_batch_recovery_failure_payment_class();
    let result = catch_panic_to_code(
        "resolve pending batch",
        PlatformWalletFFIResultCode::ErrorPendingBatchResolution,
        Some(class),
        "Do not sign again until resolved.",
        || {
            check_ptr!(out_result_json);
            *out_result_json = ptr::null_mut();
            check_ptr!(out_error_json);
            *out_error_json = ptr::null_mut();
            check_ptr!(identity_id);
            check_ptr!(intent_id);
            unwrap_result_or_return!(ensure_not_on_runtime("resolve pending batch"));
            let identity_id = unwrap_result_or_return!(read_identifier(identity_id));
            let intent_id = *intent_id.cast::<[u8; 32]>();
            let wallet = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, Clone::clone);
            let wallet = unwrap_option_or_return!(wallet);
            let outcome = block_on_worker(async move {
                wallet.resolve_pending_batch(identity_id, intent_id).await
            });
            match outcome {
                Ok(batch) => {
                    unwrap_result_or_return!(write_json(
                        out_result_json,
                        &pending_batch_to_json(&batch)
                    ));
                    PlatformWalletFFIResult::ok()
                }
                Err(error) => {
                    let code = match &error {
                        PendingBatchRecoveryError::StoreUnavailable => {
                            PlatformWalletFFIResultCode::ErrorPendingBatchStoreUnavailable
                        }
                        PendingBatchRecoveryError::Lookup(_) => {
                            PlatformWalletFFIResultCode::ErrorPendingBatchLookup
                        }
                        PendingBatchRecoveryError::NotFound => {
                            PlatformWalletFFIResultCode::ErrorPendingBatchNotFound
                        }
                        PendingBatchRecoveryError::Resolution { record, .. } => {
                            let record = record_to_json(record, error.may_still_execute(), false);
                            let envelope = json!({"error": null, "intent": record});
                            unwrap_result_or_return!(write_json(out_error_json, &envelope));
                            PlatformWalletFFIResultCode::ErrorPendingBatchResolution
                        }
                    };
                    class = error.payment_class();
                    PlatformWalletFFIResult::err(code, error.to_string())
                }
            }
        },
    );
    if result.code == PlatformWalletFFIResultCode::Success {
        result
    } else {
        result.with_payment_class(class)
    }
}

#[cfg(test)]
mod tests;
