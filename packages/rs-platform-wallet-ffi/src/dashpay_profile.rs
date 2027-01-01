//! FFI bindings for DashPay profile read/write.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

use dpp::platform_value::string_encoding::Encoding;
use platform_wallet::{
    fetch_dashpay_profile, panicked_payment_class, DashPayProfile, PaymentAddressUpdate,
    ProfileUpdate,
};
use rs_sdk_ffi::{SignerHandle, VTableSigner};

use crate::check_ptr;
use crate::error::*;
use crate::handle::*;
use crate::identity_persistence::{fixed_address, platform_address_buffer};
use crate::private_document_create::{manager_sdk, READ_PANIC_GUIDANCE};
use crate::runtime::block_on_worker;
use crate::types::*;
use crate::wait_result::{guarded_write, keep, WritePanic};
use crate::{unwrap_option_or_return, unwrap_result_or_return};
use rs_sdk_ffi::wait_result::WaitEvidence;

/// Payment address update: action 0 keeps, 1 sets, and 2 removes the property.
/// For action 1, `bytes` must point to `len` readable bytes for the call duration.
#[repr(C)]
pub struct PaymentAddressUpdateFFI {
    pub action: u32,
    pub bytes: *const u8,
    pub len: usize,
}

/// Transport bound for a payment address crossing the ABI. The wallet checks
/// the exact per-field length; this only refuses absurd sizes before copying.
const MAX_PAYMENT_ADDRESS_BYTES: usize = 64;

unsafe fn decode_address_update(
    input: *const PaymentAddressUpdateFFI,
) -> Result<PaymentAddressUpdate, PlatformWalletFFIResult> {
    if input.is_null() {
        return Ok(PaymentAddressUpdate::Keep);
    }
    let input = &*input;
    match input.action {
        0 => Ok(PaymentAddressUpdate::Keep),
        2 => Ok(PaymentAddressUpdate::Remove),
        // The wallet validates the bytes for their field
        // (`validate_payment_address_update`); this only marshals them.
        1 if !input.bytes.is_null() && input.len <= MAX_PAYMENT_ADDRESS_BYTES => Ok(
            PaymentAddressUpdate::Set(std::slice::from_raw_parts(input.bytes, input.len).to_vec()),
        ),
        _ => Err(PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorInvalidParameter,
            "Invalid payment address update".to_string(),
        )),
    }
}

/// Flat FFI view of a [`DashPayProfile`].
#[repr(C)]
pub struct DashPayProfileFFI {
    pub display_name: *mut c_char,
    pub public_message: *mut c_char,
    pub avatar_url: *mut c_char,
    pub avatar_hash_is_some: bool,
    pub avatar_hash: [u8; 32],
    pub avatar_fingerprint_is_some: bool,
    pub avatar_fingerprint: [u8; 8],
    pub core_payment_address_is_some: bool,
    pub core_payment_address: [u8; 21],
    pub platform_payment_address_is_some: bool,
    /// How many bytes of `platform_payment_address` are the address: 21 for
    /// a P2PKH or P2SH address, 33 for a post-quantum one, 0 when absent.
    pub platform_payment_address_len: u8,
    pub platform_payment_address: [u8; 33],
    pub shielded_address_is_some: bool,
    pub shielded_address: [u8; 43],
}

impl DashPayProfileFFI {
    pub fn empty() -> Self {
        Self {
            display_name: ptr::null_mut(),
            public_message: ptr::null_mut(),
            avatar_url: ptr::null_mut(),
            avatar_hash_is_some: false,
            avatar_hash: [0u8; 32],
            avatar_fingerprint_is_some: false,
            avatar_fingerprint: [0u8; 8],
            core_payment_address_is_some: false,
            core_payment_address: [0; 21],
            platform_payment_address_is_some: false,
            platform_payment_address_len: 0,
            platform_payment_address: [0; 33],
            shielded_address_is_some: false,
            shielded_address: [0; 43],
        }
    }

    /// The C form of the profile the wallet just wrote. A text field holding
    /// a NUL cannot be a C string; it is refused (naming the field) rather
    /// than handed over as absent, which would report a partial profile as
    /// the one written. Nothing is allocated for the caller until every text
    /// field converted.
    fn from_profile(profile: &DashPayProfile) -> Result<Self, String> {
        let display_name = option_cstring(profile.display_name.as_deref(), "display name")?;
        let public_message = option_cstring(profile.public_message.as_deref(), "public message")?;
        let avatar_url = option_cstring(profile.avatar_url.as_deref(), "avatar URL")?;
        Ok(Self::with_text(
            profile,
            display_name,
            public_message,
            avatar_url,
        ))
    }

    /// The C form of a cached profile for a read. The schema does not forbid
    /// a NUL in a text field, so a profile (a contact's included) could
    /// otherwise make itself unreadable to every wallet, its payment
    /// addresses with it; only that field is handed over as absent.
    fn for_read(profile: &DashPayProfile) -> Self {
        let text = |s: Option<&str>| s.and_then(|value| CString::new(value).ok());
        Self::with_text(
            profile,
            text(profile.display_name.as_deref()),
            text(profile.public_message.as_deref()),
            text(profile.avatar_url.as_deref()),
        )
    }

    fn with_text(
        profile: &DashPayProfile,
        display_name: Option<CString>,
        public_message: Option<CString>,
        avatar_url: Option<CString>,
    ) -> Self {
        let display_name = display_name.map_or(ptr::null_mut(), CString::into_raw);
        let public_message = public_message.map_or(ptr::null_mut(), CString::into_raw);
        let avatar_url = avatar_url.map_or(ptr::null_mut(), CString::into_raw);

        let (avatar_hash_is_some, avatar_hash) = match profile.avatar_hash {
            Some(h) => (true, h),
            None => (false, [0u8; 32]),
        };
        let (avatar_fingerprint_is_some, avatar_fingerprint) = match profile.avatar_fingerprint {
            Some(f) => (true, f),
            None => (false, [0u8; 8]),
        };
        let (core_payment_address, core_payment_address_is_some) =
            fixed_address(profile.core_payment_address.as_deref());
        let (
            platform_payment_address,
            platform_payment_address_len,
            platform_payment_address_is_some,
        ) = platform_address_buffer(profile.platform_payment_address.as_deref());
        let (shielded_address, shielded_address_is_some) =
            fixed_address(profile.shielded_address.as_deref());

        Self {
            display_name,
            public_message,
            avatar_url,
            avatar_hash_is_some,
            avatar_hash,
            avatar_fingerprint_is_some,
            avatar_fingerprint,
            core_payment_address_is_some,
            core_payment_address,
            platform_payment_address_is_some,
            platform_payment_address_len,
            platform_payment_address,
            shielded_address_is_some,
            shielded_address,
        }
    }
}

