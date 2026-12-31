//! JNI bridge for the DashPay read surface added by the iOS DashPay
//! completion (upstream #3841): payment history, cached contact profiles,
//! per-identity sync state, wallet-scoped DPNS search and per-account
//! wallet balances; and DashPay private contact requests (protocol
//! version 15): the store sync, and the shielded send and accept.
//!
//! Kotlin counterpart: `org.dashfoundation.dashsdk.ffi.DashpayNative`,
//! driven by `org.dashfoundation.dashsdk.tokens.Dashpay` and
//! `org.dashfoundation.dashsdk.wallet.PlatformWalletManager`. The 17
//! pre-existing DashPay exports (send/accept/ignore/sync pipeline) live
//! in [`crate::tokens`]; new DashPay exports land here.
//!
//! ## Result convention
//!
//! Same as [`crate::tokens`]: every platform-wallet call returns
//! `PlatformWalletFFIResult` consumed Rust-side;
//! [`crate::support::take_pwffi_error`] maps failures to a thrown
//! `DashSDKException`. Read results surface as compact JSON strings
//! (the `getDashPayProfile` precedent — parsing happens Kotlin-side,
//! keeping descriptors trivial); byte ids are lower-hex.

use crate::identity::ManagedIdentityHandleGuard;
use crate::narrow::jint_u8;
use crate::pubkey_rows::decode_registration_pubkeys_blob;
use crate::support::{
    accepted_contact_longs, guard, hand_back_accepted_contact, hand_back_sent_request,
    older_contact_send_longs, paid_jstring, read_jcstring, take_pwffi_error,
    throw_handback_failure, throw_pwffi_result, throw_sdk_exception, JCStringError,
};
use crate::tokens::profile_to_json;
use crate::wait_result::{wanted_into, WaitResultOut};
use jni::objects::{JByteArray, JClass, JObjectArray, JString, JValue};
use jni::sys::{
    jboolean, jbooleanArray, jbyteArray, jint, jlong, jlongArray, jobject, jstring, JNI_FALSE,
    JNI_TRUE,
};
use jni::JNIEnv;
use platform_wallet_ffi::core_wallet_types::OutPointFFI;
use platform_wallet_ffi::dashpay_profile::{DashPayProfileFFI, PaymentAddressUpdateFFI};
use platform_wallet_ffi::error::{
    platform_wallet_ffi_result_free, PlatformWalletFFIResult, PlatformWalletFFIResultCode,
};
use platform_wallet_ffi::handle::Handle;
use platform_wallet_ffi::identity_registration_with_signer::IdentityPubkeyFFI;
use platform_wallet_ffi::invitation::{
    InvitationClaimStatusFFI, InvitationPreviewFFI, INVITATION_CLAIMED_BY_THIS_WALLET_NO,
    INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN, INVITATION_CLAIMED_BY_THIS_WALLET_YES,
};
use platform_wallet_ffi::{
    ContactRequestHandleArray, PrivateContactFFI, PrivateContactSyncReportFFI,
};
use platform_wallet_ffi::{MissingShieldedAddressFFI, PrivateContactReadinessFFI};
use rs_sdk_ffi::{MnemonicResolverHandle, SignerHandle};
use std::ffi::CStr;
use std::os::raw::c_char;
use std::ptr;

pub(crate) fn read_id32(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Option<[u8; 32]> {
    // throw_sdk_exception hits DashSDKException's (Int, String) ctor — a
    // bare throw_new would look for a (String) ctor that does not exist
    // and surface as NoSuchMethodError instead of a DashSdkError.
    if arr.is_null() {
        throw_sdk_exception(env, 1, &format!("{field} must not be null"));
        return None;
    }
    let len = env.get_array_length(arr).ok()? as usize;
    if len != 32 {
        throw_sdk_exception(env, 1, &format!("{field} must be 32 bytes, got {len}"));
        return None;
    }
    let mut buf = [0i8; 32];
    env.get_byte_array_region(arr, 0, &mut buf).ok()?;
    Some(buf.map(|b| b as u8))
}

/// Render an optional FFI C-string as an owned Rust string.
///
/// # Safety
/// `ptr`, when non-null, must be a valid NUL-terminated C string.
unsafe fn opt_cstr(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        None
    } else {
        Some(CStr::from_ptr(ptr).to_string_lossy().into_owned())
    }
}

/// Minimal JSON string escaping for the fields emitted here (same rules
/// as `tokens::profile_to_json`).
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn hex32(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn new_jstring(env: &mut JNIEnv, s: String) -> jstring {
    env.new_string(s)
        .map(|s| s.into_raw())
        .unwrap_or(ptr::null_mut())
}

// ── Payment history ───────────────────────────────────────────────────

/// Read the DashPay payment history off a managed-identity handle
/// (bridges `managed_identity_get_dashpay_payments`). Returns a JSON
/// array string — one object per payment: `txid`, `counterpartyId`
/// (lower-hex 32 bytes), `amountDuffs`, `direction` (0 Sent, 1 Received),
/// `status` (0 Pending, 1 Confirmed, 2 Failed), optional `memo`. The
/// Rust-owned array is freed here via `dashpay_payment_array_free`.
///
/// A read for display. The store's rows are Rust's to write
/// (`dashpay_payments.rs`).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_managedIdentityDashPayPayments(
    mut env: JNIEnv,
    _class: JClass,
    identity_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut array = platform_wallet_ffi::DashpayPaymentArray {
            items: ptr::null_mut(),
            count: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::managed_identity_get_dashpay_payments(
                identity_handle as Handle,
                &mut array as *mut platform_wallet_ffi::DashpayPaymentArray,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let mut rows: Vec<String> = Vec::with_capacity(array.count);
        if !array.items.is_null() && array.count > 0 {
            let items = unsafe { std::slice::from_raw_parts(array.items, array.count) };
            for p in items {
                let mut fields: Vec<String> = Vec::with_capacity(6);
                if let Some(txid) = unsafe { opt_cstr(p.txid) } {
                    fields.push(format!("\"txid\":{}", json_string(&txid)));
                }
                fields.push(format!(
                    "\"counterpartyId\":{}",
                    json_string(&hex32(&p.counterparty_id))
                ));
                fields.push(format!("\"amountDuffs\":{}", p.amount_duffs));
                fields.push(format!("\"direction\":{}", p.direction as u8));
                fields.push(format!("\"status\":{}", p.status as u8));
                if let Some(memo) = unsafe { opt_cstr(p.memo) } {
                    fields.push(format!("\"memo\":{}", json_string(&memo)));
                }
                rows.push(format!("{{{}}}", fields.join(",")));
            }
        }
        unsafe {
            platform_wallet_ffi::dashpay_payment_array_free(
                &mut array as *mut platform_wallet_ffi::DashpayPaymentArray,
            )
        };
        new_jstring(env, format!("[{}]", rows.join(",")))
    })
}

// ── Profiles ──────────────────────────────────────────────────────────

/// Read the cached profile of `contactIdentityId` as seen by
/// `ownerIdentityId` (bridges `platform_wallet_get_contact_profile`).
/// Returns the same JSON object shape as `TokensNative.getDashPayProfile`
/// or null when no present profile is cached.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_getContactProfile(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    owner_identity_id: JByteArray,
    contact_identity_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(owner) = read_id32(env, &owner_identity_id, "ownerIdentityId") else {
            return ptr::null_mut();
        };
        let Some(contact) = read_id32(env, &contact_identity_id, "contactIdentityId") else {
            return ptr::null_mut();
        };
        let mut profile = DashPayProfileFFI::empty();
        let mut has_profile = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_contact_profile(
                wallet_handle as Handle,
                owner.as_ptr(),
                contact.as_ptr(),
                &mut profile as *mut DashPayProfileFFI,
                &mut has_profile as *mut bool,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if !has_profile {
            return ptr::null_mut();
        }
        let json = profile_to_json(&profile);
        unsafe {
            platform_wallet_ffi::dashpay_profile_ffi_free(&mut profile as *mut DashPayProfileFFI)
        };
        new_jstring(env, json)
    })
}

/// Read the DashPay profile `identityId` publishes on Platform now, fetched
/// with proof through the manager's SDK (bridges
/// `platform_wallet_manager_fetch_dashpay_profile`). Needs no wallet, so any
/// identity can be read. Returns the same JSON object shape as
/// `TokensNative.getDashPayProfile`, or null when the identity has no
/// profile (also the answer for an identity the network does not hold). A
/// network or proof failure throws. Blocking (network).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_walletManagerFetchDashPayProfile(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    identity_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let mut profile = DashPayProfileFFI::empty();
        let mut has_profile = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_fetch_dashpay_profile(
                manager_handle as Handle,
                id.as_ptr(),
                &mut profile as *mut DashPayProfileFFI,
                &mut has_profile as *mut bool,
            )
        };
        let json = has_profile.then(|| profile_to_json(&profile));
        // The FFI publishes the empty profile before any fallible step, so
        // the free is safe on every path, the error ones included.
        unsafe {
            platform_wallet_ffi::dashpay_profile_ffi_free(&mut profile as *mut DashPayProfileFFI)
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        match json {
            Some(json) => new_jstring(env, json),
            None => ptr::null_mut(),
        }
    })
}

// ── Sync state ────────────────────────────────────────────────────────

/// Read the managed identity's DashPay sync state (bridges
/// `managed_identity_get_dashpay_sync_state`). Returns a JSON object of
/// the collection counts + high-water cursors; the optional cursors omit
/// their key when unset (mirroring the Swift `DashPaySyncState` optionals).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_managedIdentityDashPaySyncState(
    mut env: JNIEnv,
    _class: JClass,
    identity_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut state = platform_wallet_ffi::dashpay_profile::DashPaySyncStateFFI {
            established_contacts: 0,
            incoming_requests: 0,
            sent_requests: 0,
            ignored_senders: 0,
            contact_profiles: 0,
            present_contact_profiles: 0,
            dashpay_payments: 0,
            has_dashpay_profile: false,
            has_high_water_received: false,
            high_water_received_ms: 0,
            has_high_water_sent: false,
            high_water_sent_ms: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::managed_identity_get_dashpay_sync_state(
                identity_handle as Handle,
                &mut state as *mut platform_wallet_ffi::dashpay_profile::DashPaySyncStateFFI,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let mut fields = vec![
            format!("\"establishedContacts\":{}", state.established_contacts),
            format!("\"incomingRequests\":{}", state.incoming_requests),
            format!("\"sentRequests\":{}", state.sent_requests),
            format!("\"ignoredSenders\":{}", state.ignored_senders),
            format!("\"contactProfiles\":{}", state.contact_profiles),
            format!(
                "\"presentContactProfiles\":{}",
                state.present_contact_profiles
            ),
            format!("\"dashpayPayments\":{}", state.dashpay_payments),
            format!("\"hasDashpayProfile\":{}", state.has_dashpay_profile),
        ];
        if state.has_high_water_received {
            fields.push(format!(
                "\"highWaterReceivedMs\":{}",
                state.high_water_received_ms
            ));
        }
        if state.has_high_water_sent {
            fields.push(format!("\"highWaterSentMs\":{}", state.high_water_sent_ms));
        }
        new_jstring(env, format!("{{{}}}", fields.join(",")))
    })
}

