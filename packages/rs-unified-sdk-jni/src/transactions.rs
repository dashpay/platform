//! JNI bridge for the identity / document / voting **write** paths that
//! back the deferred Kotlin screens (the read-only wallet-memory snapshots
//! and DAPI ban list live in `wallet_manager.rs` under `WalletManagerNative`,
//! since those Kotlin accessors hang off `PlatformWalletManager` /
//! `ManagedPlatformWallet`).
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.TransactionsNative`,
//! driven by `identity.IdentityUpdates`, `documents.DocumentTransactions`,
//! and `voting.VoteCasting`.
//!
//! ## What lives here (and the boundary rule)
//!
//! Every export is a thin marshaler over a SINGLE Rust FFI entry point — no
//! stitching of multiple Rust calls, per `packages/kotlin-sdk/CLAUDE.md`.
//! Each function mirrors the exact call the Swift example app makes for the
//! same screen:
//!   * identity add/disable keys -> `platform_wallet_update_identity_with_signer`
//!     (`AddIdentityKeyView.submit` -> `wallet.updateIdentity(...)`),
//!   * whether keys may be disabled -> `platform_wallet_check_keys_can_be_disabled`
//!     (`KeyDisableGate` via `wallet.checkKeysCanBeDisabled(...)`),
//!   * document purchase / set-price ->
//!     `platform_wallet_document_purchase` / `platform_wallet_document_set_price`
//!     (`ManagedPlatformWallet.purchaseDocument`),
//!   * cast vote -> `dash_sdk_contested_resource_cast_vote`, or
//!     `dash_sdk_contested_resource_cast_vote_with_signer` for a voting key
//!     the host's signer holds (`SDK.castContestedResourceVote` behind
//!     `ContestDetailView`).
//!
//! ## Result convention
//!
//! The identity / document entry points are platform-wallet-ffi and return
//! `PlatformWalletFFIResult`, so errors go through the shared
//! [`crate::support::take_pwffi_error`] (offset-namespaced). The vote entry
//! point is rs-sdk-ffi and returns `DashSDKResult`, so it uses
//! [`crate::results::take_error`] like the query surface.
//!
//! ## Copy-before-free
//!
//! Every entry point that hands back a C string copies the payload into a
//! JVM string and then calls the paired `*_free` before returning, so no
//! Rust allocation escapes the call.

#![allow(clippy::missing_safety_doc)]

use crate::decision_proposals::{c_ptr, read_fixed_bytes, read_optional_cstring, to_unsigned};
use crate::pubkey_rows::decode_update_pubkeys_blob;
use crate::support::{
    guard, net_from_ord, paid_byte_array, paid_jstring, read_jcstring, take_pwffi_error,
    throw_handback_failure, throw_sdk_exception, JCStringError,
};
use dpp::platform_value::string_encoding::Encoding;
use dpp::prelude::Identifier;
use jni::objects::{JByteArray, JClass, JIntArray, JString};
use jni::sys::{jboolean, jint, jlong, jlongArray, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::error::PlatformWalletFFIResultCode;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_registration_with_signer::IdentityPubkeyFFI;
use platform_wallet_ffi::identity_update::KeyDisableCheckFFI;
use platform_wallet_ffi::{
    platform_wallet_document_delete_by_values, DocumentEraseNotSubmittedReasonFFI as Reason,
    DocumentEraseOutcomeKindFFI as Kind, DocumentLifecycleObservationFFI,
    DocumentLifecycleObservationTagFFI as State,
};
use rs_sdk_ffi::SignerHandle;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

/// Read a required 32-byte id from a Java `byte[]`; throws + returns None
/// on the wrong length or a JNI error. Mirrors `identity::read_id32` — kept
/// local so this module stays a self-contained marshaling unit.
fn read_id32(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Option<[u8; 32]> {
    let bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} byte[] was null/invalid"));
            return None;
        }
    };
    if bytes.len() != 32 {
        throw_sdk_exception(
            env,
            1,
            &format!("{field} must be 32 bytes, got {}", bytes.len()),
        );
        return None;
    }
    let mut id = [0u8; 32];
    id.copy_from_slice(&bytes);
    Some(id)
}

/// Secret-key sibling of [`read_id32`]: same contract, but the returned
/// 32-byte buffer is wrapped in [`zeroize::Zeroizing`] (scrubbed on drop)
/// and the intermediate JNI copy is zeroized before it is dropped. Use for
/// private-key material only.
fn read_key32_zeroizing(
    env: &mut JNIEnv,
    arr: &JByteArray,
    field: &str,
) -> Option<zeroize::Zeroizing<[u8; 32]>> {
    use zeroize::Zeroize;

    let mut bytes = match env.convert_byte_array(arr) {
        Ok(b) => b,
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} byte[] was null/invalid"));
            return None;
        }
    };
    if bytes.len() != 32 {
        let len = bytes.len();
        bytes.zeroize();
        throw_sdk_exception(env, 1, &format!("{field} must be 32 bytes, got {len}"));
        return None;
    }
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&bytes);
    bytes.zeroize();
    Some(key)
}

/// Read a required JVM string into an owned `CString`; throws + returns None
/// on a JNI read error or an interior-NUL byte.
fn read_cstring(env: &mut JNIEnv, s: &JString, field: &str) -> Option<CString> {
    if s.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} was null"));
        return None;
    }
    match read_jcstring(env, s) {
        Ok(c) => Some(c),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} contained an interior NUL"));
            None
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            None
        }
    }
}

// ── Identity update (add / disable keys) ──────────────────────────────

/// Read key ids from a JVM `int[]` into a `Vec<u32>`. Only a successful read
/// of an empty array means "no keys"; jni 0.21 has no `convert_int_array`, so
/// read the length then the region into an owned buffer. Throws + returns
/// `None` on a null array or a failed read, and on a negative id, which would
/// otherwise bit-cast to a bogus huge `u32`.
fn read_key_ids(env: &mut JNIEnv, key_ids: &JIntArray) -> Option<Vec<u32>> {
    let read = (|| {
        let len = usize::try_from(env.get_array_length(key_ids).ok()?).ok()?;
        let mut buf = vec![0i32; len];
        env.get_int_array_region(key_ids, 0, &mut buf).ok()?;
        Some(buf)
    })();
    let Some(buf) = read else {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 1, "keyIds int[] could not be read");
        return None;
    };
    if buf.iter().any(|&i| i < 0) {
        throw_sdk_exception(env, 1, "keyIds must be non-negative");
        return None;
    }
    Some(buf.into_iter().map(|i| i as u32).collect())
}

/// Add public keys and/or disable existing key ids on an identity, signing
/// the resulting `IdentityUpdateTransition` via the external `signerHandle`
/// (the identity's MASTER auth key) — the exact call
/// `AddIdentityKeyView.submit` makes through `wallet.updateIdentity(...)`.
///
/// Thin marshaler over `platform_wallet_update_identity_with_signer`. The
/// derive + Keystore-persist of the new keys' private material happens on
/// the Kotlin side BEFORE this call (mirroring the Swift flow); here we only
/// carry the on-chain public rows.
///
/// `addPubkeysBlob` layout (big-endian), one row per key being added:
/// ```text
/// u32 row_count
/// repeat row_count times:
///   u32  key_id
///   u8   key_type          (DPP KeyType discriminant, 0 = ECDSA_SECP256K1)
///   u8   purpose           (DPP Purpose discriminant, 0 = AUTHENTICATION)
///   u8   security_level    (DPP SecurityLevel discriminant, 0 = MASTER)
///   u8   read_only         (0 / 1)
///   u8   contract_bounds_kind (0 none, 1 SingleContract, 2 SingleContractDocumentType,
///                             3 ContractGroup)
///   u16  pubkey_len
///   u8[pubkey_len]  pubkey_bytes  (compressed pubkey, or 20-byte HASH160)
///   if contract_bounds_kind != 0:
///     u8[32] contract_bounds_id
///   if contract_bounds_kind == 2:
///     u16 doc_type_len, u8[doc_type_len] doc_type (UTF-8)
///   u8   limits_flags       (bit 0: total_budget follows, bit 1: expires_at follows)
///   if limits_flags & 1:
///     u64 total_budget      (credits the key may spend over its lifetime)
///   if limits_flags & 2:
///     u64 expires_at        (block time in ms from which the key can no longer sign)
/// ```
///
/// `disablePublicKeyIds` is a JVM `int[]` of key ids to disable (may be
/// empty). At least one of add / disable must be non-empty for the FFI to
/// build a transition. Returns nothing on success (throws on error) — Room
/// learns of the change through the persistence changeset.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_updateIdentity(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    add_pubkeys_blob: JByteArray,
    disable_public_key_ids: JIntArray,
    signer_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return;
        };

        // Decode the add-rows into owned buffers that outlive the FFI call
        // (the FFI borrows every `pubkey_bytes` / `contract_bounds_*` pointer
        // for the call duration).
        let Some(decoded) = decode_update_pubkeys_blob(env, &add_pubkeys_blob) else {
            return;
        };

        let Some(disable_ids) = read_key_ids(env, &disable_public_key_ids) else {
            return;
        };

        if decoded.is_empty() && disable_ids.is_empty() {
            throw_sdk_exception(
                env,
                1,
                "updateIdentity needs at least one key to add or disable",
            );
            return;
        }

        // Build the FFI rows referencing the owned buffers in `decoded`.
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();

        let result = unsafe {
            platform_wallet_ffi::platform_wallet_update_identity_with_signer(
                wallet_handle as Handle,
                id.as_ptr(),
                if ffi_rows.is_empty() {
                    ptr::null()
                } else {
                    ffi_rows.as_ptr()
                },
                ffi_rows.len(),
                if disable_ids.is_empty() {
                    ptr::null()
                } else {
                    disable_ids.as_ptr()
                },
                disable_ids.len(),
                signer_handle as *mut SignerHandle,
            )
        };
        // `decoded` / `ffi_rows` / `disable_ids` own the buffers the pointers
        // reference; they stay in scope through the FFI call above.
        take_pwffi_error(env, result);
    })
}

