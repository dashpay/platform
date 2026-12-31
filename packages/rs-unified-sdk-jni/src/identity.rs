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
use crate::support::{
    guard, net_from_ord, paid_byte_array, paid_jstring, read_jcstring, take_pwffi_error,
    throw_handback_failure, throw_sdk_exception, JCStringError,
};
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jobject, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use platform_wallet_ffi::core_wallet_types::OutPointFFI;
use platform_wallet_ffi::derive_connect_key::ConnectDerivedKeyFFI;
use platform_wallet_ffi::derive_identity_key_of_type::DerivedIdentityKeyFFI;
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_discovery::DiscoveredIdentityIdsFFI;
use platform_wallet_ffi::identity_key_preview::IdentityKeyPreviewsFFI;
use platform_wallet_ffi::identity_registration::IdentityFundingInputFFI;
use platform_wallet_ffi::identity_registration_with_signer::IdentityPubkeyFFI;
use platform_wallet_ffi::new_identity_keys::{
    NewIdentityKeyFFI, NewIdentityKeysFFI, ProvisionedIdentityFFI,
};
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

/// Derive the full identity-registration key **set** for a single
/// identity: keyId 0..`count` at the fixed `identityIndex`. Unlike
/// [`Java_..._previewRegistrationKeys`] (which fixes the MASTER key slot
/// and walks the *identity* index for the discovery preview), this fixes
/// the identity index and walks the *key* index — so it returns every
/// keypair a freshly-created identity is built from (keyId 0..N).
///
/// `count < 0` derives the canonical default set
/// (`IDENTITY_REGISTRATION_KEY_SET_COUNT` = 4: MASTER auth, CRITICAL
/// auth, HIGH auth, TRANSFER/CRITICAL). The create-identity flow may request
/// more (e.g. 6, appending the classical DashPay ENCRYPTION/DECRYPTION pair,
/// which a registration takes only where the network has no key exchange
/// contract yet: from protocol version 16 Rust refuses it). Every row
/// is an ECDSA_SECP256K1 keypair; the DPP role for each keyId is stamped by
/// the Kotlin side (`RegistrationKeys`) and shipped on the registration wire,
/// not carried on this derived row.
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
    count: jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        let mut previews = IdentityKeyPreviewsFFI {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_preview_identity_registration_key_set(
                wallet_handle as Handle,
                resolver_handle as *mut MnemonicResolverHandle,
                identity_index as u32,
                count,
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

/// The keys the identity at `identityIndex` of the wallet registers, with their private keys:
/// thin marshaler over `platform_wallet_new_identity_keys`. Rust decides the keys at the
/// protocol version the network proves now (the SDK's post-quantum keys where the network admits
/// them, with the two keys for key exchanges where it has their contract, the classical secp256k1
/// set before), resolving the wallet's seed through
/// `resolverHandle` and checking it is the wallet's, and estimates the credits an asset lock
/// funding them must hold. Kotlin stores and registers each row as it comes, and stamps nothing.
///
/// Returns a flat `byte[]` BLOB (all integers big-endian), decoded by Kotlin:
///
/// ```text
/// u64  funding_minimum_credits   (for exactly these keys; see `newIdentityFundingMinimum`
///                                 for the figure with the classical DashPay pair, which
///                                 counts only before the key exchange contract)
/// u8   takes_classical_dashpay_keys (1 where a new identity created with these keys may also
///                                 register the classical DashPay pair, at the protocol
///                                 version they were derived at: the network has no key
///                                 exchange contract; 0 where it has, as every registration
///                                 refuses the pair there. Rust's answer: add the pair only
///                                 on 1, never infer it; see
///                                 `newIdentityTakesClassicalDashPayKeys`)
/// u32  row_count
/// repeat row_count times, in key id order:
///   u32  key_id
///   u8   key_type          (DPP KeyType discriminant: 0 ECDSA_SECP256K1; post-quantum
///                           11 ML_DSA_65_ECDSA_P384, 12 ML_DSA_44, 5 ML_DSA_65)
///   u8   purpose           (DPP Purpose discriminant)
///   u8   security_level    (DPP SecurityLevel discriminant)
///   u16  public_key_len
///   u8[public_key_len]   public key data (33 bytes secp256k1; 2,001 ML_DSA_65_ECDSA_P384,
///                        1,312 ML_DSA_44, 1,952 ML_DSA_65)
///   u16  path_len
///   u8[path_len]         derivation path (UTF-8)
///   u16  private_key_len
///   u8[private_key_len]  private key (32 bytes, or 80 for ML_DSA_65_ECDSA_P384: its
///                        ML-DSA-65 seed, then its P-384 scalar)
///   u8   contract_bounds_kind (0 none, 1 contract, 2 document type, 3 contract group)
///   u8[32]               contract (or group) id, when contract_bounds_kind is not 0
///   u16  document_type_len, when contract_bounds_kind is 2
///   u8[document_type_len] document type name (UTF-8), when contract_bounds_kind is 2
///                        (the two keys for key exchanges: the key exchange contract's
///                        `keyExchange`)
/// ```
///
/// The blob carries the private keys: the caller zeroes the array once it has stored them.
/// The Rust rows are freed (and their private keys wiped) through
/// `platform_wallet_new_identity_keys_free`, and the blob's Rust copy is wiped, before this
/// returns. Throws `DashSDKException` with the platform-wallet code offset by 1000 on a
/// failure, and code 1 for a negative `identityIndex`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_newIdentityKeys(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    identity_index: jint,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        let mut keys = NewIdentityKeysFFI {
            items: ptr::null_mut(),
            count: 0,
            funding_minimum_credits: 0,
            takes_classical_dashpay_keys: false,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_new_identity_keys(
                wallet_handle as Handle,
                identity_index as u32,
                resolver_handle as *mut MnemonicResolverHandle,
                &mut keys,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let blob = unsafe { encode_new_identity_keys(&keys) };
        unsafe { platform_wallet_ffi::platform_wallet_new_identity_keys_free(&mut keys) };
        let blob = match blob {
            Ok(blob) => blob,
            Err(message) => {
                throw_sdk_exception(env, 99, &message);
                return ptr::null_mut();
            }
        };
        env.byte_array_from_slice(&blob)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// Owns a [`ProvisionedIdentityFFI`] the export filled and releases it on drop through
/// `platform_wallet_provisioned_identity_free`, which wipes its private keys, so a panic between
/// the call and the copy into the JVM does not leave them behind.
struct ProvisionedIdentityGuard(ProvisionedIdentityFFI);

impl Drop for ProvisionedIdentityGuard {
    fn drop(&mut self) {
        // SAFETY: the struct is empty or was filled by the provisioning export and not
        // released yet; the free resets it, so a second release does nothing.
        unsafe { platform_wallet_ffi::platform_wallet_provisioned_identity_free(&mut self.0) };
    }
}

/// Provisions a new identity of the wallet, with the private keys of its keys: thin marshaler
/// over `platform_wallet_provision_new_identity_with_private_keys`. Rust picks the identity
/// index (slot) and holds it, derives the keys the identity registers there at the protocol
/// version the network proves now and, with `withClassicalDashPayKeys`, the classical DashPay
/// pair after them where the network takes it, reading the wallet's seed through
/// `resolverHandle` and checking it is the wallet's. Kotlin stores each private key and
/// registers the rows at the slot as they come; it picks and stamps nothing.
///
/// Returns a flat `byte[]` BLOB (all integers big-endian):
///
/// ```text
/// u32  identity_index                  (the slot Rust picked and holds)
/// u8   includes_classical_dashpay_keys (1 when the classical DashPay pair is among the rows)
/// then the blob of `newIdentityKeys`, the same layout, for all the rows
/// ```
///
/// The blob carries the private keys: the caller zeroes the array once it has stored them. The
/// Rust rows are freed (and their private keys wiped) through
/// `platform_wallet_provisioned_identity_free`, and the blob's Rust copy is wiped, before this
/// returns. Throws `DashSDKException` with the platform-wallet code offset by 1000 on a failure.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_provisionNewIdentity(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    with_classical_dashpay_keys: jboolean,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut identity = ProvisionedIdentityGuard(ProvisionedIdentityFFI {
            identity_index: 0,
            includes_classical_dashpay_keys: false,
            keys: NewIdentityKeysFFI {
                items: ptr::null_mut(),
                count: 0,
                funding_minimum_credits: 0,
                takes_classical_dashpay_keys: false,
            },
        });
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_provision_new_identity_with_private_keys(
                wallet_handle as Handle,
                with_classical_dashpay_keys != JNI_FALSE,
                resolver_handle as *mut MnemonicResolverHandle,
                &mut identity.0,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let slot = identity.0.identity_index;
        let blob = unsafe { encode_provisioned_identity(&identity.0) };
        drop(identity);
        let blob = match blob {
            Ok(blob) => blob,
            Err(message) => {
                give_back_provisioned_slot(wallet_handle as Handle, slot);
                throw_sdk_exception(env, 99, &message);
                return ptr::null_mut();
            }
        };
        match env.byte_array_from_slice(&blob) {
            Ok(array) => array.into_raw(),
            Err(_) => {
                // Kotlin gets no slot to register at: it is given back.
                give_back_provisioned_slot(wallet_handle as Handle, slot);
                ptr::null_mut()
            }
        }
    })
}