// ── Wallet-scoped DPNS search ─────────────────────────────────────────

/// Live DPNS prefix search against Platform, wallet-scoped (bridges
/// `platform_wallet_search_dpns_names` — the call path the iOS
/// `AddContactView` drives; distinct from the SDK-handle-scoped
/// `QueriesNative.dpnsSearch`). Returns a JSON array of
/// `{"label":…,"identityId":…hex}` rows; `limit == 0` takes the SDK's default
/// (currently 10).
/// Blocking (network). The Rust-owned results are freed here via
/// `dpns_search_results_free`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_searchDpnsNames(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    prefix: JString,
    limit: jint,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let prefix_c = match read_jcstring(env, &prefix) {
            Ok(c) => c,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "prefix contained an interior NUL");
                return ptr::null_mut();
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("prefix {e}"));
                return ptr::null_mut();
            }
        };
        let mut results: *mut platform_wallet_ffi::DpnsSearchResultFFI = ptr::null_mut();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_search_dpns_names(
                wallet_handle as Handle,
                prefix_c.as_ptr(),
                limit.max(0) as u32,
                &mut results as *mut *mut platform_wallet_ffi::DpnsSearchResultFFI,
                &mut count as *mut usize,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let mut rows: Vec<String> = Vec::with_capacity(count);
        if !results.is_null() && count > 0 {
            let items = unsafe { std::slice::from_raw_parts(results, count) };
            for r in items {
                let label = unsafe { opt_cstr(r.label) }.unwrap_or_default();
                rows.push(format!(
                    "{{\"label\":{},\"identityId\":{}}}",
                    json_string(&label),
                    json_string(&hex32(&r.identity_id))
                ));
            }
        }
        unsafe { platform_wallet_ffi::dpns_search_results_free(results, count) };
        new_jstring(env, format!("[{}]", rows.join(",")))
    })
}

/// Resolve a DPNS name (`"alice"` or `"alice.dash"`) to the identity id
/// that owns it, wallet-scoped (bridges `platform_wallet_resolve_dpns_name`,
/// the call Swift's `ManagedPlatformWallet.resolveDpnsName(_:)` drives).
/// Returns the 32-byte id, or null when the name is unregistered; a network
/// or proof failure throws. Blocking (network).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_resolveDpnsName(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    name: JString,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if name.is_null() {
            throw_sdk_exception(env, 1, "name must not be null");
            return ptr::null_mut();
        }
        let name_c = match read_jcstring(env, &name) {
            Ok(c) => c,
            Err(JCStringError::InteriorNul) => {
                throw_sdk_exception(env, 1, "name contained an interior NUL");
                return ptr::null_mut();
            }
            Err(e) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 1, &format!("name {e}"));
                return ptr::null_mut();
            }
        };
        let mut identity_id = [0u8; 32];
        let mut found = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_resolve_dpns_name(
                wallet_handle as Handle,
                name_c.as_ptr(),
                identity_id.as_mut_ptr(),
                &mut found as *mut bool,
            )
        };
        if take_pwffi_error(env, result) || !found {
            return ptr::null_mut();
        }
        match env.byte_array_from_slice(&identity_id) {
            Ok(array) => array.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "allocating the identity id failed");
                ptr::null_mut()
            }
        }
    })
}

// ── Contact payment address ───────────────────────────────────────────

/// Reserve a fresh Core payout address of the established contact
/// `toContactIdentityId` for `fromIdentityId`, for a Platform or shielded
/// withdrawal to them (bridges
/// `platform_wallet_reserve_dashpay_payment_address`, the call Swift's
/// `ManagedPlatformWallet.reserveDashPayPaymentAddress` drives). The wallet
/// persists the reservation before returning, so each successful call
/// consumes an address for good; it submits no payment and records no
/// history. `coreSignerHandle` is the manager's `MnemonicResolverHandle`,
/// through which Rust reaches the contact's account key. Returns the address
/// string; throws on failure (a resolver bound to another wallet's seed is
/// `ErrorInvalidParameter`). Blocking.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_reservePaymentAddress(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    from_identity_id: JByteArray,
    to_contact_identity_id: JByteArray,
    core_signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(from) = read_id32(env, &from_identity_id, "fromIdentityId") else {
            return ptr::null_mut();
        };
        let Some(to) = read_id32(env, &to_contact_identity_id, "toContactIdentityId") else {
            return ptr::null_mut();
        };
        let mut address: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_reserve_dashpay_payment_address(
                wallet_handle as Handle,
                from.as_ptr(),
                to.as_ptr(),
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut address as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            // The FFI leaves `*out_address` null on every error path.
            return ptr::null_mut();
        }
        if address.is_null() {
            throw_sdk_exception(env, 99, "the reservation returned no address");
            return ptr::null_mut();
        }
        let text = unsafe { CStr::from_ptr(address) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(address) };
        match env.new_string(text) {
            Ok(string) => string.into_raw(),
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "allocating the reserved address failed");
                ptr::null_mut()
            }
        }
    })
}

// ── Per-account wallet balances ───────────────────────────────────────

/// Read the per-account balance snapshot for a wallet off the manager
/// (bridges `platform_wallet_manager_get_account_balances` — drives the
/// iOS DashPay tab's account balance display). Returns a JSON array —
/// one object per account with the type tags, indices, identity ids
/// (lower-hex; all-zero when unset) and the four balance buckets. The
/// Rust-owned array is freed here.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_walletManagerAccountBalances(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut entries: *const platform_wallet_ffi::AccountBalanceEntryFFI = ptr::null();
        let mut count: usize = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_get_account_balances(
                manager_handle as Handle,
                wid.as_ptr(),
                &mut entries as *mut *const platform_wallet_ffi::AccountBalanceEntryFFI,
                &mut count as *mut usize,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let mut rows: Vec<String> = Vec::with_capacity(count);
        if !entries.is_null() && count > 0 {
            let items = unsafe { std::slice::from_raw_parts(entries, count) };
            for e in items {
                rows.push(format!(
                    "{{\"typeTag\":{},\"standardTag\":{},\"index\":{},\
                     \"registrationIndex\":{},\"keyClass\":{},\
                     \"userIdentityId\":{},\"friendIdentityId\":{},\
                     \"confirmed\":{},\"unconfirmed\":{},\"immature\":{},\
                     \"locked\":{},\"keysUsed\":{},\"keysTotal\":{}}}",
                    e.type_tag as u8,
                    e.standard_tag as u8,
                    e.index,
                    e.registration_index,
                    e.key_class,
                    json_string(&hex32(&e.user_identity_id)),
                    json_string(&hex32(&e.friend_identity_id)),
                    e.confirmed,
                    e.unconfirmed,
                    e.immature,
                    e.locked,
                    e.keys_used,
                    e.keys_total,
                ));
            }
        }
        unsafe {
            platform_wallet_ffi::platform_wallet_manager_free_account_balances(
                entries as *mut platform_wallet_ffi::AccountBalanceEntryFFI,
                count,
            )
        };
        new_jstring(env, format!("[{}]", rows.join(",")))
    })
}

// ── Recurring DashPay sync service (manager-scoped) ───────────────────
//
// Bridges the `platform_wallet_manager_dashpay_sync_*` family — the
// recurring background sweep (contact requests + profiles + reconcile)
// that `DashpaySyncService` owns on the Kotlin side, mirroring
// `PlatformWalletManagerDashPaySync.swift`.

/// Start the recurring DashPay sweep. Idempotent Rust-side.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_dashPaySyncStart(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_dashpay_sync_start(
                manager_handle as Handle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Stop the recurring DashPay sweep. Leaves it restartable.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_dashPaySyncStop(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_dashpay_sync_stop(manager_handle as Handle)
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Whether the recurring sweep loop is running.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_dashPaySyncIsRunning(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, 0, |env| {
        let mut running = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_dashpay_sync_is_running(
                manager_handle as Handle,
                &mut running as *mut bool,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        running as jboolean
    })
}

/// Whether a sweep pass is executing right now (the 1 Hz poll target).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_dashPaySyncIsSyncing(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jboolean {
    guard(&mut env, 0, |env| {
        let mut syncing = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_dashpay_sync_is_syncing(
                manager_handle as Handle,
                &mut syncing as *mut bool,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        syncing as jboolean
    })
}

/// Unix seconds of the last completed sweep; 0 when never.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_dashPaySyncLastSyncUnixSeconds(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut last: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_dashpay_sync_last_sync_unix_seconds(
                manager_handle as Handle,
                &mut last as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        last as jlong
    })
}

/// Set the sweep interval in seconds (takes effect from the next tick).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_dashPaySyncSetInterval(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    interval_seconds: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_dashpay_sync_set_interval(
                manager_handle as Handle,
                interval_seconds.max(0) as u64,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Run one sweep pass NOW (pull-to-refresh), blocking until it
/// completes. Returns a JSON object
/// `{"success":…,"errors":…,"syncUnixSeconds":…}` mirroring the Swift
/// `DashPaySyncSummary`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_dashPaySyncNow(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let mut success: usize = 0;
        let mut errors: usize = 0;
        let mut sync_unix: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_dashpay_sync_sync_now(
                manager_handle as Handle,
                &mut success as *mut usize,
                &mut errors as *mut usize,
                &mut sync_unix as *mut u64,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        new_jstring(
            env,
            format!(
                "{{\"success\":{},\"errors\":{},\"syncUnixSeconds\":{}}}",
                success, errors, sync_unix
            ),
        )
    })
}

// ── Seedless unlock (verify seed binding + deferred-crypto drain) ─────