/// Whether the wallet lets an identity update disable `keyIds` of its
/// identity — no security level loses its last valid authentication key
/// (DIP-11) and an enabled TRANSFER key able to sign remains — with the same
/// policy the identity update refuses with. Thin marshaler over
/// `platform_wallet_check_keys_can_be_disabled`.
///
/// Returns a `long[4]`: `[refusal, refusedKeyId, refusedSecurityLevel,
/// refusedPurpose]`. `refusal` is 0 when allowed, 1 for the last valid
/// authentication key of a security level, 2 for the last enabled key of a
/// purpose; the level (1) and purpose (2) are DPP discriminants. Throws when
/// the wallet or the identity is not loaded.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_checkKeysCanBeDisabled(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    key_ids: JIntArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(key_ids) = read_key_ids(env, &key_ids) else {
            return ptr::null_mut();
        };
        let mut check = KeyDisableCheckFFI::default();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_check_keys_can_be_disabled(
                wallet_handle as Handle,
                id.as_ptr(),
                if key_ids.is_empty() {
                    ptr::null()
                } else {
                    key_ids.as_ptr()
                },
                key_ids.len(),
                &mut check,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let out = [
            jlong::from(check.refusal),
            jlong::from(check.refused_key_id),
            jlong::from(check.refused_security_level),
            jlong::from(check.refused_purpose),
        ];
        let Ok(arr) = env.new_long_array(4) else {
            return ptr::null_mut();
        };
        if env.set_long_array_region(&arr, 0, &out).is_err() {
            return ptr::null_mut();
        }
        arr.into_raw()
    })
}