/// Gives back the slot a provisioning held when its result could not be handed to Kotlin, which
/// then never learns it (`platform_wallet_release_provisioned_identity_slot`). A wallet gone
/// meanwhile holds no slot, so its error is not reported.
fn give_back_provisioned_slot(wallet_handle: Handle, identity_index: u32) {
    let mut released = false;
    // SAFETY: `released` is a valid out-parameter for the call.
    let _ = unsafe {
        platform_wallet_ffi::platform_wallet_release_provisioned_identity_slot(
            wallet_handle,
            identity_index,
            &mut released,
        )
    };
}

/// Gives back the slot `provisionNewIdentity` provisioned at `identityIndex` of the wallet, for a
/// host that registers nothing there (the user cancelled, or a check of its own refused the
/// attempt before any registration call): thin marshaler over
/// `platform_wallet_release_provisioned_identity_slot`. Only the wallet's in-memory hold ends;
/// not to be called while a registration, invitation claim or creation from the shielded pool at
/// the slot may run, nor after one returned, as that flow ends the hold itself. Returns whether a
/// hold was ended. Throws `DashSDKException` with the platform-wallet code offset by 1000 on a
/// failure, and code 1 for a negative `identityIndex`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_releaseProvisionedIdentitySlot(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_index: jint,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return JNI_FALSE;
        }
        let mut released = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_release_provisioned_identity_slot(
                wallet_handle as Handle,
                identity_index as u32,
                &mut released,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if released {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// Serializes `identity` into the BLOB layout documented on
/// [`Java_org_dashfoundation_dashsdk_ffi_IdentityNative_provisionNewIdentity`]: its slot and
/// whether the classical DashPay pair is included, then its rows as [`encode_new_identity_keys`]
/// writes them. The blob holds the private keys and is wiped on drop.
///
/// # Safety
/// `identity.keys` must be empty or hold `count` valid rows of the provisioning export.
unsafe fn encode_provisioned_identity(
    identity: &ProvisionedIdentityFFI,
) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
    let mut header = [0u8; 5];
    header[..4].copy_from_slice(&identity.identity_index.to_be_bytes());
    header[4] = u8::from(identity.includes_classical_dashpay_keys);
    encode_new_identity_keys_after(&header, &identity.keys)
}

/// The `len` bytes at `data`, or none for a null pointer.
///
/// # Safety
/// A non-null `data` must be valid for `len` bytes for `'a`.
unsafe fn bytes<'a>(data: *const u8, len: usize) -> &'a [u8] {
    if data.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(data, len)
    }
}

/// Appends `bytes` with its `u16` length, refusing a field that does not fit rather than
/// cutting it.
fn push_u16_prefixed(out: &mut Vec<u8>, bytes: &[u8], field: &str) -> Result<(), String> {
    let len = u16::try_from(bytes.len())
        .map_err(|_| format!("{field} is {} bytes, more than a u16 length", bytes.len()))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

/// Serializes `keys` into the BLOB layout documented on
/// [`Java_org_dashfoundation_dashsdk_ffi_IdentityNative_newIdentityKeys`], copying every
/// field out so the rows can be freed right after. The blob holds the private keys and is
/// wiped on drop.
///
/// # Safety
/// `keys` must be empty or hold `count` valid rows of `platform_wallet_new_identity_keys`.
unsafe fn encode_new_identity_keys(
    keys: &NewIdentityKeysFFI,
) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
    encode_new_identity_keys_after(&[], keys)
}

/// The blob of [`encode_new_identity_keys`] for `keys`, after the bytes of `header`, in one
/// buffer reserved up front.
///
/// # Safety
/// As for [`encode_new_identity_keys`].
unsafe fn encode_new_identity_keys_after(
    header: &[u8],
    keys: &NewIdentityKeysFFI,
) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
    let mut out = zeroize::Zeroizing::new(Vec::new());
    let rows: &[NewIdentityKeyFFI] = if keys.items.is_null() || keys.count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(keys.items, keys.count)
    };
    let count = u32::try_from(rows.len()).map_err(|_| "too many keys".to_string())?;
    // Reserve the whole blob up front, so the private keys are never left behind in a
    // buffer a reallocation freed.
    let capacity = rows.iter().fold(header.len() + 13, |total, row| {
        total
            .saturating_add(13 + 1 + 32 + 2)
            .saturating_add(row.public_key_len)
            .saturating_add(row.private_key_len)
            .saturating_add(if row.contract_bounds_document_type.is_null() {
                0
            } else {
                CStr::from_ptr(row.contract_bounds_document_type)
                    .to_bytes()
                    .len()
            })
            .saturating_add(if row.derivation_path.is_null() {
                0
            } else {
                CStr::from_ptr(row.derivation_path).to_bytes().len()
            })
    });
    out.reserve_exact(capacity);
    out.extend_from_slice(header);
    out.extend_from_slice(&keys.funding_minimum_credits.to_be_bytes());
    out.push(u8::from(keys.takes_classical_dashpay_keys));
    out.extend_from_slice(&count.to_be_bytes());
    for row in rows {
        out.extend_from_slice(&row.key_id.to_be_bytes());
        out.push(row.key_type);
        out.push(row.purpose);
        out.push(row.security_level);
        push_u16_prefixed(
            &mut out,
            bytes(row.public_key, row.public_key_len),
            "a public key",
        )?;
        let path: &[u8] = if row.derivation_path.is_null() {
            &[]
        } else {
            CStr::from_ptr(row.derivation_path).to_bytes()
        };
        push_u16_prefixed(&mut out, path, "a derivation path")?;
        push_u16_prefixed(
            &mut out,
            bytes(row.private_key, row.private_key_len),
            "a private key",
        )?;
        out.push(row.contract_bounds_kind);
        if row.contract_bounds_kind != 0 {
            out.extend_from_slice(&row.contract_bounds_id);
        }
        if row.contract_bounds_kind == 2 {
            let document_type: &[u8] = if row.contract_bounds_document_type.is_null() {
                &[]
            } else {
                CStr::from_ptr(row.contract_bounds_document_type).to_bytes()
            };
            push_u16_prefixed(&mut out, document_type, "a contract bounds document type")?;
        }
    }
    Ok(out)
}