/// Verify that the Keystore-resolved mnemonic reproduces this wallet's
/// key material (bridges `platform_wallet_verify_seed_binds_to_wallet`).
/// A stored-but-foreign seed surfaces as `ErrorInvalidParameter` — the
/// Kotlin caller disambiguates the seed-mismatch case ONLY by scoping
/// its catch to this call (the Swift contract).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_verifySeedBindsToWallet(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    core_signer_handle: jlong,
) {
    guard(&mut env, (), |env| {
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_verify_seed_binds_to_wallet(
                wallet_handle as Handle,
                core_signer_handle as *mut MnemonicResolverHandle,
            )
        };
        let _ = take_pwffi_error(env, result);
    })
}

/// Number of deferred contact-crypto entries queued on the wallet
/// (in-memory queue — rebuilt by the sweep, cleared by the drain).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_pendingContactCryptoCount(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jint {
    guard(&mut env, 0, |env| {
        let mut count: u32 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_pending_contact_crypto_count(
                wallet_handle as Handle,
                &mut count as *mut u32,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        count as jint
    })
}

/// Drain the deferred contact-crypto queue: per entry, run the seed-side
/// op (receiving-xpub register / external-account build / contactInfo
/// decrypt / auto-accept) through [`core_signer_handle`], signing any
/// reciprocal transitions with [`signer_handle`] (nullable — pass 0 for
/// resolver-only drains). Returns the drained-entry count. Blocking and
/// potentially slow (network + ECDH per entry) — never call on the main
/// thread; the caller keeps both bridge objects strongly reachable for
/// the whole call.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_drainPendingContactCrypto(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    signer_handle: jlong,
    core_signer_handle: jlong,
) -> jint {
    guard(&mut env, 0, |env| {
        let mut drained: u32 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_drain_pending_contact_crypto(
                wallet_handle as Handle,
                signer_handle as *mut SignerHandle,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut drained as *mut u32,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        drained as jint
    })
}

// ── Profile / contactInfo writes ──────────────────────────────────────

/// Create (`doCreate == true`) or update the DashPay profile for
/// `identityId`, signing with `signer_handle`. `avatarBytes` is the raw
/// image — Rust computes the SHA-256 hash + perceptual fingerprint.
/// Broadcasts a real document state transition (blocking, network).
/// Returns the resulting profile as JSON (same shape as the readers).
///
/// Each payment address (`core`, `platform`, `shielded`) rides as an
/// action and its bytes, marshalled into a `PaymentAddressUpdateFFI` for
/// `platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result`:
/// 0 keeps the published value, 1 sets it to the bytes, 2 removes it. The
/// wallet checks the action and the bytes of every set; this only copies
/// them.
///
/// Exported under its own name rather than the earlier
/// `createOrUpdateProfile`: JNI resolves a short name without its signature,
/// so a stale native library paired with this Kotlin fails to link instead
/// of reading the wrong arguments.
///
/// Calls
/// `platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result`:
/// `waitResultOut` is null, or a `String?[1]` that receives the write's evidence JSON on success
/// (`wait_result.rs`). Renamed from `createOrUpdateProfileWithAddresses` when the evidence slot was
/// added, so a stale native library fails with `UnsatisfiedLinkError` instead of receiving
/// mismatched arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_createOrUpdateProfileWithAddressesV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    display_name: JString,
    public_message: JString,
    avatar_url: JString,
    avatar_bytes: JByteArray,
    core_address_action: jint,
    core_address_bytes: JByteArray,
    platform_address_action: jint,
    platform_address_bytes: JByteArray,
    shielded_address_action: jint,
    shielded_address_bytes: JByteArray,
    do_create: jboolean,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Ok(core_bytes) = read_opt_bytes(env, &core_address_bytes, "coreAddressBytes") else {
            return ptr::null_mut();
        };
        let Ok(platform_bytes) =
            read_opt_bytes(env, &platform_address_bytes, "platformAddressBytes")
        else {
            return ptr::null_mut();
        };
        let Ok(shielded_bytes) =
            read_opt_bytes(env, &shielded_address_bytes, "shieldedAddressBytes")
        else {
            return ptr::null_mut();
        };
        let core_update = address_update(core_address_action, core_bytes.as_deref());
        let platform_update = address_update(platform_address_action, platform_bytes.as_deref());
        let shielded_update = address_update(shielded_address_action, shielded_bytes.as_deref());
        let Ok(display) = opt_jstring_to_cstring(env, "displayName", &display_name) else {
            return ptr::null_mut();
        };
        let Ok(message) = opt_jstring_to_cstring(env, "publicMessage", &public_message) else {
            return ptr::null_mut();
        };
        let Ok(url) = opt_jstring_to_cstring(env, "avatarUrl", &avatar_url) else {
            return ptr::null_mut();
        };
        let avatar: Option<Vec<u8>> = if avatar_bytes.is_null() {
            None
        } else {
            match env.convert_byte_array(&avatar_bytes) {
                Ok(bytes) => Some(bytes),
                Err(e) => {
                    throw_sdk_exception(env, 1, &format!("avatarBytes is not readable: {e}"));
                    return ptr::null_mut();
                }
            }
        };

        let mut profile = DashPayProfileFFI::empty();
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result(
                wallet_handle as Handle,
                id.as_ptr(),
                display.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                message.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                url.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                avatar.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
                avatar.as_ref().map_or(0, |v| v.len()),
                &core_update,
                &platform_update,
                &shielded_update,
                do_create != 0,
                signer_handle as *mut SignerHandle,
                &mut profile as *mut DashPayProfileFFI,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            // The FFI zero-initializes out_profile before fallible work,
            // so nothing was allocated on the error path.
            return ptr::null_mut();
        }
        let json = profile_to_json(&profile);
        unsafe {
            platform_wallet_ffi::dashpay_profile_ffi_free(&mut profile as *mut DashPayProfileFFI)
        };
        let written = paid_jstring(env, &json);
        evidence.deliver(env, &wait_result_out);
        written
    })
}

/// One payment address update for the profile write. `bytes` borrows the
/// copied Java array, which outlives the FFI call. A null `bytes` is passed
/// as a null pointer, so a set without bytes reaches the wallet's own
/// refusal rather than being decided here.
fn address_update(action: jint, bytes: Option<&[u8]>) -> PaymentAddressUpdateFFI {
    PaymentAddressUpdateFFI {
        action: action as u32,
        bytes: bytes.map_or(ptr::null(), <[u8]>::as_ptr),
        len: bytes.map_or(0, <[u8]>::len),
    }
}

/// Set the owner-private contactInfo (alias / note / displayHidden) for
/// `(identityId, contactId)`. On success local state updated; a refusal
/// before the document to write is known (code 129, saved details the
/// wallet cannot read in full) changes nothing locally. The encrypted
/// on-chain publish is gated by DIP-15 (needs ≥ 2 established contacts)
/// and by the wallet's signing capability. Returns the
/// `CONTACT_INFO_*` outcome discriminant: 0 published, 1 deferred until
/// two contacts, 2 skipped (watch-only). Blocking when it publishes.
///
/// Calls `platform_wallet_set_dashpay_contact_info_with_signer_with_wait_result`: `waitResultOut`
/// is null, or a `String?[1]` that receives the write's evidence JSON on success
/// (`wait_result.rs`). Renamed from `setContactInfo` when the evidence slot was added, so a stale
/// native library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_setContactInfoV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    contact_id: JByteArray,
    alias: JString,
    note: JString,
    display_hidden: jboolean,
    signer_handle: jlong,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jint {
    guard(&mut env, -1, |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return -1;
        };
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return -1;
        };
        let Some(contact) = read_id32(env, &contact_id, "contactId") else {
            return -1;
        };
        let Ok(alias_c) = opt_jstring_to_cstring(env, "alias", &alias) else {
            return -1;
        };
        let Ok(note_c) = opt_jstring_to_cstring(env, "note", &note) else {
            return -1;
        };

        let mut outcome: u8 = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::contact_info::platform_wallet_set_dashpay_contact_info_with_signer_with_wait_result(
                wallet_handle as Handle,
                id.as_ptr(),
                contact.as_ptr(),
                alias_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                note_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                display_hidden != 0,
                signer_handle as *mut SignerHandle,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut outcome as *mut u8,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return -1;
        }
        evidence.deliver(env, &wait_result_out);
        outcome as jint
    })
}

/// Convert a nullable JString into an owned CString, distinguishing a
/// genuine Kotlin `null` (`Ok(None)` — the caller's "field absent / clear"
/// contract) from a conversion failure (`Err(())`).
///
/// A non-null string that fails to read, or that contains an interior NUL,
/// throws a `DashSDKException` and returns `Err(())` so the caller aborts
/// BEFORE the C boundary. This is deliberate: several contact/profile
/// exports treat a null field as "clear it", so silently coercing
/// pathological non-null input into a null pointer would wipe (contact
/// info) or drop (profile merge) existing metadata instead of failing the
/// write. `field` names the argument in the thrown message.
pub(crate) fn opt_jstring_to_cstring(
    env: &mut JNIEnv,
    field: &str,
    s: &JString,
) -> Result<Option<std::ffi::CString>, ()> {
    if s.is_null() {
        return Ok(None);
    }
    match read_jcstring(env, s) {
        Ok(value) => Ok(Some(value)),
        Err(JCStringError::InteriorNul) => {
            throw_sdk_exception(env, 1, &format!("{field} must not contain a NUL character"));
            Err(())
        }
        Err(e) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} {e}"));
            Err(())
        }
    }
}

// ── DIP-15 auto-accept QR ─────────────────────────────────────────────

/// Build the owner's DIP-15 auto-accept QR payload
/// (`dash:?du=…&dapk=…`) for `identityId`, keying the proof through
/// `core_signer_handle` (bridges `platform_wallet_build_auto_accept_qr`).
/// `username` is the owner's DPNS name embedded in the URI and is required:
/// `platform_wallet_build_auto_accept_qr` rejects a null string, so callers
/// pass `""` for a nameless identity (the Kotlin `username: String` enforces
/// this). The null-tolerant marshalling below is a defensive backstop.
/// Returns the URI string; the Rust-owned C string is freed here.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_buildAutoAcceptQr(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    username: JString,
    core_signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Ok(username_c) = opt_jstring_to_cstring(env, "username", &username) else {
            return ptr::null_mut();
        };
        let mut uri: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_build_auto_accept_qr(
                wallet_handle as Handle,
                id.as_ptr(),
                username_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut uri as *mut *mut c_char,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let value = unsafe { opt_cstr(uri) }.unwrap_or_default();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(uri) };
        new_jstring(env, value)
    })
}