/// `s` as an owned C string; an error naming `field` when it holds a NUL.
fn option_cstring(s: Option<&str>, field: &str) -> Result<Option<CString>, String> {
    s.map(|value| {
        CString::new(value).map_err(|_| format!("the profile's {field} contains a NUL character"))
    })
    .transpose()
}

pub(crate) unsafe fn decode_opt_c_str(
    ptr: *const c_char,
) -> Result<Option<String>, PlatformWalletFFIResult> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = CStr::from_ptr(ptr).to_str()?;
    Ok(Some(s.to_string()))
}

/// Read the cached DashPay profile for a [`ManagedIdentity`] handle.
#[no_mangle]
pub unsafe extern "C" fn managed_identity_get_dashpay_profile(
    identity_handle: Handle,
    out_profile: *mut DashPayProfileFFI,
    out_has_profile: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_profile);
    check_ptr!(out_has_profile);
    // Zero-init the out-params before any fallible work so an early return
    // (bad id, missing wallet) leaves a safe all-null struct rather than
    // uninitialized memory — `DashPayProfileFFI` owns C-string pointers a
    // caller might otherwise free on the error path.
    unsafe {
        *out_profile = DashPayProfileFFI::empty();
        *out_has_profile = false;
    }

    let option = MANAGED_IDENTITY_STORAGE.with_item(identity_handle, |identity| {
        identity.dashpay().profile.clone()
    });
    let profile_opt = unwrap_option_or_return!(option);
    match profile_opt {
        Some(profile) => unsafe {
            *out_profile = DashPayProfileFFI::for_read(&profile);
            *out_has_profile = true;
        },
        None => unsafe {
            *out_profile = DashPayProfileFFI::empty();
            *out_has_profile = false;
        },
    }
    PlatformWalletFFIResult::ok()
}

/// Live in-memory DashPay sync state for a [`ManagedIdentity`] — the collection
/// counts plus the high-water sync cursors. All scalars (no heap), so no free
/// is needed. The cursors are NOT persisted (they reset to `None` on cold
/// restart), so reading the live handle is the only way to inspect them; the
/// counts let a debugger compare the in-memory state against the persisted
/// SwiftData rows.
#[repr(C)]
pub struct DashPaySyncStateFFI {
    pub established_contacts: u32,
    pub incoming_requests: u32,
    pub sent_requests: u32,
    pub ignored_senders: u32,
    /// Total cached contact-profile entries (present + negative-cache).
    pub contact_profiles: u32,
    /// Of `contact_profiles`, how many hold a present profile (the rest are
    /// confirmed-absent negative-cache entries).
    pub present_contact_profiles: u32,
    pub dashpay_payments: u32,
    pub has_dashpay_profile: bool,
    pub has_high_water_received: bool,
    pub high_water_received_ms: u64,
    pub has_high_water_sent: bool,
    pub high_water_sent_ms: u64,
}

/// Read the live [`ManagedIdentity`] DashPay sync state — see
/// [`DashPaySyncStateFFI`]. The cursors are in-memory only (not persisted).
#[no_mangle]
pub unsafe extern "C" fn managed_identity_get_dashpay_sync_state(
    identity_handle: Handle,
    out_state: *mut DashPaySyncStateFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_state);
    let option = MANAGED_IDENTITY_STORAGE.with_item(identity_handle, |identity| {
        let (has_received, received) = match identity.dashpay().high_water_received_ms() {
            Some(v) => (true, v),
            None => (false, 0),
        };
        let (has_sent, sent) = match identity.dashpay().high_water_sent_ms() {
            Some(v) => (true, v),
            None => (false, 0),
        };
        DashPaySyncStateFFI {
            established_contacts: identity.dashpay().established_contacts().len() as u32,
            incoming_requests: identity.dashpay().incoming_contact_requests().len() as u32,
            sent_requests: identity.dashpay().sent_contact_requests().len() as u32,
            ignored_senders: identity.dashpay().ignored_senders().len() as u32,
            contact_profiles: identity.dashpay().contact_profiles.len() as u32,
            present_contact_profiles: identity
                .dashpay()
                .contact_profiles
                .values()
                .filter(|e| e.profile.is_some())
                .count() as u32,
            dashpay_payments: identity.dashpay().payments.len() as u32,
            has_dashpay_profile: identity.dashpay().profile.is_some(),
            has_high_water_received: has_received,
            high_water_received_ms: received,
            has_high_water_sent: has_sent,
            high_water_sent_ms: sent,
        }
    });
    let state = unwrap_option_or_return!(option);
    unsafe { *out_state = state };
    PlatformWalletFFIResult::ok()
}

/// Read the cached DashPay profile for a specific identity owned by a wallet:
/// the one the load restored or a sync or a write recorded since.
/// `out_has_profile` is false when none is known, which until a sync has read
/// the profile does not say that the identity has none.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_get_dashpay_profile(
    wallet_handle: Handle,
    identity_id: *const u8,
    out_profile: *mut DashPayProfileFFI,
    out_has_profile: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_profile);
    check_ptr!(out_has_profile);
    // Zero-init the out-params before any fallible work so an early return
    // (bad id, missing wallet) leaves a safe all-null struct rather than
    // uninitialized memory — `DashPayProfileFFI` owns C-string pointers a
    // caller might otherwise free on the error path.
    unsafe {
        *out_profile = DashPayProfileFFI::empty();
        *out_has_profile = false;
    }

    let id = unwrap_result_or_return!(unsafe { read_identifier(identity_id) });

    // Clone only the `Option<DashPayProfile>` field, not the whole
    // `ManagedIdentity` (which carries the full Identity plus the
    // established/sent/incoming BTreeMaps and payment history). A missing
    // wallet or identity is a NotFound error whose message names what is
    // missing; a present identity with no profile is a successful read with
    // `has_profile == false`.
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wm = wallet.wallet_manager().blocking_read();
        wm.get_wallet_info(&wallet.wallet_id())
            .and_then(|info| info.identity_manager.managed_identity(&id))
            .map(|managed| managed.dashpay().profile.clone())
    });
    let Some(held) = option else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::NotFound,
            "no platform wallet under this handle",
        );
    };
    let Some(profile) = held else {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::NotFound,
            format!(
                "identity {} is not held by this wallet",
                id.to_string(Encoding::Base58)
            ),
        );
    };
    match profile {
        Some(profile) => unsafe {
            *out_profile = DashPayProfileFFI::for_read(&profile);
            *out_has_profile = true;
        },
        None => unsafe {
            *out_profile = DashPayProfileFFI::empty();
            *out_has_profile = false;
        },
    }
    PlatformWalletFFIResult::ok()
}

