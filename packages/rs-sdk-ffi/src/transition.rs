//! Opaque signed pairs. The SDK owns encoding, verification and fallback.
use crate::sdk::SDKWrapper;
use crate::{
    receipt_to_json, DashSDKResult, FFIError, IdentityPublicKeyHandle, SDKHandle, SignerHandle,
    VTableSigner,
};
use dash_sdk::dpp::identity::IdentityPublicKey;
use dash_sdk::dpp::serialization::PlatformDeserializableUntrusted;
use dash_sdk::dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dash_sdk::dpp::state_transition::split_form::{RawStateTransition, StateTransitionForm};
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::identity_intent::IdentityTransitionIntent;
use dash_sdk::Error;
use serde_json::{json, Value};
use std::ffi::{c_char, c_void, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::{ptr, slice};

pub(crate) fn attempt_json(raw: &RawStateTransition) -> Value {
    json!({
        "id": hex::encode(raw.id()),
        "form": match raw.form() {
            StateTransitionForm::Split => "split",
            StateTransitionForm::Legacy => "legacy",
        },
        "transaction": hex::encode(&raw.transaction),
        "witness": raw.witness.as_ref().map(hex::encode),
    })
}

fn result(call: impl FnOnce() -> Result<Value, FFIError>) -> DashSDKResult {
    match catch_unwind(AssertUnwindSafe(|| {
        let json = call()?;
        Ok::<_, FFIError>(CString::new(json.to_string())?)
    })) {
        Ok(Ok(text)) => DashSDKResult::success_string(text.into_raw()),
        Ok(Err(error)) => DashSDKResult::error(error.into()),
        Err(_) => {
            DashSDKResult::error(FFIError::InternalError("transition call panicked".into()).into())
        }
    }
}

unsafe fn bytes<'a>(p: *const u8, len: usize) -> Result<&'a [u8], FFIError> {
    if len == 0 {
        return Ok(&[]);
    }
    if p.is_null() || len > isize::MAX as usize {
        return Err(FFIError::InvalidParameter("invalid byte buffer".into()));
    }
    Ok(slice::from_raw_parts(p, len))
}

unsafe fn pair(
    tx: *const u8,
    len: usize,
    witness: *const u8,
    witness_len: usize,
) -> Result<RawStateTransition, FFIError> {
    Ok(RawStateTransition {
        transaction: bytes(tx, len)?.to_vec(),
        witness: if witness_len == 0 {
            None
        } else {
            Some(bytes(witness, witness_len)?.to_vec())
        },
    })
}

/// Copy an opaque pair and return its DPP id, form and bytes as hex JSON.
/// This does not validate a submission. Free with `dash_sdk_result_free`.
///
/// # Safety
/// Nonempty buffers must be readable for their lengths. Either pointer may be
/// null for length zero. An empty witness represents absence.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_transition_pair(
    transaction: *const u8,
    transaction_len: usize,
    witness: *const u8,
    witness_len: usize,
) -> DashSDKResult {
    result(|| {
        let raw = pair(transaction, transaction_len, witness, witness_len)?;
        Ok(attempt_json(&raw))
    })
}

/// Broadcast the exact supplied bytes through the SDK. Transport retries reuse
/// the same pair. Success returns the pair JSON without proving inclusion.
/// Free with `dash_sdk_result_free`.
///
/// # Safety
/// Keep the SDK alive and buffers readable as for `dash_sdk_transition_pair`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_transition_broadcast(
    sdk: *mut SDKHandle,
    transaction: *const u8,
    transaction_len: usize,
    witness: *const u8,
    witness_len: usize,
) -> DashSDKResult {
    result(|| {
        let wrapper = sdk
            .cast::<SDKWrapper>()
            .as_ref()
            .ok_or(FFIError::NullPointer)?;
        let raw = pair(transaction, transaction_len, witness, witness_len)?;
        wrapper
            .runtime
            .try_block_on(raw.broadcast(&wrapper.sdk, None))??;
        Ok(attempt_json(&raw))
    })
}

/// Look up the SDK-verified receipt, also for a pruned pair. The result adds
/// a nullable `receipt` to the pair JSON. Free with `dash_sdk_result_free`.
///
/// # Safety
/// Keep the SDK alive and buffers readable as for `dash_sdk_transition_pair`.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_verified_transition_receipt(
    sdk: *mut SDKHandle,
    transaction: *const u8,
    transaction_len: usize,
    witness: *const u8,
    witness_len: usize,
) -> DashSDKResult {
    result(|| {
        let wrapper = sdk
            .cast::<SDKWrapper>()
            .as_ref()
            .ok_or(FFIError::NullPointer)?;
        let raw = pair(transaction, transaction_len, witness, witness_len)?;
        let receipt = wrapper
            .runtime
            .try_block_on(wrapper.sdk.verified_transition_receipt(&raw, None))??;
        let mut value = attempt_json(&raw);
        value["receipt"] = receipt_to_json(&receipt);
        Ok(value)
    })
}

/// Retained signed intent. It owns no signer or signing material.
pub struct IdentityIntentHandle(IdentityTransitionIntent);