/// A shown contact code as [`Java_org_dashfoundation_dashsdk_ffi_DashpayNative_showContactCode`]
/// returns it: `u8 kind` (`CONTACT_CODE_KIND_*`), `u8 recorded` (0 or 1), `u32 validUntil`
/// big-endian in Unix seconds, then the code's text in UTF-8.
fn shown_code_blob(kind: u8, recorded: bool, valid_until: u32, code: &str) -> Vec<u8> {
    let mut blob = vec![kind, u8::from(recorded)];
    blob.extend_from_slice(&valid_until.to_be_bytes());
    blob.extend_from_slice(code.as_bytes());
    blob
}

/// The contact code `identityId` shows to be added as a contact (bridges
/// `platform_wallet_show_contact_code`), as [`shown_code_blob`] lays it out.
/// `username` is as for `buildAutoAcceptQr`. Blocking (network). Null with an
/// exception pending.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_showContactCode(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
    username: JString,
    core_signer_handle: jlong,
) -> jbyteArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let Ok(username) = opt_jstring_to_cstring(env, "username", &username) else {
            return ptr::null_mut();
        };
        let mut shown = platform_wallet_ffi::ShownContactCodeFFI::empty();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_show_contact_code(
                wallet_handle as Handle,
                id.as_ptr(),
                username.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut shown,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let code = unsafe { opt_cstr(shown.code) }.unwrap_or_default();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(shown.code) };
        let blob = shown_code_blob(shown.kind, shown.recorded, shown.valid_until, &code);
        env.byte_array_from_slice(&blob)
            .map(|array| array.into_raw())
            .unwrap_or(ptr::null_mut())
    })
}

/// The username the scanned contact code `code` names (bridges
/// `platform_wallet_contact_code_username`): it signs, sends and looks up
/// nothing. Throws for a text that is no contact code.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_contactCodeUsername(
    mut env: JNIEnv,
    _class: JClass,
    code: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let code = match opt_jstring_to_cstring(env, "code", &code) {
            Ok(Some(code)) => code,
            Ok(None) => {
                throw_sdk_exception(env, 1, "code must not be null");
                return ptr::null_mut();
            }
            Err(()) => return ptr::null_mut(),
        };
        let mut username: *mut std::os::raw::c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_contact_code_username(code.as_ptr(), &mut username)
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let value = unsafe { opt_cstr(username) }.unwrap_or_default();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(username) };
        new_jstring(env, value)
    })
}

/// Which kind of contact request the scanned contact code `code` holds a key for,
/// as one of the C interface's `CONTACT_CODE_KIND_*` numbers (bridges
/// `platform_wallet_contact_code_kind`). Throws for a text that is no contact
/// code. 0 with an exception pending.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_contactCodeKind(
    mut env: JNIEnv,
    _class: JClass,
    code: JString,
) -> jint {
    guard(&mut env, 0, |env| {
        let code = match opt_jstring_to_cstring(env, "code", &code) {
            Ok(Some(code)) => code,
            Ok(None) => {
                throw_sdk_exception(env, 1, "code must not be null");
                return 0;
            }
            Err(()) => return 0,
        };
        let mut kind = 0u8;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_contact_code_kind(code.as_ptr(), &mut kind)
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        jint::from(kind)
    })
}

/// Scan-to-send: read the contact code `uri` and send a public contact
/// request to its owner from `senderIdentityId` (bridges
/// `platform_wallet_send_contact_request_from_qr_with_wait_result`). Whether it carries a proof
/// that it came from the code is
/// `TokensNative.contactRequestHasContactCodeProof`. Blocking (network).
/// Takes `intent` and returns its longs as `TokensNative.sendContactRequestV2`
/// does.
///
/// Calls `platform_wallet_send_contact_request_from_qr_with_wait_result`: `waitResultOut` is null,
/// or a `String?[1]` that receives the write's evidence JSON on success (`wait_result.rs`). Renamed
/// from `sendContactRequestFromQr` when the evidence slot was added, so a stale native library
/// fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_sendContactRequestFromQrV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    sender_identity_id: JByteArray,
    uri: JString,
    intent: jint,
    leave_out_shielded_address: jboolean,
    signer_handle: jlong,
    core_signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let Some(id) = read_id32(env, &sender_identity_id, "senderIdentityId") else {
            return ptr::null_mut();
        };
        let uri_c = match opt_jstring_to_cstring(env, "uri", &uri) {
            Ok(Some(c)) => c,
            Ok(None) => {
                throw_sdk_exception(env, 1, "uri must not be null");
                return ptr::null_mut();
            }
            Err(()) => return ptr::null_mut(),
        };
        // Which numbers are an intent is the C interface's to say
        let Some(intent) = jint_u8(env, intent, "intent") else {
            return ptr::null_mut();
        };
        let mut request_handle: Handle = 0;
        let mut outcome = 0u8;
        let mut missing = MissingShieldedAddressFFI::default();
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_send_contact_request_from_qr_with_wait_result(
                wallet_handle as Handle,
                id.as_ptr(),
                uri_c.as_ptr(),
                intent,
                leave_out_shielded_address == JNI_TRUE,
                signer_handle as *mut SignerHandle,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut request_handle,
                &mut outcome,
                &mut missing,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let sent = hand_back_sent_request(
            env,
            &older_contact_send_longs(request_handle, outcome, missing),
        );
        evidence.deliver(env, &wait_result_out);
        sent
    })
}

// ── DIP-13 invitations ────────────────────────────────────────────────
//
// The `uri` argument on parse/claim and the string returned by create ARE
// the bearer credential (the voucher WIF rides inside). Neither may ever be
// interpolated into a thrown exception message, log line, or debug output —
// error text names the argument, never its value.

/// Rust-enforced cap on the amount an invitation voucher may lock, in
/// duffs (bridges `platform_wallet_invitation_max_duffs`). Clients read
/// the bound through this getter to pre-validate and label the amount
/// field — a client-side copy diverges the moment the constant moves.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_invitationMaxDuffs(
    _env: JNIEnv,
    _class: JClass,
) -> jlong {
    platform_wallet_ffi::platform_wallet_invitation_max_duffs() as jlong
}

/// Fixed floor under every invitation voucher, in duffs (bridges
/// `platform_wallet_invitation_min_duffs`). Not the minimum a new voucher
/// needs, which depends on the network: that is `invitationMinimumDuffs`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_invitationMinDuffs(
    _env: JNIEnv,
    _class: JClass,
) -> jlong {
    platform_wallet_ffi::platform_wallet_invitation_min_duffs() as jlong
}

/// The smallest amount, in duffs, `createInvitation` funds a voucher with from this wallet, for
/// a screen to show and check first: thin marshaler over
/// `platform_wallet_invitation_minimum_duffs`. Blocks on the network. Throws `DashSDKException`
/// with the platform-wallet code offset by 1000 on a failure.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_invitationMinimumDuffs(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
) -> jlong {
    guard(&mut env, 0, |env| {
        let mut duffs: u64 = 0;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_invitation_minimum_duffs(
                wallet_handle as Handle,
                &mut duffs,
            )
        };
        if take_pwffi_error(env, result) {
            return 0;
        }
        match jlong::try_from(duffs) {
            Ok(duffs) => duffs,
            Err(_) => {
                throw_sdk_exception(env, 99, "the invitation minimum does not fit a Long");
                0
            }
        }
    })
}

/// Decode a `dashpay://invite` link into a read-only preview (bridges
/// `platform_wallet_parse_invitation` — no wallet handle, no network, no
/// side effects). Returns a compact JSON object:
/// `structurallyValid`, `isInstant`, `hasInviter`, `inviterUsername`
/// (string or null), plus `amountDuffs` / `expiryUnix`, which the legacy
/// link never carries (always 0 — the amount resolves at claim time). A
/// malformed link yields `structurallyValid: false`, not an exception.
///
/// Gate contact features on a non-null `inviterUsername`, not on
/// `hasInviter`: a metadata-only link (display-name/avatar without `du`)
/// sets the flag with a null username.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_parseInvitation(
    mut env: JNIEnv,
    _class: JClass,
    uri: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let uri_c = match opt_jstring_to_cstring(env, "uri", &uri) {
            Ok(Some(c)) => c,
            Ok(None) => {
                throw_sdk_exception(env, 1, "uri must not be null");
                return ptr::null_mut();
            }
            Err(()) => return ptr::null_mut(),
        };
        let mut preview = InvitationPreviewFFI {
            structurally_valid: false,
            is_instant: false,
            has_inviter: false,
            inviter_id: [0u8; 32],
            inviter_username: ptr::null_mut(),
            amount_duffs: 0,
            expiry_unix: 0,
            inviter_display_name: ptr::null_mut(),
            inviter_avatar_url: ptr::null_mut(),
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_parse_invitation(uri_c.as_ptr(), &mut preview)
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let username = unsafe { opt_cstr(preview.inviter_username) };
        unsafe { platform_wallet_ffi::platform_wallet_string_free(preview.inviter_username) };
        // Not surfaced to Kotlin yet, but owned by us once the parse returns.
        unsafe { platform_wallet_ffi::platform_wallet_string_free(preview.inviter_display_name) };
        unsafe { platform_wallet_ffi::platform_wallet_string_free(preview.inviter_avatar_url) };
        let username_json = username
            .as_deref()
            .map(json_string)
            .unwrap_or_else(|| "null".to_string());
        let json = format!(
            "{{\"structurallyValid\":{},\"isInstant\":{},\"hasInviter\":{},\
             \"inviterUsername\":{},\"amountDuffs\":{},\"expiryUnix\":{}}}",
            preview.structurally_valid,
            preview.is_instant,
            preview.has_inviter,
            username_json,
            preview.amount_duffs,
            preview.expiry_unix,
        );
        new_jstring(env, json)
    })
}

