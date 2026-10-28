//! JNI bridge for identity registration, discovery, key preview and
//! DPNS name registration on the platform-wallet `IdentityWallet`.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.IdentityNative`,
//! driven by `org.dashfoundation.dashsdk.identity.IdentityRegistration`.
//!
//! ## What lives here (and what deliberately doesn't)
//!
//! Every export is a thin marshaler over a SINGLE `platform-wallet-ffi`
//! entry point — no stitching of multiple Rust calls, per
//! `packages/kotlin-sdk/CLAUDE.md`. The wallet-balance-funded
//! registration (`platform_wallet_register_identity_with_funding_signer`)
//! is the one call the app's `RegistrationCoordinator` body invokes; the
//! asset-lock-resume, shielded-pool, and platform-address funding paths
//! are separate FFI entry points left for later milestones.
//!
//! ## Result convention
//!
//! These entry points return `PlatformWalletFFIResult` (platform-wallet's
//! own error enum), so errors go through the shared
//! [`crate::support::take_pwffi_error`] — the same mapping
//! `wallet_manager.rs` uses — rather than `rs-sdk-ffi`'s `DashSDKResult`
//! path in `results.rs`.
//!
//! ## Copy-before-return
//!
//! The key-preview and discovery entry points hand back heap arrays owned
//! by Rust; every trampoline copies the payload into JVM objects and then
//! calls the paired `*_free` (which also zeroizes the private-key material)
//! before returning, so no Rust allocation escapes the call.

#![allow(clippy::missing_safety_doc)]

use crate::decision_proposals::to_unsigned;
use crate::pubkey_rows::decode_registration_pubkeys_blob;
use crate::support::{guard, net_from_ord, take_pwffi_error, throw_sdk_exception};
use jni::objects::{JByteArray, JClass, JString, JValue};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jlongArray, jobject};
use jni::JNIEnv;
use platform_wallet_ffi::core_wallet_types::OutPointFFI;
use platform_wallet_ffi::derive_connect_key::ConnectDerivedKeyFFI;
use platform_wallet_ffi::error::{platform_wallet_ffi_result_free, PlatformWalletFFIResult};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_creation_key_layout::{
    IdentityCreationFeesFFI, IdentityCreationKeyLayoutFFI, IdentityCreationKeySlotFFI,
    IdentityCreationKeySlotsFFI,
};
use platform_wallet_ffi::identity_discovery::DiscoveredIdentityIdsFFI;
use platform_wallet_ffi::identity_key_preview::{IdentityKeyPreviewFFI, IdentityKeyPreviewsFFI};
use platform_wallet_ffi::identity_registration::IdentityFundingInputFFI;
use platform_wallet_ffi::identity_registration_with_signer::IdentityPubkeyFFI;
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

/// Owns a managed-identity handle until it has been successfully embedded in
/// the Java result object. This is established immediately after the FFI call,
/// so native-error, JNI allocation failure, and unwinding paths all destroy it.
pub(crate) struct ManagedIdentityHandleGuard(pub(crate) Handle);

impl ManagedIdentityHandleGuard {
    pub(crate) fn handle(&self) -> Handle {
        self.0
    }

    pub(crate) fn disarm(&mut self) {
        self.0 = 0;
    }
}

impl Drop for ManagedIdentityHandleGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            let mut result = unsafe { platform_wallet_ffi::managed_identity_destroy(self.0) };
            unsafe { platform_wallet_ffi_result_free(&mut result) };
        }
    }
}

/// Read a required 32-byte id from a Java `byte[]`; throws + returns None
/// on the wrong length or a JNI error.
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

// ── Key preview ───────────────────────────────────────────────────────

