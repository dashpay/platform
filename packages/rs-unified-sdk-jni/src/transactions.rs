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
//!   * may a key be disabled -> `platform_wallet_identity_key_disable_refusal`
//!     (`KeyDisableGate` -> `wallet.identityKeyDisableRefusal(...)`),
//!   * document purchase / set-price ->
//!     `platform_wallet_document_purchase_with_wait_result` /
//!     `platform_wallet_document_set_price_with_wait_result`
//!     (`ManagedPlatformWallet.purchaseDocument`),
//!   * cast vote -> `dash_sdk_contested_resource_cast_vote_with_wait_result`, or
//!     `dash_sdk_contested_resource_cast_vote_with_signer_with_wait_result` for a voting key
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
use crate::wait_result::{wanted_into, WaitResultOut};
use dpp::platform_value::string_encoding::Encoding;
use dpp::prelude::Identifier;
use jni::objects::{JByteArray, JClass, JObjectArray, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::JNIEnv;
use platform_wallet_ffi::error::PlatformWalletFFIResultCode;
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_registration_with_signer::IdentityPubkeyFFI;
use platform_wallet_ffi::{
    platform_wallet_document_delete_by_values, DocumentEraseNotSubmittedReasonFFI as Reason,
    DocumentEraseOutcomeKindFFI as Kind, DocumentLifecycleObservationFFI,
    DocumentLifecycleObservationTagFFI as State,
};
use rs_sdk_ffi::{
    DashSDKDocumentActionFeeAgreement, DocumentActionFeeAgreementJson, MnemonicResolverHandle,
    SignerHandle,
};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

/// The action fee agreement of a document write, as the C writes take it.
struct ActionFeeAgreement(Option<DashSDKDocumentActionFeeAgreement>);

impl ActionFeeAgreement {
    /// Reads the JSON Kotlin writes, the one a batch item's agreement crosses in; null agrees to
    /// nothing. Throws and returns `None` for text that is not one, so that a write never goes
    /// out without what its signer agreed to.
    fn read(env: &mut JNIEnv, json: &JString) -> Option<Self> {
        let Some(json) = read_optional_cstring(env, json, "actionFeeAgreement")? else {
            return Some(Self(None));
        };
        match serde_json::from_slice::<DocumentActionFeeAgreementJson>(json.to_bytes()) {
            Ok(agreement) => Some(Self(Some(agreement.into()))),
            Err(e) => {
                throw_sdk_exception(env, 1, &format!("actionFeeAgreement: {e}"));
                None
            }
        }
    }

    /// Null for a write that agrees to nothing. Valid while `self` is.
    fn as_ptr(&self) -> *const DashSDKDocumentActionFeeAgreement {
        self.0.as_ref().map_or(ptr::null(), ptr::from_ref)
    }
}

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

/// Why the wallet does not let key `keyId` of `identityId` be disabled
/// (`platform_wallet_identity_key_disable_refusal`): Rust's reason, or null when
/// it may be. Also null after throwing, when the wallet or the identity is
/// unknown.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_identityKeyDisableRefusal(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    key_id: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let mut refusal: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_identity_key_disable_refusal(
                wallet_handle as Handle,
                id.as_ptr(),
                key_id as u32,
                &mut refusal,
            )
        };
        if take_pwffi_error(env, result) || refusal.is_null() {
            return ptr::null_mut();
        }
        let text = unsafe { CStr::from_ptr(refusal) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(refusal) };
        // A failed allocation leaves its exception pending, so it is not read as allowed.
        env.new_string(text)
            .map(|text| text.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Identity update (add / disable keys) ──────────────────────────────

/// The key ids of the JVM `int[]` argument `field`; null is no ids. An array
/// that cannot be read, or a negative id, throws and returns `None` rather
/// than dropping ids the caller passed. jni 0.21 has no `convert_int_array`,
/// so the length is read first, then the region into an owned buffer.
fn read_key_ids(env: &mut JNIEnv, ids: &jni::objects::JIntArray, field: &str) -> Option<Vec<u32>> {
    if ids.is_null() {
        return Some(Vec::new());
    }
    let ints = env.get_array_length(ids).and_then(|len| {
        let mut ints = vec![0i32; len.max(0) as usize];
        env.get_int_array_region(ids, 0, &mut ints)?;
        Ok(ints)
    });
    let Ok(ints) = ints else {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 1, &format!("{field} int[] could not be read"));
        return None;
    };
    let ids = key_ids_from_ints(&ints);
    if ids.is_none() {
        throw_sdk_exception(env, 1, &format!("{field} must be non-negative"));
    }
    ids
}