/// What an invitation holds and whether it was claimed, without claiming it (bridges
/// `platform_wallet_invitation_claim_status_for_identity`). Blocks on the network. Returns a
/// compact JSON object: `prospectiveIdentityId` (lower-hex 32 bytes), `amountDuffs`,
/// `isInstant`, `isChainLocked`, `alreadyClaimed`, `claimedByThisWallet` (true, false, or null
/// when unknown). The `uri` is a bearer credential: never logged or echoed in an error.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_invitationClaimStatusForThisWallet(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    uri: JString,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let uri_c = match opt_jstring_to_cstring(env, "uri", &uri) {
            Ok(Some(c)) => c,
            Ok(None) => {
                throw_sdk_exception(env, 1, "uri must not be null");
                return ptr::null_mut();
            }
            Err(()) => return ptr::null_mut(),
        };
        let mut status = InvitationClaimStatusFFI {
            prospective_identity_id: [0u8; 32],
            amount_duffs: 0,
            is_instant: false,
            is_chain_locked: false,
            already_claimed: false,
            claimed_by_this_wallet: INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_invitation_claim_status_for_identity(
                wallet_handle as Handle,
                uri_c.as_ptr(),
                &mut status,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        new_jstring(env, claim_status_json(&status))
    })
}

fn amount_check_json(estimated_duffs: u64, may_be_too_small: bool) -> String {
    format!("{{\"estimatedDuffs\":{estimated_duffs},\"mayBeTooSmall\":{may_be_too_small}}}")
}

fn claim_status_json(status: &InvitationClaimStatusFFI) -> String {
    let claimed_by_this_wallet = match status.claimed_by_this_wallet {
        INVITATION_CLAIMED_BY_THIS_WALLET_NO => "false",
        INVITATION_CLAIMED_BY_THIS_WALLET_YES => "true",
        _ => "null",
    };
    format!(
        "{{\"prospectiveIdentityId\":\"{}\",\"amountDuffs\":{},\"isInstant\":{},\
         \"isChainLocked\":{},\"alreadyClaimed\":{},\"claimedByThisWallet\":{}}}",
        hex32(&status.prospective_identity_id),
        status.amount_duffs,
        status.is_instant,
        status.is_chain_locked,
        status.already_claimed,
        claimed_by_this_wallet,
    )
}

/// Whether an invitation holding `amount_duffs` looks large enough to claim now (bridges
/// `platform_wallet_invitation_amount_check`): advice for a screen, never a reason to refuse the
/// claim. Blocks on the network. Returns a compact JSON object: `estimatedDuffs`,
/// `mayBeTooSmall`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_invitationAmountCheck(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    amount_duffs: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Ok(amount_duffs) = u64::try_from(amount_duffs) else {
            throw_sdk_exception(env, 1, "amountDuffs must not be negative");
            return ptr::null_mut();
        };
        let mut estimated_duffs: u64 = 0;
        let mut may_be_too_small = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_invitation_amount_check(
                wallet_handle as Handle,
                amount_duffs,
                &mut estimated_duffs,
                &mut may_be_too_small,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        new_jstring(env, amount_check_json(estimated_duffs, may_be_too_small))
    })
}

/// Create a DashPay invitation voucher and return the shareable
/// `dashpay://invite` link (bridges `platform_wallet_create_invitation`).
/// Blocking (builds + broadcasts an L1 asset lock and waits for its
/// InstantSend proof). The invitation row lands in Room via the
/// `onPersistInvitationUpsert` persistence callback before this returns —
/// the funding outpoint out-param is deliberately ignored, as on iOS.
///
/// `inviterIdentityId` null ⇒ a pure funding voucher; non-null (32 bytes)
/// opts into the contact-bootstrap and then requires a non-null
/// `inviterUsername` (the link carries only the username; the invitee
/// resolves the id via DPNS).
///
/// **The returned string embeds the plaintext one-time voucher key.**
/// Callers must never log or persist it.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_createInvitation(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    amount_duffs: jlong,
    funding_account_index: jint,
    inviter_identity_id: JByteArray,
    inviter_username: JString,
    now_unix: jlong,
    core_signer_handle: jlong,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        if amount_duffs <= 0 {
            throw_sdk_exception(env, 1, "amountDuffs must be positive");
            return ptr::null_mut();
        }
        if funding_account_index < 0 {
            throw_sdk_exception(env, 1, "fundingAccountIndex must be non-negative");
            return ptr::null_mut();
        }
        if !(1..=jlong::from(u32::MAX)).contains(&now_unix) {
            throw_sdk_exception(env, 1, "nowUnix must be a valid unix timestamp");
            return ptr::null_mut();
        }
        if core_signer_handle == 0 {
            throw_sdk_exception(env, 1, "coreSignerHandle must be non-zero");
            return ptr::null_mut();
        }
        let inviter_id = if inviter_identity_id.is_null() {
            None
        } else {
            let Some(id) = read_id32(env, &inviter_identity_id, "inviterIdentityId") else {
                return ptr::null_mut();
            };
            Some(id)
        };
        let username_c = match opt_jstring_to_cstring(env, "inviterUsername", &inviter_username) {
            Ok(c) => c,
            Err(()) => return ptr::null_mut(),
        };
        if inviter_id.is_some() && username_c.is_none() {
            throw_sdk_exception(
                env,
                1,
                "inviterUsername is required when inviterIdentityId is set",
            );
            return ptr::null_mut();
        }

        let mut uri: *mut c_char = ptr::null_mut();
        // Caller-owned POD out-param; the persistence callback records the
        // row, so the outpoint is not surfaced to Kotlin (iOS discards it
        // the same way).
        let mut outpoint = OutPointFFI {
            txid: [0u8; 32],
            vout: 0,
        };
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_create_invitation(
                wallet_handle as Handle,
                amount_duffs as u64,
                funding_account_index as u32,
                inviter_id.as_ref().map_or(ptr::null(), |id| id.as_ptr()),
                username_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
                now_unix as u32,
                core_signer_handle as *mut MnemonicResolverHandle,
                &mut uri as *mut *mut c_char,
                &mut outpoint,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let value = unsafe { opt_cstr(uri) };
        unsafe { platform_wallet_ffi::platform_wallet_string_free(uri) };
        let Some(value) = value else {
            // Success with no link is a broken invariant, not an empty
            // result: the funded voucher is recorded (persistence callback)
            // and reclaimable from the Sent list, but there is nothing to
            // share — fail loudly instead of returning "". Only the wallet
            // knows whether the voucher's lock is still resumable, and this
            // binding cannot ask it: the wallet's class for a payment whose
            // result could not be handed back (`MaybeSent`, not retryable),
            // never a held lock (← Swift `createInvitation`).
            let failure = PlatformWalletFFIResult::handback_failure(
                PlatformWalletFFIResultCode::ErrorNullPointer,
                "create succeeded but returned no link; the voucher is recorded and reclaimable",
            );
            throw_pwffi_result(env, &failure);
            return ptr::null_mut();
        };
        paid_jstring(env, &value)
    })
}

/// Claim a `dashpay://invite` link: register a NEW identity for the invitee
/// funded by the imported voucher (bridges
/// `platform_wallet_claim_invitation_with_wait_result`). Blocking (refetches the funding tx
/// and waits for the Platform response). The caller has already derived +
/// persisted the identity keys and built the rich registration rows
/// (`RegistrationKeys` + `IdentityPubkeyCodec`); `pubkeysBlob` is the same
/// layout `registerIdentityWithFunding` takes. No core signer: the
/// asset-lock's outer signature uses the link's raw voucher key.
///
/// Returns an `IdentityRegistrationNativeResult` (identity id + managed
/// handle), the `resumeIdentityWithExistingAssetLock` convention; the
/// handle is transferred only after the result object is constructed.
///
/// Calls `platform_wallet_claim_invitation_with_wait_result`: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success (`wait_result.rs`). Renamed from
/// `claimInvitation` when the evidence slot was added, so a stale native library fails with
/// `UnsatisfiedLinkError` instead of receiving mismatched arguments.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_claimInvitationV2(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    uri: JString,
    identity_index: jint,
    pubkeys_blob: JByteArray,
    signer_handle: jlong,
    now_unix: jlong,
    wait_result_out: JObjectArray,
) -> jobject {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        let uri_c = match opt_jstring_to_cstring(env, "uri", &uri) {
            Ok(Some(c)) => c,
            Ok(None) => {
                throw_sdk_exception(env, 1, "uri must not be null");
                return ptr::null_mut();
            }
            Err(()) => return ptr::null_mut(),
        };
        if identity_index < 0 {
            throw_sdk_exception(env, 1, "identityIndex must be non-negative");
            return ptr::null_mut();
        }
        if signer_handle == 0 {
            throw_sdk_exception(env, 1, "signerHandle must be non-zero");
            return ptr::null_mut();
        }
        // Same clock guard as createInvitation — the shared C API takes a
        // u32; a negative or overflowing value must never wrap silently
        // (the FFI itself ignores the claim timestamp, but the two
        // invitation entry points stay consistent).
        if !(1..=jlong::from(u32::MAX)).contains(&now_unix) {
            throw_sdk_exception(env, 1, "nowUnix must be a valid unix timestamp");
            return ptr::null_mut();
        }
        let Some(decoded) = decode_registration_pubkeys_blob(env, &pubkeys_blob) else {
            return ptr::null_mut();
        };
        let ffi_rows: Vec<IdentityPubkeyFFI> = decoded.iter().map(|row| row.to_ffi()).collect();

        let mut out_id = [0u8; 32];
        let mut out_managed: Handle = 0;
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_claim_invitation_with_wait_result(
                wallet_handle as Handle,
                uri_c.as_ptr(),
                identity_index as u32,
                ffi_rows.as_ptr(),
                ffi_rows.len(),
                signer_handle as *mut SignerHandle,
                now_unix as u32,
                &mut out_id,
                &mut out_managed,
                evidence.slot(wanted),
            )
        };
        let mut managed_guard = ManagedIdentityHandleGuard(out_managed);
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }

        let identity_id = match env.byte_array_from_slice(&out_id) {
            Ok(value) => value,
            Err(_) => {
                // The invitation is claimed: a handback failure.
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

// ── DashPay private contact requests (protocol version 15) ────────────
//
// Mirrors Swift's `PrivateContactRequests.swift`: the store sync is a
// wallet-handle call (`ManagedPlatformWallet.syncPrivateContactRequests`);
// the send and the private-reply accept are manager-handle shielded spends
// (`PlatformWalletManager.sendPrivateContactRequest` /
// `acceptPrivateContactRequest`), gated like the other shielded spends. The
// accept that replies the way a request came
// (`acceptContactRequestReplyingInKind`) is exported in every build.

/// The longs [`Java_org_dashfoundation_dashsdk_ffi_DashpayNative_syncPrivateContactRequests`]
/// returns, in the order `Dashpay.syncPrivateContactRequests` reads them:
/// the requests the pass ingested, the store pages read, the entries
/// refused, the identities whose ingest did not reach disk, the store
/// position the pass stopped at, and whether it read to the store's last
/// entry (1) or not (0).
fn private_contact_sync_longs(requests: usize, report: &PrivateContactSyncReportFFI) -> [i64; 6] {
    [
        i64::try_from(requests).unwrap_or(i64::MAX),
        i64::from(report.pages_read),
        i64::from(report.rejected_count),
        i64::from(report.unpersisted_identity_count),
        i64::try_from(report.next_position).unwrap_or(i64::MAX),
        i64::from(report.complete),
    ]
}

/// Destroy every `ContactRequest` handle of `array`, free its buffer, and
/// return how many handles it held. Kotlin reads ingested requests from Room
/// (the persister writes them), so the handles are not handed across.
///
/// # Safety
/// `array` must come from a platform-wallet-ffi enumerator and not yet be
/// freed.
pub(crate) unsafe fn release_contact_request_handles(
    array: &mut ContactRequestHandleArray,
) -> usize {
    let count = array.count;
    if !array.handles.is_null() && count > 0 {
        for handle in std::slice::from_raw_parts(array.handles, count) {
            let mut result = platform_wallet_ffi::contact_request_destroy(*handle);
            platform_wallet_ffi_result_free(&mut result);
        }
    }
    platform_wallet_ffi::platform_wallet_contact_request_handle_array_free(array);
    count
}

/// Read DashPay's private contact request store for every identity of the
/// wallet, at most `maxPages` pages, and ingest what it holds for them
/// (bridges `platform_wallet_sync_private_contact_requests`). The store is
/// opened with keys derived inside `coreSignerHandle`, the manager's
/// `MnemonicResolverHandle`. Ingested requests reach Room through the
/// persister; their handles are released here. Returns the six counters of
/// [`private_contact_sync_longs`]. Blocking (network).
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_syncPrivateContactRequests(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    core_signer_handle: jlong,
    max_pages: jint,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if max_pages < 0 {
            throw_sdk_exception(env, 1, "maxPages must be non-negative");
            return ptr::null_mut();
        }
        let mut array = ContactRequestHandleArray::empty();
        let mut report = PrivateContactSyncReportFFI::default();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_sync_private_contact_requests(
                wallet_handle as Handle,
                core_signer_handle as *mut MnemonicResolverHandle,
                max_pages as u32,
                &mut array,
                &mut report,
            )
        };
        // The FFI leaves an empty array on every failure, so releasing it
        // first is safe on both paths.
        let requests = unsafe { release_contact_request_handles(&mut array) };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let longs = private_contact_sync_longs(requests, &report);
        let Ok(out) = env.new_long_array(longs.len() as i32) else {
            return ptr::null_mut();
        };
        if env.set_long_array_region(&out, 0, &longs).is_err() {
            return ptr::null_mut();
        }
        out.into_raw()
    })
}