/// Refresh the complete contested-DPNS snapshot for an identity. The shared
/// operation replaces rather than unions the cached labels.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_syncContestedDpnsNames(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
) -> jint {
    guard(&mut env, 0, |env| {
        let Some(identity_id) = read_id32(env, &identity_id, "identityId") else {
            return 0;
        };
        let mut count = 0u32;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_sync_contested_dpns_names(
                wallet_handle as Handle,
                identity_id.as_ptr(),
                &mut count,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        if count > i32::MAX as u32 {
            throw_sdk_exception(env, 99, "contested DPNS snapshot is too large");
            return 0;
        }
        count as jint
    })
}

/// Derive the first `count` MASTER identity-authentication keypairs the
/// wallet would probe during a discovery scan, starting at
/// `startIndex` — a pure-compute view with no Platform RPCs.
///
/// Returns a flat `byte[]` BLOB the Kotlin side decodes into key-preview
/// rows (marshalling only — the policy / derivation lives entirely in
/// Rust). Layout (all integers big-endian):
///
/// ```text
/// u32  row_count
/// repeat row_count times:
///   u32  identity_index
///   u16  path_len
///   u8[path_len]  derivation_path (UTF-8)
///   u8[33]        compressed public key
///   u8[32]        raw private-key scalar
/// ```
///
/// The Rust preview buffer (including the sensitive private material) is
/// freed via `platform_wallet_preview_identity_registration_keys_free`
/// — which zeroizes the scalars — before this returns. `count < 0` uses
/// the Rust gap-limit default.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_previewRegistrationKeys(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    start_index: jint,
    count: jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut previews = IdentityKeyPreviewsFFI {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_preview_identity_registration_keys(
                wallet_handle as Handle,
                resolver_handle as *mut MnemonicResolverHandle,
                start_index.max(0) as u32,
                count,
                &mut previews as *mut IdentityKeyPreviewsFFI,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        // Zeroizing: the encoded blob interleaves every row's raw private
        // scalar; wipe it once the payload has been copied into the JVM
        // array (matching the single-slot path's zeroize discipline).
        let blob = zeroize::Zeroizing::new(unsafe { encode_preview_rows(&previews) });
        // Free (and zeroize) the Rust-owned preview buffer now that the
        // payload lives in `blob`.
        unsafe {
            platform_wallet_ffi::platform_wallet_preview_identity_registration_keys_free(
                &mut previews as *mut IdentityKeyPreviewsFFI,
            )
        };

        env.byte_array_from_slice(&blob)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Derive the full identity-registration key **set** of one creation key
/// layout for a single identity: one keypair per slot, in key-id order, at
/// the fixed `identityIndex`. Unlike [`Java_..._previewRegistrationKeys`]
/// (which fixes the MASTER key slot and walks the *identity* index for the
/// discovery preview), this fixes the identity index and walks the *key*
/// index.
///
/// `layout` is the `IdentityCreationKeyLayout` ordinal (see
/// [`layout_from_ord`]). Every row is an ECDSA_SECP256K1 keypair; the DPP
/// role of each key comes from the same Rust layout through
/// [`Java_..._identityCreationKeyLayout`], not from Kotlin.
///
/// Returns the same flat `byte[]` BLOB layout as
/// [`Java_..._previewRegistrationKeys`], decoded by
/// `IdentityKeyPreview.decodeAll`. The Rust buffer (incl. the sensitive
/// private material) is zeroized + freed before this returns.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_previewRegistrationKeySet(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    identity_index: jint,
    layout: jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        let Some(layout) = layout_from_ord(layout) else {
            throw_sdk_exception(
                env,
                1,
                &format!("unknown identity creation key layout {layout}"),
            );
            return ptr::null_mut();
        };
        let mut previews = IdentityKeyPreviewsFFI {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_preview_identity_registration_key_set(
                wallet_handle as Handle,
                resolver_handle as *mut MnemonicResolverHandle,
                identity_index as u32,
                layout,
                &mut previews as *mut IdentityKeyPreviewsFFI,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        // Zeroizing: interleaves raw private scalars (see the discovery
        // preview above).
        let blob = zeroize::Zeroizing::new(unsafe { encode_preview_rows(&previews) });
        // Free (and zeroize) the Rust-owned preview buffer now that the
        // payload lives in `blob`. Same row layout as the discovery
        // preview, so the same `_free` reclaims it.
        unsafe {
            platform_wallet_ffi::platform_wallet_preview_identity_registration_keys_free(
                &mut previews as *mut IdentityKeyPreviewsFFI,
            )
        };

        env.byte_array_from_slice(&blob)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Map the Kotlin `IdentityCreationKeyLayout` ordinal to the FFI enum:
/// `0` new identity, `1` new identity with DashPay keys, `2` asset-lock
/// resume. `None` for any other value.
fn layout_from_ord(ord: jint) -> Option<IdentityCreationKeyLayoutFFI> {
    match ord {
        0 => Some(IdentityCreationKeyLayoutFFI::NewIdentity),
        1 => Some(IdentityCreationKeyLayoutFFI::NewIdentityWithDashPayKeys),
        2 => Some(IdentityCreationKeyLayoutFFI::AssetLockResume),
        _ => None,
    }
}

/// The Kotlin ordinal of `layout`; inverse of [`layout_from_ord`].
fn layout_ord(layout: IdentityCreationKeyLayoutFFI) -> jint {
    match layout {
        IdentityCreationKeyLayoutFFI::NewIdentity => 0,
        IdentityCreationKeyLayoutFFI::NewIdentityWithDashPayKeys => 1,
        IdentityCreationKeyLayoutFFI::AssetLockResume => 2,
    }
}

/// The key layout an identity-creation flow registers, from
/// `platform_wallet_identity_creation_key_layout`. `layout` is the ordinal
/// of [`layout_from_ord`].
///
/// Returns a flat `byte[]` BLOB (all integers big-endian), decoded by
/// `RegistrationKeys.decodeLayout`:
///
/// ```text
/// u32  row_count
/// repeat row_count times:
///   u32  key_id
///   u32  derivation_key_index
///   u8   key_type, u8 purpose, u8 security_level   (DPP discriminants)
///   u8   contract_bounds_kind  (0 none, 1 SingleContract, 2 SingleContractDocumentType)
///   if contract_bounds_kind != 0: u8[32] contract_bounds_id
///   if contract_bounds_kind == 2: u16 doc_type_len, u8[doc_type_len] doc_type (UTF-8)
/// ```
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_identityCreationKeyLayout(
    mut env: JNIEnv,
    _class: JClass,
    layout: jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(layout) = layout_from_ord(layout) else {
            throw_sdk_exception(
                env,
                1,
                &format!("unknown identity creation key layout {layout}"),
            );
            return ptr::null_mut();
        };
        let mut slots = IdentityCreationKeySlotsFFI {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_identity_creation_key_layout(layout, &mut slots)
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let blob = unsafe { encode_layout_rows(&slots) };
        unsafe {
            platform_wallet_ffi::platform_wallet_identity_creation_key_layout_free(&mut slots)
        };
        env.byte_array_from_slice(&blob)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Serialize layout rows into the BLOB documented on
/// [`Java_..._identityCreationKeyLayout`].
///
/// # Safety
/// `slots` must be a populated `IdentityCreationKeySlotsFFI` with `count`
/// valid rows (or an empty struct).
unsafe fn encode_layout_rows(slots: &IdentityCreationKeySlotsFFI) -> Vec<u8> {
    let rows: &[IdentityCreationKeySlotFFI] = if slots.items.is_null() {
        &[]
    } else {
        std::slice::from_raw_parts(slots.items, slots.count)
    };
    let mut out = Vec::new();
    out.extend_from_slice(&(rows.len() as u32).to_be_bytes());
    for row in rows {
        out.extend_from_slice(&row.key_id.to_be_bytes());
        out.extend_from_slice(&row.derivation_key_index.to_be_bytes());
        out.extend_from_slice(&[
            row.key_type,
            row.purpose,
            row.security_level,
            row.contract_bounds_kind,
        ]);
        if row.contract_bounds_kind != 0 {
            out.extend_from_slice(&row.contract_bounds_id);
        }
        if row.contract_bounds_kind == 2 {
            let name = if row.contract_bounds_document_type.is_null() {
                &[][..]
            } else {
                CStr::from_ptr(row.contract_bounds_document_type).to_bytes()
            };
            // Document type names are capped at 64 bytes by DPP.
            out.extend_from_slice(&(name.len() as u16).to_be_bytes());
            out.extend_from_slice(name);
        }
    }
    out
}

/// Serialize the preview rows into the BLOB layout documented on
/// [`Java_..._previewRegistrationKeys`]. Copies every field out of the
/// FFI buffer so the caller can free it immediately after.
///
/// # Safety
/// `previews` must be a populated `IdentityKeyPreviewsFFI` with `count`
/// valid rows (or an empty struct).
unsafe fn encode_preview_rows(previews: &IdentityKeyPreviewsFFI) -> Vec<u8> {
    let mut out = Vec::new();
    if previews.items.is_null() || previews.count == 0 {
        out.extend_from_slice(&0u32.to_be_bytes());
        return out;
    }
    let rows = std::slice::from_raw_parts(previews.items, previews.count);
    out.extend_from_slice(&(rows.len() as u32).to_be_bytes());
    for row in rows {
        out.extend_from_slice(&row.identity_index.to_be_bytes());

        let path = if row.derivation_path.is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(row.derivation_path).to_bytes().to_vec()
        };
        // Paths are short (`m/9'/…`); a u16 length is ample.
        let path_len = path.len().min(u16::MAX as usize) as u16;
        out.extend_from_slice(&path_len.to_be_bytes());
        out.extend_from_slice(&path[..path_len as usize]);

        // Public key: always 33 bytes; copy exactly what the row reports.
        let pub_len = row.public_key_len.min(33);
        let mut pubkey = [0u8; 33];
        if !row.public_key.is_null() && pub_len > 0 {
            let src = std::slice::from_raw_parts(row.public_key, pub_len);
            pubkey[..pub_len].copy_from_slice(src);
        }
        out.extend_from_slice(&pubkey);

        // Raw private-key scalar (inline in the row).
        out.extend_from_slice(&row.private_key_bytes);
    }
    out
}

/// Resolver-keyed single-slot identity private-key derive for the
/// **persistence-callback** path.
///
/// The identity-key persistence callback fires synchronously from inside
/// a platform-wallet operation that holds the wallet-manager **write**
/// lock (`registration.rs` persists the identity changeset under
/// `wallet_manager.write().await`). Any wallet-handle-keyed derive whose
/// capability check does a `blocking_read` would deadlock on that same
/// RwLock. This variant routes through
/// `dash_sdk_derive_identity_key_at_slot_with_resolver`, which is
/// **pure** (resolver → mnemonic → master → derive) and never touches the
/// wallet-manager registry, so it is safe to call from the callback.
///
/// The network + `walletId` are passed explicitly because the callback
/// has no wallet handle. The resolver resolves the mnemonic keyed by
/// `walletId`. Returns the 32-byte scalar; the Rust row (incl. WIF +
/// scalar) is zeroized + freed before return.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_deriveIdentityPrivateKeyWithResolver(
    mut env: JNIEnv,
    _class: JClass,
    network_ord: jint,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    identity_index: jint,
    key_index: jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject negative slot indices at the boundary — a clamped 0 would
        // silently derive (and persist) the wrong slot's key material.
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        if key_index < 0 {
            throw_sdk_exception(env, 1, "keyIndex must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };

        let mut out_row = IdentityKeyPreviewFFI::empty();
        let result = unsafe {
            platform_wallet_ffi::dash_sdk_derive_identity_key_at_slot_with_resolver(
                net_from_ord(network_ord),
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                identity_index as u32,
                key_index as u32,
                &mut out_row as *mut IdentityKeyPreviewFFI,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe {
                platform_wallet_ffi::dash_sdk_derive_identity_key_at_slot_free(
                    &mut out_row as *mut IdentityKeyPreviewFFI,
                )
            };
            return ptr::null_mut();
        }

        // Build the JVM byte[] straight from the Rust-owned row BEFORE
        // freeing it — no independent stack copy of the scalar is left
        // behind for the free's zeroize pass to miss.
        let jarr = env
            .byte_array_from_slice(&out_row.private_key_bytes)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut());

        unsafe {
            platform_wallet_ffi::dash_sdk_derive_identity_key_at_slot_free(
                &mut out_row as *mut IdentityKeyPreviewFFI,
            )
        };

        jarr
    })
}

/// Keypair variant of the resolver-keyed slot derive: returns
/// `[privateKey: byte[32], publicKey: byte[]]` from the same
/// `IdentityKeyPreviewFFI` row the scalar-only export reads (the public
/// half was previously discarded — it is required by
/// `IdentityUpdateTransition` add-key rows). Lock-free like its sibling:
/// safe from persistence-callback context.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_deriveIdentityKeyPairWithResolver(
    mut env: JNIEnv,
    _class: JClass,
    network_ord: jint,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    identity_index: jint,
    key_index: jint,
) -> jni::sys::jobjectArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject negative slot indices at the boundary — a clamped 0 would
        // silently derive (and persist) the wrong slot's key material.
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        if key_index < 0 {
            throw_sdk_exception(env, 1, "keyIndex must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };

        let mut out_row = IdentityKeyPreviewFFI::empty();
        let result = unsafe {
            platform_wallet_ffi::dash_sdk_derive_identity_key_at_slot_with_resolver(
                net_from_ord(network_ord),
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                identity_index as u32,
                key_index as u32,
                &mut out_row as *mut IdentityKeyPreviewFFI,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe {
                platform_wallet_ffi::dash_sdk_derive_identity_key_at_slot_free(
                    &mut out_row as *mut IdentityKeyPreviewFFI,
                )
            };
            return ptr::null_mut();
        }

        // Copy BOTH halves before the free (callback-window rule). The
        // private half is wrapped in `Zeroizing` so the stack copy is
        // scrubbed on drop (the pubkey copy is public — plain Vec is fine).
        let scalar = zeroize::Zeroizing::new(out_row.private_key_bytes);
        let pubkey: Vec<u8> = if out_row.public_key.is_null() || out_row.public_key_len == 0 {
            Vec::new()
        } else {
            unsafe {
                std::slice::from_raw_parts(out_row.public_key, out_row.public_key_len).to_vec()
            }
        };
        unsafe {
            platform_wallet_ffi::dash_sdk_derive_identity_key_at_slot_free(
                &mut out_row as *mut IdentityKeyPreviewFFI,
            )
        };
        if pubkey.is_empty() {
            crate::support::throw_sdk_exception(
                env,
                99,
                "slot derive returned no public key bytes",
            );
            return ptr::null_mut();
        }

        let build = (|| -> Result<jni::sys::jobjectArray, jni::errors::Error> {
            let priv_arr = env.byte_array_from_slice(&*scalar)?;
            let pub_arr = env.byte_array_from_slice(&pubkey)?;
            let byte_array_class = env.find_class("[B")?;
            let result =
                env.new_object_array(2, byte_array_class, jni::objects::JObject::null())?;
            env.set_object_array_element(&result, 0, priv_arr)?;
            env.set_object_array_element(&result, 1, pub_arr)?;
            Ok(result.into_raw())
        })();
        build.unwrap_or_else(|_| {
            let _ = env.exception_clear();
            crate::support::throw_sdk_exception(env, 99, "keypair marshalling failed");
            ptr::null_mut()
        })
    })
}

/// DashPay Connect key derivation at the DIP-13 sub-feature paths
/// (`m/9'/coin'/5'/<subFeature>'/0'/identityId'/leaf'[/purpose'/rotation']`,
/// dashpay/dips#191). Thin marshaler over
/// `dash_sdk_derive_connect_key_v2_with_resolver`: resolver-keyed and pure
/// like its slot-derive siblings, so it is safe from persistence-callback
/// context. Returns `[privateKey: byte[32], publicKey: byte[33]]`; the
/// Rust-side key is zeroized before return and Kotlin owns the copy.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_deriveConnectKeyV2WithResolver(
    mut env: JNIEnv,
    _class: JClass,
    network_ord: jint,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    sub_feature: jint,
    identity_id: JByteArray,
    leaf: JByteArray,
    purpose: jint,
    rotation: jint,
) -> jni::sys::jobjectArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if sub_feature < 0 {
            throw_sdk_exception(env, 1, "subFeature must be non-negative");
            return ptr::null_mut();
        }
        // The FFI refuses any combination other than (6, 0, 0) and
        // (7, 1 or 2, any 31-bit rotation).
        if purpose < 0 {
            throw_sdk_exception(env, 1, "purpose must be non-negative");
            return ptr::null_mut();
        }
        if rotation < 0 {
            throw_sdk_exception(env, 1, "rotation must be non-negative");
            return ptr::null_mut();
        }
        if resolver_handle == 0 {
            throw_sdk_exception(env, 1, "resolverHandle must be non-zero");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(leaf) = read_id32(env, &leaf, "leaf") else {
            return ptr::null_mut();
        };

        let mut out = ConnectDerivedKeyFFI::empty();
        let result = unsafe {
            platform_wallet_ffi::dash_sdk_derive_connect_key_v2_with_resolver(
                net_from_ord(network_ord),
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                sub_feature as u32,
                identity.as_ptr(),
                leaf.as_ptr(),
                purpose as u32,
                rotation as u32,
                &mut out as *mut ConnectDerivedKeyFFI,
            )
        };
        connect_key_to_java(env, result, &mut out)
    })
}

/// Pre-rotation DashPay Connect app encryption key
/// (`m/9'/coin'/5'/7'/0'/identityId'/contractId'/purpose'`), for recognising
/// keys registered on testnet/devnet before DIP-13 gained the `rotation'`
/// level. Thin marshaler over
/// `dash_sdk_derive_legacy_app_encryption_key_with_resolver`; returns
/// `[privateKey: byte[32], publicKey: byte[33]]` like
/// `deriveConnectKeyV2WithResolver`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_deriveLegacyAppEncryptionKeyWithResolver(
    mut env: JNIEnv,
    _class: JClass,
    network_ord: jint,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    identity_id: JByteArray,
    contract_id: JByteArray,
    purpose: jint,
) -> jni::sys::jobjectArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // The FFI refuses any purpose other than 1 or 2.
        if purpose < 0 {
            throw_sdk_exception(env, 1, "purpose must be non-negative");
            return ptr::null_mut();
        }
        if resolver_handle == 0 {
            throw_sdk_exception(env, 1, "resolverHandle must be non-zero");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(identity) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };

        let mut out = ConnectDerivedKeyFFI::empty();
        let result = unsafe {
            platform_wallet_ffi::dash_sdk_derive_legacy_app_encryption_key_with_resolver(
                net_from_ord(network_ord),
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                identity.as_ptr(),
                contract.as_ptr(),
                purpose as u32,
                &mut out as *mut ConnectDerivedKeyFFI,
            )
        };
        connect_key_to_java(env, result, &mut out)
    })
}