/// Raise the limits of one of the identity's keys through
/// `platform_wallet_update_identity_key_limits_with_signer`: add
/// `addBudget` credits to its total budget (and to what is left of it) when
/// `hasAddBudget`, and move its expiry to `expiresAt` (block time in
/// milliseconds) when `hasExpiresAt`. At least one must be set. The signer
/// holds the identity's MASTER key or a CRITICAL authentication key without
/// limits and without contract bounds. Room learns of the raised limits
/// through the persistence changeset, as it does for an added key.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_updateIdentityKeyLimits(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    key_id: jint,
    has_add_budget: jboolean,
    add_budget: jlong,
    has_expires_at: jboolean,
    expires_at: jlong,
    signer_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return;
        };
        if key_id < 0 {
            throw_sdk_exception(env, 1, "keyId must be non-negative");
            return;
        }
        let has_add_budget = has_add_budget != 0;
        let has_expires_at = has_expires_at != 0;
        if !has_add_budget && !has_expires_at {
            throw_sdk_exception(
                env,
                1,
                "updateIdentityKeyLimits needs a budget to add or a new expiry",
            );
            return;
        }
        // `writeLong` is signed on the Kotlin side: a set sign bit is a bug, not a huge value.
        if has_add_budget && add_budget < 0 {
            throw_sdk_exception(env, 1, "addBudget must be non-negative");
            return;
        }
        if has_expires_at && expires_at < 0 {
            throw_sdk_exception(env, 1, "expiresAt must be non-negative");
            return;
        }

        let result = unsafe {
            platform_wallet_ffi::identity_key_limits::platform_wallet_update_identity_key_limits_with_signer(
                wallet_handle as Handle,
                id.as_ptr(),
                key_id as u32,
                has_add_budget,
                add_budget as u64,
                has_expires_at,
                expires_at as u64,
                signer_handle as *mut SignerHandle,
            )
        };
        take_pwffi_error(env, result);
    })
}

// ── Document purchase / set-price ─────────────────────────────────────

/// Shared purchase/set-price marshaling. `purchase == true` routes to
/// `platform_wallet_document_purchase` (buyer = `actorId`); `false` routes
/// to `platform_wallet_document_set_price` (owner = `actorId`). Both FFIs
/// have an identical parameter shape and write the confirmed document's
/// 32-byte id + canonical JSON via out-params. Neither takes a key id: the
/// Rust side selects the actor's AUTHENTICATION key that the document
/// type's security level allows and the signer can sign with.
///
/// Returns the confirmed document's canonical JSON (carrying the new
/// `$price` / owner) as a JVM string; the 32-byte confirmed id is embedded
/// in that JSON (`$id`) so Kotlin parses it from there rather than a second
/// return. Null after throwing on error.
#[allow(clippy::too_many_arguments)]
fn document_price_op<'l>(
    env: &mut JNIEnv<'l>,
    purchase: bool,
    wallet_handle: jlong,
    actor_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    price: jlong,
    signer_handle: jlong,
) -> jstring {
    // Reject a negative price at the boundary rather than clamping: a
    // silently clamped-to-zero price would post a document anyone can buy
    // for free.
    if price < 0 {
        throw_sdk_exception(env, 1, "price must be non-negative");
        return ptr::null_mut();
    }

    let actor_field = if purchase { "purchaserId" } else { "ownerId" };
    let Some(actor) = read_id32(env, &actor_id, actor_field) else {
        return ptr::null_mut();
    };
    let Some(contract) = read_id32(env, &contract_id, "contractId") else {
        return ptr::null_mut();
    };
    let Some(doc_id) = read_id32(env, &document_id, "documentId") else {
        return ptr::null_mut();
    };
    let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
        return ptr::null_mut();
    };

    let mut out_id = [0u8; 32];
    let mut out_json: *mut c_char = ptr::null_mut();
    let result = unsafe {
        if purchase {
            platform_wallet_ffi::platform_wallet_document_purchase(
                wallet_handle as Handle,
                actor.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                price as u64,
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
            )
        } else {
            platform_wallet_ffi::platform_wallet_document_set_price(
                wallet_handle as Handle,
                actor.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                price as u64,
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
            )
        }
    };
    if take_pwffi_error(env, result) {
        return ptr::null_mut();
    }

    if out_json.is_null() {
        throw_handback_failure(
            env,
            PlatformWalletFFIResultCode::ErrorNullPointer,
            "document op returned success but no canonical JSON",
        );
        return ptr::null_mut();
    }
    // Copy the JSON out, then free the Rust-owned string.
    let json = unsafe { CStr::from_ptr(out_json) }
        .to_string_lossy()
        .into_owned();
    unsafe { platform_wallet_ffi::platform_wallet_string_free(out_json) };

    paid_jstring(env, &json)
}

/// Purchase for-sale `documentId` on `contractId`'s `documentType` for
/// `price` credits, with `purchaserId` as the buyer — signed via
/// `signerHandle` with a purchaser key the Rust side selects. Mirrors
/// `ManagedPlatformWallet.purchaseDocument` (Swift `DocumentWithPriceView`
/// purchase flow). Returns the confirmed document's canonical JSON.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentPurchase(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    purchaser_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    price: jlong,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        document_price_op(
            env,
            true,
            wallet_handle,
            purchaser_id,
            contract_id,
            document_type,
            document_id,
            price,
            signer_handle,
        )
    })
}

/// Set (update) the trade price of `documentId` on `contractId`'s
/// `documentType`, owned by `ownerId`, to `price` credits — signed via
/// `signerHandle` with an owner key the Rust side selects. Mirrors the set-price flow
/// behind Swift `DocumentWithPriceView`. Returns the confirmed document's
/// canonical JSON (now carrying `$price`).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentSetPrice(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    price: jlong,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        document_price_op(
            env,
            false,
            wallet_handle,
            owner_id,
            contract_id,
            document_type,
            document_id,
            price,
            signer_handle,
        )
    })
}

// ── Document create ───────────────────────────────────────────────────