/// A private contact read as the compact JSON object `managedIdentityPrivateContact`
/// returns: `receivedPrivately`, `sentPrivately`, and `shieldedAddress` (the
/// 43-byte Orchard address as lower hex, or `null`).
fn private_contact_json(contact: &PrivateContactFFI) -> String {
    let address = if contact.has_shielded_address {
        let hex: String = contact
            .shielded_address
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        json_string(&hex)
    } else {
        "null".to_string()
    };
    format!(
        "{{\"receivedPrivately\":{},\"sentPrivately\":{},\"shieldedAddress\":{}}}",
        contact.received_privately, contact.sent_privately, address
    )
}

/// What this identity's private contact requests with `contactId` carry off a
/// managed-identity handle (bridges `managed_identity_get_private_contact`):
/// the JSON object of [`private_contact_json`], or null when neither tracked
/// request between them came or went privately (the FFI's NotFound, benign
/// here as for `TokensNative.getIncomingContactRequest`).
/// ← Swift `ManagedIdentity.privateContact(contactId:)`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_managedIdentityPrivateContact(
    mut env: JNIEnv,
    _class: JClass,
    identity_handle: jlong,
    contact_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &contact_id, "contactId") else {
            return ptr::null_mut();
        };
        let mut contact = PrivateContactFFI {
            received_privately: false,
            sent_privately: false,
            has_shielded_address: false,
            shielded_address: [0; 43],
        };
        let mut result = unsafe {
            platform_wallet_ffi::managed_identity_get_private_contact(
                identity_handle as Handle,
                id.as_ptr(),
                &mut contact,
            )
        };
        if result.code == PlatformWalletFFIResultCode::NotFound {
            unsafe { platform_wallet_ffi_result_free(&mut result) };
            return ptr::null_mut();
        }
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        new_jstring(env, private_contact_json(&contact))
    })
}

/// Whether a contact request from `senderId`, one of the wallet's identities,
/// to `recipientId`, public or private, is held for a private one, as a send
/// decides it (bridges `platform_wallet_get_private_pair_held`): a private
/// request, one through a key exchange included, in flight, paid and not yet
/// read back, or kept by the shielded store's journal. A journal record
/// discharged since is applied first.
/// Throws on an unknown wallet or sender, returning false.
/// ← Swift `ManagedPlatformWallet.privatePairHeld(senderId:recipientId:)`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_privatePairHeld(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    sender_id: JByteArray,
    recipient_id: JByteArray,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(sender) = read_id32(env, &sender_id, "senderId") else {
            return JNI_FALSE;
        };
        let Some(recipient) = read_id32(env, &recipient_id, "recipientId") else {
            return JNI_FALSE;
        };
        let mut held = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_private_pair_held(
                wallet_handle as Handle,
                sender.as_ptr(),
                recipient.as_ptr(),
                &mut held,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if held {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// Whether a public contact request from `senderId`, one of the wallet's
/// identities, to `recipientId` was broadcast and may have been delivered,
/// with no proof settling its outcome yet (bridges
/// `platform_wallet_get_public_contact_request_unconfirmed`). While it
/// stands, the wallet refuses every contact request or acceptance to the
/// recipient with code 76; a DashPay sync settles it. Throws on an unknown
/// wallet or sender, returning false.
/// ← Swift `ManagedPlatformWallet.publicContactRequestUnconfirmed(senderId:recipientId:)`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_publicContactRequestUnconfirmed(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    sender_id: JByteArray,
    recipient_id: JByteArray,
) -> jboolean {
    guard(&mut env, JNI_FALSE, |env| {
        let Some(sender) = read_id32(env, &sender_id, "senderId") else {
            return JNI_FALSE;
        };
        let Some(recipient) = read_id32(env, &recipient_id, "recipientId") else {
            return JNI_FALSE;
        };
        let mut unconfirmed = false;
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_public_contact_request_unconfirmed(
                wallet_handle as Handle,
                sender.as_ptr(),
                recipient.as_ptr(),
                &mut unconfirmed,
            )
        };
        if take_pwffi_error(env, result) {
            return JNI_FALSE;
        }
        if unconfirmed {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}

/// `DashpayNative.privatePaymentsRestoreFailure`: why the last restoration
/// of the wallet's private payments failed, while they are not restored for
/// `identity_id` (bridges `platform_wallet_get_private_payments_restore_failure`),
/// or null when none failed. Throws on an unknown wallet or identity,
/// returning null.
/// ← Swift `ManagedPlatformWallet.privatePaymentsRestoreFailure(identityId:)`.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_privatePaymentsRestoreFailure(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
) -> jstring {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return ptr::null_mut();
        };
        let mut reason: *mut c_char = ptr::null_mut();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_private_payments_restore_failure(
                wallet_handle as Handle,
                id.as_ptr(),
                &mut reason,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        if reason.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: a non-null `reason` is the NUL-terminated string the call
        // allocated; it is read once, then released to its allocator.
        let text = unsafe { CStr::from_ptr(reason) }
            .to_string_lossy()
            .into_owned();
        unsafe { platform_wallet_ffi::platform_wallet_string_free(reason) };
        new_jstring(env, text)
    })
}

/// `DashpayNative.privateContactReadiness`: the wallet's readiness for
/// `identity_id`'s contact requests
/// (`platform_wallet_get_private_contact_readiness`) as four flags,
/// `[privatePaymentsRestored, privateStoreRead, unresolvedPrivatePayment,
/// privatePaymentsRestoreFailed]`.
/// Throws on an unknown wallet or identity, returning null.
#[no_mangle]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_privateContactReadiness(
    mut env: JNIEnv,
    _class: JClass,
    wallet_handle: jlong,
    identity_id: JByteArray,
) -> jbooleanArray {
    guard(&mut env, std::ptr::null_mut(), |env| {
        let Some(id) = read_id32(env, &identity_id, "identityId") else {
            return std::ptr::null_mut();
        };
        let mut readiness = PrivateContactReadinessFFI::default();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_get_private_contact_readiness(
                wallet_handle as Handle,
                id.as_ptr(),
                &mut readiness,
            )
        };
        if take_pwffi_error(env, result) {
            return std::ptr::null_mut();
        }
        let flags = readiness_flags(&readiness);
        let array = match env.new_boolean_array(flags.len() as i32) {
            Ok(array) => array,
            Err(_) => {
                let _ = env.exception_clear();
                throw_sdk_exception(env, 99, "allocating the readiness flags failed");
                return std::ptr::null_mut();
            }
        };
        if env.set_boolean_array_region(&array, 0, &flags).is_err() {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 99, "writing the readiness flags failed");
            return std::ptr::null_mut();
        }
        array.into_raw()
    })
}

/// The readiness flags in the order Kotlin reads them.
fn readiness_flags(readiness: &PrivateContactReadinessFFI) -> [jboolean; 4] {
    let flag = |set: bool| if set { JNI_TRUE } else { JNI_FALSE };
    [
        flag(readiness.private_payments_restored),
        flag(readiness.private_store_read),
        flag(readiness.unresolved_private_payment),
        flag(readiness.private_payments_restore_failed),
    ]
}

/// Copy an optional Java `byte[]`; JVM null is `None`. Throws and returns
/// `Err` on a JNI error. `field` names the argument in the message.
fn read_opt_bytes(env: &mut JNIEnv, arr: &JByteArray, field: &str) -> Result<Option<Vec<u8>>, ()> {
    if arr.is_null() {
        return Ok(None);
    }
    match env.convert_byte_array(arr) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(_) => {
            let _ = env.exception_clear();
            throw_sdk_exception(env, 1, &format!("{field} byte[] was invalid"));
            Err(())
        }
    }
}