/// Turn a connect-key FFI result into `[privateKey, publicKey]`, or throw
/// its error. Wipes `out` in place either way (by reference, so no copy of
/// the scalar is left behind).
fn connect_key_to_java(
    env: &mut JNIEnv,
    result: PlatformWalletFFIResult,
    out: &mut ConnectDerivedKeyFFI,
) -> jni::sys::jobjectArray {
    if take_pwffi_error(env, result) {
        unsafe { platform_wallet_ffi::dash_sdk_derive_connect_key_free(out) };
        return ptr::null_mut();
    }

    // Copy both halves before the free wipes the inline buffers; the
    // private copy is zeroized on drop.
    let scalar = zeroize::Zeroizing::new(out.private_key_bytes);
    let pubkey = out.public_key_bytes;
    unsafe { platform_wallet_ffi::dash_sdk_derive_connect_key_free(out) };

    let Ok(priv_arr) = env.byte_array_from_slice(&*scalar) else {
        let _ = env.exception_clear();
        throw_sdk_exception(env, 99, "connect key marshalling failed");
        return ptr::null_mut();
    };
    let build = (|| -> Result<jni::sys::jobjectArray, jni::errors::Error> {
        let pub_arr = env.byte_array_from_slice(&pubkey)?;
        let byte_array_class = env.find_class("[B")?;
        let result = env.new_object_array(2, byte_array_class, jni::objects::JObject::null())?;
        env.set_object_array_element(&result, 0, &priv_arr)?;
        env.set_object_array_element(&result, 1, pub_arr)?;
        Ok(result.into_raw())
    })();
    build.unwrap_or_else(|_| {
        let _ = env.exception_clear();
        // `Zeroizing` only wipes the Rust copy; overwrite the JVM copy of
        // the private key too, since it never reaches Kotlin's cleanup.
        let _ = env.set_byte_array_region(&priv_arr, 0, &[0i8; 32]);
        throw_sdk_exception(env, 99, "connect key marshalling failed");
        ptr::null_mut()
    })
}