/// Read the cached profile of a **contact** (by contact identity id) under
/// the given owner identity. `out_has_profile` is false when the owner has no
/// cached entry for that contact, or the entry is confirmed-absent (the
/// contact published no profile on Platform). Populated by the background
/// contact-profile sync; covers established contacts and pending senders.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_get_contact_profile(
    wallet_handle: Handle,
    owner_identity_id: *const u8,
    contact_identity_id: *const u8,
    out_profile: *mut DashPayProfileFFI,
    out_has_profile: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_profile);
    check_ptr!(out_has_profile);
    // Zero-init the out-params before any fallible work so an early return
    // (bad id, missing wallet) leaves a safe all-null struct rather than
    // uninitialized memory — `DashPayProfileFFI` owns C-string pointers a
    // caller might otherwise free on the error path.
    unsafe {
        *out_profile = DashPayProfileFFI::empty();
        *out_has_profile = false;
    }

    let owner = unwrap_result_or_return!(unsafe { read_identifier(owner_identity_id) });
    let contact = unwrap_result_or_return!(unsafe { read_identifier(contact_identity_id) });

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let wm = wallet.wallet_manager().blocking_read();
        let info = wm.get_wallet_info(&wallet.wallet_id())?;
        info.identity_manager
            .managed_identity(&owner)
            .and_then(|m| m.dashpay().contact_profiles.get(&contact).cloned())
    });
    let entry = unwrap_option_or_return!(option);
    match entry.and_then(|e| e.profile) {
        Some(profile) => unsafe {
            *out_profile = DashPayProfileFFI::for_read(&profile);
            *out_has_profile = true;
        },
        None => unsafe {
            *out_profile = DashPayProfileFFI::empty();
            *out_has_profile = false;
        },
    }
    PlatformWalletFFIResult::ok()
}

/// Read the DashPay profile `identity_id` publishes on Platform now, fetched
/// with proof through the manager's SDK (`platform_wallet::fetch_dashpay_profile`).
/// Needs no wallet and no key, so any identity can be read, not only one a
/// wallet holds; nothing is read from or written to a wallet's profile
/// caches.
///
/// The profile has the form the cached reads hand over
/// ([`platform_wallet_get_dashpay_profile`], [`platform_wallet_get_contact_profile`]):
/// the same sanitizing, and a text field holding a NUL handed over as absent.
/// `out_has_profile` is false when the identity has no profile, which is also
/// the answer for an identity the network does not hold (the read does not
/// ask whether the identity exists). A network or proof failure is an error
/// result.
///
/// Errors: `ErrorNullPointer` for a null pointer, `ErrorInvalidHandle` for an
/// unknown manager `handle`, and the wallet's error for a failed fetch. In a
/// build that unwinds, a panic inside the call is returned as
/// `ErrorWalletOperation`; the iOS profiles build with `panic = "abort"`.
///
/// # Safety
/// - `identity_id` must point to 32 readable bytes.
/// - `out_profile` and `out_has_profile` must be writable. `*out_profile` is
///   reset to the empty profile first, so release it with
///   [`dashpay_profile_ffi_free`] whatever the result.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_manager_fetch_dashpay_profile(
    handle: Handle,
    identity_id: *const u8,
    out_profile: *mut DashPayProfileFFI,
    out_has_profile: *mut bool,
) -> PlatformWalletFFIResult {
    check_ptr!(out_profile);
    check_ptr!(out_has_profile);
    // Zero-init the out-params before any fallible work so an early return
    // (bad id, unknown manager, failed fetch) leaves a safe all-null struct,
    // as the cached reads above do.
    unsafe {
        *out_profile = DashPayProfileFFI::empty();
        *out_has_profile = false;
    }
    catch_panic_to_code(
        "DashPay profile fetch",
        PlatformWalletFFIResultCode::ErrorWalletOperation,
        None,
        READ_PANIC_GUIDANCE,
        || {
            check_ptr!(identity_id);
            let id = unwrap_result_or_return!(unsafe { read_identifier(identity_id) });
            let sdk = match manager_sdk(handle) {
                Ok(sdk) => sdk,
                Err(result) => return result,
            };
            let fetched = block_on_worker(async move { fetch_dashpay_profile(&sdk, id).await });
            if let Some(profile) = unwrap_result_or_return!(fetched) {
                unsafe {
                    *out_profile = DashPayProfileFFI::for_read(&profile);
                    *out_has_profile = true;
                }
            }
            PlatformWalletFFIResult::ok()
        },
    )
}

/// Release strings owned by a [`DashPayProfileFFI`].
#[no_mangle]
pub unsafe extern "C" fn dashpay_profile_ffi_free(profile: *mut DashPayProfileFFI) {
    if profile.is_null() {
        return;
    }
    let profile = unsafe { &mut *profile };
    crate::platform_wallet_string_free(profile.display_name);
    crate::platform_wallet_string_free(profile.public_message);
    crate::platform_wallet_string_free(profile.avatar_url);
    profile.display_name = std::ptr::null_mut();
    profile.public_message = std::ptr::null_mut();
    profile.avatar_url = std::ptr::null_mut();
}

/// Fetch DashPay profile documents for every managed identity on the
/// wallet and refresh the local cache.
///
/// `out_synced_count` (may be null) receives how many of the wallet's
/// identities have a profile on Platform, whether or not their cached profile
/// changed. A failed fetch is an error result: every cached profile is left
/// as it was and `out_synced_count` is not written.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_sync_dashpay_profiles(
    wallet_handle: Handle,
    out_synced_count: *mut u32,
) -> PlatformWalletFFIResult {
    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, |wallet| {
        let identity = wallet.identity().clone();
        block_on_worker(async move { identity.dashpay().sync_profiles().await })
    });
    let result = unwrap_option_or_return!(option);
    let count = unwrap_result_or_return!(result);
    if !out_synced_count.is_null() {
        unsafe { *out_synced_count = count };
    }
    PlatformWalletFFIResult::ok()
}

/// What a panic in a profile write, in any of its forms, is reported under ([`guarded_write`]):
/// the name it had before the forms shared one guard.
pub(crate) const PROFILE_WRITE_OPERATION: &str = "profile write";

/// What a host is told after a profile write panicked.
pub(crate) const PROFILE_WRITE_PANIC_GUIDANCE: &str =
    "The profile may or may not have been written; sync profiles before retrying.";