/// The credits an asset lock funding a new identity of the wallet must hold, for a screen to
/// show before any key is derived: thin marshaler over
/// `platform_wallet_new_identity_funding_minimum`. Rust estimates it at the protocol version the
/// network proves now for the keys a new identity registers there, and with
/// `includeDashpayKeys` for the classical DashPay pair the app registers after them too where
/// the network has no key exchange contract yet. Where it has the contract (protocol version 16
/// on) the flag adds nothing: a new identity registers no pair there, and Rust refuses a
/// registration carrying one. Needs no seed.
/// Returns the credits (divide by 1,000, rounding up, for duffs). Throws `DashSDKException`
/// with the platform-wallet code offset by 1000 on a failure.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_newIdentityFundingMinimum(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    include_dashpay_keys: jboolean,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut credits: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_new_identity_funding_minimum(
                wallet_handle as Handle,
                include_dashpay_keys != 0,
                &mut credits,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        match jlong::try_from(credits) {
            Ok(credits) => credits,
            Err(_) => {
                throw_sdk_exception(env, 99, "the funding minimum does not fit a Long");
                0
            }
        }
    })
}

/// Whether a new identity of the wallet may register the classical DashPay pair after its keys,
/// at the protocol version the network proves now, for the create screen to decide whether to
/// offer the pair before any key is derived: thin marshaler over
/// `platform_wallet_new_identity_takes_classical_dashpay_keys`. Rust answers: `true` where the
/// network has no key exchange contract, `false` where it has (protocol version 16 on), as
/// every registration refuses the pair there. The `newIdentityKeys` blob carries the same answer
/// for the version its keys were derived at, which is the one to follow once the keys are at
/// hand. Kotlin never infers it from the keys or the funding minimum. Needs no seed. Throws
/// `DashSDKException` with the platform-wallet code offset by 1000 on a failure.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_newIdentityTakesClassicalDashPayKeys(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let mut takes = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_new_identity_takes_classical_dashpay_keys(
                wallet_handle as Handle,
                &mut takes,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if takes {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// The keys the identity `identityId` (32 bytes) of the wallet lacks for key exchanges
/// (protocol version 16), with their private keys, for Kotlin to store and add with one
/// identity update: thin marshaler over
/// `platform_wallet_key_exchange_keys_with_private_keys`. Rust decides whether a key is needed
/// (the network proves a version with key exchanges and the identity, as the network holds it,
/// lacks an enabled key of either role), picks the key ids after the identity's highest,
/// recipient key first, and derives the keys there from the wallet's seed, resolved through
/// `resolverHandle` and checked to be the wallet's: the `ML_KEM_768_ECDH_P384` key an exchange is
/// written to (DECRYPTION, MEDIUM) and the `ECDSA_P384` key that signs the exchanges
/// the identity writes (AUTHENTICATION, MEDIUM), each bound to the key exchange contract's
/// `keyExchange` type, whichever it lacks. Where none is needed the resolver is not called.
///
/// Returns the blob of `newIdentityKeys`, in the same layout: `funding_minimum_credits` 0 and
/// `takes_classical_dashpay_keys` 0 (the keys go in an update, paid from the identity's
/// balance), then the rows, each with its private key (112 bytes for the `ML_KEM_768_ECDH_P384`
/// key, 48 for the `ECDSA_P384` key) and its bounds. No rows (`row_count` 0) when the
/// identity needs no key. The caller zeroes the array once it has stored the keys; the Rust
/// rows and the blob's Rust copy are wiped before this returns. Throws `DashSDKException` with
/// the platform-wallet code offset by 1000 on a failure (`ErrorIdentityNotFound` for an
/// identity the wallet does not hold), and code 1 for an `identityId` that is not 32 bytes.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_keyExchangeKeys(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    identity_id: JByteArray,
) -> jbyteArray {
    added_identity_keys(
        &mut env,
        wallet_handle,
        resolver_handle,
        &identity_id,
        platform_wallet_ffi::platform_wallet_key_exchange_keys_with_private_keys,
    )
}

/// Whether the identity `identityId` (32 bytes) of the wallet has yet to add a key for key
/// exchanges: thin marshaler over `platform_wallet_identity_needs_key_exchange_keys`. Rust
/// answers from the identity as the network holds it now: `true` where the network proves a
/// version with key exchanges and the identity lacks an enabled key an exchange can be written
/// to or one that can sign an exchange; `false` where the network has no key exchanges.
/// `keyExchangeKeys` gives what it lacks. Reads no seed. Throws `DashSDKException` with the
/// platform-wallet code offset by 1000 on a failure, and code 1 for an `identityId` that is not
/// 32 bytes.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_identityNeedsKeyExchangeKeys(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
) -> jboolean {
    identity_needs_keys(
        &mut env,
        wallet_handle,
        &identity_id,
        platform_wallet_ffi::platform_wallet_identity_needs_key_exchange_keys,
    )
}

/// The classical DashPay keys the identity `identityId` (32 bytes) of the wallet lacks, with
/// their private keys, for Kotlin to store and add with one identity update: thin marshaler over
/// `platform_wallet_classical_dashpay_keys_with_private_keys`. They are the two secp256k1 keys a
/// `contactRequest` and a `privateContactRequest` are encrypted with and to (ENCRYPTION and
/// DECRYPTION, MEDIUM, each bound to DashPay's `contactRequest` type), whichever the identity
/// lacks. Rust decides whether a key is needed, picks the key ids and derives the keys, as for
/// `keyExchangeKeys`. An identity that lacks its keys for key exchanges too is given the same key
/// ids by both calls until one update has landed.
///
/// Returns the blob `keyExchangeKeys` does, each private key 32 bytes, and throws as it does; the
/// platform-wallet code is also `ErrorIdentityKeysUpdateRefused` (119) where Platform would refuse
/// the keys in an identity update, before the resolver is called.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_classicalDashPayKeys(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    resolver_handle: jlong,
    identity_id: JByteArray,
) -> jbyteArray {
    added_identity_keys(
        &mut env,
        wallet_handle,
        resolver_handle,
        &identity_id,
        platform_wallet_ffi::platform_wallet_classical_dashpay_keys_with_private_keys,
    )
}