// ── Registration (wallet-balance funded) ──────────────────────────────

/// The minimum asset-lock value (duffs) that registers the layout with
/// ordinal `layout` at the wallet's platform version, from
/// `platform_wallet_identity_creation_min_funding_duffs`. Kotlin shows and
/// enforces it instead of keeping a copy of the fee schedule. Returns `-1`
/// with a pending `DashSDKException` on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_identityCreationMinFundingDuffs(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    layout: jint,
) -> jlong {
    guard(&mut env, -1, |env| {
        let Some(layout) = layout_from_ord(layout) else {
            throw_sdk_exception(
                env,
                1,
                &format!("unknown identity creation key layout {layout}"),
            );
            return -1;
        };
        let mut duffs = 0u64;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_identity_creation_min_funding_duffs(
                wallet_handle as Handle,
                layout,
                &mut duffs,
            )
        };
        if take_pwffi_error(env, result) {
            return -1;
        }
        match jlong::try_from(duffs) {
            Ok(duffs) => duffs,
            Err(_) => {
                throw_sdk_exception(env, 1, "identity creation minimum exceeds a Java long");
                -1
            }
        }
    })
}

/// The minimum fees (credits) of an address-funded identity create of the
/// layout with ordinal `layout`, without a refund output, at the wallet's
/// platform version: element `n - 1` is the fee with `n` inputs, and the
/// length is the protocol's maximum input count. Thin marshal of
/// `platform_wallet_identity_creation_from_addresses_min_fees`. Returns
/// `null` with a pending `DashSDKException` on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_identityCreationFromAddressesMinFees(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    layout: jint,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(layout) = layout_from_ord(layout) else {
            throw_sdk_exception(
                env,
                1,
                &format!("unknown identity creation key layout {layout}"),
            );
            return ptr::null_mut();
        };
        let mut fees = IdentityCreationFeesFFI {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_identity_creation_from_addresses_min_fees(
                wallet_handle as Handle,
                layout,
                &mut fees,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let values: Option<Vec<jlong>> = if fees.items.is_null() {
            Some(Vec::new())
        } else {
            unsafe { std::slice::from_raw_parts(fees.items, fees.count) }
                .iter()
                .map(|fee| jlong::try_from(*fee).ok())
                .collect()
        };
        unsafe {
            platform_wallet_ffi::platform_wallet_identity_creation_from_addresses_min_fees_free(
                &mut fees,
            )
        };
        let Some(values) = values else {
            throw_sdk_exception(env, 1, "identity creation fee exceeds a Java long");
            return ptr::null_mut();
        };
        let Ok(len) = jint::try_from(values.len()) else {
            throw_sdk_exception(env, 1, "too many identity creation fees");
            return ptr::null_mut();
        };
        match env.new_long_array(len) {
            Ok(arr) => {
                if env.set_long_array_region(&arr, 0, &values).is_err() {
                    ptr::null_mut()
                } else {
                    arr.into_raw()
                }
            }
            Err(_) => ptr::null_mut(),
        }
    })
}

