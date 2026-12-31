//! JNI exports for the contract moderation and fee claim operations of a
//! wallet (protocol version 14): who of the wallet's identities may claim a
//! contract's fee pots and claiming one, who may moderate a contract and what
//! each may do, and the six moderation writes (moderate a user; delete,
//! restore or change the fields of a document; propose the deletion of a
//! settled document; approve a team action).
//!
//! Each export marshals ONE C function of `platform-wallet-ffi`
//! (`platform_wallet_contract_fee_claim*`, `platform_wallet_contract_moderation_offer`,
//! `platform_wallet_contract_user_moderate`, `platform_wallet_contract_document_*`,
//! `platform_wallet_contract_team_action_approve`). It reads the JVM
//! arguments, calls the C function, copies the JSON it wrote into a JVM
//! string and frees the Rust string with `platform_wallet_string_free`.
//!
//! rs-sdk, the wallet and Platform decide everything: the signing key, who
//! may claim or moderate what, and whether a target, document or team action
//! admits it. A JVM value the C type cannot hold (an id that is not 32 bytes,
//! a pot or action outside a byte, a string holding a NUL) throws code 1
//! (`InvalidParameter`) before any C call. A write is paid once the C
//! function returned success, so an output that cannot reach Kotlin throws
//! the handback failure (Rust's payment class) rather than a plain error.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.ContractModerationNative`
//! (beside the reads of `crate::contract_moderation`), driven by the
//! `ManagedPlatformWallet` extension functions of
//! `ManagedPlatformWalletContractModeration.kt` and
//! `ManagedPlatformWalletContractFeeClaims.kt`.

use crate::decision_proposals::{
    read_cstring, read_fixed_bytes, take_unpaid_wallet_json, take_wallet_json,
};
use crate::support::{guard, paid_jstring, take_pwffi_error, throw_sdk_exception};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong, jstring, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::{
    platform_wallet_contract_document_change_fields_with_wait_result,
    platform_wallet_contract_document_delete_with_wait_result,
    platform_wallet_contract_document_propose_settled_deletion_with_wait_result,
    platform_wallet_contract_document_restore_with_wait_result,
    platform_wallet_contract_fee_claim_eligibility,
    platform_wallet_contract_fee_claim_with_wait_result, platform_wallet_contract_moderation_offer,
    platform_wallet_contract_team_action_approve_with_wait_result,
    platform_wallet_contract_user_moderate_with_wait_result, PlatformWalletFFIResult,
};
use rs_sdk_ffi::SignerHandle;
use std::os::raw::c_char;
use std::ptr;

/// A byte the C functions take (a pot, an action); throws and returns `None`
/// for a value outside `0..=255`, so it can not truncate into a known one.
/// The C functions refuse any byte they do not know.
fn read_tag(env: &mut JNIEnv, value: jint, field: &str) -> Option<u8> {
    match u8::try_from(value) {
        Ok(tag) => Some(tag),
        Err(_) => {
            throw_sdk_exception(env, 1, &format!("{field} {value} is not a byte"));
            None
        }
    }
}

/// An optional 32-byte id: `Some(None)` for a null array, `Some(Some(_))` for
/// 32 bytes, `None` after throwing for any other length.
fn read_optional_id32(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Option<Option<[u8; 32]>> {
    if arr.is_null() {
        return Some(None);
    }
    read_fixed_bytes::<32>(env, arr, field).map(Some)
}

/// The signer handle as the C functions take it; throws and returns `None`
/// for 0, which is no signer.
pub(crate) fn read_signer(env: &mut JNIEnv, signer_handle: jlong) -> Option<*mut SignerHandle> {
    if signer_handle == 0 {
        throw_sdk_exception(env, 1, "signerHandle must not be 0");
        return None;
    }
    Some(signer_handle as *mut SignerHandle)
}

/// The pointer the C functions take for an optional id: null for `None`.
fn id_ptr(id: &Option<[u8; 32]>) -> *const u8 {
    id.as_ref().map_or(ptr::null(), |id| id.as_ptr())
}

/// The JSON a read wrote, as a JVM string; null after throwing.
///
/// # Safety
/// `json` must be what the C function `call` wrote into its out pointer.
unsafe fn unpaid_output(
    env: &mut JNIEnv,
    result: PlatformWalletFFIResult,
    json: *mut c_char,
    call: &str,
) -> jstring {
    if take_pwffi_error(env, result) {
        // The C functions leave the out pointer null on every error.
        return ptr::null_mut();
    }
    let Some(json) = take_unpaid_wallet_json(env, json, call) else {
        return ptr::null_mut();
    };
    env.new_string(json)
        .map(|s| s.into_raw())
        .unwrap_or(ptr::null_mut())
}

/// The JSON a paid write wrote, as a JVM string; null after throwing. Once
/// the C function returned success the write went through, so an output that
/// can not reach Kotlin throws the handback failure.
///
/// # Safety
/// `json` must be what the C function `call` wrote into its out pointer.
pub(crate) unsafe fn paid_output(
    env: &mut JNIEnv,
    result: PlatformWalletFFIResult,
    json: *mut c_char,
    call: &str,
) -> jstring {
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }
    let Some(json) = take_wallet_json(env, json, call) else {
        return ptr::null_mut();
    };
    paid_jstring(env, &json)
}