/// Create + broadcast a new document on `contractId`'s `documentType`,
/// owned by `ownerId`, signed via `signerHandle` — the JNI bridge over
/// `platform_wallet_create_document_with_signer` (Swift
/// `ManagedPlatformWallet.createDocument`, behind `CreateDocumentView`).
///
/// Like every document write here, the create FFI takes no key id:
/// the Rust side selects an AUTHENTICATION + ECDSA key from the wallet's
/// in-process `IdentityManager` whose security level satisfies the
/// document type's requirement, so key selection never crosses JNI.
/// `propertiesJson` is a JSON object keyed by property name (byte-array
/// fields as hex, identifier fields as base58); pass `"{}"` for a type
/// with no required properties. `maxContestFund` is the most, in
/// credits, a contested document pays into the contest it joins; `0`
/// states the fund to join read just before the document is submitted.
///
/// Returns the confirmed document's canonical query-side JSON — the same
/// shape a DOC-01 query returns, with the 32-byte id rendered as the
/// base58 `$id` field, so Kotlin reads the id from there rather than a
/// second return. Null after throwing on error.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentCreate(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    properties_json: JString,
    max_contest_fund: jlong,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if max_contest_fund < 0 {
            throw_sdk_exception(env, 1, "maxContestFund must be non-negative");
            return ptr::null_mut();
        }
        let Some(owner) = read_id32(env, &owner_id, "ownerId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return ptr::null_mut();
        };
        let Some(props) = read_cstring(env, &properties_json, "propertiesJson") else {
            return ptr::null_mut();
        };

        let mut out_id = [0u8; 32];
        let mut out_json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_create_document_with_signer(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                props.as_ptr(),
                max_contest_fund as u64,
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_json.is_null() {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "document create returned success but no canonical JSON",
            );
            return ptr::null_mut();
        }
        // Copy the JSON out, then free the Rust-owned string.
        let json = unsafe { CStr::from_ptr(out_json) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(out_json) };

        paid_jstring(env, &json)
    })
}

// ── Document replace / delete / transfer ──────────────────────────────

/// Replace + broadcast the full property set of `documentId` on
/// `contractId`'s `documentType`, owned by `ownerId`, signed via
/// `signerHandle` — the JNI bridge over
/// `platform_wallet_document_replace` (Swift
/// `ManagedPlatformWallet.replaceDocument`, behind the DOC-03 menu).
///
/// The revision is bumped on the Rust side — the caller does NOT pass a
/// revision. `propertiesJson` is the FULL replacement property object
/// (same hex/base58 encoding rules as create); as for create, the Rust
/// side selects the owner's AUTHENTICATION key that the document type's
/// security level allows and the signer can sign with. Returns the confirmed document's canonical query-side JSON
/// (with the 32-byte id as the base58 `$id` field); null after throwing on
/// error.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentReplace(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    properties_json: JString,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(owner) = read_id32(env, &owner_id, "ownerId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(doc_id) = read_id32(env, &document_id, "documentId") else {
            return ptr::null_mut();
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return ptr::null_mut();
        };
        let Some(props) = read_cstring(env, &properties_json, "propertiesJson") else {
            return ptr::null_mut();
        };

        let mut out_id = [0u8; 32];
        let mut out_json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_document_replace(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                props.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_json.is_null() {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "document replace returned success but no canonical JSON",
            );
            return ptr::null_mut();
        }
        // Copy the JSON out, then free the Rust-owned string.
        let json = unsafe { CStr::from_ptr(out_json) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(out_json) };

        paid_jstring(env, &json)
    })
}

/// Delete + broadcast `documentId` on `contractId`'s `documentType`,
/// owned by `ownerId`, signed via `signerHandle` with an owner key the
/// Rust side selects — the JNI bridge over `platform_wallet_document_delete` (Swift
/// `ManagedPlatformWallet.deleteDocument`, behind the DOC-04 menu).
///
/// Delete returns no document body (there is no canonical JSON), so this
/// returns the deleted document's 32-byte id as a `byte[]` for
/// confirmation. Null after throwing on error.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentDelete(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    signer_handle: jlong,
) -> jni::sys::jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(owner) = read_id32(env, &owner_id, "ownerId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(doc_id) = read_id32(env, &document_id, "documentId") else {
            return ptr::null_mut();
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return ptr::null_mut();
        };

        let mut out_id = [0u8; 32];
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_document_delete(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        paid_byte_array(env, &out_id)
    })
}

/// Delete + broadcast the `indexOnly` document `documentId` on `contractId`'s
/// `documentType`, owned by `ownerId`, by its values — the JNI bridge over
/// `platform_wallet_document_delete_by_values` (Swift
/// `ManagedPlatformWallet.deleteDocument(...propertiesJSON:signer:)`).
/// `propertiesJson` is the document's own properties as it was created with
/// them, plus `"$createdAt"` (ms) for a type whose entries commit to it.
/// Signed via `signerHandle` with the owner key Rust selects. Whether the type
/// is index-only and which properties are accepted are Rust's; a refusal
/// arrives before anything is signed, as a platform-wallet error.
///
/// `documentId` is the document's `$id` as a search returns it; an index-only
/// document's entries are identified by their values, not matched against it.
///
/// Returns `documentId` as passed in, as a `byte[]`, once Platform's proof
/// shows the entry absent at the proof's block; that proof would also hold
/// had the entry never existed. Null after throwing on error.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentDeleteByValues(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    properties_json: JString,
    signer_handle: jlong,
) -> jni::sys::jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(owner) = read_id32(env, &owner_id, "ownerId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(doc_id) = read_id32(env, &document_id, "documentId") else {
            return ptr::null_mut();
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return ptr::null_mut();
        };
        let Some(properties) = read_cstring(env, &properties_json, "propertiesJson") else {
            return ptr::null_mut();
        };

        let mut out_id = [0u8; 32];
        // SAFETY: every pointer is to a local that outlives the call; Kotlin
        // keeps the wallet and signer handles alive for its duration.
        let result = unsafe {
            platform_wallet_document_delete_by_values(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                properties.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        paid_byte_array(env, &out_id)
    })
}

/// Marshal the wallet's single erase operation; selection and submission policy
/// stay in Rust. The caller receives typed-outcome JSON, not an echoed id.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentEraseAndObserve(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    submitting_identity_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(submitter) = read_id32(env, &submitting_identity_id, "submittingIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(document) = read_id32(env, &document_id, "documentId") else {
            return ptr::null_mut();
        };
        let Some(document_type) = read_cstring(env, &document_type, "documentType") else {
            return ptr::null_mut();
        };
        let mut out = platform_wallet_ffi::DocumentEraseOutcomeFFI::default();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_document_erase_and_observe(
                wallet_handle as Handle,
                submitter.as_ptr(),
                contract.as_ptr(),
                document_type.as_ptr(),
                document.as_ptr(),
                signer_handle as *mut SignerHandle,
                &mut out,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        // Rust's outcome says whether anything was submitted: only a
        // submission is a paid call whose output must keep the handback class.
        let submitted = out.kind != Kind::NotSubmitted;
        // Only an outcome Rust left `Unset` fails here, and then whether
        // anything was submitted is unknown: it keeps the handback class.
        let Ok(json) = erase_outcome_to_json(out) else {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorSerialization,
                "Erase result unreadable; read history before retrying.",
            );
            return ptr::null_mut();
        };
        if submitted {
            return paid_jstring(env, &json);
        }
        match env.new_string(&json) {
            Ok(string) => string.into_raw(),
            Err(_) => {
                // Nothing was submitted: an ordinary output error, not a
                // payment that may have been sent.
                let _ = env.exception_clear();
                throw_sdk_exception(
                    env,
                    99,
                    "the erase was not submitted, but its outcome could not be handed to Kotlin",
                );
                ptr::null_mut()
            }
        }
    })
}