/// The creation key layout ordinal (see [`layout_from_ord`]) Rust decides
/// for resuming the tracked registration lock at the outpoint, from
/// `platform_wallet_resume_identity_key_layout`. Kotlin derives that layout
/// for `resumeIdentityWithExistingAssetLock`; it never compares amounts.
/// Returns `-1` with a pending `DashSDKException` on error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_resumeIdentityKeyLayout(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    outpoint_txid: JByteArray,
    outpoint_vout: jint,
) -> jint {
    guard(&mut env, -1, |env| {
        let Some(txid) = read_id32(env, &outpoint_txid, "outpointTxid") else {
            return -1;
        };
        if outpoint_vout < 0 {
            throw_sdk_exception(env, 1, "outpointVout must be non-negative");
            return -1;
        }
        let outpoint = OutPointFFI {
            txid,
            vout: outpoint_vout as u32,
        };
        let mut layout = IdentityCreationKeyLayoutFFI::NewIdentity;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_resume_identity_key_layout(
                wallet_handle as Handle,
                &outpoint,
                &mut layout,
            )
        };
        if take_pwffi_error(env, result) {
            return -1;
        }
        layout_ord(layout)
    })
}

/// Resume a previously interrupted identity registration from a tracked
/// asset-lock outpoint. The returned managed-identity handle is transferred
/// to Kotlin only after the result object is constructed successfully; every
/// error path destroys it locally.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_resumeIdentityWithExistingAssetLock(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    outpoint_txid: JByteArray,
    outpoint_vout: jint,
    identity_index: jint,
    pubkeys_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
    consume_invitation_voucher: jboolean,
) -> jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(txid) = read_id32(env, &outpoint_txid, "outpointTxid") else {
            return ptr::null_mut();
        };
        if outpoint_vout < 0 {
            throw_sdk_exception(env, 1, "outpointVout must be non-negative");
            return ptr::null_mut();
        }
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        if signer_handle == 0 || core_signer_handle == 0 {
            throw_sdk_exception(env, 1, "signer handles must be non-zero");
            return ptr::null_mut();
        }
        let Some(decoded) = decode_registration_pubkeys_blob(env, &pubkeys_blob) else {
            return ptr::null_mut();
        };
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();
        let outpoint = OutPointFFI {
            txid,
            vout: outpoint_vout as u32,
        };
        let mut out_id = [0u8; 32];
        let mut out_managed: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_resume_identity_with_existing_asset_lock_signer(
                wallet_handle as Handle,
                &outpoint,
                identity_index as u32,
                ffi_rows.as_ptr(),
                ffi_rows.len(),
                signer_handle as *mut SignerHandle,
                core_signer_handle as *mut MnemonicResolverHandle,
                consume_invitation_voucher != 0,
                &mut out_id,
                &mut out_managed,
            )
        };
        let mut managed_guard = ManagedIdentityHandleGuard(out_managed);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let identity_id = match env.byte_array_from_slice(&out_id) {
            Ok(value) => value,
            Err(_) => {
                throw_sdk_exception(env, 99, "identity result byte[] allocation failed");
                return ptr::null_mut();
            }
        };
        let result_object = env.new_object(
            "org/dashfoundation/dashsdk/ffi/IdentityRegistrationNativeResult",
            "([BJ)V",
            &[
                JValue::Object(identity_id.as_ref()),
                JValue::Long(managed_guard.handle() as jlong),
            ],
        );
        match result_object {
            Ok(value) => {
                managed_guard.disarm();
                value.into_raw()
            }
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "identity result object allocation failed");
                ptr::null_mut()
            }
        }
    })
}