/// `ints` as key ids, or `None` when one is negative: a sign-losing cast
/// would make it another, huge key id.
fn key_ids_from_ints(ints: &[jint]) -> Option<Vec<u32>> {
    ints.iter().map(|&id| u32::try_from(id).ok()).collect()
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
/// build a transition. `externalKeyIds` is a JVM `int[]` (may be empty) of
/// the added keys the wallet does not derive at their slot, which are stored
/// without derivation coordinates. `mnemonicResolverHandle` (0 for none) lets
/// Rust check an added post-quantum key against its slot, to store it with the
/// slot's coordinates. Returns nothing on success (throws on
/// error); Room learns of the change through the persistence changeset.
/// Calls the `_with_wait_result` form and returns the write's evidence JSON
/// when `wantWaitResult` is set and the wallet wrote it, null otherwise.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_updateIdentity(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    add_pubkeys_blob: JByteArray,
    disable_public_key_ids: jni::objects::JIntArray,
    signer_handle: jlong,
    external_key_ids: jni::objects::JIntArray,
    mnemonic_resolver_handle: jlong,
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };

        // Decode the add-rows into owned buffers that outlive the FFI call
        // (the FFI borrows every `pubkey_bytes` / `contract_bounds_*` pointer
        // for the call duration).
        let Some(decoded) = decode_update_pubkeys_blob(env, &add_pubkeys_blob) else {
            return ptr::null_mut();
        };

        let Some(disable_ids) = read_key_ids(env, &disable_public_key_ids, "disablePublicKeyIds")
        else {
            return ptr::null_mut();
        };
        let Some(external_ids) = read_key_ids(env, &external_key_ids, "externalKeyIds") else {
            return ptr::null_mut();
        };

        if decoded.is_empty() && disable_ids.is_empty() {
            throw_sdk_exception(
                env,
                1,
                "updateIdentity needs at least one key to add or disable",
            );
            return ptr::null_mut();
        }

        // Build the FFI rows referencing the owned buffers in `decoded`.
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();

        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_update_identity_with_signer_with_wait_result(
                wallet_handle as Handle,
                id.as_ptr(),
                if ffi_rows.is_empty() {
                    ptr::null()
                } else {
                    ffi_rows.as_ptr()
                },
                ffi_rows.len(),
                if external_ids.is_empty() {
                    ptr::null()
                } else {
                    external_ids.as_ptr()
                },
                external_ids.len(),
                if disable_ids.is_empty() {
                    ptr::null()
                } else {
                    disable_ids.as_ptr()
                },
                disable_ids.len(),
                signer_handle as *mut SignerHandle,
                mnemonic_resolver_handle as *mut MnemonicResolverHandle,
                evidence.slot(want_wait_result),
            )
        };
        // `decoded` / `ffi_rows` / `external_ids` / `disable_ids` own the
        // buffers the pointers reference; they stay in scope through the FFI
        // call above.
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        evidence.to_wallet_jstring(env)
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
/// `platform_wallet_document_purchase_with_wait_result` (buyer = `actorId`); `false` routes
/// to `platform_wallet_document_set_price_with_wait_result` (owner = `actorId`). Both FFIs
/// have an identical parameter shape and write the confirmed document's
/// 32-byte id + canonical JSON via out-params. Neither takes a key id: the
/// Rust side selects the actor's AUTHENTICATION key that the document
/// type's security level allows and the signer can sign with.
///
/// Returns the confirmed document's canonical JSON (carrying the new
/// `$price` / owner) as a JVM string; the 32-byte confirmed id is embedded
/// in that JSON (`$id`) so Kotlin parses it from there rather than a second
/// return. Null after throwing on error. Calls the `_with_wait_result` forms:
/// `wait_result_out` is null, or a `String?[1]` that receives the write's
/// evidence JSON on success. `action_fee_agreement` is as
/// [`ActionFeeAgreement::read`] takes it, here and in every document write
/// below: what the signer agrees to pay in action fees.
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
    action_fee_agreement: JString,
    signer_handle: jlong,
    wait_result_out: &JObjectArray,
) -> jstring {
    // Reject a negative price at the boundary rather than clamping: a price silently clamped
    // to 0 would not take the document off sale, it would list it for anyone to buy for free.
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
    let Some(agreement) = ActionFeeAgreement::read(env, &action_fee_agreement) else {
        return ptr::null_mut();
    };
    let Some(wanted) = wanted_into(env, wait_result_out) else {
        return ptr::null_mut();
    };

    let mut out_id = [0u8; 32];
    let mut out_json: *mut c_char = ptr::null_mut();
    let mut evidence = WaitResultOut::wallet();
    let result = unsafe {
        if purchase {
            platform_wallet_ffi::platform_wallet_document_purchase_with_wait_result(
                wallet_handle as Handle,
                actor.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                price as u64,
                agreement.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
                evidence.slot(wanted),
            )
        } else {
            platform_wallet_ffi::platform_wallet_document_set_price_with_wait_result(
                wallet_handle as Handle,
                actor.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                price as u64,
                agreement.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
                evidence.slot(wanted),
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

    let document = paid_jstring(env, &json);
    evidence.deliver(env, wait_result_out);
    document
}

/// Purchase for-sale `documentId` on `contractId`'s `documentType` for
/// `price` credits, with `purchaserId` as the buyer — signed via
/// `signerHandle` with a purchaser key the Rust side selects. Mirrors
/// `ManagedPlatformWallet.purchaseDocument` (Swift `DocumentWithPriceView`
/// purchase flow). Returns the confirmed document's canonical JSON.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentPurchaseV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    purchaser_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    price: jlong,
    action_fee_agreement: JString,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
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
            action_fee_agreement,
            signer_handle,
            &wait_result_out,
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
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentSetPriceV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    price: jlong,
    action_fee_agreement: JString,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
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
            action_fee_agreement,
            signer_handle,
            &wait_result_out,
        )
    })
}