fn erase_outcome_to_json(
    out: platform_wallet_ffi::DocumentEraseOutcomeFFI,
) -> Result<String, &'static str> {
    fn observation(value: DocumentLifecycleObservationFFI) -> serde_json::Value {
        let state = match value.state {
            State::Unavailable => return serde_json::Value::Null,
            State::Active => "ACTIVE",
            State::Absent => "ABSENT",
            State::Deleted => "DELETED",
            State::Erasing => "ERASING",
        };
        serde_json::json!({ "state": state, "remaining_revisions": value.remaining_revisions,
            "deleted_at_ms": value.deleted_at_ms, "erasing_started_at_ms": value.erasing_started_at_ms,
            "erasing_from_time_ms": value.erasing_from_time_ms, "erasing_from_revision": value.erasing_from_revision })
    }
    let kind = match out.kind {
        Kind::NotSubmitted => "NOT_SUBMITTED",
        Kind::Submitted => "SUBMITTED",
        Kind::Unset => return Err("missing outcome"),
    };
    let reason = match out.reason {
        Reason::None => None,
        Reason::Active => Some("ACTIVE"),
        Reason::Absent => Some("ABSENT"),
        Reason::NotNewestOwner => Some("NOT_NEWEST_OWNER"),
        Reason::PreflightUnavailable => Some("PREFLIGHT_UNAVAILABLE"),
    };
    let owner = if out.reason == Reason::NotNewestOwner {
        Some(Identifier::from(out.owner).to_string(Encoding::Base58))
    } else {
        None
    };
    Ok(
        serde_json::json!({ "kind": kind, "reason": reason, "owner": owner,
        "before": observation(out.before), "after": observation(out.after) })
        .to_string(),
    )
}

/// Transfer + broadcast `documentId` on `contractId`'s `documentType`,
/// from `ownerId` to `recipientId`, signed via `signerHandle` with an
/// owner key the Rust side selects — the JNI bridge over `platform_wallet_document_transfer`
/// (Swift `ManagedPlatformWallet.transferDocument`, behind the DOC-05
/// menu). Only valid for document types whose schema is `transferable`
/// (gated by the caller).
///
/// Returns the confirmed document's canonical query-side JSON (now
/// reflecting the new owner, with the 32-byte id as the base58 `$id`
/// field); null after throwing on error.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentTransfer(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    recipient_id: JByteArray,
    signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(owner) = read_id32(env, &owner_id, "ownerId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(doc_id) = read_id32(env, &document_id, "documentId") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_id32(env, &recipient_id, "recipientId") else {
            return ptr::null_mut();
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return ptr::null_mut();
        };

        let mut out_id = [0u8; 32];
        let mut out_json: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_document_transfer(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                recipient.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_json.is_null() {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "document transfer returned success but no canonical JSON",
            );
            return ptr::null_mut();
        }
        // Copy the JSON out, then free the Rust-owned string.
        let json = unsafe { CStr::from_ptr(out_json) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(out_json) };

        paid_jstring(env, &json)
    })
}

// ── Contested-resource vote ───────────────────────────────────────────

/// Cast a masternode contested-resource vote and wait for the response —
/// the JNI bridge over `dash_sdk_contested_resource_cast_vote` (Swift
/// `SDK.castContestedResourceVote`, behind `ContestDetailView`).
///
/// Builds a `ResourceVote` over the vote poll `(contractId, documentType,
/// indexName, indexValuesJson)`, signs it with the masternode voting key
/// derived from `votingPrivateKey`, and broadcasts it for `voterProTxHash`.
///
/// * `voteChoice` — `0` = TowardsIdentity (requires `contenderIdentityId`),
///   `1` = Abstain, `2` = Lock.
/// * `contenderIdentityId` — base58 contender id; required only when
///   `voteChoice == 0`, else may be null.
/// * `voterProTxHash` / `votingPrivateKey` — each a 32-byte `byte[]`.
/// * `networkOrd` — `Network.ffiValue` (0 Mainnet, 1 Testnet, 2 Devnet,
///   3 Regtest).
///
/// Returns nothing on success (throws on error). A vote from a
/// non-masternode wallet is expected to fail with an authorization-style
/// error — the correct deterministic outcome (surfaced as a thrown
/// exception the caller shows as a rejection banner).
///
/// Uses the rs-sdk-ffi `DashSDKResult` error path
/// ([`crate::results::take_error`]) rather than the platform-wallet path,
/// since this is an rs-sdk-ffi entry point.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_castContestedResourceVote(
    mut env: JNIEnv,
    _class: JClass,
    sdk_handle: jlong,
    contract_id: JString,
    document_type: JString,
    index_name: JString,
    index_values_json: JString,
    vote_choice: jint,
    contender_identity_id: JString,
    voter_pro_tx_hash: JByteArray,
    voting_private_key: JByteArray,
    network_ord: jint,
) {
    guard(&mut env, (), |env| {
        let Some(contract) = read_cstring(env, &contract_id, "contractId") else {
            return;
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return;
        };
        let Some(idx_name) = read_cstring(env, &index_name, "indexName") else {
            return;
        };
        let Some(idx_values) = read_cstring(env, &index_values_json, "indexValuesJson") else {
            return;
        };
        let Some(pro_tx_hash) = read_id32(env, &voter_pro_tx_hash, "voterProTxHash") else {
            return;
        };
        // The voting key is a masternode private key: read it through the
        // zeroizing variant so neither the returned buffer nor the JNI
        // intermediate copy outlives this call unscrubbed.
        let Some(voting_key) = read_key32_zeroizing(env, &voting_private_key, "votingPrivateKey")
        else {
            return;
        };

        // `contender_identity_id` is only consulted when vote_choice == 0;
        // otherwise a null JString marshals to a null pointer.
        let contender: Option<CString> = if contender_identity_id.is_null() {
            None
        } else {
            match read_jcstring(env, &contender_identity_id) {
                Ok(c) => (!c.is_empty()).then_some(c),
                Err(JCStringError::InteriorNul) => {
                    throw_sdk_exception(env, 1, "contenderIdentityId contained an interior NUL");
                    return;
                }
                Err(e) => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 1, &format!("contenderIdentityId {e}"));
                    return;
                }
            }
        };

        // Clamp the vote choice into the u8 the FFI validates (it rejects
        // anything outside 0..=2 itself).
        let choice = vote_choice.clamp(0, u8::MAX as jint) as u8;

        let result = unsafe {
            rs_sdk_ffi::dash_sdk_contested_resource_cast_vote(
                sdk_handle as *const rs_sdk_ffi::SDKHandle,
                contract.as_ptr(),
                doc_type.as_ptr(),
                idx_name.as_ptr(),
                idx_values.as_ptr(),
                choice,
                contender.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                pro_tx_hash.as_ptr(),
                voting_key.as_ptr(),
                net_from_ord(network_ord),
            )
        };
        // Success carries no payload; take_error throws + frees on error.
        unsafe { crate::results::take_error(env, &result) };
        // On success there is no data pointer to free (the FFI returns
        // `success(null)`), so nothing else to release here.
    })
}