/// Register a new identity funded from the wallet's Core balance, driven
/// by an external identity signer plus a mnemonic resolver for the
/// asset-lock's credit-spend signature.
///
/// This is the single FFI entry point the app's `RegistrationCoordinator`
/// invokes — no orchestration on the Kotlin side. The caller (Kotlin) has
/// already derived + persisted the identity keys and built the rich
/// registration rows (`RegistrationKeys` + `IdentityPubkeyCodec`), so
/// `pubkeysBlob` is the shared rich key-row layout decoded by
/// `crate::pubkey_rows` — the same format the identity-update add-key path
/// uses, carrying each key's full DPP role and any contract bounds.
///
/// The blob is decoded by `decode_registration_pubkeys_blob`, which enforces
/// the registration-only invariants (≥1 key, no duplicate key IDs, key ID 0
/// = MASTER + AUTHENTICATION). DPP validates the full structural layout
/// server-side.
///
/// Returns the 32-byte identity id as a `byte[]`. The `ManagedIdentity`
/// handle the FFI produces is destroyed here — Room learns of the new
/// identity through the persistence changeset, not through this handle.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_registerIdentityWithFunding(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    amount_duffs: jlong,
    account_index: jint,
    identity_index: jint,
    pubkeys_blob: JByteArray,
    signer_handle: jlong,
    core_signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject sign errors at the boundary — a negative amount / index
        // would otherwise bit-cast to a huge unsigned value (and a clamped
        // 0 amount would post a meaningless 0-duff registration).
        if amount_duffs <= 0 {
            throw_sdk_exception(env, 1, "amountDuffs must be positive");
            return ptr::null_mut();
        }
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }

        // Decode the rich pubkey rows into owned buffers that outlive the FFI
        // call (the FFI borrows every `pubkey_bytes` / `contract_bounds_*`
        // pointer for the call duration). The per-key DPP role (type / purpose
        // / security level) and any contract bounds now ride the wire — the
        // Kotlin side stamps them from the canonical registration key policy,
        // so keyId 0 arrives MASTER/AUTH, keyId 1 CRITICAL/AUTH, keyId 2
        // HIGH/AUTH, keyId 3 TRANSFER/CRITICAL, plus any DashPay
        // ENCRYPTION/DECRYPTION keys with their contract-document bounds.
        let Some(decoded) = decode_registration_pubkeys_blob(env, &pubkeys_blob) else {
            return ptr::null_mut();
        };
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();

        let mut out_id = [0u8; 32];
        let mut out_managed: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_register_identity_with_funding_signer(
                wallet_handle as Handle,
                amount_duffs as u64,
                account_index as u32,
                identity_index as u32,
                ffi_rows.as_ptr(),
                ffi_rows.len(),
                signer_handle as *mut SignerHandle,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut out_id as *mut [u8; 32],
                &mut out_managed as *mut Handle,
            )
        };
        // `decoded` / `ffi_rows` own the pubkey buffers the pointers
        // referenced; they stay in scope through the FFI call above.
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        // The new identity is folded into Rust's IdentityManager and lands
        // in Room via the persister changeset; the standalone managed
        // handle would otherwise leak, so drop it.
        if out_managed != 0 {
            let mut destroy = unsafe { platform_wallet_ffi::managed_identity_destroy(out_managed) };
            unsafe { platform_wallet_ffi_result_free(&mut destroy) };
        }

        env.byte_array_from_slice(&out_id)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Registration (Platform-address funded) ────────────────────────────

/// Register a new identity funded by the wallet's already-committed
/// Platform-payment (DIP-17) address balances — the ID-08 create path,
/// distinct from `registerIdentityWithFunding` (ID-01) which builds a new
/// Core asset lock. No Core-chain transaction is broadcast; the inputs are
/// existing Platform credits.
///
/// `pubkeysBlob` is the same shared rich key-row layout
/// `registerIdentityWithFunding` consumes (decoded by
/// `decode_registration_pubkeys_blob`) — each row carries its DPP role and any
/// contract bounds, stamped Kotlin-side.
///
/// `inputsBlob` is the funding-address row shape shared with the top-up /
/// transfer-to-addresses exports (`u32 rowCount` then per row
/// `u8 addressType (0 P2PKH / 1 P2SH), u8[20] hash, u64 credits`). The
/// on-chain nonces are auto-fetched Rust-side right before submit.
///
/// `signerHandle` is used for **both** signing roles — the new identity's
/// state-transition keys and the input Platform addresses. The underlying
/// `VTableSigner` dispatches by key-type byte, so one handle serves both
/// (the platform-address signing path is the same one ID-06 top-up drives).
///
/// Returns the 32-byte identity id. The standalone `ManagedIdentity` handle
/// the FFI produces is destroyed here — Room learns of the new identity
/// through the persistence changeset, not through this handle.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_registerIdentityFromAddresses(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_index: jint,
    pubkeys_blob: JByteArray,
    signer_handle: jlong,
    inputs_blob: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }

        let Some(decoded) = decode_registration_pubkeys_blob(env, &pubkeys_blob) else {
            return ptr::null_mut();
        };

        let Some(input_rows) = crate::credits::decode_credit_rows(env, &inputs_blob, "inputsBlob")
        else {
            return ptr::null_mut();
        };
        if input_rows.is_empty() {
            throw_sdk_exception(env, 1, "inputsBlob contained no funding inputs");
            return ptr::null_mut();
        }

        // Same rich rows as ID-01 — the caller stamps each key's DPP role and
        // any contract bounds; this path just marshals them.
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();

        let input_ffi: Vec<IdentityFundingInputFFI> = input_rows
            .into_iter()
            .map(|(address_type, hash, credits)| IdentityFundingInputFFI {
                address_type,
                hash,
                credits,
            })
            .collect();

        let mut out_id = [0u8; 32];
        let mut out_managed: Handle = 0;
        let result = unsafe {
            // Same signer handle for both the identity-key and
            // platform-address signing roles — the VTableSigner dispatches
            // by key-type byte (see the FFI's two-signer doc comment).
            platform_wallet_ffi::platform_wallet_register_identity_with_signer(
                wallet_handle as Handle,
                identity_index as u32,
                ffi_rows.as_ptr(),
                ffi_rows.len(),
                signer_handle as *mut SignerHandle,
                signer_handle as *mut SignerHandle,
                input_ffi.as_ptr(),
                input_ffi.len(),
                ptr::null(),
                &mut out_id as *mut [u8; 32],
                &mut out_managed as *mut Handle,
            )
        };
        // `decoded` / `ffi_rows` / `input_ffi` own the buffers the pointers
        // reference; they stay in scope through the FFI call above.
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_managed != 0 {
            let mut destroy = unsafe { platform_wallet_ffi::managed_identity_destroy(out_managed) };
            unsafe { platform_wallet_ffi_result_free(&mut destroy) };
        }

        env.byte_array_from_slice(&out_id)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Discovery ─────────────────────────────────────────────────────────