// ── Document create ───────────────────────────────────────────────────

/// Create + broadcast a new document on `contractId`'s `documentType`,
/// owned by `ownerId`, signed via `signerHandle` — the JNI bridge over
/// `platform_wallet_create_document_with_signer_with_wait_result` (Swift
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
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentCreateV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    properties_json: JString,
    max_contest_fund: jlong,
    action_fee_agreement: JString,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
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

        let Some(agreement) = ActionFeeAgreement::read(env, &action_fee_agreement) else {
            return ptr::null_mut();
        };
        let mut out_id = [0u8; 32];
        let mut out_json: *mut c_char = ptr::null_mut();
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_create_document_with_signer_with_wait_result(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                props.as_ptr(),
                max_contest_fund as u64,
                agreement.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
                evidence.slot(wanted),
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

        let document = paid_jstring(env, &json);
        evidence.deliver(env, &wait_result_out);
        document
    })
}

// ── Document replace / delete / transfer ──────────────────────────────

/// Replace + broadcast the full property set of `documentId` on
/// `contractId`'s `documentType`, owned by `ownerId`, signed via
/// `signerHandle` — the JNI bridge over
/// `platform_wallet_document_replace_with_wait_result` (Swift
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
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentReplaceV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    properties_json: JString,
    action_fee_agreement: JString,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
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

        let Some(agreement) = ActionFeeAgreement::read(env, &action_fee_agreement) else {
            return ptr::null_mut();
        };
        let mut out_id = [0u8; 32];
        let mut out_json: *mut c_char = ptr::null_mut();
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_document_replace_with_wait_result(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                props.as_ptr(),
                agreement.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
                evidence.slot(wanted),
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

        let document = paid_jstring(env, &json);
        evidence.deliver(env, &wait_result_out);
        document
    })
}