/// Cast a masternode contested-resource vote with the host's signer and wait
/// for the response: the JNI bridge over
/// `dash_sdk_contested_resource_cast_vote_with_signer` (Swift
/// `SDK.castContestedResourceVote(..., votingAddress:, signer:)` in
/// `PlatformQueryExtensions.swift`).
///
/// The vote of [`Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_castContestedResourceVote`],
/// signed by `signerHandle` with the voting key Rust builds from
/// `votingAddress` (an `ECDSA_HASH160` key whose data is the address); the
/// private key stays with the host.
///
/// * `voteChoice` - `0` TowardsIdentity (requires `contenderIdentityId`),
///   `1` Abstain, `2` Lock. A value outside `u8` is refused here rather than
///   wrapped onto a valid choice.
/// * `contenderIdentityId` - base58 contender id; required only when
///   `voteChoice == 0`, else may be null.
/// * `voterProTxHash` - 32-byte pro_tx_hash in wire order.
/// * `votingAddress` - 20-byte voting address (hash160 of the compressed
///   voting public key).
/// * `signerHandle` - a live `SignerHandle` the caller keeps alive for the
///   call; rs-sdk-ffi refuses 0.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_castContestedResourceVoteWithSigner(
    mut env: JNIEnv,
    _class: JClass,
    sdk_handle: jlong,
    contract_id: JString,
    document_type: JString,
    index_name: JString,
    index_values_json: JString,
    vote_choice: jint,
    contender_identity_id: JString,
    voter_pro_tx_hash: JByteArray,
    voting_address: JByteArray,
    signer_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let Some(contract) = read_cstring(env, &contract_id, "contractId") else {
            return;
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return;
        };
        let Some(idx_name) = read_cstring(env, &index_name, "indexName") else {
            return;
        };
        let Some(idx_values) = read_cstring(env, &index_values_json, "indexValuesJson") else {
            return;
        };
        let Some(choice) = to_unsigned::<u8>(env, vote_choice.into(), "voteChoice") else {
            return;
        };
        let Some(contender) =
            read_optional_cstring(env, &contender_identity_id, "contenderIdentityId")
        else {
            return;
        };
        let Some(pro_tx_hash) = read_id32(env, &voter_pro_tx_hash, "voterProTxHash") else {
            return;
        };
        let Some(address) = read_fixed_bytes::<20>(env, &voting_address, "votingAddress") else {
            return;
        };

        let result = unsafe {
            rs_sdk_ffi::dash_sdk_contested_resource_cast_vote_with_signer(
                sdk_handle as *const rs_sdk_ffi::SDKHandle,
                contract.as_ptr(),
                doc_type.as_ptr(),
                idx_name.as_ptr(),
                idx_values.as_ptr(),
                choice,
                c_ptr(&contender),
                pro_tx_hash.as_ptr(),
                address.as_ptr(),
                signer_handle as *const SignerHandle,
            )
        };
        // Success carries no payload; take_error throws and frees on error.
        unsafe { crate::results::take_error(env, &result) };
    })
}

#[cfg(test)]
mod signer_vote_signature_tests {
    use crate::decision_proposals::tests::kotlin_signature_in;

    const TRANSACTIONS_NATIVE_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/TransactionsNative.kt"
    ));

    /// JNI binds an export by its name alone, so a Kotlin declaration that drifted from the
    /// export's parameters would only fail on a device.
    #[test]
    fn should_declare_the_contested_signer_vote_as_the_export_takes_it() {
        assert_eq!(
            kotlin_signature_in(
                TRANSACTIONS_NATIVE_KT,
                "castContestedResourceVoteWithSigner"
            ),
            (
                [
                    "Long",      // sdk_handle
                    "String",    // contract_id
                    "String",    // document_type
                    "String",    // index_name
                    "String",    // index_values_json
                    "Int",       // vote_choice
                    "String?",   // contender_identity_id
                    "ByteArray", // voter_pro_tx_hash
                    "ByteArray", // voting_address
                    "Long",      // signer_handle
                ]
                .map(String::from)
                .to_vec(),
                "Unit".to_string()
            )
        );
    }

    /// The delete by values takes seven arguments; a Kotlin declaration that drifted from
    /// them would pass the wrong JVM values only at run time.
    #[test]
    fn should_declare_the_delete_by_values_as_the_export_takes_it() {
        assert_eq!(
            kotlin_signature_in(TRANSACTIONS_NATIVE_KT, "documentDeleteByValues"),
            (
                [
                    "Long",      // wallet_handle
                    "ByteArray", // owner_id
                    "ByteArray", // contract_id
                    "String",    // document_type
                    "ByteArray", // document_id
                    "String",    // properties_json
                    "Long",      // signer_handle
                ]
                .map(String::from)
                .to_vec(),
                "ByteArray".to_string()
            )
        );
    }
}