/// Scan the wallet's identity-authentication tree for registered
/// identities (gap-limit walk on the Rust side). Returns a `byte[]`
/// holding the concatenated 32-byte identity ids (length is a multiple of
/// 32); the Kotlin side splits them. `startIndex < 0` uses the Rust
/// default start; `gapLimit` bounds the consecutive-miss window.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_discoverIdentities(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    start_index: jint,
    gap_limit: jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut found = DiscoveredIdentityIdsFFI {
            ids: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_discover_identities(
                wallet_handle as Handle,
                resolver_handle as *mut MnemonicResolverHandle,
                start_index as i64,
                gap_limit.max(0) as u32,
                &mut found as *mut DiscoveredIdentityIdsFFI,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        // Copy the ids out before freeing the Rust buffer.
        let mut flat = Vec::with_capacity(found.count * 32);
        if !found.ids.is_null() && found.count > 0 {
            let ids = unsafe { std::slice::from_raw_parts(found.ids, found.count) };
            for id in ids {
                flat.extend_from_slice(id);
            }
        }
        unsafe {
            platform_wallet_ffi::platform_wallet_discover_identities_free(
                &mut found as *mut DiscoveredIdentityIdsFFI,
            )
        };

        env.byte_array_from_slice(&flat)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── DPNS name registration ────────────────────────────────────────────

/// Register a DPNS name for an identity, signed via the external signer.
/// Works on watch-only wallets (no seed Rust-side). Returns the full
/// domain name (e.g. `"alice.dash"`).
///
/// `maxContestFund` is the most, in credits, the registration pays into
/// the contest a contested name joins; `0` states the fund to join read
/// just before the domain is submitted.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_registerDpnsName(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    label: JString,
    max_contest_fund: jlong,
    signer_handle: jlong,
) -> jni::sys::jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if max_contest_fund < 0 {
            throw_sdk_exception(env, 1, "maxContestFund must be non-negative");
            return ptr::null_mut();
        }
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let label_str: String = match env.get_string(&label) {
            Ok(s) => s.into(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "label string was null/invalid");
                return ptr::null_mut();
            }
        };
        let c_label = match CString::new(label_str) {
            Ok(c) => c,
            Err(_) => {
                throw_sdk_exception(env, 1, "label contained an interior NUL");
                return ptr::null_mut();
            }
        };

        let mut out_full: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_register_dpns_name_with_signer(
                wallet_handle as Handle,
                id.as_ptr(),
                c_label.as_ptr(),
                max_contest_fund as u64,
                signer_handle as *mut SignerHandle,
                &mut out_full as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_full.is_null() {
            throw_sdk_exception(env, 99, "DPNS register returned success but no domain name");
            return ptr::null_mut();
        }
        // Copy the name out, then free the Rust string.
        let full = unsafe { CStr::from_ptr(out_full) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(out_full) };

        env.new_string(full)
            .map(|s| s.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

// ── Data-contract create ──────────────────────────────────────────────

/// Read an optional JVM string into an owned `CString`. `None` (a null
/// `JString` or an empty string) marshals to a null `*const c_char` so
/// the FFI treats the section as omitted. Returns `Err(())` (after
/// throwing) on a JNI read error or an interior-NUL string.
fn read_optional_cstring(
    env: &mut JNIEnv,
    s: &JString,
    field: &str,
) -> Result<Option<CString>, ()> {
    if s.is_null() {
        return Ok(None);
    }
    let raw: String = match env.get_string(s) {
        Ok(js) => js.into(),
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} string was invalid"));
            return Err(());
        }
    };
    if raw.is_empty() {
        return Ok(None);
    }
    match CString::new(raw) {
        Ok(c) => Ok(Some(c)),
        Err(_) => {
            throw_sdk_exception(env, 1, &format!("{field} contained an interior NUL"));
            Err(())
        }
    }
}