/// Whether the identity `identityId` (32 bytes) of the wallet has yet to add a classical DashPay
/// key: thin marshaler over `platform_wallet_identity_needs_classical_dashpay_keys`. Rust answers
/// from the identity as the network holds it now: `true` where it holds no enabled key it can send
/// a `contactRequest` or a `privateContactRequest` with, or none such a request can be encrypted
/// to, whatever the network's protocol version. `classicalDashPayKeys` gives what it lacks. Reads
/// no seed. Throws as `identityNeedsKeyExchangeKeys` does.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_identityNeedsClassicalDashPayKeys(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
) -> jboolean {
    identity_needs_keys(
        &mut env,
        wallet_handle,
        &identity_id,
        platform_wallet_ffi::platform_wallet_identity_needs_classical_dashpay_keys,
    )
}

/// The platform-wallet exports that give the keys an existing identity lacks, with their private
/// keys: wallet handle, 32-byte identity id, mnemonic resolver, rows out.
type AddedIdentityKeysExport = unsafe extern "C" fn(
    Handle,
    *const u8,
    *mut MnemonicResolverHandle,
    *mut NewIdentityKeysFFI,
) -> PlatformWalletFFIResult;

/// The platform-wallet exports that say whether an identity lacks keys: wallet handle, 32-byte
/// identity id, answer out.
type IdentityNeedsKeysExport =
    unsafe extern "C" fn(Handle, *const u8, *mut bool) -> PlatformWalletFFIResult;