#[cfg(test)]
mod erase_outcome_tests {
    use super::*;

    #[test]
    fn should_preserve_not_submitted_reasons_and_all_observation_states() {
        assert!(erase_outcome_to_json(Default::default()).is_err());
        for (reason, expected) in [
            (Reason::Active, "ACTIVE"),
            (Reason::Absent, "ABSENT"),
            (Reason::NotNewestOwner, "NOT_NEWEST_OWNER"),
            (Reason::PreflightUnavailable, "PREFLIGHT_UNAVAILABLE"),
        ] {
            for (state, expected_state) in [
                (State::Unavailable, None),
                (State::Active, Some("ACTIVE")),
                (State::Absent, Some("ABSENT")),
                (State::Deleted, Some("DELETED")),
                (State::Erasing, Some("ERASING")),
            ] {
                let out = platform_wallet_ffi::DocumentEraseOutcomeFFI {
                    kind: Kind::NotSubmitted,
                    reason,
                    owner: [1; 32],
                    before: DocumentLifecycleObservationFFI {
                        state,
                        remaining_revisions: u64::MAX,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let json: serde_json::Value =
                    serde_json::from_str(&erase_outcome_to_json(out).unwrap()).unwrap();
                assert_eq!(json["kind"], "NOT_SUBMITTED");
                assert_eq!(json["reason"], expected);
                assert!(json["after"].is_null());
                if reason == Reason::NotNewestOwner {
                    assert_eq!(
                        json["owner"],
                        Identifier::from([1; 32]).to_string(Encoding::Base58)
                    );
                } else {
                    assert!(json["owner"].is_null());
                }
                if let Some(expected_state) = expected_state {
                    assert_eq!(json["before"]["state"], expected_state);
                    assert_eq!(json["before"]["remaining_revisions"], u64::MAX);
                } else {
                    assert!(json["before"].is_null());
                }
            }
        }
    }

    #[test]
    fn should_match_the_lifecycle_fixture_decoded_by_kotlin() {
        let out = platform_wallet_ffi::DocumentEraseOutcomeFFI {
            kind: Kind::Submitted,
            before: DocumentLifecycleObservationFFI {
                state: State::Erasing,
                remaining_revisions: u64::MAX,
                deleted_at_ms: 1,
                erasing_started_at_ms: 2,
                erasing_from_time_ms: 3,
                erasing_from_revision: u64::MAX,
            },
            ..Default::default()
        };
        let actual: serde_json::Value =
            serde_json::from_str(&erase_outcome_to_json(out).unwrap()).unwrap();
        let expected: serde_json::Value = serde_json::from_str(include_str!(
            "../../kotlin-sdk/sdk/src/test/resources/document_erase_outcome_from_native.json"
        ))
        .unwrap();
        assert_eq!(actual, expected);
    }
}

#[cfg(test)]
mod read_key_ids_tests {
    //! No JVM on the test hosts: these drive the real exports through a JNI
    //! function table that scripts the array reads and records what is thrown.

    use super::*;
    use jni::sys::{
        jarray, jboolean, jbyte, jbyteArray, jclass, jint, jintArray, jmethodID, jobject, jsize,
        jstring, jthrowable, jvalue, JNIEnv as RawEnv, JNINativeInterface_, JNI_FALSE, JNI_TRUE,
    };
    use std::cell::RefCell;

    const ID_ARRAY: usize = 0x10;
    const BLOB_ARRAY: usize = 0x20;
    const KEY_IDS_ARRAY: usize = 0x30;
    const READ_FAILED: &str = "keyIds int[] could not be read";

    /// What the fake JVM holds, and what the code under test did to it.
    #[derive(Default)]
    struct Fake {
        blob: Vec<u8>,
        key_ids: Vec<jint>,
        fail_key_ids_read: bool,
        exception_pending: bool,
        last_string: String,
        thrown: Vec<String>,
    }

    thread_local! {
        static FAKE: RefCell<Fake> = RefCell::new(Fake::default());
    }

    fn fake<T>(f: impl FnOnce(&mut Fake) -> T) -> T {
        FAKE.with(|fake| f(&mut fake.borrow_mut()))
    }

    unsafe extern "system" fn get_array_length(_: *mut RawEnv, array: jarray) -> jsize {
        match array as usize {
            ID_ARRAY => 32,
            BLOB_ARRAY => fake(|f| f.blob.len()) as jsize,
            _ => fake(|f| f.key_ids.len()) as jsize,
        }
    }

    unsafe extern "system" fn get_byte_array_region(
        _: *mut RawEnv,
        array: jbyteArray,
        start: jsize,
        len: jsize,
        buf: *mut jbyte,
    ) {
        if array as usize == BLOB_ARRAY {
            let blob = fake(|f| f.blob.clone());
            ptr::copy_nonoverlapping(
                blob[start as usize..].as_ptr().cast::<jbyte>(),
                buf,
                len as usize,
            );
        } else {
            ptr::write_bytes(buf, 0, len as usize);
        }
    }

    unsafe extern "system" fn get_int_array_region(
        _: *mut RawEnv,
        _: jintArray,
        start: jsize,
        len: jsize,
        buf: *mut jint,
    ) {
        fake(|f| {
            if f.fail_key_ids_read {
                f.exception_pending = true;
            } else {
                ptr::copy_nonoverlapping(f.key_ids[start as usize..].as_ptr(), buf, len as usize);
            }
        });
    }

    unsafe extern "system" fn exception_check(_: *mut RawEnv) -> jboolean {
        if fake(|f| f.exception_pending) {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    }

    unsafe extern "system" fn exception_clear(_: *mut RawEnv) {
        fake(|f| f.exception_pending = false);
    }

    unsafe extern "system" fn find_class(_: *mut RawEnv, _: *const c_char) -> jclass {
        0x40 as jclass
    }

    unsafe extern "system" fn get_method_id(
        _: *mut RawEnv,
        _: jclass,
        _: *const c_char,
        _: *const c_char,
    ) -> jmethodID {
        0x50 as jmethodID
    }

    unsafe extern "system" fn new_object_a(
        _: *mut RawEnv,
        _: jclass,
        _: jmethodID,
        _: *const jvalue,
    ) -> jobject {
        0x60 as jobject
    }

    unsafe extern "system" fn new_string_utf(_: *mut RawEnv, utf: *const c_char) -> jstring {
        let message = CStr::from_ptr(utf).to_string_lossy().into_owned();
        fake(|f| f.last_string = message);
        0x70 as jstring
    }

    unsafe extern "system" fn throw(_: *mut RawEnv, _: jthrowable) -> jint {
        fake(|f| {
            f.exception_pending = true;
            let message = f.last_string.clone();
            f.thrown.push(message);
        });
        0
    }

    unsafe extern "system" fn delete_local_ref(_: *mut RawEnv, _: jobject) {}

    /// Run `body` against a fresh fake JVM.
    fn with_fake_jvm<T>(setup: Fake, body: impl FnOnce(JNIEnv<'static>) -> T) -> (T, Vec<String>) {
        fake(|f| *f = setup);
        // SAFETY: an all-null table is valid, every entry is an `Option` or a
        // raw pointer; a call to an entry left null is a jni `Err`, not UB.
        let mut table: JNINativeInterface_ = unsafe { std::mem::zeroed() };
        table.GetArrayLength = Some(get_array_length);
        table.GetByteArrayRegion = Some(get_byte_array_region);
        table.GetIntArrayRegion = Some(get_int_array_region);
        table.ExceptionCheck = Some(exception_check);
        table.ExceptionClear = Some(exception_clear);
        table.FindClass = Some(find_class);
        table.GetMethodID = Some(get_method_id);
        table.NewObjectA = Some(new_object_a);
        table.NewStringUTF = Some(new_string_utf);
        table.Throw = Some(throw);
        table.DeleteLocalRef = Some(delete_local_ref);
        let table_ptr: *const JNINativeInterface_ = &table;
        let raw_env = &table_ptr as *const *const JNINativeInterface_ as *mut RawEnv;
        // SAFETY: `table` and `table_ptr` outlive `body`, which is the only
        // user of the env; the `'static` is the signature of the exports.
        let env = unsafe { JNIEnv::from_raw(raw_env) }.expect("the env pointer is not null");
        let out = body(env);
        (out, fake(|f| std::mem::take(&mut f.thrown)))
    }

    fn key_ids_array() -> JIntArray<'static> {
        // SAFETY: a fake object only the fake table interprets.
        unsafe { JIntArray::from_raw(KEY_IDS_ARRAY as jintArray) }
    }

    fn read(setup: Fake, array: JIntArray<'static>) -> (Option<Vec<u32>>, Vec<String>) {
        with_fake_jvm(setup, |mut env| read_key_ids(&mut env, &array))
    }

    /// One AUTHENTICATION key row, so an update that drops its disables would
    /// still have something to submit.
    fn one_key_blob() -> Vec<u8> {
        let mut blob = 1u32.to_be_bytes().to_vec();
        blob.extend_from_slice(&9u32.to_be_bytes());
        blob.extend_from_slice(&[0, 0, 2, 0, 0]);
        blob.extend_from_slice(&33u16.to_be_bytes());
        blob.extend_from_slice(&[2; 33]);
        blob.push(0);
        blob
    }

    #[test]
    fn should_read_the_key_ids() {
        let setup = Fake {
            key_ids: vec![1, 2],
            ..Fake::default()
        };
        assert_eq!(read(setup, key_ids_array()), (Some(vec![1, 2]), Vec::new()));
    }

    #[test]
    fn should_read_a_zero_length_array_as_no_keys() {
        assert_eq!(
            read(Fake::default(), key_ids_array()),
            (Some(Vec::new()), Vec::new())
        );
    }

    #[test]
    fn should_throw_on_a_negative_key_id() {
        let setup = Fake {
            key_ids: vec![-1],
            ..Fake::default()
        };
        assert_eq!(
            read(setup, key_ids_array()),
            (None, vec!["keyIds must be non-negative".to_string()])
        );
    }

    #[test]
    fn should_throw_when_the_key_ids_cannot_be_read() {
        let setup = Fake {
            key_ids: vec![1, 2],
            fail_key_ids_read: true,
            ..Fake::default()
        };
        assert_eq!(
            read(setup, key_ids_array()),
            (None, vec![READ_FAILED.to_string()])
        );
    }

    #[test]
    fn should_throw_on_a_null_key_ids_array() {
        // SAFETY: a null array is what a JNI caller can pass.
        let null = unsafe { JIntArray::from_raw(ptr::null_mut()) };
        assert_eq!(
            read(Fake::default(), null),
            (None, vec![READ_FAILED.to_string()])
        );
    }

    #[test]
    fn should_not_give_a_verdict_when_the_key_ids_cannot_be_read() {
        let setup = Fake {
            key_ids: vec![1],
            fail_key_ids_read: true,
            ..Fake::default()
        };
        let (verdict, thrown) = with_fake_jvm(setup, |env| {
            // SAFETY: fake objects only the fake table interprets.
            let (class, id) = unsafe {
                (
                    JClass::from_raw(ptr::null_mut()),
                    JByteArray::from_raw(ID_ARRAY as jbyteArray),
                )
            };
            Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_checkKeysCanBeDisabled(
                env,
                class,
                0,
                id,
                key_ids_array(),
            )
        });
        assert!(verdict.is_null());
        assert_eq!(thrown, vec![READ_FAILED.to_string()]);
    }

    #[test]
    fn should_not_submit_an_update_when_its_disables_cannot_be_read() {
        let setup = Fake {
            blob: one_key_blob(),
            key_ids: vec![1],
            fail_key_ids_read: true,
            ..Fake::default()
        };
        let (_, thrown) = with_fake_jvm(setup, |env| {
            // SAFETY: fake objects only the fake table interprets.
            let (class, id, blob) = unsafe {
                (
                    JClass::from_raw(ptr::null_mut()),
                    JByteArray::from_raw(ID_ARRAY as jbyteArray),
                    JByteArray::from_raw(BLOB_ARRAY as jbyteArray),
                )
            };
            Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_updateIdentity(
                env,
                class,
                0,
                id,
                blob,
                key_ids_array(),
                0,
            )
        });
        assert_eq!(thrown, vec![READ_FAILED.to_string()]);
    }
}