/// Create + broadcast a new data contract owned by `ownerIdentityId`,
/// signed via the external signer. Thin marshaler over
/// `platform_wallet_create_data_contract_with_signer` — the whole
/// build/validate/broadcast pipeline lives in platform-wallet.
///
/// `documentsSchemaJson` is required; `tokens`/`groups`/`keywords`/
/// `description`/`config` are optional (null or empty ⇒ omitted).
/// Returns the 32-byte created contract id.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_createDataContract(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_identity_id: JByteArray,
    documents_schema_json: JString,
    tokens_schema_json: JString,
    groups_schema_json: JString,
    keywords_json: JString,
    description: JString,
    config_json: JString,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(owner) = read_id32(env, &owner_identity_id, "ownerIdentityId") else {
            return ptr::null_mut();
        };

        // Documents schema is required.
        if documents_schema_json.is_null() {
            throw_sdk_exception(env, 1, "documentsSchemaJson is required");
            return ptr::null_mut();
        }
        let documents: String = match env.get_string(&documents_schema_json) {
            Ok(s) => s.into(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "documentsSchemaJson was invalid");
                return ptr::null_mut();
            }
        };
        let Ok(documents_c) = CString::new(documents) else {
            throw_sdk_exception(env, 1, "documentsSchemaJson contained an interior NUL");
            return ptr::null_mut();
        };

        let (tokens, groups, keywords, desc, config) = {
            let Ok(t) = read_optional_cstring(env, &tokens_schema_json, "tokensSchemaJson") else {
                return ptr::null_mut();
            };
            let Ok(g) = read_optional_cstring(env, &groups_schema_json, "groupsSchemaJson") else {
                return ptr::null_mut();
            };
            let Ok(k) = read_optional_cstring(env, &keywords_json, "keywordsJson") else {
                return ptr::null_mut();
            };
            let Ok(d) = read_optional_cstring(env, &description, "description") else {
                return ptr::null_mut();
            };
            let Ok(c) = read_optional_cstring(env, &config_json, "configJson") else {
                return ptr::null_mut();
            };
            (t, g, k, d, c)
        };

        let opt_ptr = |c: &Option<CString>| -> *const c_char {
            c.as_ref().map_or(ptr::null(), |s| s.as_ptr())
        };

        let mut out_contract_id = [0u8; 32];
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_create_data_contract_with_signer(
                wallet_handle as Handle,
                owner.as_ptr(),
                documents_c.as_ptr(),
                opt_ptr(&tokens),
                opt_ptr(&groups),
                opt_ptr(&keywords),
                opt_ptr(&desc),
                opt_ptr(&config),
                signer_handle as *mut SignerHandle,
                out_contract_id.as_mut_ptr(),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        env.byte_array_from_slice(&out_contract_id)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Update + broadcast an existing data contract owned by
/// `ownerIdentityId`, signed via the external signer. Thin marshaler over
/// `platform_wallet_update_data_contract_with_signer` — the wallet fetches
/// the live contract, bumps its version, and *merges* the supplied
/// sections additively (omitted keys keep their on-chain definition), so a
/// single-section update never wipes the rest. Mirrors the DC-04 update
/// flow.
///
/// `contractId` (the 32-byte id of the contract to update) and
/// `documentsSchemaJson` are required; `tokens`/`groups`/`keywords`/
/// `description`/`config` are optional (null or empty ⇒ omitted). Unlike
/// the document ops this takes NO `signingKeyId` — the wallet selects the
/// key internally. `expectedCurrentVersion` is the contract version the
/// caller reviewed (`ContractUpdateNative.previewDataContractUpdate`'s
/// `currentVersion`): the wallet refuses the update when Platform now holds
/// another version; 0 means no check. It must fit a `u32`. Returns the
/// 32-byte updated contract id.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_updateDataContractAtReviewedVersion(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_identity_id: JByteArray,
    contract_id: JByteArray,
    documents_schema_json: JString,
    tokens_schema_json: JString,
    groups_schema_json: JString,
    keywords_json: JString,
    description: JString,
    config_json: JString,
    expected_current_version: jlong,
    signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(owner) = read_id32(env, &owner_identity_id, "ownerIdentityId") else {
            return ptr::null_mut();
        };
        let Some(contract) = read_id32(env, &contract_id, "contractId") else {
            return ptr::null_mut();
        };
        let Some(expected_current_version) =
            to_unsigned::<u32>(env, expected_current_version, "expectedCurrentVersion")
        else {
            return ptr::null_mut();
        };

        // Documents schema is required.
        if documents_schema_json.is_null() {
            throw_sdk_exception(env, 1, "documentsSchemaJson is required");
            return ptr::null_mut();
        }
        let documents: String = match env.get_string(&documents_schema_json) {
            Ok(s) => s.into(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, "documentsSchemaJson was invalid");
                return ptr::null_mut();
            }
        };
        let Ok(documents_c) = CString::new(documents) else {
            throw_sdk_exception(env, 1, "documentsSchemaJson contained an interior NUL");
            return ptr::null_mut();
        };

        let (tokens, groups, keywords, desc, config) = {
            let Ok(t) = read_optional_cstring(env, &tokens_schema_json, "tokensSchemaJson") else {
                return ptr::null_mut();
            };
            let Ok(g) = read_optional_cstring(env, &groups_schema_json, "groupsSchemaJson") else {
                return ptr::null_mut();
            };
            let Ok(k) = read_optional_cstring(env, &keywords_json, "keywordsJson") else {
                return ptr::null_mut();
            };
            let Ok(d) = read_optional_cstring(env, &description, "description") else {
                return ptr::null_mut();
            };
            let Ok(c) = read_optional_cstring(env, &config_json, "configJson") else {
                return ptr::null_mut();
            };
            (t, g, k, d, c)
        };

        let opt_ptr = |c: &Option<CString>| -> *const c_char {
            c.as_ref().map_or(ptr::null(), |s| s.as_ptr())
        };

        let mut out_contract_id = [0u8; 32];
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_update_data_contract_with_signer(
                wallet_handle as Handle,
                owner.as_ptr(),
                contract.as_ptr(),
                documents_c.as_ptr(),
                opt_ptr(&tokens),
                opt_ptr(&groups),
                opt_ptr(&keywords),
                opt_ptr(&desc),
                opt_ptr(&config),
                expected_current_version,
                signer_handle as *mut SignerHandle,
                out_contract_id.as_mut_ptr(),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        env.byte_array_from_slice(&out_contract_id)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

#[cfg(test)]
mod tests {
    use super::{encode_layout_rows, layout_from_ord};
    use dpp::data_contracts::SystemDataContract;
    use platform_wallet_ffi::derive_connect_key::{
        CONNECT_KEY_PURPOSE_DECRYPTION, CONNECT_KEY_PURPOSE_ENCRYPTION,
        CONNECT_KEY_SUB_FEATURE_APP_ENCRYPTION, CONNECT_KEY_SUB_FEATURE_SESSION_AUTHENTICATION,
    };
    use platform_wallet_ffi::identity_creation_key_layout::IdentityCreationKeySlotsFFI;
    use platform_wallet_ffi::{
        platform_wallet_identity_creation_key_layout,
        platform_wallet_identity_creation_key_layout_free, PlatformWalletFFIResultCode,
    };

    const PLATFORM_WALLET_MANAGER_KT: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/wallet/PlatformWalletManager.kt"
    ));

    /// Kotlin's `ConnectSubFeature` / `ConnectKeyPurpose` literals are the
    /// FFI's constants; a drift would derive keys at paths nothing looks for.
    #[test]
    fn kotlin_connect_key_constants_match_the_ffi() {
        for (entry, value) in [
            (
                "SESSION_AUTHENTICATION",
                CONNECT_KEY_SUB_FEATURE_SESSION_AUTHENTICATION,
            ),
            ("APP_ENCRYPTION", CONNECT_KEY_SUB_FEATURE_APP_ENCRYPTION),
            ("ENCRYPTION", CONNECT_KEY_PURPOSE_ENCRYPTION),
            ("DECRYPTION", CONNECT_KEY_PURPOSE_DECRYPTION),
        ] {
            let needle = format!("{entry}({value}),");
            assert!(
                PLATFORM_WALLET_MANAGER_KT
                    .lines()
                    .any(|line| line.trim() == needle),
                "PlatformWalletManager.kt no longer declares `{needle}`"
            );
        }
    }

    fn layout_blob(ord: i32) -> Vec<u8> {
        let layout = layout_from_ord(ord).expect("known layout ordinal");
        let mut slots = IdentityCreationKeySlotsFFI {
            items: std::ptr::null_mut(),
            count: 0,
        };
        let result = unsafe { platform_wallet_identity_creation_key_layout(layout, &mut slots) };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        let blob = unsafe { encode_layout_rows(&slots) };
        unsafe { platform_wallet_identity_creation_key_layout_free(&mut slots) };
        blob
    }

    /// Golden layout BLOBs shared byte-for-byte with the Kotlin decoder test
    /// (`RegistrationKeysTest`), so an encoder/decoder skew fails one side.
    const GOLDEN_NEW_IDENTITY: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/identity_creation_key_layout_new_identity_v1.bin"
    ));
    const GOLDEN_WITH_DASHPAY_KEYS: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/identity_creation_key_layout_new_identity_with_dashpay_keys_v1.bin"
    ));
    const GOLDEN_ASSET_LOCK_RESUME: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../kotlin-sdk/sdk/src/test/resources/golden/identity_creation_key_layout_asset_lock_resume_v1.bin"
    ));

    #[test]
    fn should_encode_the_new_identity_layout_with_a_medium_authentication_key() {
        assert_eq!(layout_blob(0), GOLDEN_NEW_IDENTITY);
    }

    #[test]
    fn should_encode_dashpay_bounds_and_the_trailing_medium_key() {
        let blob = layout_blob(1);
        assert_eq!(blob, GOLDEN_WITH_DASHPAY_KEYS);
        // The golden file pins the real DashPay contract id, not a mirror.
        let dashpay = SystemDataContract::Dashpay.id().to_buffer();
        assert_eq!(blob.windows(32).filter(|w| *w == dashpay).count(), 2);
    }

    #[test]
    fn should_encode_the_four_legacy_keys_for_an_asset_lock_resume() {
        assert_eq!(layout_blob(2), GOLDEN_ASSET_LOCK_RESUME);
    }

    #[test]
    fn should_round_trip_every_layout_ordinal() {
        for ord in 0..3 {
            assert_eq!(super::layout_ord(layout_from_ord(ord).expect("known")), ord);
        }
    }

    #[test]
    fn should_reject_an_unknown_layout_ordinal() {
        assert!(layout_from_ord(3).is_none());
        assert!(layout_from_ord(-1).is_none());
    }
}