/// How a panic in a profile write is reported, as it was before the forms shared one guard:
/// `ErrorWalletOperation`, with the class of a write that may have been broadcast before the
/// panic (maybe sent, never retried).
pub(crate) fn profile_write_panic() -> WritePanic {
    WritePanic {
        code: PlatformWalletFFIResultCode::ErrorWalletOperation,
        payment: panicked_payment_class(),
        guidance: PROFILE_WRITE_PANIC_GUIDANCE,
    }
}

/// Create or update a DashPay profile using an externally-supplied signer.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_create_or_update_dashpay_profile_with_signer(
    wallet_handle: Handle,
    identity_id: *const u8,
    display_name: *const c_char,
    public_message: *const c_char,
    avatar_url: *const c_char,
    avatar_bytes: *const u8,
    avatar_bytes_len: usize,
    do_create: bool,
    signer_handle: *mut SignerHandle,
    out_profile: *mut DashPayProfileFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        PROFILE_WRITE_OPERATION,
        profile_write_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            write_profile(
                wallet_handle,
                identity_id,
                display_name,
                public_message,
                avatar_url,
                avatar_bytes,
                avatar_bytes_len,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                do_create,
                signer_handle,
                out_profile,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_create_or_update_dashpay_profile_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// The evidence is as for
/// [`platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result`].
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_create_or_update_dashpay_profile_with_signer_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const u8,
    display_name: *const c_char,
    public_message: *const c_char,
    avatar_url: *const c_char,
    avatar_bytes: *const u8,
    avatar_bytes_len: usize,
    do_create: bool,
    signer_handle: *mut SignerHandle,
    out_profile: *mut DashPayProfileFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        PROFILE_WRITE_OPERATION,
        profile_write_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            write_profile(
                wallet_handle,
                identity_id,
                display_name,
                public_message,
                avatar_url,
                avatar_bytes,
                avatar_bytes_len,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                do_create,
                signer_handle,
                out_profile,
                evidence,
            )
        },
    )
}

/// Create or update a profile with explicit keep/set/remove payment address operations.
///
/// Each `*_payment_address` / `shielded_address` pointer may be null, which
/// keeps the published value. The wallet checks the bytes of every `Set`
/// for its field; this function only copies them.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer(
    wallet_handle: Handle,
    identity_id: *const u8,
    display_name: *const c_char,
    public_message: *const c_char,
    avatar_url: *const c_char,
    avatar_bytes: *const u8,
    avatar_bytes_len: usize,
    core_payment_address: *const PaymentAddressUpdateFFI,
    platform_payment_address: *const PaymentAddressUpdateFFI,
    shielded_address: *const PaymentAddressUpdateFFI,
    do_create: bool,
    signer_handle: *mut SignerHandle,
    out_profile: *mut DashPayProfileFFI,
) -> PlatformWalletFFIResult {
    guarded_write(
        PROFILE_WRITE_OPERATION,
        profile_write_panic(),
        ptr::null_mut(),
        |evidence| unsafe {
            write_profile(
                wallet_handle,
                identity_id,
                display_name,
                public_message,
                avatar_url,
                avatar_bytes,
                avatar_bytes_len,
                core_payment_address,
                platform_payment_address,
                shielded_address,
                do_create,
                signer_handle,
                out_profile,
                evidence,
            )
        },
    )
}

/// [`platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer`]
/// that also hands out the evidence of the write's waits ([`crate::wait_result`]): on success
/// it writes it to `wait_result_json_out`, to be freed with `platform_wallet_string_free`. On
/// failure `wait_result_json_out` is left null, and a null `wait_result_json_out` gives the
/// plain form's behaviour.
///
/// A profile write is one state transition, and the evidence is what the wait for it
/// established: under `dashpay_profile_create` for a create, `dashpay_profile_replace` for an
/// update. A profile write that succeeds always sent and waited, so its steps are never empty.
///
/// # Safety
/// - As for the plain form.
/// - `wait_result_json_out` is null or points to a writable `*mut c_char`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result(
    wallet_handle: Handle,
    identity_id: *const u8,
    display_name: *const c_char,
    public_message: *const c_char,
    avatar_url: *const c_char,
    avatar_bytes: *const u8,
    avatar_bytes_len: usize,
    core_payment_address: *const PaymentAddressUpdateFFI,
    platform_payment_address: *const PaymentAddressUpdateFFI,
    shielded_address: *const PaymentAddressUpdateFFI,
    do_create: bool,
    signer_handle: *mut SignerHandle,
    out_profile: *mut DashPayProfileFFI,
    wait_result_json_out: *mut *mut c_char,
) -> PlatformWalletFFIResult {
    guarded_write(
        PROFILE_WRITE_OPERATION,
        profile_write_panic(),
        wait_result_json_out,
        |evidence| unsafe {
            write_profile(
                wallet_handle,
                identity_id,
                display_name,
                public_message,
                avatar_url,
                avatar_bytes,
                avatar_bytes_len,
                core_payment_address,
                platform_payment_address,
                shielded_address,
                do_create,
                signer_handle,
                out_profile,
                evidence,
            )
        },
    )
}