/// Delete + broadcast `documentId` on `contractId`'s `documentType`,
/// owned by `ownerId`, signed via `signerHandle` with an owner key the
/// Rust side selects — the JNI bridge over
/// `platform_wallet_document_delete_with_wait_result` (Swift
/// `ManagedPlatformWallet.deleteDocument`, behind the DOC-04 menu).
///
/// Delete returns no document body (there is no canonical JSON), so this
/// returns the deleted document's 32-byte id as a `byte[]` for
/// confirmation. Null after throwing on error.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentDeleteV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    action_fee_agreement: JString,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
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

        let Some(agreement) = ActionFeeAgreement::read(env, &action_fee_agreement) else {
            return ptr::null_mut();
        };
        let mut out_id = [0u8; 32];
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_document_delete_with_wait_result(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                agreement.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let deleted = paid_byte_array(env, &out_id);
        evidence.deliver(env, &wait_result_out);
        deleted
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
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentDeleteByValuesV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    properties_json: JString,
    action_fee_agreement: JString,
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

        let Some(agreement) = ActionFeeAgreement::read(env, &action_fee_agreement) else {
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
                agreement.as_ptr(),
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
    wait_result_out: JObjectArray,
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
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut out = platform_wallet_ffi::DocumentEraseOutcomeFFI::default();
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_document_erase_and_observe_with_wait_result(
                wallet_handle as Handle,
                submitter.as_ptr(),
                contract.as_ptr(),
                document_type.as_ptr(),
                document.as_ptr(),
                signer_handle as *mut SignerHandle,
                &mut out,
                evidence.slot(wanted),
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
            let outcome = paid_jstring(env, &json);
            evidence.deliver(env, &wait_result_out);
            return outcome;
        }
        match env.new_string(&json) {
            Ok(string) => {
                // An erase that submitted nothing has evidence too: no steps.
                evidence.deliver(env, &wait_result_out);
                string.into_raw()
            }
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
/// owner key the Rust side selects — the JNI bridge over
/// `platform_wallet_document_transfer_with_wait_result` (Swift
/// `ManagedPlatformWallet.transferDocument`, behind the DOC-05
/// menu). Only valid for document types whose schema is `transferable`
/// (gated by the caller).
///
/// Returns the confirmed document's canonical query-side JSON (now
/// reflecting the new owner, with the 32-byte id as the base58 `$id`
/// field); null after throwing on error.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_TransactionsNative_documentTransferV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_id: JByteArray,
    contract_id: JByteArray,
    document_type: JString,
    document_id: JByteArray,
    recipient_id: JByteArray,
    action_fee_agreement: JString,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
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

        let Some(agreement) = ActionFeeAgreement::read(env, &action_fee_agreement) else {
            return ptr::null_mut();
        };
        let mut out_id = [0u8; 32];
        let mut out_json: *mut c_char = ptr::null_mut();
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_document_transfer_with_wait_result(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                doc_type.as_ptr(),
                doc_id.as_ptr(),
                recipient.as_ptr(),
                agreement.as_ptr(),
                signer_handle as *mut SignerHandle,
                out_id.as_mut_ptr(),
                &mut out_json as *mut *mut c_char,
                evidence.slot(wanted),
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

        let document = paid_jstring(env, &json);
        evidence.deliver(env, &wait_result_out);
        document
    })
}

// ── Contested-resource vote ───────────────────────────────────────────

/// Cast a masternode contested-resource vote and wait for the response —
/// the JNI bridge over `dash_sdk_contested_resource_cast_vote_with_wait_result` (Swift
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
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return ptr::null_mut();
        };
        let Some(idx_name) = read_cstring(env, &index_name, "indexName") else {
            return ptr::null_mut();
        };
        let Some(idx_values) = read_cstring(env, &index_values_json, "indexValuesJson") else {
            return ptr::null_mut();
        };
        let Some(pro_tx_hash) = read_id32(env, &voter_pro_tx_hash, "voterProTxHash") else {
            return ptr::null_mut();
        };
        // The voting key is a masternode private key: read it through the
        // zeroizing variant so neither the returned buffer nor the JNI
        // intermediate copy outlives this call unscrubbed.
        let Some(voting_key) = read_key32_zeroizing(env, &voting_private_key, "votingPrivateKey")
        else {
            return ptr::null_mut();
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
                    return ptr::null_mut();
                }
                Err(e) => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 1, &format!("contenderIdentityId {e}"));
                    return ptr::null_mut();
                }
            }
        };

        // Clamp the vote choice into the u8 the FFI validates (it rejects
        // anything outside 0..=2 itself).
        let choice = vote_choice.clamp(0, u8::MAX as jint) as u8;

        let mut evidence = WaitResultOut::new();
        let result = unsafe {
            rs_sdk_ffi::dash_sdk_contested_resource_cast_vote_with_wait_result(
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
                evidence.slot(want_wait_result),
            )
        };
        // Success carries no payload; take_error throws + frees on error.
        // take_error throws and frees on error.
        if unsafe { crate::results::take_error(env, &result) } {
            return ptr::null_mut();
        }
        evidence.to_jstring(env)
        // On success there is no data pointer to free (the FFI returns
        // `success(null)`), so nothing else to release here.
    })
}