/// Send a DashPay private contact request from `senderIdentityId` to
/// `recipientIdentityId`, paying for it from `account`'s shielded notes
/// (bridges `platform_wallet_manager_send_private_contact_request_with_wait_result`).
/// `resolverHandle` supplies the Orchard spend authority and the DashPay
/// keys; `signerHandle` is the identity signer (`SignerHandle`) the public
/// [`crate::tokens`] `sendContactRequestV2` takes, and signs the request.
/// `accountLabel` and `autoAcceptProof` may be null. The wallet derives the
/// Orchard address the request carries, one for this contact alone. Blocks
/// for the Halo 2 proof. Takes `intent` and returns its longs as
/// `TokensNative.sendContactRequestV2` does.
///
/// Calls `platform_wallet_manager_send_private_contact_request_with_wait_result`: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success (`wait_result.rs`). Renamed
/// from `sendPrivateContactRequest` when the evidence slot was added, so a stale native library fails with
/// `UnsatisfiedLinkError` instead of receiving mismatched arguments.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_sendPrivateContactRequestV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    sender_identity_id: JByteArray,
    recipient_identity_id: JByteArray,
    intent: jint,
    leave_out_shielded_address: jboolean,
    account_label: JString,
    auto_accept_proof: JByteArray,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        if account < 0 {
            throw_sdk_exception(env, 1, "account must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let Some(sender) = read_id32(env, &sender_identity_id, "senderIdentityId") else {
            return ptr::null_mut();
        };
        let Some(recipient) = read_id32(env, &recipient_identity_id, "recipientIdentityId") else {
            return ptr::null_mut();
        };
        // Which numbers are an intent is the C interface's to say
        let Some(intent) = jint_u8(env, intent, "intent") else {
            return ptr::null_mut();
        };
        let Ok(label) = opt_jstring_to_cstring(env, "accountLabel", &account_label) else {
            return ptr::null_mut();
        };
        let Ok(proof) = read_opt_bytes(env, &auto_accept_proof, "autoAcceptProof") else {
            return ptr::null_mut();
        };
        let (proof_ptr, proof_len) = proof
            .as_ref()
            .map_or((ptr::null(), 0), |proof| (proof.as_ptr(), proof.len()));
        let mut out_handle: Handle = 0;
        let mut outcome = 0u8;
        let mut missing = MissingShieldedAddressFFI::default();
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_send_private_contact_request_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account as u32,
                sender.as_ptr(),
                recipient.as_ptr(),
                intent,
                leave_out_shielded_address == JNI_TRUE,
                label.as_ref().map_or(ptr::null(), |label| label.as_ptr()),
                proof_ptr,
                proof_len,
                signer_handle as *mut SignerHandle,
                &mut out_handle,
                &mut outcome,
                &mut missing,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let sent =
            hand_back_sent_request(env, &older_contact_send_longs(out_handle, outcome, missing));
        evidence.deliver(env, &wait_result_out);
        sent
    })
}