/// Which of the wallet's identities may claim which fee pot of `contractId`
/// (`platform_wallet_contract_fee_claim_eligibility`):
/// `{"contractId", "ownerPotClaimants", "feeShareOwed", "moderatorsPotClaimants",
/// "moderatorsPotTeam"}`. `feeShareOwed` names what a claim would pay each owner pot
/// claimant of a contract with fee shares, and is empty for any other.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_feeClaimEligibility(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    contract_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_fee_claim_eligibility(
                wallet_handle as Handle,
                contract.as_ptr(),
                &mut json,
            );
            unpaid_output(
                env,
                result,
                json,
                "platform_wallet_contract_fee_claim_eligibility",
            )
        }
    })
}

/// Pay out fee pot `pot` (0 owner, 1 moderators) of `contractId`, signed by
/// `claimantIdentityId` (`platform_wallet_contract_fee_claim_with_wait_result`):
/// `{"contractId", "pot", "potAfterClaim", "balances"}`, and `"sharedOwnerPot"` beside
/// them for the owner pot of a contract that shares it among the holders of its fee shares.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_feeClaim(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    claimant_identity_id: JByteArray,
    contract_id: JByteArray,
    pot: jint,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(claimant) =
            read_fixed_bytes::<32>(env, &claimant_identity_id, "claimantIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(pot) = read_tag(env, pot, "pot") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut json: *mut c_char = ptr::null_mut();
        let mut evidence = WaitResultOut::wallet();
        unsafe {
            let result = platform_wallet_contract_fee_claim_with_wait_result(
                wallet_handle as Handle,
                claimant.as_ptr(),
                contract.as_ptr(),
                pot,
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            // A failure, or a claim whose output cannot be handed back, leaves
            // its exception pending, and `deliver` then hands back nothing.
            let claimed = paid_output(env, result, json, "platform_wallet_contract_fee_claim");
            evidence.deliver(env, &wait_result_out);
            claimed
        }
    })
}

/// Which of the wallet's identities may moderate `contractId` and what each
/// may do (`platform_wallet_contract_moderation_offer`):
/// `{"contractId", "moderatorsTeam", "identities"}`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_moderationOffer(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    contract_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_moderation_offer(
                wallet_handle as Handle,
                contract.as_ptr(),
                &mut json,
            );
            unpaid_output(
                env,
                result,
                json,
                "platform_wallet_contract_moderation_offer",
            )
        }
    })
}