/// Sign a tagged, serialized unsigned transition. Persist the returned first
/// pair before submitting. Retain the handle across failures and destroy it
/// with `dash_sdk_identity_intent_destroy`. Free the JSON with `dash_sdk_result_free`.
///
/// # Safety
/// All handles must be live. The bytes must be readable, the optional verified
/// limit must be null or readable and the output must be writable.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_intent_sign(
    sdk: *mut SDKHandle,
    unsigned: *const u8,
    unsigned_len: usize,
    key: *const IdentityPublicKeyHandle,
    signer: *const SignerHandle,
    verified_max_witness_bytes: *const u64,
    out: *mut *mut IdentityIntentHandle,
) -> DashSDKResult {
    result(|| {
        let out = out.as_mut().ok_or(FFIError::NullPointer)?;
        *out = ptr::null_mut();
        let wrapper = sdk
            .cast::<SDKWrapper>()
            .as_ref()
            .ok_or(FFIError::NullPointer)?;
        let key = key
            .cast::<IdentityPublicKey>()
            .as_ref()
            .ok_or(FFIError::NullPointer)?;
        let signer = signer
            .cast::<VTableSigner>()
            .as_ref()
            .ok_or(FFIError::NullPointer)?;
        let transition =
            StateTransition::deserialize_from_bytes_untrusted_exact(bytes(unsigned, unsigned_len)?)
                .map_err(|e| FFIError::InvalidParameter(e.to_string()))?;
        let verified_max_witness_bytes = verified_max_witness_bytes.as_ref().copied();
        let intent = wrapper.runtime.try_block_on(async {
            wrapper
                .sdk
                .ensure_valid_state_transition(&transition, None)
                .await?;
            IdentityTransitionIntent::sign(
                transition,
                key,
                signer,
                verified_max_witness_bytes,
                wrapper.sdk.version(),
            )
            .await
        })??;
        let first = intent.first_attempt();
        let value = attempt_json(first);
        *out = Box::into_raw(Box::new(IdentityIntentHandle(intent)));
        Ok(value)
    })
}

/// Read the original or current signed pair. Free with `dash_sdk_result_free`.
///
/// # Safety
/// The intent must be live and not in use by a submit call.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_intent_attempt(
    intent: *const IdentityIntentHandle,
    first: bool,
) -> DashSDKResult {
    result(|| {
        let intent = &intent.as_ref().ok_or(FFIError::NullPointer)?.0;
        let raw = if first {
            intent.first_attempt()
        } else {
            intent.current_attempt()
        };
        Ok(attempt_json(raw))
    })
}

/// Persist the supplied pair alongside the first. JSON is borrowed only for
/// this callback. Return true only once the record is durable.
pub type PersistTransitionCallback =
    Option<unsafe extern "C" fn(context: *mut c_void, attempt_json: *const c_char) -> bool>;

/// Submit with execution proof. The SDK retains any new attempt and invokes
/// the persistence callback before sending it. A failed write stops dispatch.
/// Returns the current pair and optional receipt. Free with `dash_sdk_result_free`.
///
/// # Safety
/// The SDK and signer must be live. Borrow the intent exclusively. The callback
/// and context must be valid on a worker thread until return and must not reenter
/// the intent or unwind.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_intent_submit(
    sdk: *mut SDKHandle,
    intent: *mut IdentityIntentHandle,
    signer: *const SignerHandle,
    persist: PersistTransitionCallback,
    context: *mut c_void,
) -> DashSDKResult {
    result(|| {
        let wrapper = sdk
            .cast::<SDKWrapper>()
            .as_ref()
            .ok_or(FFIError::NullPointer)?;
        let intent = &mut intent.as_mut().ok_or(FFIError::NullPointer)?.0;
        let signer = signer
            .cast::<VTableSigner>()
            .as_ref()
            .ok_or(FFIError::NullPointer)?;
        let persist = persist.ok_or(FFIError::NullPointer)?;
        let context = context as usize;
        let wait = wrapper
            .runtime
            .try_block_on(intent.submit_with_before_fallback_send(
                &wrapper.sdk,
                signer,
                StateTransitionProofGuarantee::ExecutionProved,
                None,
                move |raw| {
                    let value = attempt_json(raw);
                    async move {
                        let text = CString::new(value.to_string())
                            .map_err(|e| Error::Generic(e.to_string()))?;
                        if !persist(context as *mut c_void, text.as_ptr()) {
                            return Err(Error::Generic("attempt persistence failed".into()));
                        }
                        Ok(())
                    }
                },
            ))??;
        let raw = intent.current_attempt();
        let mut value = attempt_json(raw);
        value["receipt"] = receipt_to_json(&wait.receipt);
        Ok(value)
    })
}

/// Release a retained intent.
///
/// # Safety
/// Pass null or a live handle once, after all uses have returned.
#[no_mangle]
pub unsafe extern "C" fn dash_sdk_identity_intent_destroy(intent: *mut IdentityIntentHandle) {
    if !intent.is_null() {
        drop(Box::from_raw(intent));
    }
}

#[cfg(test)]
mod tests;