/// Accept the incoming contact request `requestHandle` with a private reply,
/// paying for the reply from `account`'s shielded notes (bridges
/// `platform_wallet_manager_accept_private_contact_request_with_wait_result`). The handles
/// are as for [`Java_org_dashfoundation_dashsdk_ffi_DashpayNative_sendPrivateContactRequestV2`],
/// and the wallet derives the Orchard address the reply carries the same
/// way. Blocks for the Halo 2 proof; returns the longs of
/// [`accepted_contact_longs`], which start with the `EstablishedContact` handle
/// (destroy via `TokensNative.establishedContactDestroy`).
///
/// Calls `platform_wallet_manager_accept_private_contact_request_with_wait_result`: `waitResultOut` is null, or a
/// `String?[1]` that receives the write's evidence JSON on success (`wait_result.rs`). Renamed
/// from `acceptPrivateContactRequest` when the evidence slot was added, so a stale native library fails with
/// `UnsatisfiedLinkError` instead of receiving mismatched arguments.
#[cfg(feature = "shielded")]
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_acceptPrivateContactRequestV2(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    request_handle: jlong,
    leave_out_shielded_address: jboolean,
    signer_handle: jlong,
    wait_result_out: JObjectArray,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        let Some(wanted) = wanted_into(env, &wait_result_out) else {
            return ptr::null_mut();
        };
        if account < 0 {
            throw_sdk_exception(env, 1, "account must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut out_handle: Handle = 0;
        let mut missing = MissingShieldedAddressFFI::default();
        let mut evidence = WaitResultOut::wallet();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_accept_private_contact_request_with_wait_result(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account as u32,
                request_handle as Handle,
                leave_out_shielded_address == JNI_TRUE,
                signer_handle as *mut SignerHandle,
                &mut out_handle,
                &mut missing,
                evidence.slot(wanted),
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        let accepted =
            hand_back_accepted_contact(env, &accepted_contact_longs(out_handle, missing));
        evidence.deliver(env, &wait_result_out);
        accepted
    })
}

/// Accept the incoming contact request `requestHandle` replying the way it
/// came (bridges
/// `platform_wallet_manager_accept_contact_request_replying_in_kind`):
/// privately, paid from `account`'s shielded notes, when it came privately
/// and no reply exists yet; otherwise with a `contactRequest` document, or by
/// adopting the reply already sent. The wallet decides; this is the accept a
/// host calls. Arguments and result are as for the private accept above,
/// without its evidence slot, and a private reply carries the Orchard address
/// the wallet derives for this contact. Exported in every build: without the
/// `shielded` feature a request that needs a private reply is refused with
/// `ErrorShieldedBuildRequired`, and a public or adopted reply works as in a
/// shielded build. Calls the plain C form: Kotlin bridges an evidence form only
/// where SwiftExampleApp calls the Swift method, and it does not call the
/// accept in kind.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_org_dashfoundation_dashsdk_ffi_DashpayNative_acceptContactRequestReplyingInKind(
    mut env: JNIEnv,
    _class: JClass,
    manager_handle: jlong,
    wallet_id: JByteArray,
    resolver_handle: jlong,
    account: jint,
    request_handle: jlong,
    leave_out_shielded_address: jboolean,
    signer_handle: jlong,
) -> jlongArray {
    guard(&mut env, ptr::null_mut(), |env| {
        if account < 0 {
            throw_sdk_exception(env, 1, "account must be non-negative");
            return ptr::null_mut();
        }
        let Some(wid) = read_id32(env, &wallet_id, "walletId") else {
            return ptr::null_mut();
        };
        let mut out_handle: Handle = 0;
        let mut missing = MissingShieldedAddressFFI::default();
        let result = unsafe {
            platform_wallet_ffi::platform_wallet_manager_accept_contact_request_replying_in_kind(
                manager_handle as Handle,
                wid.as_ptr(),
                resolver_handle as *mut MnemonicResolverHandle,
                account as u32,
                request_handle as Handle,
                leave_out_shielded_address == JNI_TRUE,
                signer_handle as *mut SignerHandle,
                &mut out_handle,
                &mut missing,
            )
        };
        if take_pwffi_error(env, result) {
            return ptr::null_mut();
        }
        hand_back_accepted_contact(env, &accepted_contact_longs(out_handle, missing))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision_proposals::tests::kotlin_signature_in;

    const DASHPAY_NATIVE_KT: &str = include_str!(
        "../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/DashpayNative.kt"
    );

    /// JNI binds an export by its name alone: a Kotlin declaration whose parameters drifted would
    /// pass the wrong values at run time.
    #[test]
    fn should_declare_the_contact_code_exports_in_kotlin_as_they_are_taken() {
        let declared = |name| kotlin_signature_in(DASHPAY_NATIVE_KT, name);
        assert_eq!(
            declared("showContactCode"),
            (
                ["Long", "ByteArray", "String", "Long"]
                    .map(String::from)
                    .to_vec(),
                "ByteArray?".to_string()
            )
        );
        assert_eq!(
            declared("contactCodeKind"),
            (vec!["String".to_string()], "Int".to_string())
        );
    }

    #[test]
    fn should_declare_the_older_contact_request_sends_in_kotlin_as_they_are_taken() {
        let declared = |file, name, parameters: &[&str]| {
            assert_eq!(
                kotlin_signature_in(file, name),
                (
                    parameters.iter().map(ToString::to_string).collect(),
                    "LongArray?".to_string()
                ),
                "{name}"
            );
        };
        declared(
            include_str!(
                "../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/TokensNative.kt"
            ),
            "sendContactRequestV2",
            &[
                "Long",            // wallet_handle
                "ByteArray",       // sender_identity_id
                "ByteArray",       // recipient_identity_id
                "Int",             // intent
                "Boolean",         // leave_out_shielded_address
                "String?",         // account_label
                "ByteArray?",      // auto_accept_proof
                "Long",            // signer_handle
                "Long",            // core_signer_handle
                "Array<String?>?", // wait_result_out
            ],
        );
        declared(
            DASHPAY_NATIVE_KT,
            "sendContactRequestFromQrV2",
            &[
                "Long",            // wallet_handle
                "ByteArray",       // sender_identity_id
                "String",          // uri
                "Int",             // intent
                "Boolean",         // leave_out_shielded_address
                "Long",            // signer_handle
                "Long",            // core_signer_handle
                "Array<String?>?", // wait_result_out
            ],
        );
        declared(
            DASHPAY_NATIVE_KT,
            "sendPrivateContactRequestV2",
            &[
                "Long",            // manager_handle
                "ByteArray",       // wallet_id
                "Long",            // resolver_handle
                "Int",             // account
                "ByteArray",       // sender_identity_id
                "ByteArray",       // recipient_identity_id
                "Int",             // intent
                "Boolean",         // leave_out_shielded_address
                "String?",         // account_label
                "ByteArray?",      // auto_accept_proof
                "Long",            // signer_handle
                "Array<String?>?", // wait_result_out
            ],
        );
    }

    /// The contact info write, the profile write and the invitation claim, renamed when they took
    /// the evidence slot: their Kotlin declarations as the exports take them.
    #[test]
    fn should_declare_the_dashpay_document_writes_with_the_evidence_slot() {
        for (name, parameters, returns) in [
            (
                "setContactInfoV2",
                &[
                    "Long",            // wallet_handle
                    "ByteArray",       // identity_id
                    "ByteArray",       // contact_id
                    "String?",         // alias
                    "String?",         // note
                    "Boolean",         // display_hidden
                    "Long",            // signer_handle
                    "Long",            // core_signer_handle
                    "Array<String?>?", // wait_result_out
                ][..],
                "Int",
            ),
            (
                "createOrUpdateProfileWithAddressesV2",
                &[
                    "Long",            // wallet_handle
                    "ByteArray",       // identity_id
                    "String?",         // display_name
                    "String?",         // public_message
                    "String?",         // avatar_url
                    "ByteArray?",      // avatar_bytes
                    "Int",             // core_address_action
                    "ByteArray?",      // core_address_bytes
                    "Int",             // platform_address_action
                    "ByteArray?",      // platform_address_bytes
                    "Int",             // shielded_address_action
                    "ByteArray?",      // shielded_address_bytes
                    "Boolean",         // do_create
                    "Long",            // signer_handle
                    "Array<String?>?", // wait_result_out
                ][..],
                "String?",
            ),
            (
                "claimInvitationV2",
                &[
                    "Long",            // wallet_handle
                    "String",          // uri
                    "Int",             // identity_index
                    "ByteArray",       // pubkeys_blob
                    "Long",            // signer_handle
                    "Long",            // now_unix
                    "Array<String?>?", // wait_result_out
                ][..],
                "IdentityRegistrationNativeResult",
            ),
        ] {
            assert_eq!(
                kotlin_signature_in(DASHPAY_NATIVE_KT, name),
                (
                    parameters.iter().map(ToString::to_string).collect(),
                    returns.to_string()
                ),
                "{name}"
            );
        }
    }

    /// The accepts gave a bare handle before: a Kotlin declaration that still reads one would take the
    /// array's address for it.
    #[test]
    fn should_declare_the_older_contact_request_accepts_in_kotlin_as_they_are_taken() {
        let declared = |file, name, parameters: &[&str]| {
            assert_eq!(
                kotlin_signature_in(file, name),
                (
                    parameters.iter().map(ToString::to_string).collect(),
                    "LongArray?".to_string()
                ),
                "{name}"
            );
        };
        declared(
            include_str!(
                "../../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/TokensNative.kt"
            ),
            "acceptContactRequestV2",
            &[
                "Long",            // wallet_handle
                "Long",            // request_handle
                "Boolean",         // leave_out_shielded_address
                "Long",            // signer_handle
                "Long",            // core_signer_handle
                "Array<String?>?", // wait_result_out
            ],
        );
        let private_accept = [
            "Long",      // manager_handle
            "ByteArray", // wallet_id
            "Long",      // resolver_handle
            "Int",       // account
            "Long",      // request_handle
            "Boolean",   // leave_out_shielded_address
            "Long",      // signer_handle
        ];
        declared(
            DASHPAY_NATIVE_KT,
            "acceptPrivateContactRequestV2",
            &[&private_accept[..], &["Array<String?>?"]].concat(), // wait_result_out last
        );
        // Waits on the bridging rule (no SwiftExampleApp caller): its descriptor is unchanged.
        declared(
            DASHPAY_NATIVE_KT,
            "acceptContactRequestReplyingInKind",
            &private_accept,
        );
    }

    /// Kotlin reads the code from the seventh byte on.
    #[test]
    fn should_lay_out_a_shown_contact_code_as_kotlin_reads_it() {
        assert_eq!(
            shown_code_blob(2, true, 0x6B2F_0380, "dash:?du=a"),
            [&[2, 1, 0x6B, 0x2F, 0x03, 0x80][..], b"dash:?du=a"].concat()
        );
        assert_eq!(shown_code_blob(1, false, 1, ""), [1, 0, 0, 0, 0, 1]);
    }

    // The natives above need a JVM; the counter layout Kotlin decodes and the
    // handle release are pure and are pinned here.

    /// A real `ContactRequest` handle, registered through platform-wallet-ffi's
    /// `contact_request_create` as the FFI's own enumerators register theirs.
    fn registered_request(sender_byte: u8) -> Handle {
        let sender = [sender_byte; 32];
        let recipient = [0xB0; 32];
        let encrypted_public_key = [0x33; 96];
        let mut handle: Handle = 0;
        let mut result = unsafe {
            platform_wallet_ffi::contact_request_create(
                sender.as_ptr(),
                recipient.as_ptr(),
                1,
                2,
                7,
                encrypted_public_key.as_ptr(),
                encrypted_public_key.len(),
                100,
                1_700_000_000_000,
                &mut handle,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        assert_ne!(handle, 0);
        handle
    }

    /// The sender id a getter reads off `handle`, or the code it refuses with.
    fn sender_id_of(handle: Handle) -> Result<[u8; 32], PlatformWalletFFIResultCode> {
        let mut sender = [0u8; 32];
        let mut result = unsafe {
            platform_wallet_ffi::contact_request_get_sender_id(handle, sender.as_mut_ptr())
        };
        let code = result.code;
        unsafe { platform_wallet_ffi_result_free(&mut result) };
        if code == PlatformWalletFFIResultCode::Success {
            Ok(sender)
        } else {
            Err(code)
        }
    }

    /// The JSON Kotlin's `InvitationAmountCheck` decodes.
    #[test]
    fn should_render_an_invitation_amount_check_as_json() {
        assert_eq!(
            amount_check_json(696_739, true),
            "{\"estimatedDuffs\":696739,\"mayBeTooSmall\":true}"
        );
        assert_eq!(
            amount_check_json(300_000, false),
            "{\"estimatedDuffs\":300000,\"mayBeTooSmall\":false}"
        );
    }

    /// The JSON Kotlin's `InvitationClaimStatus` decodes; an unknown claimant is null.
    #[test]
    fn should_render_an_invitation_claim_status_as_json() {
        let json = |claimed_by_this_wallet| {
            claim_status_json(&InvitationClaimStatusFFI {
                prospective_identity_id: [7u8; 32],
                amount_duffs: 480_000,
                is_instant: true,
                is_chain_locked: false,
                already_claimed: true,
                claimed_by_this_wallet,
            })
        };
        for (claimed, text) in [
            (INVITATION_CLAIMED_BY_THIS_WALLET_NO, "false"),
            (INVITATION_CLAIMED_BY_THIS_WALLET_YES, "true"),
            (INVITATION_CLAIMED_BY_THIS_WALLET_UNKNOWN, "null"),
        ] {
            assert_eq!(
                json(claimed),
                format!(
                    "{{\"prospectiveIdentityId\":\"{}\",\"amountDuffs\":480000,\
                     \"isInstant\":true,\"isChainLocked\":false,\"alreadyClaimed\":true,\
                     \"claimedByThisWallet\":{text}}}",
                    "07".repeat(32)
                )
            );
        }
    }

    #[test]
    fn should_lay_out_the_private_sync_counters_in_the_order_kotlin_reads() {
        let report = PrivateContactSyncReportFFI {
            next_position: 41,
            pages_read: 3,
            rejected_count: 2,
            unpersisted_identity_count: 1,
            complete: true,
        };
        assert_eq!(private_contact_sync_longs(5, &report), [5, 3, 2, 1, 41, 1]);
        let incomplete = PrivateContactSyncReportFFI {
            complete: false,
            ..report
        };
        assert_eq!(private_contact_sync_longs(0, &incomplete)[5], 0);
    }

    #[test]
    fn should_lay_out_the_readiness_flags_in_the_order_kotlin_reads() {
        let readiness = PrivateContactReadinessFFI {
            private_payments_restored: true,
            private_store_read: false,
            unresolved_private_payment: true,
            private_payments_restore_failed: false,
        };
        assert_eq!(
            readiness_flags(&readiness),
            [JNI_TRUE, JNI_FALSE, JNI_TRUE, JNI_FALSE]
        );
        let failed = PrivateContactReadinessFFI {
            private_payments_restore_failed: true,
            ..PrivateContactReadinessFFI::default()
        };
        assert_eq!(
            readiness_flags(&failed),
            [JNI_FALSE, JNI_FALSE, JNI_FALSE, JNI_TRUE]
        );
        assert_eq!(
            readiness_flags(&PrivateContactReadinessFFI::default()),
            [JNI_FALSE; 4]
        );
    }

    #[test]
    fn should_saturate_a_store_position_past_the_long_range() {
        let report = PrivateContactSyncReportFFI {
            next_position: u64::MAX,
            ..Default::default()
        };
        assert_eq!(private_contact_sync_longs(0, &report)[4], i64::MAX);
    }

    #[test]
    fn should_render_a_private_contact_as_the_json_kotlin_reads() {
        let mut contact = PrivateContactFFI {
            received_privately: true,
            sent_privately: false,
            has_shielded_address: true,
            shielded_address: [0xab; 43],
        };
        assert_eq!(
            private_contact_json(&contact),
            format!(
                "{{\"receivedPrivately\":true,\"sentPrivately\":false,\"shieldedAddress\":\"{}\"}}",
                "ab".repeat(43)
            )
        );
        contact.has_shielded_address = false;
        contact.sent_privately = true;
        assert_eq!(
            private_contact_json(&contact),
            "{\"receivedPrivately\":true,\"sentPrivately\":true,\"shieldedAddress\":null}"
        );
    }

    #[test]
    fn should_release_an_empty_handle_array_as_zero_requests() {
        let mut array = ContactRequestHandleArray::empty();
        assert_eq!(unsafe { release_contact_request_handles(&mut array) }, 0);
        assert!(array.handles.is_null());
    }

    /// The sync bridge hands Kotlin no handles, so it must destroy every
    /// handle the FFI registered as well as free the array: both handles read
    /// before the release and are refused after it.
    #[test]
    fn should_destroy_every_handle_of_the_array_and_free_it() {
        let handles = [registered_request(0xA1), registered_request(0xA2)];
        assert_eq!(sender_id_of(handles[0]), Ok([0xA1; 32]));
        assert_eq!(sender_id_of(handles[1]), Ok([0xA2; 32]));

        // The `ContactRequestHandleArray` contract: a boxed slice of handles,
        // as `ContactRequestHandleArray::from_requests` allocates it.
        let boxed: Box<[Handle]> = handles.to_vec().into_boxed_slice();
        let count = boxed.len();
        let mut array = ContactRequestHandleArray {
            handles: Box::into_raw(boxed) as *mut Handle,
            count,
        };

        assert_eq!(unsafe { release_contact_request_handles(&mut array) }, 2);
        assert!(array.handles.is_null());
        assert_eq!(array.count, 0);
        for handle in handles {
            assert_eq!(
                sender_id_of(handle),
                Err(PlatformWalletFFIResultCode::NotFound),
                "a released handle reads nothing"
            );
        }
    }
}