/// One moderation `action` (0 ban to 5 clear warnings) of
/// `targetIdentityId` on `contractId`, signed by `moderatorIdentityId`
/// (`platform_wallet_contract_user_moderate`):
/// `{"contractId", "identityId", "status"}`. `suspendUntilMs` is read only
/// when `hasSuspendUntil` is true (a null pointer otherwise), as the unsigned
/// 64-bit time crossing as its two's-complement `long`;
/// `reasonDocumentId` is null for none.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_userModerate(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    moderator_identity_id: JByteArray,
    contract_id: JByteArray,
    target_identity_id: JByteArray,
    action: jint,
    has_suspend_until: jboolean,
    suspend_until_ms: jlong,
    reason_text: JString,
    reason_document_id: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(moderator) =
            read_fixed_bytes::<32>(env, &moderator_identity_id, "moderatorIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(target) = read_fixed_bytes::<32>(env, &target_identity_id, "targetIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(action) = read_tag(env, action, "action") else {
            return ptr::null_mut();
        };
        let Some(reason) = read_cstring(env, &reason_text, "reasonText") else {
            return ptr::null_mut();
        };
        let Some(reason_document) =
            read_optional_id32(env, &reason_document_id, "reasonDocumentId")
        else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let until = (has_suspend_until == JNI_TRUE).then_some(suspend_until_ms as u64);
        let until_ptr = until
            .as_ref()
            .map_or(ptr::null(), |until| until as *const u64);
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_user_moderate_with_wait_result(
                wallet_handle as Handle,
                moderator.as_ptr(),
                contract.as_ptr(),
                target.as_ptr(),
                action,
                until_ptr,
                reason.as_ptr(),
                id_ptr(&reason_document),
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value =
                    paid_output(env, result, json, "platform_wallet_contract_user_moderate");
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

/// Delete document `documentId` of `documentTypeName` on `contractId` as a
/// moderator (`platform_wallet_contract_document_delete`):
/// `{"contractId", "documentTypeName", "documentId", "removal", "documentBytes"}`.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_documentDelete(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    moderator_identity_id: JByteArray,
    contract_id: JByteArray,
    document_type_name: JString,
    document_id: JByteArray,
    reason_text: JString,
    reason_document_id: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(moderator) =
            read_fixed_bytes::<32>(env, &moderator_identity_id, "moderatorIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(type_name) = read_cstring(env, &document_type_name, "documentTypeName") else {
            return ptr::null_mut();
        };
        let Some(document) = read_fixed_bytes::<32>(env, &document_id, "documentId") else {
            return ptr::null_mut();
        };
        let Some(reason) = read_cstring(env, &reason_text, "reasonText") else {
            return ptr::null_mut();
        };
        let Some(reason_document) =
            read_optional_id32(env, &reason_document_id, "reasonDocumentId")
        else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_document_delete_with_wait_result(
                wallet_handle as Handle,
                moderator.as_ptr(),
                contract.as_ptr(),
                type_name.as_ptr(),
                document.as_ptr(),
                reason.as_ptr(),
                id_ptr(&reason_document),
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_document_delete",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

/// Restore a document a moderator deleted, from `documentBytes`, the document
/// as it was (`platform_wallet_contract_document_restore`):
/// `{"contractId", "documentTypeName", "documentId", "removal"}`. Rust
/// refuses empty bytes.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_documentRestore(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    moderator_identity_id: JByteArray,
    contract_id: JByteArray,
    document_type_name: JString,
    document_bytes: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(moderator) =
            read_fixed_bytes::<32>(env, &moderator_identity_id, "moderatorIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(type_name) = read_cstring(env, &document_type_name, "documentTypeName") else {
            return ptr::null_mut();
        };
        let bytes = if document_bytes.is_null() {
            None
        } else {
            env.convert_byte_array(&document_bytes).ok()
        };
        let Some(bytes) = bytes else {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "documentBytes byte[] was null/invalid");
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_document_restore_with_wait_result(
                wallet_handle as Handle,
                moderator.as_ptr(),
                contract.as_ptr(),
                type_name.as_ptr(),
                bytes.as_ptr(),
                bytes.len(),
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_document_restore",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

/// Set the moderator fields `fieldsJson` names on document `documentId`
/// (`platform_wallet_contract_document_change_fields`):
/// `{"contractId", "documentTypeName", "document"}`.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_documentChangeFields(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    moderator_identity_id: JByteArray,
    contract_id: JByteArray,
    document_type_name: JString,
    document_id: JByteArray,
    fields_json: JString,
    reason_text: JString,
    reason_document_id: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(moderator) =
            read_fixed_bytes::<32>(env, &moderator_identity_id, "moderatorIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(type_name) = read_cstring(env, &document_type_name, "documentTypeName") else {
            return ptr::null_mut();
        };
        let Some(document) = read_fixed_bytes::<32>(env, &document_id, "documentId") else {
            return ptr::null_mut();
        };
        let Some(fields) = read_cstring(env, &fields_json, "fieldsJson") else {
            return ptr::null_mut();
        };
        let Some(reason) = read_cstring(env, &reason_text, "reasonText") else {
            return ptr::null_mut();
        };
        let Some(reason_document) =
            read_optional_id32(env, &reason_document_id, "reasonDocumentId")
        else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_document_change_fields_with_wait_result(
                wallet_handle as Handle,
                moderator.as_ptr(),
                contract.as_ptr(),
                type_name.as_ptr(),
                document.as_ptr(),
                fields.as_ptr(),
                reason.as_ptr(),
                id_ptr(&reason_document),
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_document_change_fields",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

/// Propose, as a member of an elected contract's seated team, the deletion
/// of settled document `documentId`
/// (`platform_wallet_contract_document_propose_settled_deletion`):
/// `{"contractId", "actionId", "status"}`.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_documentProposeSettledDeletion(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    moderator_identity_id: JByteArray,
    contract_id: JByteArray,
    document_type_name: JString,
    document_id: JByteArray,
    reason_text: JString,
    reason_document_id: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(moderator) =
            read_fixed_bytes::<32>(env, &moderator_identity_id, "moderatorIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(type_name) = read_cstring(env, &document_type_name, "documentTypeName") else {
            return ptr::null_mut();
        };
        let Some(document) = read_fixed_bytes::<32>(env, &document_id, "documentId") else {
            return ptr::null_mut();
        };
        let Some(reason) = read_cstring(env, &reason_text, "reasonText") else {
            return ptr::null_mut();
        };
        let Some(reason_document) =
            read_optional_id32(env, &reason_document_id, "reasonDocumentId")
        else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result =
                platform_wallet_contract_document_propose_settled_deletion_with_wait_result(
                    wallet_handle as Handle,
                    moderator.as_ptr(),
                    contract.as_ptr(),
                    type_name.as_ptr(),
                    document.as_ptr(),
                    reason.as_ptr(),
                    id_ptr(&reason_document),
                    signer,
                    &mut json,
                    evidence.slot(wanted),
                );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_document_propose_settled_deletion",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

/// Approve team action `actionId` another member proposed
/// (`platform_wallet_contract_team_action_approve`):
/// `{"contractId", "actionId", "status"}`.
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_ContractModerationNative_teamActionApprove(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    moderator_identity_id: JByteArray,
    contract_id: JByteArray,
    action_id: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(moderator) =
            read_fixed_bytes::<32>(env, &moderator_identity_id, "moderatorIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_fixed_bytes::<32>(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(action) = read_fixed_bytes::<32>(env, &action_id, "actionId") else {
            return ptr::null_mut();
        };
        let Some(signer) = read_signer(env, signer_handle) else {
            return ptr::null_mut();
        };
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let mut json: *mut c_char = ptr::null_mut();
        unsafe {
            let result = platform_wallet_contract_team_action_approve_with_wait_result(
                wallet_handle as Handle,
                moderator.as_ptr(),
                contract.as_ptr(),
                action.as_ptr(),
                signer,
                &mut json,
                evidence.slot(wanted),
            );
            {
                let value = paid_output(
                    env,
                    result,
                    json,
                    "platform_wallet_contract_team_action_approve",
                );
                evidence.deliver(env, &wait_result_out);
                value
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    const CONTRACT_MODERATION_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/ContractModerationNative.kt"
    ));

    fn assert_declared(name: &str, parameters: &[&str]) {
        assert_eq!(
            kotlin_signature_in(CONTRACT_MODERATION_NATIVE_KT, name),
            (
                parameters.iter().map(|kind| kind.to_string()).collect(),
                "String".to_string()
            ),
            "the Kotlin declaration of {name}"
        );
    }

    /// JNI binds an export by its name alone: a Kotlin declaration whose
    /// parameters drifted from the export's would hand it the wrong JVM
    /// values at run time, which only an instrumented test would catch.
    #[test]
    fn should_declare_the_reads_as_the_exports_take_them() {
        assert_declared("feeClaimEligibility", &["Long", "ByteArray"]);
        assert_declared("moderationOffer", &["Long", "ByteArray"]);
    }

    #[test]
    fn should_declare_the_writes_as_the_exports_take_them() {
        assert_declared(
            "feeClaim",
            &[
                "Long",
                "ByteArray",
                "ByteArray",
                "Int",
                "Long",
                "Array<String?>?", // wait_result_out
            ],
        );
        assert_declared(
            "userModerate",
            &[
                "Long",            // wallet_handle
                "ByteArray",       // moderator_identity_id
                "ByteArray",       // contract_id
                "ByteArray",       // target_identity_id
                "Int",             // action
                "Boolean",         // has_suspend_until
                "Long",            // suspend_until_ms
                "String",          // reason_text
                "ByteArray?",      // reason_document_id
                "Long",            // signer_handle
                "Array<String?>?", // wait_result_out,
            ],
        );
        let document_with_reason = [
            "Long",            // wallet_handle
            "ByteArray",       // moderator_identity_id
            "ByteArray",       // contract_id
            "String",          // document_type_name
            "ByteArray",       // document_id
            "String",          // reason_text
            "ByteArray?",      // reason_document_id
            "Long",            // signer_handle
            "Array<String?>?", // wait_result_out,
        ];
        assert_declared("documentDelete", &document_with_reason);
        assert_declared("documentProposeSettledDeletion", &document_with_reason);
        assert_declared(
            "documentRestore",
            &[
                "Long",
                "ByteArray",
                "ByteArray",
                "String",
                "ByteArray",
                "Long",
                "Array<String?>?",
            ],
        );
        assert_declared(
            "documentChangeFields",
            &[
                "Long",            // wallet_handle
                "ByteArray",       // moderator_identity_id
                "ByteArray",       // contract_id
                "String",          // document_type_name
                "ByteArray",       // document_id
                "String",          // fields_json
                "String",          // reason_text
                "ByteArray?",      // reason_document_id
                "Long",            // signer_handle
                "Array<String?>?", // wait_result_out,
            ],
        );
        assert_declared(
            "teamActionApprove",
            &[
                "Long",
                "ByteArray",
                "ByteArray",
                "ByteArray",
                "Long",
                "Array<String?>?",
            ],
        );
    }
}