/// What every form of the profile write does: the write, with the evidence of its wait kept in
/// `evidence`.
///
/// # Safety
/// As for [`platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer`].
#[allow(clippy::too_many_arguments)]
unsafe fn write_profile(
    wallet_handle: Handle,
    identity_id: *const u8,
    display_name: *const c_char,
    public_message: *const c_char,
    avatar_url: *const c_char,
    avatar_bytes: *const u8,
    avatar_bytes_len: usize,
    core_payment_address: *const PaymentAddressUpdateFFI,
    platform_payment_address: *const PaymentAddressUpdateFFI,
    shielded_address: *const PaymentAddressUpdateFFI,
    do_create: bool,
    signer_handle: *mut SignerHandle,
    out_profile: *mut DashPayProfileFFI,
    evidence: &mut WaitEvidence,
) -> PlatformWalletFFIResult {
    check_ptr!(out_profile);
    // `DashPayProfileFFI` owns heap C-string pointer fields freed by
    // `dashpay_profile_ffi_free`; publish the empty sentinel before any
    // fallible work so an error path never leaves uninitialized stack bytes
    // in those pointer fields. Matches the read-side helpers in this file.
    *out_profile = DashPayProfileFFI::empty();
    check_ptr!(signer_handle);

    let id = unwrap_result_or_return!(read_identifier(identity_id));

    let display_name = unwrap_result_or_return!(decode_opt_c_str(display_name));
    let public_message = unwrap_result_or_return!(decode_opt_c_str(public_message));
    let avatar_url = unwrap_result_or_return!(decode_opt_c_str(avatar_url));

    let avatar_bytes_vec: Option<Vec<u8>> = if avatar_bytes.is_null() || avatar_bytes_len == 0 {
        None
    } else {
        Some(std::slice::from_raw_parts(avatar_bytes, avatar_bytes_len).to_vec())
    };

    let core_payment_address =
        unwrap_result_or_return!(decode_address_update(core_payment_address));
    let platform_payment_address =
        unwrap_result_or_return!(decode_address_update(platform_payment_address));
    let shielded_address = unwrap_result_or_return!(decode_address_update(shielded_address));

    let signer_addr = signer_handle as usize;

    let option = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, move |wallet| {
        let wallet = wallet.clone();
        let input = ProfileUpdate {
            display_name,
            public_message,
            avatar_url,
            avatar_bytes: avatar_bytes_vec,
            core_payment_address,
            platform_payment_address,
            shielded_address,
        };

        block_on_worker(async move {
            let signer: &VTableSigner = &*(signer_addr as *const VTableSigner);
            wallet
                .write_dashpay_profile(&id, input, signer, do_create)
                .await
        })
    });
    let result = unwrap_option_or_return!(option);
    let profile = keep(evidence, unwrap_result_or_return!(result));
    // The write went through: a profile that cannot be handed back is
    // the wallet's handback failure, never a partial profile.
    *out_profile = unwrap_result_or_return!(paid_output(
        DashPayProfileFFI::from_profile(&profile),
        PlatformWalletFFIResultCode::ErrorUtf8Conversion,
        "the profile was written, but cannot be handed back",
    ));
    PlatformWalletFFIResult::ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use dpp::prelude::Identifier;
    use std::collections::BTreeMap;

    fn make_test_identity() -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from([7u8; 32]),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        })
    }

    #[test]
    fn should_leave_profile_safe_to_free_when_signer_is_null() {
        unsafe {
            let mut out = std::mem::MaybeUninit::<DashPayProfileFFI>::uninit();
            let result = platform_wallet_create_or_update_dashpay_profile_with_signer(
                0,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
                false,
                ptr::null_mut(),
                out.as_mut_ptr(),
            );
            assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);
            let mut out = out.assume_init();
            assert!(out.display_name.is_null());
            assert!(!out.shielded_address_is_some);
            dashpay_profile_ffi_free(&mut out);
        }
    }

    #[test]
    fn should_preserve_distinct_payment_address_update_operations() {
        unsafe {
            assert!(matches!(
                decode_address_update(ptr::null()).unwrap(),
                PaymentAddressUpdate::Keep
            ));
            let mut update = PaymentAddressUpdateFFI {
                action: 2,
                bytes: ptr::null(),
                len: 0,
            };
            assert!(matches!(
                decode_address_update(&update).unwrap(),
                PaymentAddressUpdate::Remove
            ));
            update.action = 1;
            assert!(decode_address_update(&update).is_err());
            let address = [7u8; 43];
            update.bytes = address.as_ptr();
            update.len = address.len();
            match decode_address_update(&update).unwrap() {
                PaymentAddressUpdate::Set(bytes) => assert_eq!(bytes, address),
                _ => panic!("expected set operation"),
            }
            let oversized = [7u8; MAX_PAYMENT_ADDRESS_BYTES + 1];
            update.bytes = oversized.as_ptr();
            update.len = oversized.len();
            assert!(decode_address_update(&update).is_err());
            update.action = 3;
            assert!(decode_address_update(&update).is_err());
        }
    }

    #[test]
    fn should_refuse_a_profile_text_field_holding_a_nul_instead_of_dropping_it() {
        let profile = DashPayProfile {
            display_name: Some("Alice".to_string()),
            public_message: Some("hi\0there".to_string()),
            ..Default::default()
        };
        let Err(refused) = DashPayProfileFFI::from_profile(&profile) else {
            panic!("a NUL in a text field must be refused");
        };
        assert!(refused.contains("public message"), "{refused}");

        // The write path hands the refusal back as the wallet's handback
        // failure: the profile was already written.
        let Err(mut result) = paid_output(
            DashPayProfileFFI::from_profile(&profile),
            PlatformWalletFFIResultCode::ErrorUtf8Conversion,
            "the profile was written, but cannot be handed back",
        ) else {
            panic!("refused");
        };
        let expected = PlatformWalletFFIResult::handback_failure(
            PlatformWalletFFIResultCode::ErrorUtf8Conversion,
            "",
        );
        assert_eq!(result.payment_delivery, expected.payment_delivery);
        assert_eq!(result.retryable, expected.retryable);
        unsafe { platform_wallet_ffi_result_free(&mut result) };
    }

    /// Every read of a cached profile (own by identity handle, own by
    /// wallet, a contact's) hands a text field holding a NUL over as absent
    /// and keeps the rest, payment addresses included: the schema does not
    /// forbid the NUL, so refusing would let a profile make itself
    /// unreadable. Only the paid write refuses it (test above).
    #[test]
    fn should_read_a_profile_whose_text_field_holds_a_nul_without_that_field() {
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use platform_wallet::ContactProfileEntry;

        let with_nul = |name: &str| DashPayProfile {
            display_name: Some(name.to_string()),
            public_message: Some("hi\0there".to_string()),
            avatar_url: Some("https://example.com/a.png".to_string()),
            core_payment_address: Some(vec![1; 21]),
            ..Default::default()
        };
        let assert_read = |result: PlatformWalletFFIResult,
                           mut out: DashPayProfileFFI,
                           has_profile: bool,
                           name: &str,
                           site: &str| unsafe {
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success, "{site}");
            assert!(has_profile, "{site}");
            assert!(
                out.public_message.is_null(),
                "{site}: the NUL field is absent"
            );
            assert!(!out.display_name.is_null(), "{site}: display name kept");
            assert!(!out.avatar_url.is_null(), "{site}: avatar URL kept");
            assert_eq!(
                CStr::from_ptr(out.display_name).to_str().unwrap(),
                name,
                "{site}"
            );
            assert_eq!(
                CStr::from_ptr(out.avatar_url).to_str().unwrap(),
                "https://example.com/a.png",
                "{site}"
            );
            assert!(out.core_payment_address_is_some, "{site}");
            assert_eq!(out.core_payment_address, [1; 21], "{site}");
            dashpay_profile_ffi_free(&mut out);
        };

        // By identity handle.
        let mut managed = platform_wallet::ManagedIdentity::new(make_test_identity(), 0);
        *managed.dashpay_profile_mut() = Some(with_nul("Alice"));
        let identity_handle = MANAGED_IDENTITY_STORAGE.insert(managed);
        let mut out = DashPayProfileFFI::empty();
        let mut has_profile = false;
        let result = unsafe {
            managed_identity_get_dashpay_profile(identity_handle, &mut out, &mut has_profile)
        };
        assert_read(result, out, has_profile, "Alice", "managed identity");
        unsafe { crate::managed_identity_destroy(identity_handle) };

        // By wallet: the owner's own profile and a contact's.
        let manager = crate::test_fixtures::mock_manager();
        let wallet = crate::runtime::runtime()
            .block_on(manager.create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[5; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            ))
            .expect("a wallet");
        let owner = make_test_identity();
        let owner_id = Identifier::from([7u8; 32]);
        let contact_id = Identifier::from([8u8; 32]);
        crate::runtime::runtime().block_on(async {
            let mut wm = wallet.wallet_manager().write().await;
            let identities = &mut wm
                .get_wallet_info_mut(&wallet.wallet_id())
                .expect("the wallet's info")
                .identity_manager;
            identities
                .add_identity(owner, 0, wallet.wallet_id(), wallet.persister())
                .expect("the identity");
            let managed = identities
                .managed_identity_mut(&owner_id)
                .expect("the identity");
            *managed.dashpay_profile_mut() = Some(with_nul("Owner"));
            managed.restore_dashpay_contact_profile(
                contact_id,
                ContactProfileEntry {
                    profile: Some(with_nul("Contact")),
                    checked_at_ms: 1,
                },
            );
        });
        let handle = PLATFORM_WALLET_STORAGE.insert(wallet);

        let mut out = DashPayProfileFFI::empty();
        let mut has_profile = false;
        let result = unsafe {
            platform_wallet_get_dashpay_profile(
                handle,
                owner_id.to_buffer().as_ptr(),
                &mut out,
                &mut has_profile,
            )
        };
        assert_read(result, out, has_profile, "Owner", "wallet identity");

        let mut out = DashPayProfileFFI::empty();
        let mut has_profile = false;
        let result = unsafe {
            platform_wallet_get_contact_profile(
                handle,
                owner_id.to_buffer().as_ptr(),
                contact_id.to_buffer().as_ptr(),
                &mut out,
                &mut has_profile,
            )
        };
        assert_read(result, out, has_profile, "Contact", "contact");
        let _ = PLATFORM_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_copy_profile_addresses_to_owned_fixed_buffers() {
        let profile = DashPayProfile {
            core_payment_address: Some(vec![1; 21]),
            platform_payment_address: Some(vec![2; 21]),
            shielded_address: Some(vec![3; 43]),
            ..Default::default()
        };
        let mut ffi = DashPayProfileFFI::from_profile(&profile).expect("no NUL");
        assert!(ffi.core_payment_address_is_some);
        assert!(ffi.platform_payment_address_is_some);
        assert!(ffi.shielded_address_is_some);
        drop(profile);
        assert_eq!(ffi.core_payment_address, [1; 21]);
        assert_eq!(ffi.platform_payment_address_len, 21);
        assert_eq!(ffi.platform_payment_address[..21], [2; 21]);
        assert_eq!(ffi.platform_payment_address[21..], [0; 12]);
        assert_eq!(ffi.shielded_address, [3; 43]);
        unsafe { dashpay_profile_ffi_free(&mut ffi) };
    }

    /// A post-quantum Platform address fills the whole 33-byte buffer and
    /// says so in its length; before the buffer was widened it did not fit
    /// and the profile was handed over without it.
    #[test]
    fn should_copy_a_post_quantum_platform_address_at_its_full_length() {
        let address = dpp::address_funds::PlatformAddress::P2pqkh([7; 32]).to_bytes();
        let profile = DashPayProfile {
            platform_payment_address: Some(address.clone()),
            ..Default::default()
        };
        let mut ffi = DashPayProfileFFI::from_profile(&profile).expect("no NUL");
        assert!(ffi.platform_payment_address_is_some);
        assert_eq!(ffi.platform_payment_address_len, 33);
        assert_eq!(ffi.platform_payment_address.to_vec(), address);
        unsafe { dashpay_profile_ffi_free(&mut ffi) };

        // Bytes that do not fit are reported absent, not truncated.
        let profile = DashPayProfile {
            platform_payment_address: Some(vec![2; 34]),
            ..Default::default()
        };
        let mut ffi = DashPayProfileFFI::from_profile(&profile).expect("no NUL");
        assert!(!ffi.platform_payment_address_is_some);
        assert_eq!(ffi.platform_payment_address_len, 0);
        assert_eq!(ffi.platform_payment_address, [0; 33]);
        unsafe { dashpay_profile_ffi_free(&mut ffi) };
    }

    #[test]
    fn test_get_profile_absent_returns_false_flag() {
        unsafe {
            let managed = platform_wallet::ManagedIdentity::new(make_test_identity(), 0);
            let handle = MANAGED_IDENTITY_STORAGE.insert(managed);

            let mut out = DashPayProfileFFI::empty();
            let mut has_profile = true;

            let result = managed_identity_get_dashpay_profile(handle, &mut out, &mut has_profile);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert!(!has_profile);
            assert!(out.display_name.is_null());
            assert!(out.public_message.is_null());
            assert!(out.avatar_url.is_null());
            assert!(!out.avatar_hash_is_some);
            assert!(!out.avatar_fingerprint_is_some);

            dashpay_profile_ffi_free(&mut out);
            crate::managed_identity_destroy(handle);
        }
    }

    #[test]
    fn test_get_profile_present_copies_fields() {
        unsafe {
            let mut managed = platform_wallet::ManagedIdentity::new(make_test_identity(), 0);
            let mut hash = [0u8; 32];
            hash[0] = 0xAB;
            *managed.dashpay_profile_mut() = Some(DashPayProfile {
                display_name: Some("Alice".to_string()),
                bio: Some("Bio text".to_string()),
                avatar_url: Some("https://example.com/a.png".to_string()),
                avatar_hash: Some(hash),
                avatar_fingerprint: Some([1, 2, 3, 4, 5, 6, 7, 8]),
                public_message: Some("Hello world".to_string()),
                ..Default::default()
            });
            let handle = MANAGED_IDENTITY_STORAGE.insert(managed);

            let mut out = DashPayProfileFFI::empty();
            let mut has_profile = false;

            let result = managed_identity_get_dashpay_profile(handle, &mut out, &mut has_profile);
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert!(has_profile);

            let display = std::ffi::CStr::from_ptr(out.display_name).to_str().unwrap();
            let public = std::ffi::CStr::from_ptr(out.public_message)
                .to_str()
                .unwrap();
            let url = std::ffi::CStr::from_ptr(out.avatar_url).to_str().unwrap();
            assert_eq!(display, "Alice");
            assert_eq!(public, "Hello world");
            assert_eq!(url, "https://example.com/a.png");
            assert!(out.avatar_hash_is_some);
            assert_eq!(out.avatar_hash[0], 0xAB);
            assert!(out.avatar_fingerprint_is_some);
            assert_eq!(out.avatar_fingerprint, [1, 2, 3, 4, 5, 6, 7, 8]);

            dashpay_profile_ffi_free(&mut out);
            crate::managed_identity_destroy(handle);
        }
    }

    /// A mock SDK at the latest protocol version. It answers only the
    /// requests a test tells it to expect, and fails every other one with a
    /// transport error, as a failed network read would.
    fn mock_sdk() -> dash_sdk::Sdk {
        dash_sdk::SdkBuilder::new_mock()
            .with_network(key_wallet::Network::Testnet)
            .with_version(dpp::version::PlatformVersion::latest())
            .build()
            .expect("mock sdk")
    }

    /// A manager over `sdk`, registered. Remove it with
    /// `PLATFORM_WALLET_MANAGER_STORAGE.remove`.
    fn register_manager_over(sdk: dash_sdk::Sdk) -> Handle {
        use crate::test_fixtures::{mock_manager_over, noop_persister};

        PLATFORM_WALLET_MANAGER_STORAGE.insert(mock_manager_over(sdk, noop_persister()))
    }

    /// A manager, registered, over a mock SDK that answers the profile query
    /// for `owner` with `stored` (`None`: no profile document for `owner`).
    fn manager_answering_the_profile_of(
        owner: Identifier,
        stored: Option<dpp::document::Document>,
    ) -> Handle {
        use crate::runtime::runtime;
        use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
        use dash_sdk::platform::DocumentQuery;
        use dash_sdk::query_types::Documents;
        use dpp::data_contracts::SystemDataContract;
        use dpp::document::DocumentV0Getters;
        use dpp::platform_value::Value;
        use dpp::system_data_contracts::load_system_data_contract;
        use dpp::version::PlatformVersion;
        use std::sync::Arc;

        let contract =
            load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
                .expect("the DashPay contract");
        let query = DocumentQuery::new(Arc::new(contract), "profile")
            .expect("the profile query")
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![owner.into()]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100);
        let answer: Documents = match stored {
            Some(document) => [(document.id(), Some(document))].into(),
            None => Documents::default(),
        };
        let mut sdk = mock_sdk();
        runtime().block_on(async {
            sdk.mock()
                .expect_fetch_many::<Identifier, dpp::document::Document, _, Documents>(
                    query,
                    Some(answer),
                )
                .await
                .expect("the profile expectation");
        });
        register_manager_over(sdk)
    }

    /// Fetch the profile of `owner` through the manager `handle`, into
    /// out-params that start as garbage and "has a profile", so the call is
    /// seen to set both. Returns the result, the profile and the flag; free
    /// the first two.
    fn fetch_through(
        handle: Handle,
        owner: Identifier,
    ) -> (PlatformWalletFFIResult, DashPayProfileFFI, bool) {
        let mut out = std::mem::MaybeUninit::<DashPayProfileFFI>::uninit();
        let mut has_profile = true;
        let result = unsafe {
            platform_wallet_manager_fetch_dashpay_profile(
                handle,
                owner.to_buffer().as_ptr(),
                out.as_mut_ptr(),
                &mut has_profile,
            )
        };
        (result, unsafe { out.assume_init() }, has_profile)
    }

    /// The network read of any identity's profile hands it over as the
    /// cached reads do: sanitized by the wallet (an `http:` avatar URL
    /// dropped), a text field holding a NUL absent, the payment addresses
    /// kept, the post-quantum Platform address at its full length.
    #[test]
    fn should_fetch_a_profile_through_the_manager_in_the_form_the_cached_reads_use() {
        use dpp::document::{Document, DocumentV0};
        use dpp::platform_value::Value;

        let owner = Identifier::from([0x31; 32]);
        // A P2PKH Core address in its stored form: type byte, then HASH160.
        let mut core_address = [0x22; 21];
        core_address[0] = 0x00;
        let platform_address = dpp::address_funds::PlatformAddress::P2pqkh([7; 32]).to_bytes();
        let stored = Document::V0(DocumentV0 {
            id: Identifier::from([0x62; 32]),
            owner_id: owner,
            revision: Some(1),
            properties: [
                ("displayName".into(), Value::Text("Alice".to_string())),
                ("publicMessage".into(), Value::Text("hi\0there".to_string())),
                (
                    "avatarUrl".into(),
                    Value::Text("http://example.com/a.png".to_string()),
                ),
                (
                    "corePaymentAddress".into(),
                    Value::Bytes(core_address.to_vec()),
                ),
                (
                    "postQuantumPlatformPaymentAddress".into(),
                    Value::Bytes(platform_address.clone()),
                ),
            ]
            .into(),
            ..Default::default()
        });
        let handle = manager_answering_the_profile_of(owner, Some(stored));

        let mut out = DashPayProfileFFI::empty();
        let mut has_profile = false;
        let result = unsafe {
            platform_wallet_manager_fetch_dashpay_profile(
                handle,
                owner.to_buffer().as_ptr(),
                &mut out,
                &mut has_profile,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(has_profile);
        unsafe {
            assert_eq!(CStr::from_ptr(out.display_name).to_str().unwrap(), "Alice");
        }
        assert!(out.public_message.is_null(), "the NUL field is absent");
        assert!(out.avatar_url.is_null(), "an http avatar URL is dropped");
        assert!(out.core_payment_address_is_some);
        assert_eq!(out.core_payment_address, core_address);
        assert!(out.platform_payment_address_is_some);
        assert_eq!(out.platform_payment_address_len, 33);
        assert_eq!(out.platform_payment_address.to_vec(), platform_address);
        assert!(!out.shielded_address_is_some);
        unsafe { dashpay_profile_ffi_free(&mut out) };
        let _ = PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    /// An identity without a profile document, which includes one the
    /// network does not hold, is a successful read with no profile.
    #[test]
    fn should_fetch_no_profile_for_an_identity_without_one() {
        let owner = Identifier::from([0x32; 32]);
        let handle = manager_answering_the_profile_of(owner, None);

        let mut out = DashPayProfileFFI::empty();
        let mut has_profile = true;
        let result = unsafe {
            platform_wallet_manager_fetch_dashpay_profile(
                handle,
                owner.to_buffer().as_ptr(),
                &mut out,
                &mut has_profile,
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(!has_profile);
        assert!(out.display_name.is_null());
        unsafe { dashpay_profile_ffi_free(&mut out) };
        let _ = PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    /// A profile document whose every field the wallet drops (here only an
    /// `http:` avatar URL) reads as no profile, as the profile caches hold it.
    #[test]
    fn should_fetch_no_profile_when_the_wallet_drops_every_field() {
        use dpp::document::{Document, DocumentV0};
        use dpp::platform_value::Value;

        let owner = Identifier::from([0x33; 32]);
        let stored = Document::V0(DocumentV0 {
            id: Identifier::from([0x63; 32]),
            owner_id: owner,
            revision: Some(1),
            properties: [(
                "avatarUrl".into(),
                Value::Text("http://example.com/a.png".to_string()),
            )]
            .into(),
            ..Default::default()
        });
        let handle = manager_answering_the_profile_of(owner, Some(stored));

        let (result, mut out, has_profile) = fetch_through(handle, owner);
        assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
        assert!(!has_profile);
        assert!(out.avatar_url.is_null());
        assert!(out.display_name.is_null());
        unsafe { dashpay_profile_ffi_free(&mut out) };
        let _ = PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    /// A fetch that fails after the manager's SDK was taken (the mock SDK
    /// fails the request it was not told to expect, as a failed network read
    /// would) is an error result with the wallet's code for an SDK failure,
    /// the out-params left empty and safe to free.
    #[test]
    fn should_report_a_failed_fetch_with_the_profile_left_empty() {
        let owner = Identifier::from([0x34; 32]);
        let handle = register_manager_over(mock_sdk());

        let (mut result, mut out, has_profile) = fetch_through(handle, owner);
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorUnknown);
        assert!(!result.message.is_null(), "the failure carries a message");
        assert!(!has_profile);
        assert!(out.display_name.is_null());
        assert!(out.public_message.is_null());
        assert!(out.avatar_url.is_null());
        assert!(!out.core_payment_address_is_some);
        assert!(!out.platform_payment_address_is_some);
        assert!(!out.shielded_address_is_some);
        unsafe {
            dashpay_profile_ffi_free(&mut out);
            platform_wallet_ffi_result_free(&mut result);
        }
        let _ = PLATFORM_WALLET_MANAGER_STORAGE.remove(handle);
    }

    /// A refusal leaves the out-params empty and safe to free, whatever it
    /// was: a null identity pointer or an unknown manager.
    #[test]
    fn should_leave_the_fetched_profile_empty_on_a_refusal() {
        for (handle, identity_id, expected) in [
            (
                0,
                ptr::null(),
                PlatformWalletFFIResultCode::ErrorNullPointer,
            ),
            (
                u64::MAX,
                [0u8; 32].as_ptr(),
                PlatformWalletFFIResultCode::ErrorInvalidHandle,
            ),
        ] {
            let mut out = std::mem::MaybeUninit::<DashPayProfileFFI>::uninit();
            let mut has_profile = true;
            let mut result = unsafe {
                platform_wallet_manager_fetch_dashpay_profile(
                    handle,
                    identity_id,
                    out.as_mut_ptr(),
                    &mut has_profile,
                )
            };
            assert_eq!(result.code, expected);
            assert!(!has_profile);
            let mut out = unsafe { out.assume_init() };
            assert!(out.display_name.is_null());
            assert!(!out.core_payment_address_is_some);
            unsafe {
                dashpay_profile_ffi_free(&mut out);
                platform_wallet_ffi_result_free(&mut result);
            }
        }
    }

    #[test]
    fn test_get_profile_invalid_handle() {
        unsafe {
            let mut out = DashPayProfileFFI::empty();
            let mut has_profile = false;

            let result =
                managed_identity_get_dashpay_profile(9_999_999, &mut out, &mut has_profile);
            assert_eq!(result.code, PlatformWalletFFIResultCode::NotFound);

            dashpay_profile_ffi_free(&mut out);
        }
    }

    /// The own-profile read names what is missing in plain words: a handle
    /// with no wallet, or an identity the wallet does not hold. A held
    /// identity with no profile is a successful read without one.
    #[test]
    fn should_name_the_identity_a_wallet_does_not_hold_in_an_own_profile_read() {
        use crate::runtime::runtime;
        use crate::test_fixtures::mock_manager;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;

        let read = |handle: Handle, id: Identifier| {
            let mut out = DashPayProfileFFI::empty();
            let mut has_profile = true;
            let result = unsafe {
                platform_wallet_get_dashpay_profile(
                    handle,
                    id.to_buffer().as_ptr(),
                    &mut out,
                    &mut has_profile,
                )
            };
            let message = (!result.message.is_null()).then(|| {
                unsafe { CStr::from_ptr(result.message) }
                    .to_string_lossy()
                    .into_owned()
            });
            unsafe { dashpay_profile_ffi_free(&mut out) };
            (result.code, message, has_profile)
        };

        assert_eq!(
            read(Handle::MAX, Identifier::from([7; 32])),
            (
                PlatformWalletFFIResultCode::NotFound,
                Some("no platform wallet under this handle".to_string()),
                false
            )
        );

        let manager = mock_manager();
        let wallet = runtime()
            .block_on(manager.create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[9; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            ))
            .expect("a wallet");
        // `make_test_identity` is identity [7; 32].
        let held = Identifier::from([7u8; 32]);
        runtime().block_on(async {
            let mut wm = wallet.wallet_manager().write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id())
                .expect("the wallet's info")
                .identity_manager
                .add_identity(
                    make_test_identity(),
                    0,
                    wallet.wallet_id(),
                    wallet.persister(),
                )
                .expect("the identity");
        });
        let handle = PLATFORM_WALLET_STORAGE.insert(wallet);

        let not_held = Identifier::from([8; 32]);
        assert_eq!(
            read(handle, not_held),
            (
                PlatformWalletFFIResultCode::NotFound,
                Some(format!(
                    "identity {} is not held by this wallet",
                    not_held.to_string(Encoding::Base58)
                )),
                false
            )
        );
        assert_eq!(
            read(handle, held),
            (PlatformWalletFFIResultCode::Success, None, false)
        );
        PLATFORM_WALLET_STORAGE.remove(handle);
    }
}