/// The body of `keyExchangeKeys` and `classicalDashPayKeys`: calls `export` and returns its rows
/// as a `newIdentityKeys` blob, the Rust rows wiped and freed. Null with an exception pending on
/// a failure.
fn added_identity_keys(
    env: &mut JNIEnv,
    wallet_handle: jlong,
    resolver_handle: jlong,
    identity_id: &JByteArray,
    export: AddedIdentityKeysExport,
) -> jbyteArray {
    guard(env, ptr::null_mut(), |env| {
        let Some(identity_id) = read_id32(env, identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let mut keys = NewIdentityKeysFFI {
            items: ptr::null_mut(),
            count: 0,
            funding_minimum_credits: 0,
            takes_classical_dashpay_keys: false,
        };
        // SAFETY: `identity_id` is 32 readable bytes and `keys` a valid out-parameter for the
        // call; the resolver handle is the caller's, checked for null by the export.
        let result = unsafe {
            export(
                wallet_handle as Handle,
                identity_id.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                &mut keys,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let blob = unsafe { encode_new_identity_keys(&keys) };
        unsafe { platform_wallet_ffi::platform_wallet_new_identity_keys_free(&mut keys) };
        let blob = match blob {
            Ok(blob) => blob,
            Err(message) => {
                throw_sdk_exception(env, 99, &message);
                return ptr::null_mut();
            }
        };
        env.byte_array_from_slice(&blob)
            .map(|a| a.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// The body of `identityNeedsKeyExchangeKeys` and `identityNeedsClassicalDashPayKeys`: `export`'s
/// answer. False with an exception pending on a failure.
fn identity_needs_keys(
    env: &mut JNIEnv,
    wallet_handle: jlong,
    identity_id: &JByteArray,
    export: IdentityNeedsKeysExport,
) -> jboolean {
    guard(env, JNI_FALSE, |env| {
        let Some(identity_id) = read_id32(env, identity_id, "identityId") else {
            return JNI_FALSE;
        };
        let mut needs = false;
        // SAFETY: `identity_id` is 32 readable bytes and `needs` a valid out-parameter for the call.
        let result = unsafe { export(wallet_handle as Handle, identity_id.as_ptr(), &mut needs) };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if needs {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// Resolver-keyed derive of the identity key of `keyType` at
/// `(identityIndex, keyIndex)`, as the wallet derives that key type (the
/// ECDSA identity path for `ECDSA_SECP256K1` / `ECDSA_HASH160` /
/// `EDDSA_25519_HASH160`, the hardened tree for the post-quantum, ML-KEM and
/// composite types, the P-384 tree for `ECDSA_P384`; BLS and a script hash
/// are refused). Thin marshaler over
/// `dash_sdk_derive_identity_key_of_type_at_slot_with_resolver`.
///
/// Safe from the **persistence callback**: that callback fires synchronously
/// inside a platform-wallet operation that holds the wallet-manager write
/// lock (`registration.rs` persists under `wallet_manager.write().await`), so
/// a wallet-handle-keyed derive whose capability check `blocking_read`s the
/// registry would deadlock. This derive is pure (resolver → mnemonic → seed
/// → key) and never touches the registry; the network and `walletId` are
/// passed explicitly because the callback has no wallet handle.
///
/// With `expectedPublicKeyData` (the identity key's data) Rust hands the key
/// back only when it is that key, and otherwise fails with
/// `PlatformWalletFFIResultCode::NotFound` (thrown as `1000 + 98`); `null`
/// skips the check. Returns `[privateKey, publicKeyData]`: the private key is
/// variable length, in the form dpp takes it for the key's type (32 bytes for
/// a secp256k1 scalar or an ML-DSA or SLH-DSA seed, 48 for a P-384 scalar, 64
/// for an ML-KEM seed, 80 for the composite). The Rust struct is
/// freed through the zeroizing `dash_sdk_derived_identity_key_free` on every
/// path; the private half is copied out in a `Zeroizing` buffer first, so the
/// only copy left is the JVM array, which the caller zeroes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_deriveIdentityKeyOfTypeWithResolver(
    mut env: JNIEnv,
    _class: JClass,
    network_ord: jint,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    key_type: jint,
    identity_index: jint,
    key_index: jint,
    expected_public_key_data: JByteArray,
) -> jni::sys::jobjectArray {
    guard(&mut env, ptr::null_mut(), |env| {
        // Reject negative slot indices and a key type outside a byte at the
        // boundary: a clamped or truncated value would derive another key.
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        if key_index < 0 {
            throw_sdk_exception(env, 1, "keyIndex must be non-negative");
            return ptr::null_mut();
        }
        let Ok(key_type) = u8::try_from(key_type) else {
            throw_sdk_exception(env, 1, &format!("{key_type} is no identity key type"));
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let expected: Option<Vec<u8>> = if expected_public_key_data.is_null() {
            None
        } else {
            match env.convert_byte_array(&expected_public_key_data) {
                Ok(bytes) => Some(bytes),
                Err(_) => {
                    let _ = env.exception_clear();
                    throw_sdk_exception(env, 1, "expectedPublicKeyData byte[] was invalid");
                    return ptr::null_mut();
                }
            }
        };
        // An empty array keeps its non-null pointer (`Vec::as_ptr` never
        // returns null), so Rust refuses `(non-null, 0)` as a mismatched pair
        // instead of skipping the check.
        let (expected_ptr, expected_len) = match &expected {
            Some(bytes) => (bytes.as_ptr(), bytes.len()),
            None => (ptr::null(), 0),
        };

        let mut out_key = DerivedIdentityKeyFFI::empty();
        let result = unsafe {
            platform_wallet_ffi::dash_sdk_derive_identity_key_of_type_at_slot_with_resolver(
                net_from_ord(network_ord),
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                key_type,
                identity_index as u32,
                key_index as u32,
                expected_ptr,
                expected_len,
                &mut out_key,
            )
        };
        if take_pwffi_error(env, result) {
            unsafe { platform_wallet_ffi::dash_sdk_derived_identity_key_free(&mut out_key) };
            return ptr::null_mut();
        }

        // Copy both halves before the free; the private half into a
        // `Zeroizing` buffer so this stack copy is wiped on drop.
        let private_key: zeroize::Zeroizing<Vec<u8>> =
            zeroize::Zeroizing::new(if out_key.private_key.is_null() {
                Vec::new()
            } else {
                unsafe {
                    std::slice::from_raw_parts(out_key.private_key, out_key.private_key_len)
                        .to_vec()
                }
            });
        let public_key_data: Vec<u8> = if out_key.public_key_data.is_null() {
            Vec::new()
        } else {
            unsafe {
                std::slice::from_raw_parts(out_key.public_key_data, out_key.public_key_data_len)
                    .to_vec()
            }
        };
        unsafe { platform_wallet_ffi::dash_sdk_derived_identity_key_free(&mut out_key) };
        if private_key.is_empty() || public_key_data.is_empty() {
            throw_sdk_exception(env, 99, "key derive returned an empty key");
            return ptr::null_mut();
        }

        let build = (|| -> Result<jni::sys::jobjectArray, jni::errors::Error> {
            let priv_arr = env.byte_array_from_slice(&private_key)?;
            let pub_arr = env.byte_array_from_slice(&public_key_data)?;
            let byte_array_class = env.find_class("[B")?;
            let result =
                env.new_object_array(2, byte_array_class, jni::objects::JObject::null())?;
            env.set_object_array_element(&result, 0, priv_arr)?;
            env.set_object_array_element(&result, 1, pub_arr)?;
            Ok(result.into_raw())
        })();
        build.unwrap_or_else(|_| {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 99, "keypair marshalling failed");
            ptr::null_mut()
        })
    })
}

/// Resolver-keyed sign for an identity key with the key the wallet derives at
/// the key's stored breadcrumb path. Thin marshaler over
/// `dash_sdk_sign_with_identity_key_at_path_with_resolver`: Rust reads the
/// slot from `derivationPath`, refuses a path that is not `keyType`'s identity
/// path, derives the key of that type there and signs only when it is the key
/// whose data is `publicKeyData`.
///
/// Returns the signature in the key type's scheme. Throws `DashSDKException`
/// with the platform-wallet code offset by 1000: `NotFound` (98) when the
/// wallet derives no private key of this key at the path,
/// `ErrorInvalidParameter` (2) for a key type the wallet does not sign this
/// way (anything but `0`, `2`, `5`, `8`, `9` and `12`) or a path that does
/// not parse, `ErrorSigningKeyUnavailable` (31) when
/// the resolver holds no mnemonic for the wallet, `ErrorWalletOperation` (6)
/// otherwise. The Rust signature buffer is copied out and freed with
/// `platform_wallet_bytes_free`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_signWithIdentityKeyAtPathWithResolver(
    mut env: JNIEnv,
    _class: JClass,
    resolver_handle: jlong,
    wallet_id: JByteArray,
    network_ord: jint,
    key_type: jint,
    derivation_path: JString,
    public_key_data: JByteArray,
    data: JByteArray,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(key_type) = u8::try_from(key_type) else {
            throw_sdk_exception(env, 1, &format!("{key_type} is no identity key type"));
            return ptr::null_mut();
        };
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let path = match read_jcstring(env, &derivation_path) {
            Ok(c) => c,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "derivationPath contained an interior NUL");
                return ptr::null_mut();
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("derivationPath {e}"));
                return ptr::null_mut();
            }
        };
        let Ok(public_key_data) = env.convert_byte_array(&public_key_data) else {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "publicKeyData byte[] was null/invalid");
            return ptr::null_mut();
        };
        let Ok(payload) = env.convert_byte_array(&data) else {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, "data byte[] was null/invalid");
            return ptr::null_mut();
        };

        let mut signature: *mut u8 = ptr::null_mut();
        let mut signature_len: usize = 0;
        let result = unsafe {
            platform_wallet_ffi::dash_sdk_sign_with_identity_key_at_path_with_resolver(
                resolver_handle as *mut MnemonicResolverHandle,
                wid.as_ptr(),
                net_from_ord(network_ord),
                key_type,
                path.as_ptr(),
                public_key_data.as_ptr(),
                public_key_data.len(),
                payload.as_ptr(),
                payload.len(),
                &mut signature,
                &mut signature_len,
            )
        };
        if take_pwffi_error(env, result) {
            // Rust leaves the out pointer null on every failure.
            return ptr::null_mut();
        }
        let copied = if signature.is_null() {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(signature, signature_len).to_vec() }
        };
        unsafe { platform_wallet_ffi::platform_wallet_bytes_free(signature, signature_len) };
        if copied.is_empty() {
            throw_sdk_exception(env, 99, "identity key sign returned no signature");
            return ptr::null_mut();
        }
        env.byte_array_from_slice(&copied)
            .map(|arr| arr.into_raw())
            .unwrap_or_else(|_| {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "signature marshalling failed");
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

/// Resume a previously interrupted identity registration from a tracked
/// asset-lock outpoint. The returned managed-identity handle is transferred
/// to Kotlin only after the result object is constructed successfully; every
/// error path destroys it locally.
///
/// Wraps `platform_wallet_resume_identity_with_existing_asset_lock_signer_with_wait_result`:
/// `waitResultOut` is null, or a `String?[1]` that receives the write's
/// evidence JSON on success ([`WaitResultOut::deliver`]).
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
    wait_result_out: JObjectArray,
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
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let outpoint = OutPointFFI {
            txid,
            vout: outpoint_vout as u32,
        };
        let mut out_id = [0u8; 32];
        let mut out_managed: Handle = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_resume_identity_with_existing_asset_lock_signer_with_wait_result(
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
                evidence.slot(wanted),
            )
        };
        let mut managed_guard = ManagedIdentityHandleGuard(out_managed);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        // The identity is registered: a result the JVM cannot hold is a
        // handback failure.
        let identity_id = match env.byte_array_from_slice(&out_id) {
            Ok(value) => value,
            Err(_) => {
                throw_handback_failure(
                    env,
                    PlatformWalletFFIResultCode::ErrorSerialization,
                    "identity result byte[] allocation failed",
                );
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
                evidence.deliver(env, &wait_result_out);
                value.into_raw()
            }
            Err(_) => {
                throw_handback_failure(
                    env,
                    PlatformWalletFFIResultCode::ErrorSerialization,
                    "identity result object allocation failed",
                );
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
///
/// Calls `platform_wallet_register_identity_with_funding_signer_with_wait_result`:
/// `waitResultOut` is null, or a `String?[1]` that receives the write's
/// evidence JSON on success.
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
    wait_result_out: JObjectArray,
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
        // ENCRYPTION/DECRYPTION keys with their contract-document bounds,
        // which Rust refuses where the network has the key exchange contract.
        let Some(decoded) = decode_registration_pubkeys_blob(env, &pubkeys_blob) else {
            return ptr::null_mut();
        };
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };

        let mut out_id = [0u8; 32];
        let mut out_managed: Handle = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_register_identity_with_funding_signer_with_wait_result(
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
                evidence.slot(wanted),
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

        // A failed id allocation leaves the handback failure pending, and
        // `deliver` then hands back nothing.
        let identity_id = paid_byte_array(env, &out_id);
        evidence.deliver(env, &wait_result_out);
        identity_id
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

        paid_byte_array(env, &out_id)
    })
}

/// Register a new identity funded by Platform-address balances the wallet picks: thin
/// marshaler over `platform_wallet_register_identity_with_signer_auto`. Rust chooses the inputs
/// among the platform addresses of `accountIndex` so the new identity is created holding
/// `amountCredits`, the first input (the one that pays the fee) keeping at least the fee it
/// estimates for the identity's keys; it reads the balances from Platform. No change output.
///
/// `pubkeysBlob` and `signerHandle` are as for `registerIdentityFromAddresses` (the one signer
/// serves both roles). Returns the 32-byte identity id; the standalone `ManagedIdentity` handle
/// the FFI produces is destroyed here. Throws `DashSDKException` with code 1 for a negative
/// `identityIndex`, `accountIndex` or `amountCredits`, and the platform-wallet code offset by
/// 1000 on a failure.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_registerIdentityFromAddressesAuto(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_index: jint,
    pubkeys_blob: JByteArray,
    signer_handle: jlong,
    account_index: jint,
    amount_credits: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        if account_index < 0 {
            throw_sdk_exception(env, 1, "accountIndex must be non-negative");
            return ptr::null_mut();
        }
        if amount_credits <= 0 {
            throw_sdk_exception(env, 1, "amountCredits must be positive");
            return ptr::null_mut();
        }
        let Some(decoded) = decode_registration_pubkeys_blob(env, &pubkeys_blob) else {
            return ptr::null_mut();
        };
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();

        let mut out_id = [0u8; 32];
        let mut out_managed: Handle = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_register_identity_with_signer_auto(
                wallet_handle as Handle,
                identity_index as u32,
                ffi_rows.as_ptr(),
                ffi_rows.len(),
                signer_handle as *mut SignerHandle,
                signer_handle as *mut SignerHandle,
                account_index as u32,
                amount_credits as u64,
                &mut out_id as *mut [u8; 32],
                &mut out_managed as *mut Handle,
            )
        };
        // `decoded` / `ffi_rows` own the buffers the pointers reference; they stay in scope
        // through the FFI call above.
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_managed != 0 {
            let mut destroy = unsafe { platform_wallet_ffi::managed_identity_destroy(out_managed) };
            unsafe { platform_wallet_ffi_result_free(&mut destroy) };
        }

        paid_byte_array(env, &out_id)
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
/// Calls the `_with_wait_result` form: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_IdentityNative_registerDpnsName(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    label: JString,
    max_contest_fund: jlong,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jni::sys::jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if max_contest_fund < 0 {
            throw_sdk_exception(env, 1, "maxContestFund must be non-negative");
            return ptr::null_mut();
        }
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let c_label = match read_jcstring(env, &label) {
            Ok(c) => c,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "label contained an interior NUL");
                return ptr::null_mut();
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("label {e}"));
                return ptr::null_mut();
            }
        };

        let mut out_full: *mut c_char = ptr::null_mut();
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_register_dpns_name_with_signer_with_wait_result(
                wallet_handle as Handle,
                id.as_ptr(),
                c_label.as_ptr(),
                max_contest_fund as u64,
                signer_handle as *mut SignerHandle,
                &mut out_full as *mut *mut c_char,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        if out_full.is_null() {
            throw_handback_failure(
                env,
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "DPNS register returned success but no domain name",
            );
            return ptr::null_mut();
        }
        // Copy the name out, then free the Rust string.
        let full = unsafe { CStr::from_ptr(out_full) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(out_full) };

        {
            let value = paid_jstring(env, &full);
            evidence.deliver(env, &wait_result_out);
            value
        }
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
    let raw = match read_jcstring(env, s) {
        Ok(c) => c,
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} contained an interior NUL"));
            return Err(());
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            return Err(());
        }
    };
    Ok((!raw.is_empty()).then_some(raw))
}