/// Cast a masternode contested-resource vote with the host's signer and wait
/// for the response: the JNI bridge over
/// `dash_sdk_contested_resource_cast_vote_with_signer_with_wait_result` (Swift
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
    want_wait_result: jboolean,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(contract) = read_cstring(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(doc_type) = read_cstring(env, &document_type, "documentType") else {
            return ptr::null_mut();
        };
        let Some(idx_name) = read_cstring(env, &index_name, "indexName") else {
            return ptr::null_mut();
        };
        let Some(idx_values) = read_cstring(env, &index_values_json, "indexValuesJson") else {
            return ptr::null_mut();
        };
        let Some(choice) = to_unsigned::<u8>(env, vote_choice.into(), "voteChoice") else {
            return ptr::null_mut();
        };
        let Some(contender) =
            read_optional_cstring(env, &contender_identity_id, "contenderIdentityId")
        else {
            return ptr::null_mut();
        };
        let Some(pro_tx_hash) = read_id32(env, &voter_pro_tx_hash, "voterProTxHash") else {
            return ptr::null_mut();
        };
        let Some(address) = read_fixed_bytes::<20>(env, &voting_address, "votingAddress") else {
            return ptr::null_mut();
        };

        let mut evidence = WaitResultOut::new();
        let result = unsafe {
            rs_sdk_ffi::dash_sdk_contested_resource_cast_vote_with_signer_with_wait_result(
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
                evidence.slot(want_wait_result),
            )
        };
        // take_error throws and frees on error.
        if unsafe { crate::results::take_error(env, &result) } {
            return ptr::null_mut();
        }
        evidence.to_jstring(env)
    })
}

#[cfg(test)]
mod key_id_tests {
    use super::key_ids_from_ints;

    #[test]
    fn should_refuse_a_negative_key_id_rather_than_cast_it() {
        assert_eq!(key_ids_from_ints(&[]), Some(vec![]));
        assert_eq!(
            key_ids_from_ints(&[0, 7, i32::MAX]),
            Some(vec![0, 7, i32::MAX as u32])
        );
        for ints in [&[-1][..], &[3, i32::MIN], &[0, -7, 2]] {
            assert_eq!(key_ids_from_ints(ints), None, "{ints:?}");
        }
    }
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
                    "Boolean",   // want_wait_result
                ]
                .map(String::from)
                .to_vec(),
                "String?".to_string()
            )
        );
    }

    #[test]
    fn should_declare_the_key_disable_refusal_as_the_export_takes_it() {
        assert_eq!(
            kotlin_signature_in(TRANSACTIONS_NATIVE_KT, "identityKeyDisableRefusal"),
            (
                ["Long", "ByteArray", "Int"].map(String::from).to_vec(),
                "String?".to_string()
            )
        );
    }

    /// Two of the identity update's arguments are `int[]`s of key ids.
    #[test]
    fn should_declare_the_identity_update_as_the_export_takes_it() {
        assert_eq!(
            kotlin_signature_in(TRANSACTIONS_NATIVE_KT, "updateIdentity"),
            (
                [
                    "Long",      // wallet_handle
                    "ByteArray", // identity_id
                    "ByteArray", // add_pubkeys_blob
                    "IntArray",  // disable_public_key_ids
                    "Long",      // signer_handle
                    "IntArray",  // external_key_ids
                    "Long",      // mnemonic_resolver_handle
                    "Boolean",   // want_wait_result
                ]
                .map(String::from)
                .to_vec(),
                "String?".to_string()
            )
        );
    }

    /// The delete by values takes eight arguments; a Kotlin declaration that drifted from
    /// them would pass the wrong JVM values only at run time.
    #[test]
    fn should_declare_the_delete_by_values_as_the_export_takes_it() {
        assert_eq!(
            kotlin_signature_in(TRANSACTIONS_NATIVE_KT, "documentDeleteByValuesV2"),
            (
                [
                    "Long",      // wallet_handle
                    "ByteArray", // owner_id
                    "ByteArray", // contract_id
                    "String",    // document_type
                    "ByteArray", // document_id
                    "String",    // properties_json
                    "String?",   // action_fee_agreement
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