/// Create + broadcast a new data contract owned by `ownerIdentityId`,
/// signed via the external signer. Thin marshaler over
/// `platform_wallet_create_data_contract_with_signer_with_wait_result` — the whole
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
    wait_result_out: JObjectArray,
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
        let documents_c = match read_jcstring(env, &documents_schema_json) {
            Ok(c) => c,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "documentsSchemaJson contained an interior NUL");
                return ptr::null_mut();
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("documentsSchemaJson {e}"));
                return ptr::null_mut();
            }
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
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_create_data_contract_with_signer_with_wait_result(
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
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let contract_id = paid_byte_array(env, &out_contract_id);
        evidence.deliver(env, &wait_result_out);
        contract_id
    })
}

/// Update + broadcast an existing data contract owned by
/// `ownerIdentityId`, signed via the external signer. Thin marshaler over
/// `platform_wallet_update_data_contract_with_signer_with_wait_result` — the wallet fetches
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
    wait_result_out: JObjectArray,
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
        let documents_c = match read_jcstring(env, &documents_schema_json) {
            Ok(c) => c,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "documentsSchemaJson contained an interior NUL");
                return ptr::null_mut();
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("documentsSchemaJson {e}"));
                return ptr::null_mut();
            }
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
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_update_data_contract_with_signer_with_wait_result(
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
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let contract_id = paid_byte_array(env, &out_contract_id);
        evidence.deliver(env, &wait_result_out);
        contract_id
    })
}

#[cfg(test)]
mod tests {
    use super::{
        encode_new_identity_keys, encode_provisioned_identity, NewIdentityKeyFFI,
        NewIdentityKeysFFI, ProvisionedIdentityFFI,
    };
    use crate::golden_v16;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType;
    use platform_wallet_ffi::derive_connect_key::{
        CONNECT_KEY_PURPOSE_DECRYPTION, CONNECT_KEY_PURPOSE_ENCRYPTION,
        CONNECT_KEY_SUB_FEATURE_APP_ENCRYPTION, CONNECT_KEY_SUB_FEATURE_SESSION_AUTHENTICATION,
    };
    use std::ffi::CString;

    /// One decoded row of the new-identity-keys blob.
    #[derive(Debug, PartialEq)]
    struct DecodedKey {
        key_id: u32,
        key_type: u8,
        purpose: u8,
        security_level: u8,
        public_key: Vec<u8>,
        path: String,
        private_key: Vec<u8>,
        /// `(kind, contract id, document type)`: the id when the kind is not 0, the type when
        /// it is 2.
        bounds: (u8, Option<[u8; 32]>, Option<String>),
    }

    /// The decoder Kotlin mirrors: strict, refusing trailing bytes. Returns the funding minimum
    /// and the rows.
    fn decode(blob: &[u8]) -> (u64, bool, Vec<DecodedKey>) {
        fn take<'a>(blob: &mut &'a [u8], n: usize) -> &'a [u8] {
            let (head, tail) = blob.split_at(n);
            *blob = tail;
            head
        }
        fn u16_prefixed(blob: &mut &[u8]) -> Vec<u8> {
            let len = u16::from_be_bytes(take(blob, 2).try_into().unwrap()) as usize;
            take(blob, len).to_vec()
        }
        let mut blob = blob;
        let funding_minimum = u64::from_be_bytes(take(&mut blob, 8).try_into().unwrap());
        let takes_classical_dashpay_keys = match take(&mut blob, 1)[0] {
            0 => false,
            1 => true,
            other => panic!("takes_classical_dashpay_keys is {other}, not 0 or 1"),
        };
        let count = u32::from_be_bytes(take(&mut blob, 4).try_into().unwrap());
        let rows = (0..count)
            .map(|_| {
                let key_id = u32::from_be_bytes(take(&mut blob, 4).try_into().unwrap());
                let roles = take(&mut blob, 3);
                DecodedKey {
                    key_id,
                    key_type: roles[0],
                    purpose: roles[1],
                    security_level: roles[2],
                    public_key: u16_prefixed(&mut blob),
                    path: String::from_utf8(u16_prefixed(&mut blob)).unwrap(),
                    private_key: u16_prefixed(&mut blob),
                    bounds: {
                        let kind = take(&mut blob, 1)[0];
                        let id =
                            (kind != 0).then(|| <[u8; 32]>::try_from(take(&mut blob, 32)).unwrap());
                        let document_type = (kind == 2)
                            .then(|| String::from_utf8(u16_prefixed(&mut blob)).unwrap());
                        (kind, id, document_type)
                    },
                }
            })
            .collect();
        assert!(blob.is_empty(), "no trailing bytes");
        (funding_minimum, takes_classical_dashpay_keys, rows)
    }

    /// A row borrowing `public_key`, `path` and `private_key`.
    fn row(
        key_id: u32,
        key_type: u8,
        public_key: &mut [u8],
        path: &CString,
        private_key: &mut [u8],
    ) -> NewIdentityKeyFFI {
        NewIdentityKeyFFI {
            key_id,
            key_type,
            purpose: 0,
            security_level: 2,
            public_key: public_key.as_mut_ptr(),
            public_key_len: public_key.len(),
            public_key_hash: [0; 20],
            derivation_path: path.as_ptr() as *mut _,
            private_key: private_key.as_mut_ptr(),
            private_key_len: private_key.len(),
            contract_bounds_kind: 0,
            contract_bounds_id: [0; 32],
            contract_bounds_document_type: std::ptr::null_mut(),
        }
    }

    /// Variable-length keys round-trip through the blob: a 1,952 byte `ML_DSA_65` key and a
    /// 33 byte secp256k1 key, each with its path and 32 byte private key, and a 2,001 byte
    /// `ML_DSA_65_ECDSA_P384` key with its 80 byte private key, bound to a document type, in
    /// row order, after the funding minimum.
    #[test]
    fn should_encode_new_identity_keys_with_variable_length_keys() {
        let mut ml_dsa = vec![0xA5; 1952];
        let mut ml_dsa_private = vec![0x11; 32];
        let ml_dsa_path = CString::new("m/9'/1'/5'/0'/5'/2'/0'").unwrap();
        let mut secp256k1 = vec![0x02; 33];
        let mut secp256k1_private = vec![0x22; 32];
        let secp256k1_path = CString::new("m/9'/1'/5'/0'/0'/2'/1'").unwrap();
        let mut composite = vec![0x5A; 2001];
        let mut composite_private = vec![0x33; 80];
        let composite_path = CString::new("m/9'/1'/5'/0'/11'/2'/5'").unwrap();
        let document_type = CString::new("keyExchange").unwrap();
        let mut bound = row(
            5,
            11,
            &mut composite,
            &composite_path,
            &mut composite_private,
        );
        bound.contract_bounds_kind = 2;
        bound.contract_bounds_id = [0x4B; 32];
        bound.contract_bounds_document_type = document_type.as_ptr() as *mut _;
        let mut rows = [
            row(0, 5, &mut ml_dsa, &ml_dsa_path, &mut ml_dsa_private),
            row(
                1,
                0,
                &mut secp256k1,
                &secp256k1_path,
                &mut secp256k1_private,
            ),
            bound,
        ];
        let keys = NewIdentityKeysFFI {
            items: rows.as_mut_ptr(),
            count: rows.len(),
            funding_minimum_credits: 366_788_400,
            takes_classical_dashpay_keys: true,
        };

        let blob = unsafe { encode_new_identity_keys(&keys) }.expect("a blob");
        // The answer is one byte right after the big-endian funding minimum
        assert_eq!(&blob[..8], &366_788_400u64.to_be_bytes());
        assert_eq!(blob[8], 1);

        assert_eq!(
            decode(&blob),
            (
                366_788_400,
                true,
                vec![
                    DecodedKey {
                        key_id: 0,
                        key_type: 5,
                        purpose: 0,
                        security_level: 2,
                        public_key: ml_dsa.clone(),
                        path: "m/9'/1'/5'/0'/5'/2'/0'".to_string(),
                        private_key: ml_dsa_private.clone(),
                        bounds: (0, None, None),
                    },
                    DecodedKey {
                        key_id: 1,
                        key_type: 0,
                        purpose: 0,
                        security_level: 2,
                        public_key: secp256k1.clone(),
                        path: "m/9'/1'/5'/0'/0'/2'/1'".to_string(),
                        private_key: secp256k1_private.clone(),
                        bounds: (0, None, None),
                    },
                    DecodedKey {
                        key_id: 5,
                        key_type: 11,
                        purpose: 0,
                        security_level: 2,
                        public_key: composite.clone(),
                        path: "m/9'/1'/5'/0'/11'/2'/5'".to_string(),
                        private_key: composite_private.clone(),
                        bounds: (2, Some([0x4B; 32]), Some("keyExchange".to_string())),
                    },
                ]
            )
        );
    }

    /// The protocol version 16 golden fixture (`new_identity_keys_v16.bin`): the
    /// `newIdentityKeys` blob for the six keys a new identity registers there, as Rust encodes
    /// them, Kotlin's decoder reading the same file. It pins the byte after the funding minimum
    /// (0: no classical DashPay pair at 16), each row's type and roles, the private key sizes (80
    /// bytes for the `ML_DSA_65_ECDSA_P384` MASTER key, 112 for the `ML_KEM_768_ECDH_P384` key,
    /// 48 for the `ECDSA_P384` key, 32 for the ML-DSA keys) and the bounds at the end of each
    /// row. The funding minimum is a fixed
    /// figure, so a fee change does not move the fixture.
    #[test]
    fn should_encode_the_v16_keys_as_the_cross_language_golden_fixture() {
        const FUNDING_MINIMUM: u64 = 601_350_070;
        let keys = golden_v16::keys();
        let mut public_keys: Vec<Vec<u8>> = keys
            .keys
            .iter()
            .map(|key| key.key.data().to_vec())
            .collect();
        let mut private_keys: Vec<Vec<u8>> = keys
            .keys
            .iter()
            .map(|key| key.private_key.to_vec())
            .collect();
        let paths: Vec<CString> = keys
            .keys
            .iter()
            .map(|key| CString::new(key.derivation_path.to_string()).expect("a path"))
            .collect();
        let document_types: Vec<Option<CString>> = keys
            .keys
            .iter()
            .map(|key| match key.key.contract_bounds() {
                Some(ContractBounds::SingleContractDocumentType {
                    document_type_name, ..
                }) => Some(CString::new(document_type_name.as_str()).expect("a name")),
                None => None,
                Some(other) => panic!("a new identity's key is bound as {other:?}"),
            })
            .collect();
        let mut rows: Vec<NewIdentityKeyFFI> = keys
            .keys
            .iter()
            .zip(public_keys.iter_mut())
            .zip(private_keys.iter_mut())
            .zip(paths.iter().zip(&document_types))
            .map(
                |(((key, public_key), private_key), (path, document_type))| {
                    let mut row = row(
                        key.key.id(),
                        key.key.key_type() as u8,
                        public_key,
                        path,
                        private_key,
                    );
                    row.purpose = key.key.purpose() as u8;
                    row.security_level = key.key.security_level() as u8;
                    if let Some(ContractBounds::SingleContractDocumentType { id, .. }) =
                        key.key.contract_bounds()
                    {
                        row.contract_bounds_kind = 2;
                        row.contract_bounds_id = id.to_buffer();
                        row.contract_bounds_document_type = document_type
                            .as_ref()
                            .map_or(std::ptr::null_mut(), |name| name.as_ptr() as *mut _);
                    }
                    row
                },
            )
            .collect();
        let ffi = NewIdentityKeysFFI {
            items: rows.as_mut_ptr(),
            count: rows.len(),
            funding_minimum_credits: FUNDING_MINIMUM,
            takes_classical_dashpay_keys: keys.takes_classical_dashpay_keys().expect("known"),
        };

        let blob = unsafe { encode_new_identity_keys(&ffi) }.expect("a blob");
        golden_v16::check_or_write("new_identity_keys_v16.bin", &blob);

        let (funding_minimum, takes_classical_dashpay_keys, decoded) = decode(&blob);
        assert_eq!(funding_minimum, FUNDING_MINIMUM);
        assert!(!takes_classical_dashpay_keys);
        assert_eq!(
            decoded
                .iter()
                .map(|key| (key.key_id, key.key_type, key.private_key.len()))
                .collect::<Vec<_>>(),
            vec![
                (0, KeyType::ML_DSA_65_ECDSA_P384 as u8, 80),
                (1, KeyType::ML_DSA_44 as u8, 32),
                (2, KeyType::ML_DSA_65 as u8, 32),
                (3, KeyType::ML_DSA_65 as u8, 32),
                (4, KeyType::ML_KEM_768_ECDH_P384 as u8, 112),
                (5, KeyType::ECDSA_P384 as u8, 48),
            ]
        );
        let key_exchange = SystemDataContract::KeyExchange.id().to_buffer();
        for key in &decoded {
            let expected = if key.key_id >= 4 {
                (2, Some(key_exchange), Some("keyExchange".to_string()))
            } else {
                (0, None, None)
            };
            assert_eq!(key.bounds, expected, "key {}", key.key_id);
        }
        assert_eq!(
            golden_v16::PROTOCOL_VERSION,
            keys.network_version,
            "the fixture's protocol version"
        );
    }

    /// A provisioned identity encodes as its slot (big-endian) and whether the classical DashPay
    /// pair is among its rows, then exactly the blob of `newIdentityKeys` for its rows, so
    /// Kotlin reads the rest with the same decoder.
    #[test]
    fn should_encode_a_provisioned_identity_as_its_slot_and_pair_flag_before_its_keys() {
        let mut secp256k1 = vec![0x02; 33];
        let mut secp256k1_private = vec![0x22; 32];
        let path = CString::new("m/9'/1'/5'/0'/0'/7'/4'").unwrap();
        let document_type = CString::new("contactRequest").unwrap();
        let mut pair_key = row(4, 0, &mut secp256k1, &path, &mut secp256k1_private);
        pair_key.purpose = 1;
        pair_key.security_level = 2;
        pair_key.contract_bounds_kind = 2;
        pair_key.contract_bounds_id = [0xA2; 32];
        pair_key.contract_bounds_document_type = document_type.as_ptr() as *mut _;
        let mut rows = [pair_key];
        let keys = NewIdentityKeysFFI {
            items: rows.as_mut_ptr(),
            count: rows.len(),
            funding_minimum_credits: 366_788_400,
            takes_classical_dashpay_keys: true,
        };
        let identity = ProvisionedIdentityFFI {
            identity_index: 0x0102_0307,
            includes_classical_dashpay_keys: true,
            keys,
        };

        let blob = unsafe { encode_provisioned_identity(&identity) }.expect("a blob");
        let own = unsafe { encode_new_identity_keys(&identity.keys) }.expect("a blob");

        assert_eq!(&blob[..5], &[1, 2, 3, 7, 1]);
        assert_eq!(&blob[5..], own.as_slice());
        let (funding_minimum, takes_classical_dashpay_keys, decoded) = decode(&blob[5..]);
        assert_eq!(funding_minimum, 366_788_400);
        assert!(takes_classical_dashpay_keys);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].key_id, 4);
        assert_eq!(decoded[0].private_key, secp256k1_private);
        assert_eq!(
            decoded[0].bounds,
            (2, Some([0xA2; 32]), Some("contactRequest".to_string()))
        );

        let without_pair = ProvisionedIdentityFFI {
            identity_index: 0,
            includes_classical_dashpay_keys: false,
            keys: NewIdentityKeysFFI {
                items: std::ptr::null_mut(),
                count: 0,
                funding_minimum_credits: 0,
                takes_classical_dashpay_keys: false,
            },
        };
        let blob = unsafe { encode_provisioned_identity(&without_pair) }.expect("a blob");
        assert_eq!(blob.as_slice(), &[0u8; 18]);
    }

    /// No rows encode as a zero minimum, a zero answer and a zero count.
    #[test]
    fn should_encode_no_keys_as_a_zero_count() {
        let keys = NewIdentityKeysFFI {
            items: std::ptr::null_mut(),
            count: 0,
            funding_minimum_credits: 0,
            takes_classical_dashpay_keys: false,
        };
        let blob = unsafe { encode_new_identity_keys(&keys) }.expect("a blob");
        assert_eq!(blob.as_slice(), &[0u8; 13]);
    }

    /// A field longer than a `u16` length is refused, never cut.
    #[test]
    fn should_refuse_a_field_longer_than_a_u16_length() {
        let mut public_key = vec![0; usize::from(u16::MAX) + 1];
        let mut private_key = vec![0; 32];
        let path = CString::new("m/0'").unwrap();
        let mut rows = [row(0, 5, &mut public_key, &path, &mut private_key)];
        let keys = NewIdentityKeysFFI {
            items: rows.as_mut_ptr(),
            count: rows.len(),
            funding_minimum_credits: 366_788_400,
            takes_classical_dashpay_keys: false,
        };
        let refused = unsafe { encode_new_identity_keys(&keys) }.expect_err("too long");
        assert!(refused.contains("public key"), "{refused}");
    }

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
}
